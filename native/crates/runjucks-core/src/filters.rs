//! Output filters applied during render (e.g. HTML escaping when [`crate::Environment::autoescape`] is on).

use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::value::{
    is_marked_safe, is_undefined_value, mark_safe, value_to_string,
    value_to_string_raw,
};
use rand::Rng;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

thread_local! {
    static SKIP_SURROGATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

use std::borrow::Cow;

/// JS `null` / `undefined` (Nunjucks throws when a filter reads a property of these).
#[inline]
fn is_nullish(v: &Value) -> bool {
    v.is_null() || is_undefined_value(v)
}

fn type_error(filter: &str) -> RunjucksError {
    RunjucksError::new(format!("`{filter}` filter: cannot read properties of value"))
}

/// Nunjucks `normalize(value, '')`: `null`, `undefined` and `false` become `''`.
fn normalized_string_input(input: &Value) -> Cow<'_, Value> {
    if is_nullish(input) || input == &Value::Bool(false) {
        Cow::Owned(Value::String(String::new()))
    } else {
        Cow::Borrowed(input)
    }
}

/// Filters that call a string method (`toUpperCase`, `split`, `replace`, `match`) after
/// `normalize(str, '')`: only strings, SafeStrings, `null`, `undefined` and `false` work.
pub(crate) fn requires_string_method(input: &Value) -> bool {
    !(is_nullish(input)
        || matches!(input, Value::Bool(false) | Value::String(_))
        || is_marked_safe(input))
}

fn check_string_method(filter: &str, input: &Value) -> Result<()> {
    if requires_string_method(input) {
        return Err(type_error(filter));
    }
    Ok(())
}

/// `trim` calls `str.replace` without `normalize`, and SafeString has `replace`.
fn check_trim_input(input: &Value) -> Result<()> {
    if matches!(input, Value::String(_)) || is_marked_safe(input) {
        Ok(())
    } else {
        Err(type_error("trim"))
    }
}

fn array_like_units(input: &Value) -> Option<Vec<Value>> {
    if let Some(v) = string_units_or_array(input) {
        return Some(v);
    }
    match input {
        // `Array.prototype.slice.call(obj)` copies index properties when `length` exists.
        Value::Object(o) if !is_undefined_value(input) => {
            let len = o.get("length").and_then(|l| l.as_u64())?;
            Some((0..len).map(|i| o.get(&i.to_string()).cloned().unwrap_or(Value::Null)).collect())
        }
        _ => None,
    }
}


/// Fast paths (fused chains, direct variable filters) must reject the same inputs as `apply_builtin`.
pub(crate) fn check_chain_filter_input(name: &str, input: &Value) -> Result<()> {
    match name {
        "trim" => check_trim_input(input),
        "upper" | "lower" | "capitalize" | "title" => check_string_method(name, input),
        _ => Ok(()),
    }
}

/// String used by the `upper` / `lower` filters; Nunjucks normalizes `false` to `''`.
#[inline]
pub(crate) fn case_filter_input(input: &Value) -> String {
    if input == &Value::Bool(false) {
        String::new()
    } else {
        value_to_string(input)
    }
}

/// JS `String.prototype.length` (UTF-16 code units), with an O(1) fast path for ASCII strings.
#[inline]
pub(crate) fn str_utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

/// Nunjucks `length`: `undefined`/`null`/`false` → 0; values without `length` → `undefined` (renders empty).
pub(crate) fn value_length_nullable(input: &Value) -> Option<usize> {
    if crate::value::surrogate_unit_of(input).is_some() {
        return Some(1);
    }
    if let Some(e) = crate::value::encoded_output_of(input) {
        return Some(crate::value::decode_surrogate_markers(e.to_string()).encode_utf16().count());
    }
    if is_nullish(input) || input == &Value::Bool(false) {
        return Some(0);
    }
    if is_marked_safe(input) {
        return Some(str_utf16_len(&value_to_string_raw(input)));
    }
    match input {
        Value::String(s) => Some(str_utf16_len(s)),
        Value::Array(a) => Some(a.len()),
        Value::Object(o) => Some(o.len()),
        _ => None,
    }
}

/// Preserves safe-string wrapper on `s` if `input` was marked safe (Nunjucks `copySafeness`).
#[inline]
fn copy_safeness(input: &Value, s: String) -> Value {
    if is_marked_safe(input) {
        mark_safe(s)
    } else {
        Value::String(s)
    }
}

/// Nunjucks-compatible `length` for strings, safe strings, arrays, objects, and undefined.
pub(crate) fn value_length(input: &Value) -> usize {
    if crate::value::surrogate_unit_of(input).is_some() {
        return 1;
    }
    if let Some(e) = crate::value::encoded_output_of(input) {
        return crate::value::decode_surrogate_markers(e.to_string()).encode_utf16().count();
    }
    if is_undefined_value(input) {
        return 0;
    }
    if is_marked_safe(input) {
        return str_utf16_len(&value_to_string_raw(input));
    }
    match input {
        Value::String(s) => str_utf16_len(s),
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    }
}

/// Bytes that HTML escaping rewrites (`& < > " '`), optionally including `\`.
#[inline]
fn is_escape_byte(b: u8, backslash: bool) -> bool {
    matches!(b, b'&' | b'<' | b'>' | b'"' | b'\'') || (backslash && b == b'\\')
}

const SWAR_ONES: u64 = 0x0101_0101_0101_0101;
const SWAR_HIGHS: u64 = 0x8080_8080_8080_8080;

/// Non-zero in the high bit of each byte of `w` equal to `b`.
#[inline]
fn swar_byte_eq(w: u64, b: u8) -> u64 {
    let x = w ^ (SWAR_ONES * b as u64);
    x.wrapping_sub(SWAR_ONES) & !x & SWAR_HIGHS
}

/// Index of the first byte at or after `from` that escaping rewrites, scanning 8 bytes at a time.
#[inline]
fn find_escape_byte(bytes: &[u8], from: usize, backslash: bool) -> Option<usize> {
    let mut i = from;
    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let mut m = swar_byte_eq(w, b'&')
            | swar_byte_eq(w, b'<')
            | swar_byte_eq(w, b'>')
            | swar_byte_eq(w, b'"')
            | swar_byte_eq(w, b'\'');
        if backslash {
            m |= swar_byte_eq(w, b'\\');
        }
        if m != 0 {
            return Some(i + (m.trailing_zeros() as usize) / 8);
        }
        i += 8;
    }
    while i < bytes.len() {
        if is_escape_byte(bytes[i], backslash) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Same encoding as Nunjucks `| escape` filter (entities + backslash).
fn escape_filter_body(s: &str) -> String {
    // Clean input: one word-at-a-time scan, then a single copy.
    if find_escape_byte(s.as_bytes(), 0, true).is_none() {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\\' => out.push_str("&#92;"),
            _ => out.push(c),
        }
    }
    out
}

/// Appends HTML-escaped `s` directly into `out`, avoiding intermediate allocation and
/// copying in one slice when no HTML-special bytes are present.
#[inline]
pub fn push_escaped_html(out: &mut String, s: &str) {
    if s.chars().any(|c| c == '\u{0001}' || ('\u{E000}'..='\u{E7FF}').contains(&c)) {
        let mut encoded = String::with_capacity(s.len());
        crate::value::push_genuine_output(&mut encoded, s);
        return push_escaped_html_raw(out, &encoded);
    }
    push_escaped_html_raw(out, s)
}

fn push_escaped_html_raw(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    if find_escape_byte(bytes, 0, false).is_none() {
        out.push_str(s);
        return;
    }
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        if last < i {
            out.push_str(&s[last..i]);
        }
        out.push_str(esc);
        last = i + 1;
    }
    if last < bytes.len() {
        out.push_str(&s[last..]);
    }
}

/// Escapes a string for safe insertion into HTML text.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_escaped_html_raw(&mut out, s);
    out
}

/// Nunjucks-style `| escape`: HTML entities plus backslash as `&#92;`.
pub fn escape_filter_value(v: &Value) -> Value {
    Value::String(escape_filter_body(&value_to_string_raw(v)))
}

fn js_style_round(x: f64, precision: i64) -> f64 {
    if precision == 0 {
        // JS Math.round: floor(x + 0.5), so negative halves round toward +inf.
        (x + 0.5).floor()
    } else {
        let m = 10_f64.powi(precision as i32);
        js_style_round(x * m, 0) / m
    }
}


fn striptags_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<\/?([a-z][a-z0-9]*)\b[^>]*>|<!--[\s\S]*?-->").unwrap())
}


#[inline]
fn is_uri_component_unescaped(b: u8) -> bool {
    matches!(b,
        b'A'..=b'Z'
        | b'a'..=b'z'
        | b'0'..=b'9'
        | b'-'
        | b'_'
        | b'.'
        | b'!'
        | b'~'
        | b'*'
        | b'\''
        | b'('
        | b')')
}

/// Appends JS `encodeURIComponent(s)` to `out` (unescaped spans copied in bulk, no per-byte allocation).
fn push_uri_component(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = s.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if is_uri_component_unescaped(b) {
            continue;
        }
        // `last` may sit inside a multi-byte char after escaping its lead byte; only slice non-empty spans.
        if last < i {
            out.push_str(&s[last..i]);
        }
        out.push('%');
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
        last = i + 1;
    }
    if last < bytes.len() {
        out.push_str(&s[last..]);
    }
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_uri_component(&mut out, s);
    out
}

/// Like [`get_attr_value`] without cloning; missing attributes yield `None` (treated as `null`).
fn get_attr_value_ref<'a>(v: &'a Value, attr: &str) -> Option<&'a Value> {
    if attr.is_empty() {
        return Some(v);
    }
    let mut cur = v;
    for part in attr.split('.') {
        cur = match cur {
            Value::Object(o) => o.get(part)?,
            Value::Array(a) => part.parse::<usize>().ok().and_then(|i| a.get(i))?,

            _ => return None,
        };
    }
    Some(cur)
}


fn filter_default(input: &Value, args: &[Value]) -> Value {
    let def = args
        .first()
        .cloned()
        .unwrap_or_else(crate::value::undefined_value);
    let use_or = args
        .get(1)
        .is_some_and(crate::render_common::is_truthy);

    if use_or {
        if !crate::render_common::is_truthy(input) {
            def
        } else {
            input.clone()
        }
    } else if is_undefined_value(input) {
        def
    } else {
        input.clone()
    }
}

fn filter_batch(input: &Value, args: &[Value]) -> Result<Value> {
    if is_marked_safe(input) {
        // SafeString has no `length`, so the loop never runs.
        return Ok(Value::Array(vec![]));
    }
    let owned;
    let arr: &[Value] = match input {
        Value::Array(a) => a,
        Value::String(s) => {
            owned = utf16_units(s);
            &owned
        }
        _ if is_nullish(input) => return Err(type_error("batch")),
        _ => &[],
    };
    let arr = &arr;
    let lc_f = args
        .first()
        .map(crate::render_common::js_to_number)
        .unwrap_or(f64::NAN);
    let fill_with = args
        .get(1)
        .filter(|v| crate::render_common::is_truthy(v))
        .cloned();

    // Fast path for positive integer chunk sizes (the common case), preserving bounded preallocation.
    if lc_f.is_finite() && lc_f >= 1.0 && lc_f.fract() == 0.0 && lc_f <= usize::MAX as f64 {
        let linecount = lc_f as usize;
        let mut res: Vec<Value> = Vec::with_capacity(arr.len().div_ceil(linecount).min(arr.len()));
        let mut tmp: Vec<Value> = Vec::with_capacity(linecount.min(arr.len()));

        for (i, item) in arr.iter().enumerate() {
            if i % linecount == 0 && !tmp.is_empty() {
                res.push(Value::Array(std::mem::take(&mut tmp)));
            }
            tmp.push(item.clone());
        }

        if !tmp.is_empty() {
            if let Some(fill) = fill_with {
                for _ in tmp.len()..linecount {
                    tmp.push(fill.clone());
                }
            }
            res.push(Value::Array(tmp));
        }

        return Ok(Value::Array(res));
    }

    // General JS `i % linecount === 0` semantics (handles omitted/0/negative/float/NaN/kwargs).
    let mut res: Vec<Value> = Vec::new();
    let mut tmp: Vec<Value> = Vec::new();
    for (i, item) in arr.iter().enumerate() {
        if ((i as f64) % lc_f) == 0.0 && !tmp.is_empty() {
            res.push(Value::Array(std::mem::take(&mut tmp)));
        }
        tmp.push(item.clone());
    }
    if !tmp.is_empty() {
        if let Some(fill) = fill_with {
            if lc_f.is_infinite() && lc_f.is_sign_positive() {
                return Err(RunjucksError::new(
                    "`batch` chunk size must be finite when padding",
                ));
            }
            let mut j = tmp.len() as f64;
            while j < lc_f {
                tmp.push(fill.clone());
                j += 1.0;
            }
        }
        res.push(Value::Array(tmp));
    }
    Ok(Value::Array(res))
}


