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
        || is_marked_safe(input)
        || crate::value::is_utf16_string(input))
}

fn check_string_method(filter: &str, input: &Value) -> Result<()> {
    if requires_string_method(input) {
        return Err(type_error(filter));
    }
    Ok(())
}

/// `trim` calls `str.replace` without `normalize`, and SafeString has `replace`.
fn check_trim_input(input: &Value) -> Result<()> {
    if matches!(input, Value::String(_))
        || is_marked_safe(input)
        || crate::value::is_utf16_string(input)
    {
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
    if is_nullish(input) || input == &Value::Bool(false) {
        return Some(0);
    }
    if is_marked_safe(input) {
        return Some(str_utf16_len(&value_to_string_raw(input)));
    }
    if let Some(items) = crate::value::match_items(input) {
        return Some(items.len());
    }
    if let Some(units) = crate::value::utf16_units_value(input) {
        return Some(units.len());
    }
    match input {
        Value::String(s) => Some(str_utf16_len(s)),
        Value::Array(a) => Some(crate::value::array_elems(a).len()),
        Value::Object(o) => Some(crate::value::visible_key_count(o)),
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
    if is_undefined_value(input) {
        return 0;
    }
    if is_marked_safe(input) {
        return str_utf16_len(&value_to_string_raw(input));
    }
    match input {
        Value::String(s) => str_utf16_len(s),
        Value::Array(a) => crate::value::array_elems(a).len(),
        Value::Object(o) => crate::value::visible_key_count(o),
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
    push_escaped_html(&mut out, s);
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
            Value::Object(o) => match crate::value::match_items(cur) {
                // Non-global match results are arrays with additional metadata.
                Some(items) => part
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| crate::value::array_elems(items).get(i))
                    .or_else(|| o.get(part))?,
                None => o.get(part)?,
            },
            Value::Array(a) => part
                .parse::<usize>()
                .ok()
                .and_then(|i| crate::value::array_elems(a).get(i))?,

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
        Value::Array(a) => crate::value::array_elems(a),
        Value::String(s) => {
            owned = utf16_units(s);
            &owned
        }
        Value::Object(_) if crate::value::is_utf16_string(input) => {
            owned = crate::value::utf16_units_value(input)
                .unwrap_or_default()
                .iter()
                .map(|u| crate::value::string_from_utf16(&[*u]))
                .collect();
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
        .map(|u| crate::value::string_from_utf16(&[u]))
        .collect()
}

fn string_units_or_array(input: &Value) -> Option<Vec<Value>> {
    if let Some(units) = crate::value::utf16_units_value(input) {
        return Some(
            units
                .iter()
                .map(|u| crate::value::string_from_utf16(&[*u]))
                .collect(),
        );
    }
    match input {
        Value::Array(a) => Some(crate::value::array_elems_owned(a)),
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
    if let Some(units) = crate::value::utf16_units_value(input) {
        return Ok(units.first().map(|u| crate::value::string_from_utf16(&[*u])).unwrap_or(Value::Null));
    }
    if let Value::String(s) = input {
        return Ok(utf16_units(s).into_iter().next().unwrap_or(Value::Null));
    }

    Ok(match input {
        Value::Array(a) => crate::value::array_elems(a)
            .first()
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

fn filter_last(input: &Value) -> Result<Value> {
    if is_nullish(input) {
        return Err(type_error("last"));
    }
    if let Some(units) = crate::value::utf16_units_value(input) {
        return Ok(units.last().map(|u| crate::value::string_from_utf16(&[*u])).unwrap_or(Value::Null));
    }
    if let Value::String(s) = input {
        return Ok(utf16_units(s).into_iter().last().unwrap_or(Value::Null));
    }

    Ok(match input {
        Value::Array(a) => crate::value::array_elems(a)
            .last()
            .cloned()
            .unwrap_or(Value::Null),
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
            crate::value::string_from_utf16(&units)
        }
        Value::Array(a) => {
            let mut v = crate::value::array_elems_owned(a);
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
/// String filters for values containing unpaired UTF-16 surrogates.
pub(crate) fn utf16_filter(name: &str, input: &Value) -> Option<Value> {
    if !matches!(name, "upper" | "lower" | "capitalize" | "title" | "trim" | "reverse" | "string") {
        return None;
    }
    let units = crate::value::utf16_units_value(input)?;
    let mut out = Vec::with_capacity(units.len());
    match name {
        "upper" => out = crate::value::transform_utf16(&units, str::to_uppercase),
        "lower" => out = crate::value::transform_utf16(&units, str::to_lowercase),
        "capitalize" | "title" => {
            // Only the beginning of the string (capitalize) or of each word (title)
            // is uppercased. A leading unpaired surrogate occupies that position.
            let mut start = 0;
            let mut first = true;
            while start < units.len() {
                let end = if name == "title" {
                    units[start..]
                        .iter()
                        .position(|u| *u == b' ' as u16)
                        .map(|i| start + i)
                        .unwrap_or(units.len())
                } else {
                    units.len()
                };
                let word = &units[start..end];
                if first || name == "title" {
                    if !word.is_empty() {
                        let lower = crate::value::transform_utf16(word, str::to_lowercase);
                        let width = if (0xD800..=0xDBFF).contains(&lower[0])
                            && lower.get(1).is_some_and(|u| (0xDC00..=0xDFFF).contains(u))
                        {
                            2
                        } else {
                            1
                        };
                        out.extend(crate::value::transform_utf16(&lower[..width], str::to_uppercase));
                        out.extend_from_slice(&lower[width..]);
                    }
                }
                first = false;
                if end < units.len() {
                    out.push(units[end]);
                }
                start = end + 1;
            }
        }
        "trim" => out = crate::value::trim_utf16(&units, true, true, char::is_whitespace).to_vec(),
        "reverse" => out = units.into_iter().rev().collect(),
        "string" => out = units,
        _ => unreachable!(),
    }
    Some(crate::value::string_from_utf16(&out))
}

pub(crate) fn chain_capitalize_like_builtin(input: &Value) -> Value {
    if let Some(v) = utf16_filter("capitalize", input) {
        return v;
    }
    let input = normalized_string_input(input);
    copy_safeness(&input, capitalize_string_slice(&value_to_string(&input)))
}

/// Built-in `trim` body; shared with fused filter chains in [`crate::renderer`].
pub(crate) fn chain_trim_like_builtin(input: &Value) -> Value {
    if let Some(v) = utf16_filter("trim", input) {
        return v;
    }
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
        let arr = crate::value::array_elems(arr);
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
    for item in crate::value::array_elems(arr) {
        let elem = match attr_opt {
            Some(ref key) => get_attr_value_ref(item, key).unwrap_or(&undef),
            None => item,
        };
        acc = crate::render_common::add_like_js(&acc, elem);
    }
    Ok(crate::render_common::add_like_js(&start_val, &acc))
}

fn filter_wordcount(input: &Value) -> Result<Value> {
    if let Some(u) = crate::value::utf16_units_value(input) {
        return filter_wordcount(&Value::String(String::from_utf16_lossy(&u)));
    }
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
    if let Some(v) = utf16_filter("title", input) {
        return v;
    }
    let input = normalized_string_input(input);
    let input = input.as_ref();
    let s = value_to_string_raw(input);
    copy_safeness(input, title_string_slice(&s))
}

fn filter_truncate(input: &Value, args: &[Value]) -> Result<Value> {
    if let Some(units) = crate::value::utf16_units_value(input) {
        let len = match args.first() {
            Some(v) if crate::render_common::is_truthy(v) => crate::render_common::js_to_number(v),
            _ => 255.0,
        };
        if units.len() as f64 <= len {
            return Ok(input.clone());
        }
        let killwords = args.get(1).is_some_and(crate::render_common::is_truthy);
        let mut keep = if len.is_nan() || len <= 0.0 {
            0
        } else if len >= units.len() as f64 {
            units.len()
        } else {
            len.trunc() as usize
        };
        if !killwords {
            let search = if len.is_nan() || len >= units.len() as f64 {
                units.len()
            } else {
                keep + 1
            };
            if let Some(i) = units[..search.min(units.len())]
                .iter()
                .rposition(|u| *u == b' ' as u16)
            {
                keep = i;
            }
        }
        let mut out = units[..keep].to_vec();
        match args.get(2) {
            Some(v) if !v.is_null() && !is_undefined_value(v) => {
                if let Some(u) = crate::value::utf16_units_value(v) {
                    out.extend(u);
                } else {
                    out.extend(crate::value::js_to_string(v).encode_utf16());
                }
            }
            _ => out.extend("...".encode_utf16()),
        }
        return Ok(crate::value::string_from_utf16(&out));
    }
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
            for (i, p) in crate::value::array_elems(pairs).iter().enumerate() {
                if i > 0 {
                    out.push('&');
                }
                match p {
                    Value::Array(kv) => {
                        let kv = crate::value::array_elems(kv);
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
                o.keys()
                    .map(String::as_str)
                    .filter(|k| !crate::value::is_rid_key(k))
                    .collect()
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

fn compare_sort_keys(a: &Value, b: &Value, case_sensitive: bool) -> std::cmp::Ordering {
    use crate::ast::CompareOp;
    let (sa, sb);
    let (x, y) = if !case_sensitive && matches!(a, Value::String(_)) && matches!(b, Value::String(_)) {
        sa = Value::String(crate::value::js_to_string(a).to_lowercase());
        sb = Value::String(crate::value::js_to_string(b).to_lowercase());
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

    let mut pairs: Vec<(&String, &Value)> = o
        .iter()
        .filter(|(k, _)| !crate::value::is_rid_key(k))
        .collect();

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
        Value::Array(a) => crate::value::array_elems(a).len(),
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
    match v {
        Value::Object(_) if crate::value::is_utf16_string(v) => {
            out.push('"');
            let units = crate::value::utf16_units_value(v).unwrap_or_default();
            for c in char::decode_utf16(units) {
                match c {
                    Ok(c) => {
                        let encoded = serde_json::to_string(&c).unwrap_or_default();
                        out.push_str(&encoded[1..encoded.len() - 1]);
                    }
                    Err(e) => out.push_str(&format!("\\u{:04x}", e.unpaired_surrogate())),
                }
            }
            out.push('"');
        }
        Value::Array(a) if !crate::value::array_elems(a).is_empty() => {
            out.push('[');
            for (i, el) in crate::value::array_elems(a).iter().enumerate() {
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
            crate::value::array_elems(a).iter()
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
            if let Some(items) = crate::value::match_items(v) {
                // Non-global match results serialize as plain arrays, even when nested.
                return dump_normalize(&Value::Array(items.to_vec()));
            }
            if crate::value::is_utf16_string(v) {
                return v.clone();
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
                if is_undefined_value(val) || crate::value::is_rid_key(k) {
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
        Value::Object(_) if crate::value::is_utf16_string(input) => Ok(Value::Array(
            crate::value::utf16_units_value(input)
                .unwrap_or_default()
                .iter()
                .map(|u| crate::value::string_from_utf16(&[*u]))
                .collect(),
        )),
        // Nunjucks list returns an array input itself.
        Value::Array(_) => Ok(input.clone()),
        _ if crate::value::match_items(input).is_some() => Ok(input.clone()),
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
                    .filter(|(k, _)| !crate::value::is_rid_key(k))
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
            let mut joined = Vec::new();
            for item in &cur {
                match crate::value::value_utf16_units(item) {
                    Some(units) => joined.extend(units),
                    None => joined.extend(crate::value::js_to_string(item).encode_utf16()),
                }
            }
            res.push(crate::value::string_from_utf16(&joined));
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

fn selection_attr<'a>(item: &'a Value, attr: &str) -> Option<Cow<'a, Value>> {
    let index = || {
        if attr.is_empty()
            || !attr.bytes().all(|b| b.is_ascii_digit())
            || (attr.len() > 1 && attr.starts_with('0'))
        {
            None
        } else {
            attr.parse::<usize>().ok()
        }
    };
    if let Some(items) = crate::value::array_like(item) {
        if attr == "length" {
            return Some(Cow::Owned(json!(items.len())));
        }
        if let Some(i) = index() {
            return items.get(i).map(Cow::Borrowed);
        }
        if crate::value::match_items(item).is_some()
            && matches!(attr, "index" | "input" | "groups")
        {
            return item.get(attr).map(Cow::Borrowed);
        }
        return None;
    }
    let string_attr = |units: Vec<u16>| {
        if attr == "length" {
            return Some(Cow::Owned(json!(units.len())));
        }
        index()
            .and_then(|i| units.get(i))
            .map(|_| Cow::Owned(Value::Bool(true)))
    };
    match item {
        Value::String(s) => string_attr(s.encode_utf16().collect()),
        Value::Object(o) => {
            if let Some(units) = crate::value::utf16_units_value(item) {
                return string_attr(units);
            }
            if crate::value::is_rid_key(attr) {
                None
            } else {
                o.get(attr).map(Cow::Borrowed)
            }
        }
        _ => None,
    }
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
    let out: Vec<Value> = crate::value::array_elems(arr)
        .iter()
        .filter(|item| {
            let v = selection_attr(item, attr.as_ref());
            let v = v.as_deref();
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
    let out: Vec<Value> = crate::value::array_elems(arr)
        .iter()
        .filter(|item| {
            let v = selection_attr(item, attr.as_ref());
            let v = v.as_deref();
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
        Value::Array(a) => crate::value::array_elems(a),
        Value::String(st) => {
            owned_units = utf16_units(st);
            &owned_units
        }
        Value::Object(_) if crate::value::is_utf16_string(input) => {
            owned_units = crate::value::utf16_units_value(input)
                .unwrap_or_default()
                .iter()
                .map(|u| crate::value::string_from_utf16(&[*u]))
                .collect();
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
        Value::Array(a) => crate::value::array_elems(a),
        Value::String(st) => {
            owned_units = utf16_units(st);
            &owned_units
        }
        Value::Object(_) if crate::value::is_utf16_string(input) => {
            owned_units = crate::value::utf16_units_value(input)
                .unwrap_or_default()
                .iter()
                .map(|u| crate::value::string_from_utf16(&[*u]))
                .collect();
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
        Value::Array(a) => crate::value::array_elems(a),
        _ => {
            owned_units = Vec::new();
            &owned_units
        }
    };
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
        let key = crate::value::js_to_string(resolved.unwrap_or(&undef));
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

/// Applies a filter (`name`) to `input` with extra `args` (Nunjucks-style).
///
/// Resolves user filters from [`Environment`] first; built-ins are used when no custom filter matches.
/// Apply a filter during template evaluation, tagging arrays/objects in the result
/// with internal identity tags. Direct callers of apply_builtin get untagged values.
pub fn apply_filter_tagged(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    apply_builtin(env, rng, name, input, args).map(|mut v| {
        // Arrays/objects produced by filters get identity tags; results that alias
        // their input keep the input's identity.
        crate::value::tag_refs(&mut v);
        v
    })
}

pub fn apply_builtin(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    // Custom filters receive the original value, including regex match metadata.
    if let Some(f) = env.custom_filters.get(name) {
        return f(input, args);
    }
    let unwrapped;
    // `default` and `list` return an array input unchanged, so a non-global match
    // result keeps its `index`/`input`/`groups` metadata through them.
    let identity = matches!(name, "default" | "d" | "list");
    let items = crate::value::match_items(input).filter(|_| !identity);
    let input = if let Some(items) = items {
        unwrapped = Value::Array(items.to_vec());
        &unwrapped
    } else {
        input
    };
    if let Some(v) = utf16_filter(name, input) {
        return Ok(v);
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
                Some(v) if crate::render_common::is_truthy(v) => crate::js_methods::js_utf16(v),
                _ => Vec::new(),
            };
            let attr = args
                .get(1)
                .filter(|v| crate::render_common::is_truthy(v))
                .map(crate::value::js_to_string);
            let Value::Array(items) = input else {
                return Err(type_error("join"));
            };
            let items = crate::value::array_elems(items);
            let mut out = Vec::with_capacity(items.len().saturating_mul(sep.len() + 4));
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(&sep);
                }
                let piece = match attr {
                    Some(ref a) => get_attr_value_ref(it, a),
                    None => Some(it),
                };
                match piece {
                    Some(p) if is_nullish(p) => {}
                    Some(p) => out.extend(crate::js_methods::js_utf16(p)),
                    None => {}
                }
            }
            Ok(crate::value::string_from_utf16(&out))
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