/// JS string indexing is UTF-16 code units.
fn utf16_units(s: &str) -> Vec<Value> {
    s.encode_utf16()
        .map(|u| Value::String(String::from_utf16_lossy(&[u])))
        .collect()
}

fn string_units_or_array(input: &Value) -> Option<Vec<Value>> {
    match input {
        Value::Array(a) => Some(a.clone()),
        Value::String(s) => Some(utf16_units(s)),
        Value::Object(_) if is_marked_safe(input) => {
            Some(utf16_units(&value_to_string_raw(input)))
        }
        _ => None,
    }
}

fn filter_first(input: &Value) -> Result<Value> {
    if is_nullish(input) {
        return Err(type_error("first"));
    }
    if let Value::String(s) = input {
        return Ok(utf16_units(s).into_iter().next().unwrap_or(Value::Null));
    }

    Ok(match input {
        Value::Array(a) => a.first().cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

fn filter_last(input: &Value) -> Result<Value> {
    if is_nullish(input) {
        return Err(type_error("last"));
    }
    if let Value::String(s) = input {
        return Ok(utf16_units(s).into_iter().last().unwrap_or(Value::Null));
    }

    Ok(match input {
        Value::Array(a) => a.last().cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

fn filter_reverse(input: &Value) -> Value {
    if is_marked_safe(input) {
        // SafeString has numeric `length` but no indexed properties: `lib.map` yields `length` undefineds.
        let len = str_utf16_len(&value_to_string_raw(input));
        return Value::Array(vec![crate::value::undefined_value(); len]);
    }
    match input {
        Value::String(s) => {
            let mut units: Vec<u16> = s.encode_utf16().collect();
            units.reverse();
            Value::String(String::from_utf16_lossy(&units))
        }
        Value::Array(a) => {
            let mut v = a.clone();
            v.reverse();
            Value::Array(v)
        }
        _ => Value::Array(vec![]),
    }
}

/// First character uppercased, remainder lowercased (matches `apply_builtin` `capitalize`).
pub(crate) fn capitalize_string_slice(s: &str) -> String {
    let mut it = s.chars();
    let Some(c) = it.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(s.len());
    for u in c.to_uppercase() {
        out.push(u);
    }
    push_lowercase(&mut out, it.as_str());
    out
}

/// Appends `s.to_lowercase()`, avoiding the temporary `String` for ASCII input.
#[inline]
fn push_lowercase(out: &mut String, s: &str) {
    if s.is_ascii() {
        let start = out.len();
        out.push_str(s);
        out[start..].make_ascii_lowercase();
    } else {
        out.push_str(&s.to_lowercase());
    }
}

/// Built-in `capitalize` for fused chains (same as `apply_builtin` `capitalize`).
pub(crate) fn chain_capitalize_like_builtin(input: &Value) -> Value {
    let input = normalized_string_input(input);
    copy_safeness(&input, capitalize_string_slice(&value_to_string(&input)))
}

/// Built-in `trim` body; shared with fused filter chains in [`crate::renderer`].
pub(crate) fn chain_trim_like_builtin(input: &Value) -> Value {
    copy_safeness(
        input,
        value_to_string_raw(input)
            .trim_matches(|c: char| c.is_whitespace())
            .to_string(),
    )
}

fn filter_trim(input: &Value) -> Value {
    chain_trim_like_builtin(input)
}

fn filter_sum(input: &Value, args: &[Value]) -> Result<Value> {
    let Value::Array(arr) = input else {
        return Err(type_error("sum"));
    };
    // Nunjucks: sum(arr, attr, start = 0)
    let attr_opt: Option<String> = args
        .first()
        .filter(|v| crate::render_common::is_truthy(v))
        .map(crate::value::js_to_string);
    let start_val = match args.get(1) {
        Some(v) if !is_undefined_value(v) => v.clone(),
        _ => json!(0),
    };

    // Fast path: numeric start and all elements (or attributes) are finite numbers.
    if let Some(start_num) = start_val.as_f64() {
        let mut total = 0.0_f64;
        let mut all_numeric = true;
        for item in arr {
            let elem = match attr_opt {
                Some(ref key) => match get_attr_value_ref(item, key) {
                    Some(v) => v,
                    None => {
                        all_numeric = false;
                        break;
                    }
                },
                None => item,
            };
            if let Some(n) = elem.as_f64() {
                total += n;
            } else {
                all_numeric = false;
                break;
            }
        }
        if all_numeric {
            return Ok(crate::render_common::json_num(start_num + total));
        }
    }

    // General JS `start + arr.reduce((a, b) => a + b, 0)`.
    let undef = crate::value::undefined_value();
    let mut acc = json!(0);
    for item in arr {
        let elem = match attr_opt {
            Some(ref key) => get_attr_value_ref(item, key).unwrap_or(&undef),
            None => item,
        };
        acc = crate::render_common::add_like_js(&acc, elem);
    }
    Ok(crate::render_common::add_like_js(&start_val, &acc))
}

fn filter_wordcount(input: &Value) -> Result<Value> {
    // Nunjucks: str = normalize(str, ''); var words = str ? str.match(/\w+/g) : null;
    if !crate::render_common::is_truthy(input) {
        return Ok(Value::Null);
    }
    check_string_method("wordcount", input)?;
    let s = value_to_string_raw(input);
    // JS `\w` is ASCII [A-Za-z0-9_]; scan bytes directly without regex overhead.
    let mut count = 0usize;
    let mut in_word = false;
    for &b in s.as_bytes() {
        let is_w = b.is_ascii_alphanumeric() || b == b'_';
        if is_w && !in_word {
            count += 1;
        }
        in_word = is_w;
    }
    if count == 0 {
        Ok(Value::Null)
    } else {
        Ok(json!(count))
    }
}

fn filter_nl2br(input: &Value) -> Result<Value> {
    if is_nullish(input) {
        return Ok(Value::String(String::new()));
    }
    if !(matches!(input, Value::String(_)) || is_marked_safe(input)) {
        return Err(type_error("nl2br"));
    }
    let s = value_to_string_raw(input);
    if !s.as_bytes().contains(&b'\n') {
        return Ok(copy_safeness(input, s.into_owned()));
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 16);
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            out.push_str(&s[start..end]);
            out.push_str("<br />\n");
            start = i + 1;
        }
        i += 1;
    }
    out.push_str(&s[start..]);
    Ok(copy_safeness(input, out))
}

fn filter_indent(input: &Value, args: &[Value]) -> Result<Value> {
    check_string_method("indent", input)?;
    let input = normalized_string_input(input);
    let input = input.as_ref();
    let s = value_to_string_raw(input);
    if s.is_empty() {
        return Ok(copy_safeness(input, String::new()));
    }
    // Nunjucks: width = width || 4; lib.repeat(' ', width)
    let width: usize = match args.first() {
        Some(a) if crate::render_common::is_truthy(a) => {
            let w = crate::render_common::js_to_number(a);
            if w.is_finite() && w > 0.0 {
                (w.ceil() as usize).min(1_000_000)
            } else {
                0
            }
        }
        _ => 4,
    };
    let indent_first = args
        .get(1)
        .is_some_and(crate::render_common::is_truthy);

    let newlines = s.as_bytes().iter().filter(|&&b| b == b'\n').count();
    let indented_lines = if indent_first { newlines + 1 } else { newlines };
    let mut res = String::with_capacity(s.len() + indented_lines.saturating_mul(width));
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            res.push('\n');
        }
        if i > 0 || indent_first {
            res.extend(std::iter::repeat_n(' ', width));
        }
        res.push_str(line);
    }
    Ok(copy_safeness(input, res))
}

pub(crate) fn title_string_slice(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, word) in s.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut it = word.chars();
        if let Some(c) = it.next() {
            for u in c.to_uppercase() {
                out.push(u);
            }
            push_lowercase(&mut out, it.as_str());
        }
    }
    out
}

pub(crate) fn filter_title(input: &Value) -> Value {
    let input = normalized_string_input(input);
    let input = input.as_ref();
    let s = value_to_string_raw(input);
    copy_safeness(input, title_string_slice(&s))
}

fn filter_truncate(input: &Value, args: &[Value]) -> Result<Value> {
    if !matches!(input, Value::Array(_)) {
        check_string_method("truncate", input)?;
    }
    let input = normalized_string_input(input);
    let input = input.as_ref();
    let s = value_to_string_raw(input);
    // Nunjucks: length = length || 255;
    let len_f: f64 = match args.first() {
        Some(a) if crate::render_common::is_truthy(a) => crate::render_common::js_to_number(a),
        _ => 255.0,
    };
    let s_utf16_len = str_utf16_len(&s);
    if (s_utf16_len as f64) <= len_f {
        return Ok(copy_safeness(input, s.into_owned()));
    }
    let killwords = args
        .get(1)
        .is_some_and(crate::render_common::is_truthy);
    let end_owned: Option<String> = match args.get(2) {
        Some(v) if !v.is_null() && !is_undefined_value(v) => Some(crate::value::js_to_string(v)),
        _ => None,
    };
    let end = end_owned.as_deref().unwrap_or("...");

    // Helper: slice UTF-16 prefix [0..n] (ASCII fast path is O(1) byte slice).
    fn utf16_prefix(s: &str, n: usize) -> Cow<'_, str> {
        if n == 0 {
            return Cow::Borrowed("");
        }
        if s.is_ascii() {
            return Cow::Borrowed(&s[..n.min(s.len())]);
        }
        let mut units = 0usize;
        for (byte_idx, ch) in s.char_indices() {
            let w = ch.len_utf16();
            if units == n {
                return Cow::Borrowed(&s[..byte_idx]);
            }
            if units + w > n {
                // Split inside a surrogate pair: match JS UTF-16 code-unit truncation as lossy UTF-8.
                let mut u16s: Vec<u16> = Vec::with_capacity(n);
                for u in s.encode_utf16().take(n) {
                    u16s.push(u);
                }
                return Cow::Owned(String::from_utf16_lossy(&u16s));
            }
            units += w;
        }
        Cow::Borrowed(s)
    }

    // JS substring(0, idx): NaN or <= 0 => 0.
    let js_sub_len = |x: f64| -> usize {
        if x.is_nan() || x <= 0.0 {
            0
        } else if x >= s_utf16_len as f64 {
            s_utf16_len
        } else {
            x.trunc() as usize
        }
    };

    let keep_len: usize = if killwords {
        js_sub_len(len_f)
    } else {
        // JS input.lastIndexOf(' ', length):
        // NaN => search from end of string; < 0 => search at 0.
        let search_pos: usize = if len_f.is_nan() || len_f >= s_utf16_len as f64 {
            s_utf16_len
        } else if len_f < 0.0 {
            0
        } else {
            len_f.trunc() as usize
        };
        let last_space: Option<usize> = if s.is_ascii() {
            let end_b = (search_pos + 1).min(s.len());
            s.as_bytes()[..end_b].iter().rposition(|&b| b == b' ')
        } else {
            let mut found = None;
            let mut u = 0usize;
            for ch in s.chars() {
                if u > search_pos {
                    break;
                }
                if ch == ' ' {
                    found = Some(u);
                }
                u += ch.len_utf16();
            }
            found
        };
        match last_space {
            Some(idx) => idx,
            None => js_sub_len(len_f),
        }
    };

    let keep = utf16_prefix(&s, keep_len);
    let mut out = String::with_capacity(keep.len() + end.len());
    out.push_str(&keep);
    if args.get(2).is_some_and(crate::value::has_unpaired_surrogates) {
        let mut units: Vec<u16> = out.encode_utf16().collect();
        units.extend(crate::value::filter_utf16(&args[2]));
        return Ok(crate::value::filter_value_from_utf16(&units, is_marked_safe(input)));
    }
    out.push_str(end);
    Ok(copy_safeness(input, out))
}

/// Matches Nunjucks `filters.js` `striptags` (including `preserveLinebreaks`).
fn filter_striptags(input: &Value, args: &[Value]) -> Result<Value> {
    check_string_method("striptags", input)?;
    let input = normalized_string_input(input);
    let input = input.as_ref();
    let s = value_to_string_raw(input);
    // Every alternative of the tag regex starts with `<`.
    let stripped = if s.contains('<') {
        striptags_re().replace_all(&s, "")
    } else {
        Cow::Borrowed(&*s)
    };
    let trimmed_input = stripped.trim();
    let preserve = args
        .first()
        .is_some_and(crate::render_common::is_truthy);
    let res = if preserve {
        striptags_preserve_linebreaks_nunjucks(trimmed_input)
    } else {
        striptags_collapse_whitespace_nunjucks(trimmed_input)
    };
    Ok(copy_safeness(input, res))
}

fn striptags_collapse_whitespace_nunjucks(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\s+").unwrap());
    re.replace_all(s, " ").into_owned()
}

fn striptags_preserve_linebreaks_nunjucks(s: &str) -> String {
    static RE_LINE_EDGES: OnceLock<Regex> = OnceLock::new();
    static RE_SPACES: OnceLock<Regex> = OnceLock::new();
    static RE_EXTRA_NEWLINES: OnceLock<Regex> = OnceLock::new();
    let re_line = RE_LINE_EDGES.get_or_init(|| Regex::new(r"(?m)^ +| +$").unwrap());
    let re_spaces = RE_SPACES.get_or_init(|| Regex::new(r" +").unwrap());
    let re_nl = RE_EXTRA_NEWLINES.get_or_init(|| Regex::new(r"\n\n\n+").unwrap());
    let mut res = re_line.replace_all(s, "").into_owned();
    res = re_spaces.replace_all(&res, " ").into_owned();
    res = res.replace("\r\n", "\n");
    re_nl.replace_all(&res, "\n\n").into_owned()
}

/// Appends `encodeURIComponent(js_to_string(v))`, skipping the intermediate string for plain strings.
fn push_encoded_value(out: &mut String, v: &Value) {
    match v {
        Value::String(s) => push_uri_component(out, s),
        _ => push_uri_component(out, &crate::value::js_to_string(v)),
    }
}

/// Appends `encodeURIComponent` of one UTF-16 code unit (`undefined` when absent).
fn push_encoded_unit(out: &mut String, unit: Option<u16>) {
    match unit {
        Some(u) => push_uri_component(out, &String::from_utf16_lossy(&[u])),
        None => push_uri_component(out, "undefined"),
    }
}

fn filter_urlencode(input: &Value, _args: &[Value]) -> Result<Value> {
    let undef = crate::value::undefined_value();
    Ok(match input {
        Value::String(s) => Value::String(encode_uri_component(s)),
        Value::Array(pairs) => {
            // Nunjucks destructures each element (`[_ref2[0], _ref2[1]]`).
            let mut out = String::new();
            for (i, p) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push('&');
                }
                match p {
                    Value::Array(kv) => {
                        push_encoded_value(&mut out, kv.first().unwrap_or(&undef));
                        out.push('=');
                        push_encoded_value(&mut out, kv.get(1).unwrap_or(&undef));
                    }
                    Value::String(st) => {
                        let mut units = st.encode_utf16();
                        push_encoded_unit(&mut out, units.next());
                        out.push('=');
                        push_encoded_unit(&mut out, units.next());
                    }
                    _ if is_nullish(p) => return Err(type_error("urlencode")),
                    _ => {
                        push_encoded_value(&mut out, &undef);
                        out.push('=');
                        push_encoded_value(&mut out, &undef);
                    }
                }
            }
            Value::String(out)
        }
        _ if is_undefined_value(input) => Value::String(String::new()),
        Value::Object(o) if is_marked_safe(input) => {
            let null = Value::Null;
            let val = o.get(crate::value::RJ_SAFE).unwrap_or(&null);
            let len = crate::value::js_to_string(val).encode_utf16().count();
            let mut out = String::from("val=");
            push_encoded_value(&mut out, val);
            out.push_str(&format!("&length={len}"));
            Value::String(out)
        }
        Value::Object(o) => {
            let keys: Vec<&str> = if !crate::render_common::object_has_js_array_index_key(o) {
                o.keys().map(String::as_str).collect()
            } else {
                crate::render_common::js_ordered_object_keys(o)
            };
            let mut out = String::new();
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push('&');
                }
                push_uri_component(&mut out, k);
                out.push('=');
                push_encoded_value(&mut out, o.get(k).unwrap_or(&Value::Null));
            }
            Value::String(out)
        }
        _ => Value::String(String::new()),
    })
}

fn filter_string(input: &Value) -> Result<Value> {
    if is_nullish(input) {
        return Err(type_error("string"));
    }
    Ok(filter_string_value(input))
}

fn filter_string_value(input: &Value) -> Value {
    if is_marked_safe(input) {
        input.clone()
    } else {
        Value::String(value_to_string(input))
    }
}

fn js_parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let bytes = t.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        return if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return f64::NAN;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > start {
            i = j;
        }
    }
    t[..i].parse::<f64>().unwrap_or(f64::NAN)
}

fn filter_float(input: &Value, args: &[Value]) -> Value {
    let def = args.first().cloned().unwrap_or(Value::Null);
    let s = if is_undefined_value(input) {
        "undefined".to_string()
    } else {
        crate::value::js_to_string(input)
    };
    let res = js_parse_float(&s);
    if res.is_nan() {
        def
    } else {
        crate::render_common::json_num(res)
    }
}

fn js_parse_int(s: &str, base: u32) -> Option<f64> {
    let t = s.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let (sign, mut rest) = if let Some(r) = t.strip_prefix('-') {
        (-1.0, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (1.0, r)
    } else {
        (1.0, t)
    };
    let mut base = base;
    if base == 0 {
        base = 10;
    }
    if !(2..=36).contains(&base) {
        return None;
    }
    if base == 16 {
        if let Some(r) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
            rest = r;
        }
    }
    let mut acc = 0.0;
    let mut any = false;
    for c in rest.chars() {
        match c.to_digit(base) {
            Some(d) => {
                acc = acc * base as f64 + d as f64;
                any = true;
            }
            None => break,
        }
    }
    if any {
        Some(sign * acc)
    } else {
        None
    }
}

/// Unpacks Nunjucks `r.makeMacro` keyword arguments from a trailing `{ ..., "__keywords": true }`
/// object into positional slots matching `param_names`.
fn unpack_macro_filter_args<'a>(
    args: &'a [Value],
    param_names: &[&str],
) -> Cow<'a, [Value]> {
    let Some(Value::Object(kw)) = args.last() else {
        return Cow::Borrowed(args);
    };
    if kw.get("__keywords") != Some(&Value::Bool(true)) {
        return Cow::Borrowed(args);
    }
    let pos = &args[..args.len() - 1];
    let mut out = Vec::with_capacity(param_names.len());
    for (i, name) in param_names.iter().enumerate() {
        if i < pos.len() {
            out.push(pos[i].clone());
        } else if let Some(v) = kw.get(*name) {
            out.push(v.clone());
        } else {
            out.push(crate::value::undefined_value());
        }
    }
    Cow::Owned(out)
}

fn filter_int(input: &Value, args: &[Value]) -> Value {
    let args = unpack_macro_filter_args(args, &["default", "base"]);
    let default_val = args.first().cloned().unwrap_or(Value::Null);
    let base = args
        .get(1)
        .map(crate::render_common::js_to_number)
        .filter(|n| !n.is_nan())
        .map(|n| n as i64)
        .unwrap_or(10);
    let base = if base == 0 { 10 } else { base };
    if !(2..=36).contains(&base) {
        return default_val;
    }
    // parseInt coerces via ToString first.
    let s = if is_undefined_value(input) {
        "undefined".to_string()
    } else {
        crate::value::js_to_string(input)
    };
    match js_parse_int(&s, base as u32) {
        Some(n) => crate::render_common::json_num(n),
        None => default_val,
    }
}

fn filter_sort(env: &Environment, input: &Value, args: &[Value]) -> Result<Value> {
    if is_marked_safe(input) {
        return Ok(Value::Array(vec![]));
    }
    let Some(arr) = string_units_or_array(input) else {
        return Ok(Value::Array(vec![]));
    };
    let args = unpack_macro_filter_args(args, &["reverse", "case_sensitive", "attribute"]);
    let reversed = args
        .first()
        .map(crate::render_common::is_truthy)
        .unwrap_or(false);
    let case_sensitive = args
        .get(1)
        .map(crate::render_common::is_truthy)
        .unwrap_or(false);
    let attr = args.get(2).map(value_to_string).unwrap_or_default();

    // Sort indices so items and attribute keys are only borrowed until the final copy.
    let undef = crate::value::undefined_value();
    let keys: Vec<&Value> = arr
        .iter()
        .map(|item| {
            if attr.is_empty() {
                item
            } else {
                get_attr_value_ref(item, &attr).unwrap_or(&undef)
            }
        })
        .collect();
    if env.throw_on_undefined
        && !attr.is_empty()
        && arr.len() >= 2
        && keys.iter().any(|k| is_undefined_value(k))
    {
        return Err(RunjucksError::new(format!(
            "sort: attribute \"{attr}\" resolved to undefined"
        )));
    }
    // Case-insensitive string keys are lowercased once, not on every comparison.
    let lowered: Vec<Option<String>> = if case_sensitive {
        Vec::new()
    } else {
        keys.iter()
            .map(|k| match k {
                Value::String(k) => Some(k.to_lowercase()),
                _ => None,
            })
            .collect()
    };

    let mut order: Vec<usize> = (0..arr.len()).collect();
    order.sort_by(|&i, &j| {
        let ord = match (lowered.get(i), lowered.get(j)) {
            (Some(Some(x)), Some(Some(y))) => {
                // JS relational comparison of strings is by UTF-16 code units.
                x.encode_utf16().cmp(y.encode_utf16())
            }
            _ => compare_sort_keys(keys[i], keys[j], case_sensitive),
        };
        if reversed {
            ord.reverse()
        } else {
            ord
        }
    });

    Ok(Value::Array(order.into_iter().map(|i| arr[i].clone()).collect()))
}

fn lowercase_sort_key(v: &Value) -> Value {
    if crate::value::has_unpaired_surrogates(v) {
        let mut out = Vec::new();
        let mut segment = String::new();
        for chunk in char::decode_utf16(crate::value::filter_utf16(v)) {
            match chunk {
                Ok(c) => segment.push(c),
                Err(e) => {
                    out.extend(segment.to_lowercase().encode_utf16());
                    segment.clear();
                    out.push(e.unpaired_surrogate());
                }
            }
        }
        out.extend(segment.to_lowercase().encode_utf16());
        return crate::value::filter_value_from_utf16(&out, false);
    }
    if crate::value::encoded_output_of(v).is_some() {
        return Value::String(
            crate::value::decoded_surrogate_string(v)
                .unwrap_or_default()
                .to_lowercase(),
        );
    }
    Value::String(crate::value::js_to_string(v).to_lowercase())
}

fn compare_sort_keys(a: &Value, b: &Value, case_sensitive: bool) -> std::cmp::Ordering {
    use crate::ast::CompareOp;
    let (sa, sb);
    // SafeString keys are objects in Nunjucks and are not case-folded.
    let is_string = |v: &Value| {
        !is_marked_safe(v)
            && (matches!(v, Value::String(_))
                || crate::value::encoded_output_of(v).is_some()
                || crate::value::surrogate_unit_of(v).is_some())
    };
    let (x, y) = if !case_sensitive && is_string(a) && is_string(b) {
        sa = lowercase_sort_key(a);
        sb = lowercase_sort_key(b);
        (&sa, &sb)
    } else {
        (a, b)
    };
    if crate::render_common::compare_values(x, CompareOp::Lt, y) {
        std::cmp::Ordering::Less
    } else if crate::render_common::compare_values(x, CompareOp::Gt, y) {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}


fn filter_dictsort(input: &Value, args: &[Value]) -> Result<Value> {
    if is_undefined_value(input) {
        return Err(RunjucksError::new("dictsort filter: val must be an object"));
    }
    if is_marked_safe(input) {
        // SafeString own/prototype keys in Nunjucks: length, toString, val, valueOf.
        let raw = value_to_string_raw(input);
        return Ok(Value::Array(vec![
            Value::Array(vec![Value::String("length".into()), json!(raw.encode_utf16().count())]),
            Value::Array(vec![Value::String("val".into()), Value::String(raw.into_owned())]),
        ]));
    }
    let Value::Object(o) = input else {
        return Err(RunjucksError::new("dictsort filter: val must be an object"));
    };
    let case_sensitive = args
        .first()
        .is_some_and(crate::render_common::is_truthy);
    let by_value = match args.get(1) {
        None => false,
        Some(v) if is_undefined_value(v) => false,
        Some(Value::String(s)) if s == "key" => false,
        Some(Value::String(s)) if s == "value" => true,
        Some(_) => {
            return Err(RunjucksError::new(
                "dictsort filter: You can only sort by either key or value",
            ));
        }
    };

    let mut pairs: Vec<(&String, &Value)> = o.iter().collect();

    if by_value {
        pairs.sort_by(|(_, v1), (_, v2)| compare_sort_keys(v1, v2, case_sensitive));
    } else if case_sensitive {
        pairs.sort_by_key(|(k, _)| *k);
    } else {
        let mut keyed: Vec<(String, &String, &Value)> = pairs
            .into_iter()
            .map(|(k, v)| (k.to_lowercase(), k, v))
            .collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        pairs = keyed.into_iter().map(|(_, k, v)| (k, v)).collect();
    }

    let out: Vec<Value> = pairs
        .into_iter()
        .map(|(k, v)| Value::Array(vec![Value::String(k.clone()), v.clone()]))
        .collect();
    Ok(Value::Array(out))
}

fn filter_center(input: &Value, args: &[Value]) -> Value {
    let input = normalized_string_input(input);
    let input = input.as_ref();
    if !(matches!(input, Value::String(_) | Value::Array(_)) || is_marked_safe(input)) {
        // No `length`: Nunjucks computes `NaN` spaces and returns the value unchanged.
        return input.clone();
    }
    let s = if let Value::Array(_) = input {
        Cow::Owned(crate::value::js_to_string(input))
    } else {
        value_to_string_raw(input)
    };
    // Nunjucks: width = width || 80;
    let width_f: f64 = match args.first() {
        Some(a) if crate::render_common::is_truthy(a) => crate::render_common::js_to_number(a),
        _ => 80.0,
    };
    // JS `length`: arrays count elements, strings count UTF-16 units.
    let len = match input {
        Value::Array(a) => a.len(),
        _ => str_utf16_len(&s),
    };
    if width_f.is_nan() || (len as f64) >= width_f {
        return copy_safeness(input, s.into_owned());
    }
    let spaces = width_f - (len as f64);
    let pre_f = spaces / 2.0 - (spaces % 2.0);
    let post_f = spaces / 2.0;
    let pre = if pre_f > 0.0 && pre_f.is_finite() {
        (pre_f.ceil() as usize).min(1_000_000)
    } else {
        0
    };
    let post = if post_f > 0.0 && post_f.is_finite() {
        (post_f.ceil() as usize).min(1_000_000)
    } else {
        0
    };
    let mut out = String::with_capacity(pre + s.len() + post);
    out.extend(std::iter::repeat_n(' ', pre));
    out.push_str(&s);
    out.extend(std::iter::repeat_n(' ', post));
    copy_safeness(input, out)
}

fn filter_dump(input: &Value, args: &[Value]) -> Value {
    // ES JSON.stringify(obj, null, space): number clamped to 0..=10 spaces; string truncated to 10 UTF-16 units.
    let indent: Cow<'_, str> = match args.first() {
        Some(Value::Number(n)) => {
            let f = n.as_f64().unwrap_or(0.0);
            let k = if f.is_finite() && f >= 1.0 {
                (f.floor() as usize).min(10)
            } else {
                0
            };
            if k == 0 {
                Cow::Borrowed("")
            } else {
                Cow::Borrowed(&"          "[..k])
            }
        }
        Some(Value::String(s)) => {
            if s.is_ascii() {
                Cow::Borrowed(&s[..s.len().min(10)])
            } else {
                let mut units = 0usize;
                let mut end = s.len();
                for (i, ch) in s.char_indices() {
                    let w = ch.len_utf16();
                    if units + w > 10 {
                        end = i;
                        break;
                    }
                    units += w;
                }
                Cow::Borrowed(&s[..end])
            }
        }
        _ => Cow::Borrowed(""),
    };
    if is_undefined_value(input) {
        // JSON.stringify(undefined) is `undefined` (not a string); keep it undefined so
        // `throwOnUndefined` rejects it on output and it renders as empty otherwise.
        return crate::value::undefined_value();
    }
    let cleaned = dump_normalize(input);
    let mut s = String::new();
    dump_write(&cleaned, &indent, 0, &mut s);
    Value::String(s)
}

/// Serialize like `JSON.stringify`, keeping SafeString key order (`val`, `length`).
fn dump_write(v: &Value, indent: &str, depth: usize, out: &mut String) {
    crate::stack_guard::grow(|| dump_write_deep(v, indent, depth, out))
}

fn dump_write_deep(v: &Value, indent: &str, depth: usize, out: &mut String) {
    let newline_indent = |out: &mut String, depth: usize| {
        if !indent.is_empty() {
            out.push('\n');
            for _ in 0..depth {
                out.push_str(indent);
            }
        }
    };
    if crate::value::has_unpaired_surrogates(v) && crate::value::encoded_output_of(v).is_some() {
        out.push('"');
        for chunk in char::decode_utf16(crate::value::filter_utf16(v)) {
            match chunk {
                Ok(c) => {
                    let escaped = serde_json::to_string(&c.to_string()).unwrap_or_default();
                    out.push_str(&escaped[1..escaped.len() - 1]);
                }
                Err(e) => out.push_str(&format!("\\u{:04x}", e.unpaired_surrogate())),
            }
        }
        out.push('"');
        return;
    }
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push('[');
            for (i, el) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(out, depth + 1);
                dump_write(el, indent, depth + 1, out);
            }
            newline_indent(out, depth);
            out.push(']');
        }
        Value::Object(o) if !o.is_empty() => {
            out.push('{');
            let safe = o.contains_key("val") && o.contains_key("length") && o.len() == 2;
            let keys: Vec<&str> = if safe {
                vec!["val", "length"]
            } else if crate::render_common::object_has_js_array_index_key(o) {
                crate::render_common::js_ordered_object_keys(o)
            } else {
                o.keys().map(String::as_str).collect()
            };
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(out, depth + 1);
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                if !indent.is_empty() {
                    out.push(' ');
                }
                dump_write(&o[*k], indent, depth + 1, out);
            }
            newline_indent(out, depth);
            out.push('}');
        }
        Value::Number(n) => out.push_str(&crate::value::js_number_to_string(n)),
        _ => out.push_str(&serde_json::to_string(v).unwrap_or_default()),
    }
}

/// JSON.stringify semantics for internal markers: `undefined` array elements and
/// NaN/Infinity become `null`; `undefined` object properties are omitted; SafeString
/// serializes as `{ val, length }`; RegExp as `{}`.
fn dump_normalize(v: &Value) -> Value {
    crate::stack_guard::grow(|| dump_normalize_deep(v))
}

fn dump_normalize_deep(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|el| {
                    if is_undefined_value(el) {
                        Value::Null
                    } else {
                        dump_normalize(el)
                    }
                })
                .collect(),
        ),
        Value::Object(o) => {
            if is_undefined_value(v) || crate::value::nonfinite_kind(v).is_some() {
                return Value::Null;
            }
            if crate::value::encoded_output_of(v).is_some()
                || crate::value::surrogate_unit_of(v).is_some()
            {
                if crate::value::has_unpaired_surrogates(v) {
                    let units = crate::value::filter_utf16(v);
                    let preserved = crate::value::filter_value_from_utf16(&units, false);
                    if is_marked_safe(v) {
                        let mut m = serde_json::Map::new();
                        m.insert("val".to_string(), preserved);
                        m.insert("length".to_string(), json!(units.len()));
                        return Value::Object(m);
                    }
                    return preserved;
                }
                let decoded = crate::value::decoded_surrogate_string(v).unwrap_or_default();
                if is_marked_safe(v) {
                    let mut m = serde_json::Map::new();
                    m.insert("val".to_string(), Value::String(decoded.clone()));
                    m.insert("length".to_string(), json!(decoded.encode_utf16().count()));
                    return Value::Object(m);
                }
                return Value::String(decoded);
            }
            if is_marked_safe(v) {
                let inner = value_to_string_raw(v);
                let mut m = serde_json::Map::new();
                m.insert("val".to_string(), Value::String(inner.to_string()));
                m.insert("length".to_string(), json!(inner.encode_utf16().count()));
                return Value::Object(m);
            }
            if crate::value::is_regexp_value(v) {
                return Value::Object(serde_json::Map::new());
            }
            let mut m = serde_json::Map::new();
            for (k, val) in o {
                if is_undefined_value(val) {
                    continue;
                }
                m.insert(k.clone(), dump_normalize(val));
            }
            Value::Object(m)
        }
        Value::Number(n) => {
            let a = n.as_f64().map(f64::abs).unwrap_or(1.0);
            if (1e-6..1e-5).contains(&a) {
                // Keep JS decimal formatting via string? serde prints exponent; handled below.
                v.clone()
            } else {
                v.clone()
            }
        }
        _ => v.clone(),
    }
}

fn filter_list(input: &Value) -> Result<Value> {
    if is_undefined_value(input) || input.is_null() || crate::value::nonfinite_kind(input).is_some() {
        return Err(RunjucksError::new("list filter: type not iterable"));
    }
    match input {
        Value::String(s) => Ok(Value::Array(utf16_units(s))),
        Value::Array(a) => Ok(Value::Array(a.clone())),
        Value::Object(_) if is_marked_safe(input) => {
            let raw = value_to_string_raw(input);
            let len = str_utf16_len(&raw);
            Ok(Value::Array(vec![
                json!({ "key": "val", "value": raw.into_owned() }),
                json!({ "key": "length", "value": len }),
            ]))
        }
        Value::Object(o) => {
            let out: Vec<Value> = if !crate::render_common::object_has_js_array_index_key(o) {
                o.iter()
                    .map(|(k, v)| {
                        json!({
                            "key": k,
                            "value": v.clone()
                        })
                    })
                    .collect()
            } else {
                crate::render_common::js_ordered_object_keys(o)
                    .into_iter()
                    .map(|k| {
                        json!({
                            "key": k,
                            "value": o[k].clone()
                        })
                    })
                    .collect()
            };
            Ok(Value::Array(out))
        }
        _ => Err(RunjucksError::new(
            "`list` filter expects string, array, or object",
        )),
    }
}

fn filter_slice_(input: &Value, args: &[Value]) -> Result<Value> {
    let Some(arr) = string_units_or_array(input) else {
        return Err(type_error("slice"));
    };
    let arr = &arr;
    let slices_f = args
        .first()
        .map(crate::render_common::js_to_number)
        .unwrap_or(f64::NAN);
    if !slices_f.is_finite() || slices_f <= 0.0 {
        return Ok(Value::Array(vec![]));
    }
    let slices_count = (slices_f.ceil() as usize).min(1_000_000);
    let n = arr.len();
    let slice_length = (((n as f64) / slices_f).floor().min(n as f64)) as usize;
    let extra_f = (n as f64) % slices_f;
    let fill = args.get(1).filter(|f| crate::render_common::is_truthy(f));

    let is_string = !matches!(input, Value::Array(_));
    let mut res: Vec<Value> = Vec::with_capacity(slices_count.min(n.saturating_add(16)));
    let mut offset = 0_usize;
    for i in 0..slices_count {
        let start = offset.saturating_add(i.saturating_mul(slice_length));
        let less_than_extra = (i as f64) < extra_f;
        if less_than_extra {
            offset = offset.saturating_add(1);
        }
        let end = offset.saturating_add(i.saturating_add(1).saturating_mul(slice_length));
        let mut cur: Vec<Value> = arr
            .get(start.min(n)..end.min(n))
            .unwrap_or(&[])
            .to_vec();
        if is_string {
            let joined: String = cur.iter().map(crate::value::js_to_string).collect();
            res.push(Value::String(joined));
            continue;
        }
        if !less_than_extra {
            if let Some(f) = fill {
                cur.push(f.clone());
            }
        }
        res.push(Value::Array(cur));
    }
    Ok(Value::Array(res))
}

fn filter_selectattr(input: &Value, args: &[Value]) -> Result<Value> {
    let attr: Cow<'_, str> = match args.first() {
        Some(Value::String(s)) => Cow::Borrowed(s.as_str()),
        Some(v) if !is_undefined_value(v) => Cow::Owned(crate::value::js_to_string(v)),
        _ => Cow::Borrowed("undefined"),
    };
    let Value::Array(arr) = input else {
        return Err(type_error("selectattr"));
    };
    let out: Vec<Value> = arr
        .iter()
        .filter(|item| {
            let v = match item {
                Value::Object(o) => o.get(attr.as_ref()),
                Value::Array(a) => attr.parse::<usize>().ok().and_then(|i| a.get(i)),
                _ => None,
            };
            v.is_some_and(is_truthy_filter)
        })
        .cloned()
        .collect();
    Ok(Value::Array(out))
}

fn filter_rejectattr(input: &Value, args: &[Value]) -> Result<Value> {
    let attr: Cow<'_, str> = match args.first() {
        Some(Value::String(s)) => Cow::Borrowed(s.as_str()),
        Some(v) if !is_undefined_value(v) => Cow::Owned(crate::value::js_to_string(v)),
        _ => Cow::Borrowed("undefined"),
    };
    let Value::Array(arr) = input else {
        return Err(type_error("rejectattr"));
    };
    let out: Vec<Value> = arr
        .iter()
        .filter(|item| {
            let v = match item {
                Value::Object(o) => o.get(attr.as_ref()),
                Value::Array(a) => attr.parse::<usize>().ok().and_then(|i| a.get(i)),
                _ => None,
            };
            !v.is_some_and(is_truthy_filter)
        })
        .cloned()
        .collect();
    Ok(Value::Array(out))
}

fn is_truthy_filter(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false))
        && !(matches!(v, Value::String(s) if s.is_empty()))
        && !is_undefined_value(v)
        && !v.as_f64().is_some_and(|x| x == 0.0 || x.is_nan())
}

fn filter_select(env: &Environment, input: &Value, args: &[Value]) -> Result<Value> {
    let test_name: Cow<'_, str> = match args.first() {
        None => Cow::Borrowed("truthy"),
        Some(v) if is_undefined_value(v) => Cow::Borrowed("truthy"),
        Some(Value::String(s)) => Cow::Borrowed(s.as_str()),
        Some(v) => Cow::Owned(crate::value::js_to_string(v)),
    };
    let test_args = if args.len() > 1 { &args[1..] } else { &[] };
    let owned_units;
    let items: &[Value] = match input {
        Value::Array(a) => a,
        Value::String(st) => {
            owned_units = utf16_units(st);
            &owned_units
        }
        _ if is_nullish(input) => return Err(type_error("select")),
        _ => &[],
    };
    let mut out = Vec::new();
    for item in items {
        if env.apply_is_test(&test_name, item, test_args)? {
            out.push(item.clone());
        }
    }
    Ok(Value::Array(out))
}

fn filter_reject(env: &Environment, input: &Value, args: &[Value]) -> Result<Value> {
    let test_name: Cow<'_, str> = match args.first() {
        None => Cow::Borrowed("truthy"),
        Some(v) if is_undefined_value(v) => Cow::Borrowed("truthy"),
        Some(Value::String(s)) => Cow::Borrowed(s.as_str()),
        Some(v) => Cow::Owned(crate::value::js_to_string(v)),
    };
    let test_args = if args.len() > 1 { &args[1..] } else { &[] };
    let owned_units;
    let items: &[Value] = match input {
        Value::Array(a) => a,
        Value::String(st) => {
            owned_units = utf16_units(st);
            &owned_units
        }
        _ if is_nullish(input) => return Err(type_error("reject")),
        _ => &[],
    };
    let mut out = Vec::new();
    for item in items {
        if !env.apply_is_test(&test_name, item, test_args)? {
            out.push(item.clone());
        }
    }
    Ok(Value::Array(out))
}

fn filter_groupby(env: &Environment, input: &Value, args: &[Value]) -> Result<Value> {
    if is_nullish(input) || is_marked_safe(input) {
        return Err(type_error("groupby"));
    }
    let attr_arg = args.first();
    let attr: Option<String> = match attr_arg {
        Some(v) if crate::render_common::is_truthy(v) => Some(crate::value::js_to_string(v)),
        _ => None,
    };
    let owned_units;
    let arr: &[Value] = match input {
        Value::Array(a) => a,
        _ => {
            owned_units = Vec::new();
            &owned_units
        }
    };
    // Rust object keys cannot contain unpaired UTF-16 units. Assign distinct keys
    // so these values never merge with ordinary replacement-character keys.
    let mut surrogate_keys: Vec<(Vec<u16>, String)> = Vec::new();
    for item in arr {
        let key_v = match attr {
            Some(ref a) => get_attr_value_ref(item, a),
            None => Some(item),
        };
        if let Some(key_v) = key_v.filter(|v| crate::value::carries_surrogates(v)) {
            let units = crate::js_regex::regex_utf16(key_v);
            if String::from_utf16(&units).is_err()
                && !surrogate_keys.iter().any(|(u, _)| *u == units)
            {
                surrogate_keys.push((units, String::new()));
            }
        }
    }
    if !surrogate_keys.is_empty() {
        let mut existing = Map::new();
        for item in arr {
            let key_v = match attr {
                Some(ref a) => get_attr_value_ref(item, a).filter(|v| !is_undefined_value(v)),
                None => Some(item),
            };
            let undef = crate::value::undefined_value();
            let key_v = key_v.unwrap_or(&undef);
            let key = crate::value::decoded_surrogate_string(key_v)
                .unwrap_or_else(|| crate::value::js_to_string(key_v));
            existing.insert(key, Value::Null);
        }
        let names = crate::value::distinct_surrogate_keys(
            &surrogate_keys.iter().map(|(u, _)| u.as_slice()).collect::<Vec<_>>(),
            &existing,
        );
        for ((_, name), distinct) in surrogate_keys.iter_mut().zip(names) {
            *name = distinct;
        }
    }

    let undef = crate::value::undefined_value();
    let mut map: Map<String, Value> = Map::new();
    for item in arr {
        let resolved: Option<&Value> = match attr {
            Some(ref a) => get_attr_value_ref(item, a).filter(|v| !is_undefined_value(v)),
            None => Some(item),
        };
        if resolved.is_none() && env.throw_on_undefined {
            let label = attr.as_deref().unwrap_or("undefined");
            return Err(RunjucksError::new(format!(
                "groupby: attribute \"{label}\" resolved to undefined"
            )));
        }
        // Decode only the grouping key; retain the original item and its encoded attributes.
        let key_v = resolved.unwrap_or(&undef);
        let surrogate_key = if !surrogate_keys.is_empty() && crate::value::carries_surrogates(key_v) {
            let units = crate::js_regex::regex_utf16(key_v);
            surrogate_keys
                .iter()
                .find(|(u, _)| *u == units)
                .map(|(_, k)| k.clone())
        } else {
            None
        };
        let key = surrogate_key.unwrap_or_else(|| {
            crate::value::decoded_surrogate_string(key_v)
                .unwrap_or_else(|| crate::value::js_to_string(key_v))
        });
        map.entry(key)
            .and_modify(|e| {
                if let Value::Array(a) = e {
                    a.push(item.clone());
                }
            })
            .or_insert_with(|| Value::Array(vec![item.clone()]));
    }
    Ok(Value::Object(map))
}

fn filter_urlize(input: &Value, args: &[Value]) -> Result<Value> {
    if !(matches!(input, Value::String(_)) || is_marked_safe(input)) {
        return Err(type_error("urlize"));
    }
    let s = value_to_string_raw(input);
    let len: usize = match args.first() {
        None => usize::MAX,
        Some(a) if is_undefined_value(a) => usize::MAX,
        Some(a) if crate::value::nonfinite_kind(a) == Some(crate::value::NonFinite::Nan) => usize::MAX,
        Some(a) => {
            let n = crate::render_common::js_to_number(a);
            if n.is_nan() || n <= 0.0 {
                0
            } else if n >= usize::MAX as f64 {
                usize::MAX
            } else {
                n.trunc() as usize
            }
        }
    };
    let nofollow = args.get(1).and_then(|v| v.as_bool()).unwrap_or(false);
    let nf = if nofollow { r#" rel="nofollow""# } else { "" };

    static PUNC_RE: OnceLock<Regex> = OnceLock::new();
    static EMAIL_RE: OnceLock<Regex> = OnceLock::new();
    static HTTP_RE: OnceLock<Regex> = OnceLock::new();
    static WWW_RE: OnceLock<Regex> = OnceLock::new();
    static TLD_RE: OnceLock<Regex> = OnceLock::new();
    static TOK_RE: OnceLock<Regex> = OnceLock::new();
    let punc_re = PUNC_RE.get_or_init(|| Regex::new(r"^(?:\(|<|&lt;)?(.*?)(?:\.|,|\)|\n|&gt;)?$").unwrap());
    let email_re = EMAIL_RE.get_or_init(|| Regex::new(r"^[\w.!#$%&'*+\-/=?\^`{|}~]+@[a-z\d\-]+(\.[a-z\d\-]+)+$").unwrap());
    let http_re = HTTP_RE.get_or_init(|| Regex::new(r"^https?://.*$").unwrap());
    let www_re = WWW_RE.get_or_init(|| Regex::new(r"^www\.").unwrap());
    let tld_re = TLD_RE.get_or_init(|| Regex::new(r"\.(?:org|net|com)(?:\:|\/|$)").unwrap());
    let tok_re = TOK_RE.get_or_init(|| Regex::new(r"\S+|\s+").unwrap());
    let mut out = String::with_capacity(s.len());
    for m in tok_re.find_iter(&s) {
        let word = m.as_str();
        if word.chars().next().is_some_and(char::is_whitespace) {
            // `\S+|\s+` tokens are either all whitespace or all non-whitespace.
            out.push_str(word);
            continue;
        }
        let mat = punc_re.captures(word);
        let possible = mat
            .as_ref()
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .unwrap_or(word);
        let short: &str = match possible.char_indices().nth(len) {
            Some((i, _)) => &possible[..i],
            None => possible,
        };

        let linked = if http_re.is_match(possible) {
            format!(r#"<a href="{possible}"{nf}>{short}</a>"#)
        } else if www_re.is_match(possible) {
            format!(r#"<a href="http://{possible}"{nf}>{short}</a>"#)
        } else if email_re.is_match(possible) {
            format!(r#"<a href="mailto:{possible}">{possible}</a>"#)
        } else if tld_re.is_match(possible) {
            format!(r#"<a href="http://{possible}"{nf}>{short}</a>"#)
        } else {
            out.push_str(word);
            continue;
        };
        out.push_str(&linked);
    }
    Ok(Value::String(out))
}

fn replacement_limit(args: &[Value]) -> usize {
    let max_rep: usize = match args.get(2) {
        None => usize::MAX,
        Some(v) if is_undefined_value(v) => usize::MAX,
        Some(v) => {
            let mc = crate::render_common::js_to_number(v);
            if mc == -1.0 {
                usize::MAX
            } else if mc.is_nan() || mc <= 0.0 {
                0
            } else if mc >= usize::MAX as f64 {
                usize::MAX
            } else {
                mc.ceil() as usize
            }
        }
    };

    max_rep
}

/// Nunjucks `replace` (literal substring, optional max count, empty-needle split behavior).
fn filter_replace_nunjucks(input: &Value, args: &[Value]) -> Result<Value> {
    let Some(from_v) = args.first() else {
        return Ok(input.clone());
    };
    if let Some(result) = crate::js_regex::replace_value(None, input, args) {
        return result;
    }
    let needle = match from_v {
        Value::String(s) => Cow::Borrowed(s.as_str()),
        Value::Number(_) => Cow::Owned(value_to_string(from_v)),
        _ => {
            return Ok(input.clone());
        }
    };
    let to: Cow<'_, str> = match args.get(1) {
        Some(Value::String(s)) => Cow::Borrowed(s.as_str()),
        Some(v) => Cow::Owned(crate::value::js_to_string(v)),
        None => Cow::Borrowed("undefined"),
    };
    let max_rep: usize = replacement_limit(args);

    let hay: Cow<str> = match input {
        Value::String(s) => Cow::Borrowed(s.as_str()),
        Value::Number(_) => Cow::Owned(value_to_string(input)),
        _ if is_marked_safe(input) => value_to_string_raw(input),
        _ => {
            return Ok(input.clone());
        }
    };

    let from: &str = &needle;
    let hay: &str = &hay;
    if from.is_empty() {
        // Nunjucks / Python: `new + chars.join(new) + new` (no separator before the first char).
        let n_chars = hay.chars().count();
        let mut res = String::with_capacity(hay.len() + to.len() * (n_chars + 1));
        res.push_str(&to);
        for (i, ch) in hay.chars().enumerate() {
            res.push(ch);
            if i + 1 < n_chars {
                res.push_str(&to);
            }
        }
        res.push_str(&to);
        return Ok(copy_safeness(input, res));
    }

    let mut pos = 0usize;
    let mut count = 0usize;
    let mut next = hay.find(from);
    if max_rep == 0 || next.is_none() {
        return Ok(copy_safeness(input, hay.to_owned()));
    }
    let mut out = String::with_capacity(hay.len());
    while let Some(idx) = next {
        if count >= max_rep {
            break;
        }
        out.push_str(&hay[pos..idx]);
        out.push_str(&to);
        pos = idx + from.len();
        count += 1;
        next = hay[pos..].find(from).map(|i| i + pos);
    }
    if pos < hay.len() {
        out.push_str(&hay[pos..]);
    }
    Ok(copy_safeness(input, out))
}

/// One builtin filter step on a value that carries surrogate units (no custom filters involved).
pub(crate) fn apply_surrogate_chain_step(name: &str, input: &Value) -> Result<Value> {
    use rand::SeedableRng;
    let mut rng = rand::rngs::SmallRng::seed_from_u64(0);
    let env = Environment::default();
    apply_surrogate_filter(&env, &mut rng, name, input, &[])
}

/// Applies builtin filter to an input that carries surrogate units, forwarding args.
fn apply_surrogate_filter(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    if let Value::Array(items) = input {
        // Decode surrogate-carrying elements so the builtin sees ordinary values (no redispatch).
        match name {
            // Structural filters retain original elements, including encoded and safe values.
            "first" | "last" | "reverse" | "sort" | "list" | "slice" | "batch" | "select"
            | "reject" | "random" | "selectattr" | "rejectattr"
            | "groupby" => return apply_builtin_plain(env, rng, name, input, args),
            "default" | "d" => return Ok(filter_default(input, args)),
            "dump" => return Ok(filter_dump(input, args)),
            "join" => {
                let sep = args
                    .first()
                    .filter(|v| crate::render_common::is_truthy(v))
                    .map(value_to_string)
                    .unwrap_or_default();
                let attr = args
                    .get(1)
                    .filter(|v| crate::render_common::is_truthy(v))
                    .map(value_to_string);
                let mut acc: Option<Value> = None;
                for it in items {
                    let piece = match &attr {
                        Some(a) => get_attr_value_ref(it, a).cloned().unwrap_or(Value::Null),
                        None => it.clone(),
                    };
                    let piece = if is_undefined_value(&piece) || piece.is_null() {
                        Value::String(String::new())
                    } else {
                        piece
                    };
                    acc = Some(match acc {
                        None => piece,
                        Some(prev) => crate::value::concat_values(
                            &crate::value::concat_values(&prev, &Value::String(sep.clone())),
                            &piece,
                        ),
                    });
                }
                // Join always produces a plain string: preserve encoded units, but never
                // inherit the safeness or non-string representation of a singleton element.
                let joined = match acc {
                    Some(v) if items.len() == 1 => {
                        crate::value::concat_values(&Value::String(String::new()), &v)
                    }
                    Some(v) => v,
                    None => Value::String(String::new()),
                };
                return Ok(joined);
            }
            _ => {}
        }
        if matches!(
            name,
            "string"
                | "escape"
                | "e"
                | "forceescape"
                | "safe"
                | "center"
                | "truncate"
                | "replace"
                | "sum"
        ) {
            if let Some(result) = apply_array_filter_preserving_surrogates(env, rng, name, input, args)
            {
                return result;
            }
        }
        // Decode encoded strings wherever they sit, keeping nested arrays and objects
        // intact so builtins see the same structure Nunjucks does.
        let decoded: Vec<Value> = items
            .iter()
            .map(|el| {
                // URL encoding destructures array elements directly. A SafeString
                // is an object, so preserve its type rather than indexing its text.
                let decoded = crate::value::decode_custom_filter_value(el.clone());
                if name == "urlencode" && is_marked_safe(el) {
                    if let Value::String(text) = decoded {
                        return crate::value::mark_safe(text);
                    }
                }
                decoded
            })
            .collect();
        return apply_builtin(env, rng, name, &Value::Array(decoded), args);
    }
    if crate::value::surrogate_unit_of(input).is_some() {
        match name {
            "urlencode" => {
                return Err(RunjucksError::new("URI malformed"));
            }
            "length" => return Ok(Value::from(1)),
            "upper" | "lower" | "capitalize" | "title" | "trim" | "string" | "first" | "last" => {
                return Ok(input.clone())
            }
            // Escaping filters leave a lone surrogate unit unchanged but mark the result safe.
            "escape" | "e" | "forceescape" | "safe" => {
                let mut enc = String::new();
                crate::value::push_surrogate_unit_encoded(&mut enc, crate::value::surrogate_unit_of(input).unwrap_or(0));
                return Ok(crate::value::mark_safe_rendered(enc));
            }
            "dump" => return Ok(crate::value::dump_surrogate_unit(input)),
            _ => {}
        }
        // Run the builtin on UTF-16 units (masked placeholders) so array results and genuine
        // U+FFFD arguments keep the original surrogate unit instead of a replacement character.
        if let Some(result) = apply_filter_preserving_surrogates(env, rng, name, input, args) {
            return result;
        }
        let decoded_text = crate::value::decoded_surrogate_string(input).unwrap_or_default();
        let result = apply_builtin(env, rng, name, &Value::String(decoded_text.clone()), args)?;
        // If the filter left the unit unchanged, keep the surrogate representation.
        if matches!(&result, Value::String(r) if *r == decoded_text) {
            return Ok(input.clone());
        }
        return Ok(result);
    }
    if crate::value::encoded_output_of(input).is_some()
        && crate::value::has_unpaired_surrogates(input)
    {
        if name == "length" {
            return Ok(json!(crate::value::filter_utf16(input).len()));
        }
        if name == "dump" {
            return Ok(filter_dump(input, args));
        }
        if name == "urlencode" {
            return Err(RunjucksError::new("URI malformed"));
        }
        if let Some(result) = apply_filter_preserving_surrogates(env, rng, name, input, args) {
            return result;
        }
    }
    if let Some(decoded) = crate::value::encoded_output_of(input)
        .map(|e| crate::value::decode_surrogate_markers(e.to_string()))
    {
        let decoded = if is_marked_safe(input) {
            crate::value::mark_safe(decoded)
        } else {
            Value::String(decoded)
        };
        return apply_builtin(env, rng, name, &decoded, args);
    }
    apply_builtin(env, rng, name, input, args)
}

// Preserve UTF-16 units when a builtin coerces an array to a string.
fn apply_array_filter_preserving_surrogates(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Option<Result<Value>> {
    use std::collections::{HashMap, HashSet};

    #[derive(Default)]
    struct Mask {
        used: HashSet<char>,
        forward: HashMap<u16, char>,
        available: Vec<char>,
    }

    fn collect(v: &Value, used: &mut HashSet<char>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| collect(x, used)),
            Value::Object(o) => {
                for (k, x) in o {
                    used.extend(k.chars());
                    collect(x, used);
                }
            }
            Value::String(s) => used.extend(s.chars()),
            _ => {}
        }
    }

    fn mask(v: &Value, m: &mut Mask) -> Option<Value> {
        if is_internal_filter_string(v) {
            let mut out = String::new();
            for chunk in char::decode_utf16(crate::value::filter_utf16(v)) {
                match chunk {
                    Ok(c) => out.push(c),
                    Err(e) => {
                        let u = e.unpaired_surrogate();
                        let c = match m.forward.get(&u) {
                            Some(c) => *c,
                            None => {
                                let c;
                                loop {
                                    let candidate = m.available.pop()?;
                                    if !m.used.contains(&candidate) {
                                        c = candidate;
                                        break;
                                    }
                                }
                                m.forward.insert(u, c);
                                c
                            }
                        };
                        out.push(c);
                    }
                }
            }
            return Some(Value::String(out));
        }
        Some(match v {
            Value::Array(a) => {
                let mut out = Vec::with_capacity(a.len());
                for x in a {
                    out.push(mask(x, m)?);
                }
                Value::Array(out)
            }
            Value::Object(o) => {
                let mut out = Map::new();
                for (k, x) in o {
                    out.insert(k.clone(), mask(x, m)?);
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }

    fn restore(v: Value, backward: &HashMap<char, u16>) -> Value {
        let safe = is_marked_safe(&v);
        if v.is_string() || safe || is_internal_filter_string(&v) {
            let units = crate::value::filter_utf16(&v);
            if !char::decode_utf16(units.iter().copied())
                .any(|c| matches!(c, Ok(c) if backward.contains_key(&c)))
            {
                return v;
            }
            let mut out = Vec::with_capacity(units.len());
            for chunk in char::decode_utf16(units) {
                match chunk {
                    Ok(c) => match backward.get(&c) {
                        Some(u) => out.push(*u),
                        None => {
                            let mut buf = [0u16; 2];
                            out.extend_from_slice(c.encode_utf16(&mut buf));
                        }
                    },
                    Err(e) => out.push(e.unpaired_surrogate()),
                }
            }
            return crate::value::filter_value_from_utf16(&out, safe);
        }
        match v {
            Value::Array(a) => Value::Array(a.into_iter().map(|x| restore(x, backward)).collect()),
            Value::Object(o) => Value::Object(
                o.into_iter()
                    .map(|(k, x)| (k, restore(x, backward)))
                    .collect(),
            ),
            other => other,
        }
    }

    fn has_unpaired(v: &Value) -> bool {
        match v {
            Value::Array(a) => a.iter().any(has_unpaired),
            Value::Object(o) if !is_internal_filter_string(v) => o.values().any(has_unpaired),
            _ => crate::value::has_unpaired_surrogates(v),
        }
    }

    if !has_unpaired(input) {
        return None;
    }
    let mut m = Mask {
        // Use BMP private-use characters first so each placeholder has the same UTF-16 length.
        available: (0xE800u32..=0xF8FF)
            .rev()
            .filter_map(char::from_u32)
            .collect(),
        ..Default::default()
    };
    collect(input, &mut m.used);
    for arg in args {
        collect(arg, &mut m.used);
    }
    let masked = mask(input, &mut m)?;
    let masked_args: Option<Vec<Value>> = if name == "sum" || name == "replace" {
        args.iter()
            .map(|a| {
                if has_unpaired(a) && is_internal_filter_string(a) {
                    mask(a, &mut m)
                } else {
                    Some(a.clone())
                }
            })
            .collect()
    } else {
        Some(args.to_vec())
    };
    let masked_args = masked_args?;
    let backward: HashMap<char, u16> = m.forward.iter().map(|(u, c)| (*c, *u)).collect();
    Some(
        apply_builtin(env, rng, name, &masked, &masked_args)
            .map(|v| restore(v, &backward)),
    )
}

// Use temporary BMP characters for unpaired UTF-16 units while applying a string filter.
fn apply_filter_preserving_surrogates(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Option<Result<Value>> {
    use std::collections::{HashMap, HashSet};
    if name == "replace" {
        if let Some(result) = crate::js_regex::replace_value(None, input, args) {
            return Some(result);
        }
    }
    let units = crate::value::filter_utf16(input);
    let mut used: HashSet<char> = HashSet::new();
    used.extend(char::decode_utf16(units.iter().copied()).filter_map(|c| c.ok()));

    fn collect(v: &Value, used: &mut std::collections::HashSet<char>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| collect(x, used)),
            Value::Object(o) => {
                for (k, x) in o {
                    used.extend(k.chars());
                    collect(x, used);
                }
                used.extend(
                    char::decode_utf16(crate::value::filter_utf16(v)).filter_map(|c| c.ok()),
                );
            }
            other => used.extend(crate::value::js_to_string(other).chars()),
        }
    }
    for arg in args {
        collect(arg, &mut used);
    }

    let mut available = (0xE800u32..=0xF8FF)
        .filter_map(char::from_u32)
        .filter(|c| !used.contains(c));
    let mut forward: HashMap<u16, char> = HashMap::new();
    let mut backward: HashMap<char, u16> = HashMap::new();
    let mut masked = String::new();
    for chunk in char::decode_utf16(units.iter().copied()) {
        match chunk {
            Ok(c) => masked.push(c),
            Err(e) => {
                let u = e.unpaired_surrogate();
                let c = match forward.get(&u) {
                    Some(c) => *c,
                    None => {
                        let c = available.next()?;
                        forward.insert(u, c);
                        backward.insert(c, u);
                        c
                    }
                };
                masked.push(c);
            }
        }
    }

    fn restore(v: Value, backward: &std::collections::HashMap<char, u16>) -> Value {
        let safe = is_marked_safe(&v);
        let encoded = crate::value::encoded_output_of(&v).is_some()
            || crate::value::surrogate_unit_of(&v).is_some();
        if v.is_string() || safe || encoded {
            let units = crate::value::filter_utf16(&v);
            let mut out = Vec::with_capacity(units.len());
            let mut changed = false;
            for chunk in char::decode_utf16(units) {
                match chunk {
                    Ok(c) => {
                        if let Some(u) = backward.get(&c) {
                            out.push(*u);
                            changed = true;
                        } else {
                            let mut buf = [0u16; 2];
                            out.extend_from_slice(c.encode_utf16(&mut buf));
                        }
                    }
                    Err(e) => out.push(e.unpaired_surrogate()),
                }
            }
            if changed {
                crate::value::filter_value_from_utf16(&out, safe)
            } else {
                v
            }
        } else {
            match v {
                Value::Array(items) => {
                    Value::Array(items.into_iter().map(|x| restore(x, backward)).collect())
                }
                Value::Object(items) => Value::Object(
                    items
                        .into_iter()
                        .map(|(k, x)| (k, restore(x, backward)))
                        .collect(),
                ),
                other => other,
            }
        }
    }

    let masked = if is_marked_safe(input) {
        crate::value::mark_safe(masked)
    } else {
        Value::String(masked)
    };
    Some(apply_builtin(env, rng, name, &masked, args).map(|v| restore(v, &backward)))
}

/// Applies a filter (`name`) to `input` with extra `args` (Nunjucks-style).
///
/// Resolves user filters from [`Environment`] first; built-ins are used when no custom filter matches.
fn apply_builtin_plain(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    SKIP_SURROGATE.with(|f| f.set(true));
    let r = apply_builtin(env, rng, name, input, args);
    SKIP_SURROGATE.with(|f| f.set(false));
    r
}

fn is_internal_filter_string(v: &Value) -> bool {
    crate::value::encoded_output_of(v).is_some() || crate::value::surrogate_unit_of(v).is_some()
}

fn has_filter_string_arg(v: &Value) -> bool {
    is_internal_filter_string(v)
        || matches!(v, Value::Object(o)
            if o.get("__keywords") == Some(&Value::Bool(true))
                && o.values().any(is_internal_filter_string))
}

fn decode_filter_string_arg(v: &Value) -> Value {
    if is_internal_filter_string(v) {
        return Value::String(crate::value::decoded_surrogate_string(v).unwrap_or_default());
    }
    if let Value::Object(o) = v {
        if o.get("__keywords") == Some(&Value::Bool(true)) {
            return Value::Object(
                o.iter()
                    .map(|(k, v)| (k.clone(), decode_filter_string_arg(v)))
                    .collect(),
            );
        }
    }
    v.clone()
}

/// Replacement on UTF-16 units when a replacement argument contains lone surrogates.
fn replace_with_surrogate_args(input: &Value, args: &[Value]) -> Result<Value> {
    let hay = crate::value::filter_utf16(input);
    let from = args.first().map(crate::value::filter_utf16).unwrap_or_default();
    if args.is_empty() {
        return Err(crate::errors::RunjucksError::new(
            "replace filter needs from string",
        ));
    }
    let needle = &args[0];
    if is_marked_safe(needle) {
        return Ok(input.clone());
    }
    if !matches!(needle, Value::String(_) | Value::Number(_))
        && !is_internal_filter_string(needle)
    {
        let decoded: Vec<Value> = args.iter().map(decode_filter_string_arg).collect();
        return filter_replace_nunjucks(input, &decoded);
    }
    let to = args
        .get(1)
        .map(crate::js_regex::regex_utf16)
        .unwrap_or_else(|| "undefined".encode_utf16().collect());
    let limit = if let Some(v) = args.get(2) {
        replacement_limit(&[Value::Null, Value::Null, decode_filter_string_arg(v)])
    } else {
        usize::MAX
    };
    let mut out = Vec::with_capacity(hay.len());
    if from.is_empty() {
        // Match the ordinary replacement behavior, which inserts between Unicode scalars.
        out.extend_from_slice(&to);
        for chunk in char::decode_utf16(hay.iter().copied()) {
            match chunk {
                Ok(c) => out.extend_from_slice(c.encode_utf16(&mut [0; 2])),
                Err(e) => out.push(e.unpaired_surrogate()),
            }
            out.extend_from_slice(&to);
        }
    } else {
        let mut pos = 0;
        let mut count = 0;
        while pos < hay.len() {
            if count < limit && hay[pos..].starts_with(&from) {
                out.extend_from_slice(&to);
                pos += from.len();
                count += 1;
            } else {
                out.push(hay[pos]);
                pos += 1;
            }
        }
    }
    Ok(crate::value::filter_value_from_utf16(&out, is_marked_safe(input)))
}

/// Normalize nested encoded builtin arguments while retaining the structure of containers.
fn normalize_builtin_arg(v: &Value) -> Value {
    if is_internal_filter_string(v) {
        if crate::value::has_unpaired_surrogates(v) {
            return v.clone();
        }
        let text = crate::value::decoded_surrogate_string(v).unwrap_or_default();
        return if is_marked_safe(v) { mark_safe(text) } else { Value::String(text) };
    }
    match v {
        Value::Array(a) if crate::value::contains_internal_encoding(v) => {
            Value::Array(a.iter().map(normalize_builtin_arg).collect())
        }
        Value::Object(o) if crate::value::contains_internal_encoding(v) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), normalize_builtin_arg(v)))
                .collect(),
        ),
        _ => v.clone(),
    }
}

fn coerced_builtin_arg(v: &Value) -> Value {
    if matches!(v, Value::Array(_)) && crate::value::carries_surrogates(v) {
        crate::value::filter_value_from_utf16(&crate::js_regex::regex_utf16(v), false)
    } else {
        normalize_builtin_arg(v)
    }
}

pub fn apply_builtin(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    if env.preserve_callback_utf16 {
        if let Some(f) = env.custom_filters.get(name) {
            if crate::value::contains_internal_encoding(input)
                || args.iter().any(crate::value::contains_internal_encoding)
            {
                let input = env.callback_value(input.clone());
                let args: Vec<Value> = args.iter().cloned().map(|v| env.callback_value(v)).collect();
                return f(&input, &args);
            }
        }
    }
    if !args.is_empty()
        && !matches!(name, "default" | "d")
        && args.iter().any(|a| {
            !is_internal_filter_string(a)
                && matches!(a, Value::Array(_) | Value::Object(_))
                && crate::value::contains_internal_encoding(a)
        })
        && !env.custom_filters.contains_key(name)
    {
        let normalized: Vec<Value> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                if is_internal_filter_string(a) {
                    return a.clone();
                }
                match (name, i) {
                    // Fill values are stored unchanged.
                    ("batch" | "slice", 1) | ("int" | "float", 0) => a.clone(),
                    ("join", 0) | ("join", 1) | ("replace", 1) | ("truncate", 2) => {
                        coerced_builtin_arg(a)
                    }
                    _ => normalize_builtin_arg(a),
                }
            })
            .collect();
        return apply_builtin_with_args(env, rng, name, input, &normalized);
    }
    apply_builtin_with_args(env, rng, name, input, args)
}

fn apply_builtin_with_args(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    if !args.is_empty() {
        if let Some(f) = env.custom_filters.get(name) {
            if args.iter().any(crate::value::contains_internal_encoding) {
                let input = if crate::value::contains_internal_encoding(input) {
                    crate::value::decode_callback_preserving_safe(input.clone())
                } else {
                    input.clone()
                };
                let args: Vec<Value> = args
                    .iter()
                    .cloned()
                    .map(crate::value::decode_callback_preserving_safe)
                    .collect();
                return f(&input, &args);
            }
        }
    }
    if !args.is_empty() && args.iter().any(has_filter_string_arg) {
        let custom = env.custom_filters.contains_key(name);
        // These filters return some of their arguments unchanged, including encoded values.
        if !custom && matches!(name, "default" | "d") {
            return apply_builtin_dispatch(env, rng, name, input, args);
        }
        // Selection tests inspect types and UTF-16 identity themselves.
        if !custom && matches!(name, "select" | "reject") {
            let mut preserved = args.to_vec();
            if let Some(test) = preserved.first_mut() {
                *test = decode_filter_string_arg(test);
            }
            return apply_builtin_dispatch(env, rng, name, input, &preserved);
        }

        if !custom && args.iter().any(crate::value::has_unpaired_surrogates) {
            if name == "join" {
                if let Value::Array(items) = input {
                    let sep = args
                        .first()
                        .filter(|v| crate::render_common::is_truthy(v))
                        .cloned()
                        .unwrap_or(Value::String(String::new()));
                    let attr = args
                        .get(1)
                        .filter(|v| crate::render_common::is_truthy(v))
                        .map(|v| value_to_string(&decode_filter_string_arg(v)));
                    let mut acc: Option<Value> = None;
                    for it in items {
                        let piece = match &attr {
                            Some(a) => get_attr_value_ref(it, a).cloned().unwrap_or(Value::Null),
                            None => it.clone(),
                        };
                        let piece = if is_undefined_value(&piece) || piece.is_null() {
                            Value::String(String::new())
                        } else {
                            piece
                        };
                        acc = Some(match acc {
                            None => crate::value::concat_values(&Value::String(String::new()), &piece),
                            Some(prev) => crate::value::concat_values(
                                &crate::value::concat_values(&prev, &sep),
                                &piece,
                            ),
                        });
                    }
                    return Ok(acc.unwrap_or_else(|| Value::String(String::new())));
                }
            }
            if name == "replace" {
                let string_input = matches!(input, Value::String(_) | Value::Number(_))
                    || is_marked_safe(input)
                    || crate::value::encoded_output_of(input).is_some()
                    || crate::value::surrogate_unit_of(input).is_some();
                if string_input && !args.first().is_some_and(|v| crate::value::regexp_pattern_flags(v).is_some()) {
                    return replace_with_surrogate_args(input, args);
                }
            }
            if name == "truncate"
                && args.len() > 2
                && crate::value::has_unpaired_surrogates(&args[2])
            {
                let mut decoded: Vec<Value> = args.iter().map(decode_filter_string_arg).collect();
                decoded[2] = args[2].clone();
                if crate::value::has_unpaired_surrogates(input) {
                    if let Some(result) =
                        apply_filter_preserving_surrogates(env, rng, name, input, &decoded)
                    {
                        return result;
                    }
                }
                let input_v = if is_internal_filter_string(input) {
                    let text = crate::value::decoded_surrogate_string(input).unwrap_or_default();
                    if is_marked_safe(input) { mark_safe(text) } else { Value::String(text) }
                } else {
                    input.clone()
                };
                return filter_truncate(&input_v, &decoded);
            }
        }
        let mut decoded: Vec<Value> = args.iter().map(decode_filter_string_arg).collect();
        // Literal replacement ignores non-string needles, including SafeString objects.
        if !custom && name == "replace" && is_marked_safe(&args[0]) {
            decoded[0] = args[0].clone();
        }
        // Numeric conversion returns its fallback value unchanged.
        if !custom && matches!(name, "int" | "float") {
            decoded[0] = args[0].clone();
            if name == "int" {
                for (i, arg) in args.iter().enumerate() {
                    if let Value::Object(kw) = arg {
                        if kw.get("__keywords") == Some(&Value::Bool(true)) {
                            if let (Some(original), Value::Object(target)) =
                                (kw.get("default"), &mut decoded[i])
                            {
                                target.insert("default".to_string(), original.clone());
                            }
                        }
                    }
                }
            }
        }
        // JSON.stringify ignores object-valued indentation arguments.
        if !custom && name == "dump" {
            for (original, target) in args.iter().zip(decoded.iter_mut()) {
                if is_marked_safe(original) {
                    *target = normalize_builtin_arg(original);
                } else if let (Value::Object(kw), Value::Object(values)) = (original, target) {
                    if kw.get("__keywords") == Some(&Value::Bool(true)) {
                        for (key, value) in kw {
                            if is_marked_safe(value) {
                                values.insert(key.clone(), normalize_builtin_arg(value));
                            }
                        }
                    }
                }
            }
        }
        // Batch and slice store their fill values unchanged.
        if !custom && matches!(name, "batch" | "slice") && args.len() > 1 {
            decoded[1] = args[1].clone();
        }
        return apply_builtin_dispatch(env, rng, name, input, &decoded);
    }
    apply_builtin_dispatch(env, rng, name, input, args)
}

fn validate_urlencode_value(v: &Value) -> Result<()> {
    if crate::value::carries_surrogates(v) {
        let units = crate::js_regex::regex_utf16(v);
        if String::from_utf16(&units).is_err() {
            return Err(RunjucksError::new("URI malformed"));
        }
    }
    Ok(())
}

fn validate_urlencode_input(input: &Value) -> Result<()> {
    match input {
        Value::Array(pairs) => {
            for pair in pairs {
                match pair {
                    Value::Array(kv) => {
                        for v in kv.iter().take(2) {
                            validate_urlencode_value(v)?;
                        }
                    }
                    // A SafeString is an object without indexed elements.
                    _ if is_marked_safe(pair) => {}
                    _ if is_internal_filter_string(pair) || matches!(pair, Value::String(_)) =>
                    {
                        if crate::js_regex::regex_utf16(pair)
                            .iter()
                            .take(2)
                            .any(|u| (0xD800..=0xDFFF).contains(u))
                        {
                            return Err(RunjucksError::new("URI malformed"));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ if crate::value::carries_surrogates(input) => {
            // Nunjucks encodes a SafeString as an object, but its contents
            // must still be valid UTF-16.
            validate_urlencode_value(input)?;
        }
        Value::Object(o) if !is_marked_safe(input) => {
            if o.contains_key(crate::value::RJ_UNDEFINED) {
                return Ok(());
            }
            for v in o.values() {
                validate_urlencode_value(v)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn apply_builtin_dispatch(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    if name == "urlencode"
        && env.custom_filters.get(name).is_none()
        && (matches!(input, Value::Array(_)) || crate::value::contains_internal_encoding(input))
    {
        validate_urlencode_input(input)?;
    }
    // join(sep, attribute) reads values stored inside object elements.
    let joined_attribute_is_encoded = name == "join"
        && args.len() > 1
        && !SKIP_SURROGATE.with(|f| f.get())
        && match input {
            Value::Array(items) => {
                let attr = value_to_string(&args[1]);
                items
                    .iter()
                    .any(|item| crate::value::carries_surrogates(&get_attr_value_ref(item, &attr).cloned().unwrap_or(Value::Null)))
            }
            _ => false,
        };
    if !SKIP_SURROGATE.with(|f| f.get())
        && (crate::value::carries_surrogates(input) || joined_attribute_is_encoded)
        && env.custom_filters.get(name).is_none()
    {
        return apply_surrogate_filter(env, rng, name, input, args);
    }
    // Arrays may hold encoded captures nested inside ordinary objects, which
    // `carries_surrogates` does not descend into; detect those recursively so custom
    // filters always receive decoded strings.
    if matches!(input, Value::Array(_)) && crate::value::contains_internal_encoding(input) {
        if let Some(f) = env.custom_filters.get(name) {
            let decoded = crate::value::decode_callback_preserving_safe(input.clone());
            return f(&decoded, args);
        }
    }
    // Builtin `urlencode` on a query dictionary reads each value; decode captured
    // strings stored in it so they are URL-encoded instead of stringified as objects.
    if name == "urlencode" && env.custom_filters.get(name).is_none() {
        if let Value::Object(obj) = input {
            if crate::value::encoded_output_of(input).is_none()
                && crate::value::surrogate_unit_of(input).is_none()
                && !is_marked_safe(input)
                && obj.values().any(crate::value::contains_internal_encoding)
            {
                let decoded = crate::value::decode_custom_filter_value(input.clone());
                return apply_builtin(env, rng, name, &decoded, args);
            }
        }
    }
    if let Value::Object(obj) = input {
        if crate::value::encoded_output_of(input).is_none()
            && crate::value::surrogate_unit_of(input).is_none()
        {
            if let Some(f) = env.custom_filters.get(name) {
                if obj.values().any(crate::value::contains_internal_encoding) {
                    let decoded = crate::value::decode_callback_preserving_safe(input.clone());
                    return f(&decoded, args);
                }
            }
        }
    }
    if is_marked_safe(input)
        && is_internal_filter_string(input)
        && env.custom_filters.contains_key(name)
    {
        let f = &env.custom_filters[name];
        return f(&env.callback_value(input.clone()), args);
    }
    if let Some(decoded) = crate::value::decoded_surrogate_string(input).filter(|_| {
        !(SKIP_SURROGATE.with(|f| f.get()) && matches!(input, Value::Array(_)))
    }) {
        // Custom filters receive the decoded text.
        let decoded = Value::String(decoded);
        return apply_builtin(env, rng, name, &decoded, args);
    }
    if let Some(f) = env.custom_filters.get(name) {
        return f(input, args);
    }
    match name {
        "upper" => {
            check_string_method("upper", input)?;
            let input = normalized_string_input(input);
            Ok(Value::String(value_to_string(&input).to_uppercase()))
        }
        "lower" => {
            check_string_method("lower", input)?;
            let input = normalized_string_input(input);
            Ok(Value::String(value_to_string(&input).to_lowercase()))
        }
        "length" => Ok(match value_length_nullable(input) {
            Some(n) => json!(n),
            None => crate::value::undefined_value(),
        }),
        "join" => {
            let sep = match args.first() {
                Some(v) if crate::render_common::is_truthy(v) => crate::value::js_to_string(v),
                _ => String::new(),
            };
            let attr = args
                .get(1)
                .filter(|v| crate::render_common::is_truthy(v))
                .map(crate::value::js_to_string);
            let Value::Array(items) = input else {
                return Err(type_error("join"));
            };
            let mut s = String::with_capacity(items.len().saturating_mul(sep.len() + 4));
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    s.push_str(&sep);
                }
                let piece = match attr {
                    Some(ref a) => get_attr_value_ref(it, a),
                    None => Some(it),
                };
                match piece {
                    Some(Value::String(p)) => s.push_str(p),
                    Some(p) => s.push_str(&value_to_string(p)),
                    None => s.push_str(&value_to_string(&Value::Null)),
                }
            }
            Ok(Value::String(s))
        }
        "replace" => filter_replace_nunjucks(input, args),
        "random" => {
            let Some(arr) = array_like_units(input) else {
                if is_nullish(input) {
                    return Err(type_error("random"));
                }
                // No `length`: `arr[NaN]` is undefined.
                return Ok(crate::value::undefined_value());
            };
            let arr = &arr;
            if arr.is_empty() {
                return Ok(Value::Null);
            }
            let idx = rng.gen_range(0..arr.len());
            Ok(arr[idx].clone())
        }
        "round" => {
            let n = crate::render_common::js_to_number(input);
            let prec_f: f64 = match args.first() {
                Some(a) if crate::render_common::is_truthy(a) => crate::render_common::js_to_number(a),
                _ => 0.0,
            };
            let method = args.get(1).map(value_to_string).unwrap_or_default();
            let r = if prec_f.is_nan() {
                f64::NAN
            } else if prec_f.fract() == 0.0 && prec_f >= i32::MIN as f64 && prec_f <= i32::MAX as f64 {
                let prec = prec_f as i64;
                let factor = 10_f64.powi(prec as i32);
                match method.as_str() {
                    "ceil" => (n * factor).ceil() / factor,
                    "floor" => (n * factor).floor() / factor,
                    _ => js_style_round(n, prec),
                }
            } else {
                let factor = 10_f64.powf(prec_f);
                match method.as_str() {
                    "ceil" => (n * factor).ceil() / factor,
                    "floor" => (n * factor).floor() / factor,
                    _ => (n * factor + 0.5).floor() / factor,
                }
            };
            Ok(crate::render_common::json_num(r))
        }
        "escape" | "e" => {
            if is_marked_safe(input) {
                return Ok(input.clone());
            }
            let out = escape_filter_body(&value_to_string_raw(input));
            Ok(mark_safe(out))
        }
        "safe" => Ok(mark_safe(value_to_string(input))),
        "forceescape" => {
            let out = escape_filter_body(&value_to_string_raw(input));
            Ok(mark_safe(out))
        }
        "default" | "d" => Ok(filter_default(input, args)),
        "batch" => filter_batch(input, args),
        "first" => filter_first(input),
        "last" => filter_last(input),
        "reverse" => Ok(filter_reverse(input)),
        "trim" => {
            check_trim_input(input)?;
            Ok(filter_trim(input))
        }
        "sum" => filter_sum(input, args),
        "wordcount" => filter_wordcount(input),
        "nl2br" => filter_nl2br(input),
        "indent" => filter_indent(input, args),
        "title" => {
            check_string_method("title", input)?;
            Ok(filter_title(input))
        }
        "truncate" => filter_truncate(input, args),
        "striptags" => filter_striptags(input, args),
        "urlencode" => filter_urlencode(input, args),
        "string" => filter_string(input),
        "float" => Ok(filter_float(input, args)),
        "int" => Ok(filter_int(input, args)),
        "sort" => filter_sort(env, input, args),
        "dictsort" => filter_dictsort(input, args),
        "center" => Ok(filter_center(input, args)),
        "dump" => Ok(filter_dump(input, args)),
        "list" => filter_list(input),
        "slice" => filter_slice_(input, args),
        "urlize" => filter_urlize(input, args),
        "selectattr" => filter_selectattr(input, args),
        "rejectattr" => filter_rejectattr(input, args),
        "select" => filter_select(env, input, args),
        "reject" => filter_reject(env, input, args),
        "groupby" => filter_groupby(env, input, args),
        "abs" => {
            let n = crate::render_common::js_to_number(input);
            let a = n.abs();
            Ok(crate::render_common::json_num(a))
        }
        "capitalize" => {
            check_string_method("capitalize", input)?;
            Ok(chain_capitalize_like_builtin(input))
        }
        _ => Err(RunjucksError::new(format!("unknown filter `{name}`"))),
    }
}
