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
    if let Some(inner) = crate::value::boxed_primitive(input) {
        // Only `new String(..)` has string methods; `new Number` / `new Boolean` do not.
        return !matches!(inner, Value::String(_));
    }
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
    if let Some(inner) = crate::value::boxed_primitive(input) {
        return check_trim_input(inner).map_err(|_| type_error("trim"));
    }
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
    if let Some(inner) = crate::value::boxed_primitive(input) {
        return case_filter_input(inner);
    }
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
    if crate::deferred::id(input).is_some() {
        return value_length_nullable(&crate::deferred::resolve_or_record(input));
    }
    if let Some(items) = crate::value::json_array_items(input) {
        return Some(items.len());
    }
    if crate::value::date_display(input).is_some()
        || crate::value::is_regexp_value(input)
        || crate::value::nonfinite_kind(input).is_some()
    {
        // Date / RegExp objects and non-finite numbers have no `length`.
        return None;
    }
    if let Some(inner) = crate::value::boxed_primitive(input) {
        // `new String(..)` has a `length`; `new Number` / `new Boolean` do not.
        return match inner {
            Value::String(s) => Some(s.encode_utf16().count()),
            _ => None,
        };
    }
    if is_nullish(input) || input == &Value::Bool(false) {
        return Some(0);
    }
    if is_marked_safe(input) {
        if let Some(len) = input.get("length").and_then(|l| l.as_u64()) {
            return Some(len as usize);
        }
        return Some(str_utf16_len(&value_to_string_raw(input)));
    }
    match input {
        Value::String(s) => Some(str_utf16_len(s)),
        Value::Array(a) => Some(a.len()),
        Value::Object(o) => Some(
            o.keys()
                .filter(|k| !crate::value::is_internal_key(k) && !crate::value::is_inherited_key(input, k))
                .count(),
        ),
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
    if let Some(items) = crate::value::json_array_items(input) {
        return items.len();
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
        Value::Object(o) => o.keys().filter(|k| !crate::value::is_internal_key(k)).count(),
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

/// Attribute lookup that borrows stored properties and computes SafeString / boxed-string
/// attributes (val, length, character indices) when they are not stored.
fn get_attr_value_cow<'a>(v: &'a Value, attr: &str) -> std::borrow::Cow<'a, Value> {
    if let Some(found) = get_attr_value_ref(v, attr) {
        return std::borrow::Cow::Borrowed(found);
    }
    std::borrow::Cow::Owned(get_attr_value(v, attr))
}

/// Like [`get_attr_value`] without cloning; missing attributes yield `None` (treated as `null`).
fn get_attr_value_ref<'a>(v: &'a Value, attr: &str) -> Option<&'a Value> {
    if attr.is_empty() {
        return Some(v);
    }
    let mut cur = v;
    for part in attr.split('.') {
        cur = match cur {
            Value::Object(o) => crate::value::user_property(o, part)?,
            Value::Array(a) => part.parse::<usize>().ok().and_then(|i| a.get(i))?,

            _ => return None,
        };
    }
    Some(cur)
}

fn get_attr_value(v: &Value, attr: &str) -> Value {
    if attr.is_empty() {
        return v.clone();
    }
    let mut cur = v;
    let mut parts = attr.split('.');
    while let Some(part) = parts.next() {
        match cur {
            Value::Object(o) => {
                if let Some(next) = crate::value::user_property(o, part) {
                    cur = next;
                } else if let Some(next) = crate::value::safe_string_attr(cur, part) {
                    let remaining: Vec<&str> = parts.collect();
                    if remaining.is_empty() {
                        return next;
                    }
                    return get_attr_value(&next, &remaining.join("."));
                } else {
                    return Value::Null;
                }
            }
            Value::Array(a) => {
                cur = part
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| a.get(i))
                    .unwrap_or(&Value::Null);
            }
            _ => return Value::Null,
        }
    }
    cur.clone()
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
    if let Some(s) = boxed_string(input) {
        return filter_batch(&Value::String(s), args);
    }
    if is_marked_safe(input) {
        return filter_batch(&Value::Array(safe_string_index_values(input)), args);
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
    if let Some(Value::String(s)) = crate::value::boxed_primitive(input) {
        return Some(utf16_units(s));
    }
    match input {
        Value::Array(a) => Some(a.clone()),
        Value::String(s) => Some(utf16_units(s)),
        Value::Object(_) if is_marked_safe(input) => {
            Some(utf16_units(&value_to_string_raw(input)))
        }
        _ => None,
    }
}

/// Inner string of a boxed `new String(..)`.
fn boxed_string(input: &Value) -> Option<String> {
    match crate::value::boxed_primitive(input) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// Exotic context objects that Nunjucks does not treat as plain enumerable dictionaries.
fn is_exotic_context_value(input: &Value) -> bool {
    crate::value::date_display(input).is_some()
        || crate::value::is_regexp_value(input)
        || crate::value::boxed_primitive(input).is_some()
}

fn filter_first(input: &Value) -> Result<Value> {
    if is_nullish(input) {
        return Err(type_error("first"));
    }
    if is_marked_safe(input) {
        return Ok(safe_string_index_values(input)
            .into_iter()
            .next()
            .unwrap_or_else(crate::value::undefined_value));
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
    if is_marked_safe(input) {
        return Ok(safe_string_index_values(input)
            .into_iter()
            .last()
            .unwrap_or_else(crate::value::undefined_value));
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
        let mut values = safe_string_index_values(input);
        values.reverse();
        return Value::Array(values);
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
    if let Some(s) = boxed_string(input) {
        return filter_nl2br(&Value::String(s));
    }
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

/// Own enumerable properties of a SafeString, in Nunjucks insertion order:
/// array indices, then val, length, then other properties.
fn safe_string_entries(input: &Value) -> Vec<(String, Value)> {
    let Value::Object(o) = input else {
        return Vec::new();
    };
    let s = value_to_string_raw(input);
    let index = |k: &str| -> Option<u32> {
        k.parse::<u32>()
            .ok()
            .filter(|i| *i != u32::MAX && i.to_string() == k)
    };
    let mut indices: Vec<(u32, String, Value)> = Vec::new();
    let mut extras: Vec<(String, Value)> = Vec::new();
    for (k, v) in o {
        if crate::value::is_internal_key(k) || k == "val" || k == "length" {
            continue;
        }
        if let Some(i) = index(k) {
            indices.push((i, k.clone(), v.clone()));
        } else {
            extras.push((k.clone(), v.clone()));
        }
    }
    indices.sort_by_key(|(i, _, _)| *i);
    let mut out: Vec<(String, Value)> = indices
        .into_iter()
        .map(|(_, k, v)| (k, v))
        .collect();
    out.push(("val".to_string(), Value::String(s.to_string())));
    out.push((
        "length".to_string(),
        Value::Number(s.encode_utf16().count().into()),
    ));
    out.extend(
        extras
            .into_iter()
            .map(|(k, v)| (crate::value::public_key(&k).to_string(), v)),
    );
    out
}

/// Values Nunjucks reads with obj[i] for i in 0..length on a SafeString.
fn safe_string_index_values(input: &Value) -> Vec<Value> {
    let len = value_to_string_raw(input).encode_utf16().count();
    let obj = input.as_object();
    (0..len)
        .map(|i| {
            obj.and_then(|o| o.get(&i.to_string()).cloned())
                .unwrap_or_else(crate::value::undefined_value)
        })
        .collect()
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
    let enc = |v: &Value| encode_uri_component(&crate::value::js_to_string(v));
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
        _ if is_undefined_value(input) || crate::value::nonfinite_kind(input).is_some() => {
            Value::String(String::new())
        }
        _ if boxed_string(input).is_some() => {
            Value::String(encode_uri_component(&boxed_string(input).unwrap_or_default()))
        }
        Value::Object(_) if is_marked_safe(input) => {
            let parts: Vec<String> = safe_string_entries(input)
                .into_iter()
                .map(|(k, v)| format!("{}={}", enc(&Value::String(k)), enc(&v)))
                .collect();
            Value::String(parts.join("&"))
        }
        Value::Object(o) => {
            let visible = |k: &str| {
                !crate::value::is_internal_key(k) && !crate::value::is_inherited_key(input, k)
            };
            let keys: Vec<&String> = if !crate::render_common::object_has_js_array_index_key(o) {
                o.keys().filter(|k| visible(k)).collect()
            } else {
                crate::render_common::js_ordered_object_keys(o)
                    .into_iter()
                    .filter(|k| visible(k))
                    .map(|k| o.get_key_value(k).unwrap().0)
                    .collect()
            };
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}={}",
                        encode_uri_component(crate::value::public_key(k)),
                        enc(o.get(k).unwrap_or(&Value::Null))
                    )
                })
                .collect();
            Value::String(parts.join("&"))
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
        return filter_sort(env, &Value::Array(safe_string_index_values(input)), args);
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
    let keys: Vec<Option<std::borrow::Cow<Value>>> = arr
        .iter()
        .map(|item| {
            if attr.is_empty() {
                Some(std::borrow::Cow::Borrowed(item))
            } else {
                Some(get_attr_value_cow(item, &attr))
            }
        })
        .collect();
    if env.throw_on_undefined
        && !attr.is_empty()
        && arr.len() >= 2
        && keys.iter().any(|k| k.as_deref().is_none_or(|v| is_undefined_value(v)) || matches!(k, Some(std::borrow::Cow::Owned(Value::Null))))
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
                Some(k) if matches!(k.as_ref(), Value::String(_)) => Some(k.as_ref().as_str().unwrap_or("").to_lowercase()),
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
            _ => compare_sort_keys(
                keys[i].as_deref().unwrap_or(&Value::Null),
                keys[j].as_deref().unwrap_or(&Value::Null),
                case_sensitive,
            ),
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
        // Nunjucks dictsort folds case with toUpperCase, which orders '_' after letters.
        sa = Value::String(crate::value::js_to_string(a).to_uppercase());
        sb = Value::String(crate::value::js_to_string(b).to_uppercase());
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
    if is_undefined_value(input)
        || is_exotic_context_value(input)
        || crate::value::nonfinite_kind(input).is_some()
    {
        return Err(RunjucksError::new("dictsort filter: val must be an object"));
    }
    if is_marked_safe(input) {
        let case_sensitive = args
            .first()
            .map(|v| v.as_bool().unwrap_or(false))
            .unwrap_or(false);
        let by_value = args
            .get(1)
            .map(|v| value_to_string(v) == "value")
            .unwrap_or(false);
        let mut pairs = safe_string_entries(input);
        pairs.sort_by(|(k1, v1), (k2, v2)| {
            if by_value {
                compare_sort_keys(v1, v2, case_sensitive)
            } else {
                let (mut a, mut b) = (k1.clone(), k2.clone());
                if !case_sensitive {
                    a = a.to_uppercase();
                    b = b.to_uppercase();
                }
                a.cmp(&b)
            }
        });
        let out = pairs
            .into_iter()
            .map(|(k, v)| Value::Array(vec![Value::String(k), v]))
            .collect();
        return Ok(Value::Array(out));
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

    let mut pairs: Vec<(&String, &Value)> = o.iter().filter(|(k, _)| !crate::value::is_internal_key(k)).collect();

    if by_value {
        pairs.sort_by(|(_, v1), (_, v2)| compare_sort_keys(v1, v2, case_sensitive));
    } else if case_sensitive {
        pairs.sort_by(|(k1, _), (k2, _)| {
            crate::value::public_key(k1).cmp(crate::value::public_key(k2))
        });
    } else {
        let mut keyed: Vec<(String, &String, &Value)> = pairs
            .into_iter()
            .map(|(k, v)| (crate::value::public_key(k).to_uppercase(), k, v))
            .collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        pairs = keyed.into_iter().map(|(_, k, v)| (k, v)).collect();
    }

    let out: Vec<Value> = pairs
        .into_iter()
        .map(|(k, v)| Value::Array(vec![Value::String(crate::value::public_key(k).to_string()), v.clone()]))
        .collect();
    Ok(Value::Array(out))
}

fn filter_center(input: &Value, args: &[Value]) -> Value {
    if let Some(s) = boxed_string(input) {
        let width = args
            .first()
            .and_then(|a| a.as_u64().or_else(|| value_to_string(a).parse().ok()))
            .unwrap_or(80) as usize;
        if s.encode_utf16().count() >= width {
            return input.clone();
        }
        return filter_center(&Value::String(s), args);
    }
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

fn filter_dump(input: &Value, args: &[Value]) -> Result<Value> {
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
    if is_undefined_value(input) || tojson_is_undefined(input) {
        // JSON.stringify(undefined) is undefined (not a string); keep it undefined so
        // throwOnUndefined rejects it on output and it renders as empty otherwise.
        return Ok(crate::value::undefined_value());
    }
    let resolved = resolve_tojson_refs(input, "").map_err(RunjucksError::new)?;
    let input = &resolved;
    if is_undefined_value(input) || crate::value::symbol_display(input).is_some() {
        return Ok(crate::value::undefined_value());
    }
    let cleaned = dump_normalize(input);
    if is_undefined_value(&cleaned) {
        return Ok(crate::value::undefined_value());
    }
    let mut s = String::new();
    dump_write(&cleaned, &indent, 0, &mut s);
    Ok(Value::String(s))
}

fn tojson_is_undefined(v: &Value) -> bool {
    matches!(v, Value::Object(o) if o.get("__runjucks_tojson_undefined") == Some(&Value::Bool(true)))
}

fn tojson_ref(v: &Value) -> Option<u64> {
    match v {
        Value::Object(o) => o.get("__runjucks_tojson_ref").and_then(|x| x.as_u64()),
        _ => None,
    }
}

type ToJsonResolver = fn(u64, &str) -> std::result::Result<Option<Value>, String>;

static TOJSON_RESOLVER: OnceLock<ToJsonResolver> = OnceLock::new();

pub fn set_tojson_resolver(resolver: ToJsonResolver) {
    let _ = TOJSON_RESOLVER.set(resolver);
}

fn resolve_tojson_refs(v: &Value, key: &str) -> std::result::Result<Value, String> {
    if crate::deferred::id(v).is_some() {
        let resolved = crate::deferred::resolve(v)?;
        return resolve_tojson_refs(&resolved, key);
    }
    if let Some(id) = tojson_ref(v) {
        let Some(resolver) = TOJSON_RESOLVER.get() else {
            return Ok(v.clone());
        };
        return match resolver(id, key)? {
            Some(json) => resolve_tojson_refs(&json, key),
            None => Ok(crate::value::undefined_value()),
        };
    }
    match v {
        Value::Array(a) => {
            let mut out = Vec::with_capacity(a.len());
            for (i, el) in a.iter().enumerate() {
                out.push(resolve_tojson_refs(el, &i.to_string())?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(o) => {
            if let Some(Value::Array(items)) = o.get("__runjucks_json_array") {
                let mut out = Vec::with_capacity(items.len());
                for (i, el) in items.iter().enumerate() {
                    out.push(resolve_tojson_refs(el, &i.to_string())?);
                }
                return Ok(Value::Array(out));
            }
            if crate::value::boxed_primitive(v).is_some()
                || (crate::value::date_display(v).is_some() && TOJSON_RESOLVER.get().is_none())
            {
                // JSON.stringify of a boxed primitive ignores extra properties,
                // so their serialization hooks must not run.
                // Dates with callable toJSON were resolved above. Remaining Dates with
                // disabled toJSON serialize as objects and must resolve their properties.
                return Ok(v.clone());
            }
            let mut m = serde_json::Map::new();
            for (k, val) in o {
                // Inherited enumerable properties are not serialized by JSON.stringify,
                // so their toJSON hooks must not run (and must not throw).
                if crate::value::is_inherited_key(v, k) {
                    continue;
                }
                m.insert(k.clone(), resolve_tojson_refs(val, crate::value::public_key(k))?);
            }
            Ok(Value::Object(m))
        }
        _ => Ok(v.clone()),
    }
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
                out.push_str(&serde_json::to_string(crate::value::public_key(k)).unwrap_or_default());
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
    if tojson_is_undefined(v) {
        return crate::value::undefined_value();
    }
    match v {
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|el| {
                    if is_undefined_value(el)
                        || tojson_is_undefined(el)
                        || crate::value::symbol_display(el).is_some()
                    {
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
            if crate::value::symbol_display(v).is_some() {
                // JSON.stringify(symbol) is undefined.
                return crate::value::undefined_value();
            }
            if is_marked_safe(v) {
                let inner = value_to_string_raw(v);
                let mut m = serde_json::Map::new();
                m.insert("val".to_string(), Value::String(inner.to_string()));
                let stored_len = o.get("length").cloned();
                m.insert(
                    "length".to_string(),
                    stored_len.unwrap_or_else(|| json!(inner.encode_utf16().count())),
                );
                for (k, val) in o {
                    if crate::value::is_internal_key(k)
                        || k == "val"
                        || k == "length"
                        || crate::value::is_inherited_key(v, k)
                        || is_undefined_value(val)
                        || tojson_is_undefined(val)
                        || crate::value::symbol_display(val).is_some()
                    {
                        continue;
                    }
                    let normalized = dump_normalize(val);
                    if is_undefined_value(&normalized) {
                        continue;
                    }
                    m.insert(k.clone(), normalized);
                }
                return Value::Object(m);
            }
            if crate::value::is_regexp_value(v) {
                // JSON.stringify(regexp) is {}, plus any user-defined enumerable properties.
                let mut m = serde_json::Map::new();
                for (k, val) in o {
                    if crate::value::is_internal_key(k)
                        || crate::value::is_inherited_key(v, k)
                        || is_undefined_value(val)
                        || tojson_is_undefined(val)
                        || crate::value::symbol_display(val).is_some()
                    {
                        continue;
                    }
                    let normalized = dump_normalize(val);
                    if is_undefined_value(&normalized) {
                        continue;
                    }
                    m.insert(k.clone(), normalized);
                }
                return Value::Object(m);
            }
            if crate::value::boxed_primitive(v).is_some() {
                // JSON.stringify on a boxed primitive serializes the primitive, using a
                // boxed Boolean's internal slot rather than an overridden valueOf.
                let inner = v
                    .get(crate::value::RJ_BOXED)
                    .expect("boxed primitive marker");
                return dump_normalize(inner);
            }
            if crate::value::date_display(v).is_some() {
                // A Date whose toJSON is not callable (e.g. overridden with null) is not
                // replaced by JSON.stringify; it serializes its enumerable properties.
                // Dates with a callable toJSON were already resolved before this point.
                if TOJSON_RESOLVER.get().is_some() {
                    let mut m = serde_json::Map::new();
                    for (k, val) in o {
                        if crate::value::is_internal_key(k)
                            || crate::value::is_inherited_key(v, k)
                            || is_undefined_value(val)
                            || tojson_is_undefined(val)
                            || crate::value::symbol_display(val).is_some()
                        {
                            continue;
                        }
                        let normalized = dump_normalize(val);
                        if is_undefined_value(&normalized) {
                            continue;
                        }
                        m.insert(k.clone(), normalized);
                    }
                    return Value::Object(m);
                }
                // JSON.stringify(date) is the ISO string, or null for an Invalid Date.
                return match v.get(crate::value::RJ_DATE_ISO).and_then(|x| x.as_str()) {
                    Some(iso) => Value::String(iso.to_string()),
                    None => Value::Null,
                };
            }
            let mut m = serde_json::Map::new();
            for (k, val) in o {
                if crate::value::is_internal_key(k)
                    || crate::value::is_inherited_key(v, k)
                    || is_undefined_value(val)
                    || tojson_is_undefined(val)
                    || crate::value::symbol_display(val).is_some()
                {
                    continue;
                }
                let normalized = dump_normalize(val);
                if is_undefined_value(&normalized) {
                    continue;
                }
                m.insert(k.clone(), normalized);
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
        Value::Object(o) if is_marked_safe(input) => {
            // Nunjucks treats SafeString as an object and lists its public properties.
            let s = value_to_string_raw(input);
            let index = |k: &str| -> Option<u32> {
                k.parse::<u32>()
                    .ok()
                    .filter(|i| *i != u32::MAX && i.to_string() == k)
            };
            let mut indices: Vec<(u32, &String, &Value)> = Vec::new();
            let mut extras: Vec<(&String, &Value)> = Vec::new();
            for (k, v) in o {
                if crate::value::is_internal_key(k) || k == "val" || k == "length" {
                    continue;
                }
                if let Some(i) = index(k) {
                    indices.push((i, k, v));
                } else {
                    extras.push((k, v));
                }
            }
            indices.sort_by_key(|(i, _, _)| *i);
            let mut out: Vec<Value> = indices
                .into_iter()
                .map(|(_, k, v)| json!({ "key": k, "value": v }))
                .collect();
            out.push(json!({ "key": "val", "value": s.as_ref() }));
            let list_len = o
                .get("length")
                .cloned()
                .unwrap_or_else(|| json!(s.encode_utf16().count()));
            out.push(json!({ "key": "length", "value": list_len }));
            out.extend(
                extras
                    .into_iter()
                    .map(|(k, v)| json!({ "key": crate::value::public_key(k), "value": v })),
            );
            Ok(Value::Array(out))
        }
        Value::Object(_) if is_exotic_context_value(input) => {
            Err(RunjucksError::new("list filter: type not iterable"))
        }
        Value::Object(o) => {
            let out: Vec<Value> = if !crate::render_common::object_has_js_array_index_key(o) {
                o.iter()
                    .filter(|(k, _)| {
                        !crate::value::is_internal_key(k) && !crate::value::is_inherited_key(input, k)
                    })
                    .map(|(k, v)| {
                        json!({
                            "key": crate::value::public_key(k),
                            "value": v.clone()
                        })
                    })
                    .collect()
            } else {
                crate::render_common::js_ordered_object_keys(o)
                    .into_iter()
                    .filter(|k| !crate::value::is_internal_key(k) && !crate::value::is_inherited_key(input, k))
                    .map(|k| {
                        json!({
                            "key": crate::value::public_key(k),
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

/// Single-property attribute lookup (no dotted-path traversal), with the
/// SafeString / boxed-string fallback for `val`, `length` and character indices.
fn get_literal_attr_cow<'a>(v: &'a Value, attr: &str) -> std::borrow::Cow<'a, Value> {
    if let Value::Object(o) = v {
        if let Some(found) = crate::value::user_property(o, attr) {
            return std::borrow::Cow::Borrowed(found);
        }
    }
    if let Some(found) = crate::value::safe_string_attr(v, attr) {
        return std::borrow::Cow::Owned(found);
    }
    if let (Value::Array(a), Ok(i)) = (v, attr.parse::<usize>()) {
        if let Some(found) = a.get(i) {
            return std::borrow::Cow::Borrowed(found);
        }
    }
    std::borrow::Cow::Owned(Value::Null)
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
        .filter(|item| is_truthy_filter(get_literal_attr_cow(item, &attr).as_ref()))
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
        .filter(|item| !is_truthy_filter(get_literal_attr_cow(item, &attr).as_ref()))
        .cloned()
        .collect();
    Ok(Value::Array(out))
}

fn is_truthy_filter(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false))
        && !(matches!(v, Value::String(s) if s.is_empty()))
        && !is_undefined_value(v)
        && crate::value::nonfinite_kind(v) != Some(crate::value::NonFinite::Nan)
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
        _ if crate::value::boxed_primitive(input).is_some_and(Value::is_string) => {
            owned_units = utf16_units(&boxed_string(input).unwrap_or_default());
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
        _ if crate::value::boxed_primitive(input).is_some_and(Value::is_string) => {
            owned_units = utf16_units(&boxed_string(input).unwrap_or_default());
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
    let undef = crate::value::undefined_value();
    let mut map: Map<String, Value> = Map::new();
    for item in arr {
        let resolved: Option<std::borrow::Cow<Value>> = match attr {
            Some(ref a) => {
                let v = get_attr_value_cow(item, a);
                // A missing attribute resolves to `null` in the owning fallback; treat an
                // owned null as missing so groupby keys it as "undefined" like Nunjucks.
                let missing = matches!(v, std::borrow::Cow::Owned(Value::Null));
                if missing || is_undefined_value(v.as_ref()) { None } else { Some(v) }
            }
            None => Some(std::borrow::Cow::Borrowed(item)),
        };
        if resolved.is_none() && env.throw_on_undefined {
            let label = attr.as_deref().unwrap_or("undefined");
            return Err(RunjucksError::new(format!(
                "groupby: attribute \"{label}\" resolved to undefined"
            )));
        }
        let key = crate::value::js_to_string(resolved.as_deref().unwrap_or(&undef));
        let key = crate::value::escape_user_key(&key).into_owned();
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
    if let Some(s) = boxed_string(input) {
        return filter_urlize(&Value::String(s), args);
    }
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
        _ if crate::value::nonfinite_kind(input).is_some() => Cow::Owned(value_to_string(input)),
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
pub fn apply_builtin(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    let deferred_input;
    let deferred_args;
    let (input, args) = if crate::deferred::active()
        && name != "dump"
        && name != "default"
        && name != "d"
    {
        let preserves_nested = !env.custom_filters.contains_key(name)
            && matches!(name, "length" | "first" | "last" | "reverse" | "slice" | "batch");
        let converts_to_string = !env.custom_filters.contains_key(name)
            && (matches!(name, "string" | "escape" | "e" | "safe" | "forceescape")
                // join stringifies its elements unless an attribute selects properties.
                || (name == "join"
                    && !args
                        .get(1)
                        .is_some_and(|a| crate::render_common::is_truthy(a))));
        deferred_input = if preserves_nested {
            crate::deferred::materialize_for_selection(input, name != "length")
        } else if converts_to_string {
            crate::deferred::materialize_for_string(input)
        } else {
            crate::deferred::materialize(input)
        }
        .map_err(RunjucksError::new)?;
        let input = deferred_input.as_ref();
        if args
            .iter()
            .any(|a| matches!(a, Value::Array(_) | Value::Object(_)))
        {
            deferred_args = args
                .iter()
                .map(|a| crate::deferred::materialize(a).map(|v| v.into_owned()))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(RunjucksError::new)?;
            (input, deferred_args.as_slice())
        } else {
            (input, args)
        }
    } else {
        (input, args)
    };
    let original_input = input;
    let original_args = args;
    // `default` and its alias can return their input or fallback unchanged,
    // so keep any toJSON wrapper on those values.
    let preserves_wrappers = matches!(name, "dump" | "default" | "d");
    let input = if preserves_wrappers {
        input
    } else {
        crate::value::unwrap_json_array(input)
    };
    let unwrapped_args: Vec<Value>;
    let args = if !preserves_wrappers && args.iter().any(|a| crate::value::json_array_items(a).is_some()) {
        unwrapped_args = args
            .iter()
            .map(|a| crate::value::unwrap_json_array(a).clone())
            .collect();
        unwrapped_args.as_slice()
    } else {
        args
    };
    if let Some(f) = env.custom_filters.get(name) {
        if !env.wrapped_array_filters.is_empty() && env.wrapped_array_filters.contains(name) {
            return f(original_input, original_args);
        }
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
                    Some(ref a) => Some(get_attr_value_cow(it, a)),
                    None => Some(std::borrow::Cow::Borrowed(it)),
                };
                let piece = piece.as_deref();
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
            let safe_units;
            let arr_opt = if is_marked_safe(input) {
                safe_units = safe_string_index_values(input);
                Some(safe_units)
            } else {
                array_like_units(input)
            };
            let Some(arr) = arr_opt else {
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
        "first" => match boxed_string(input) {
            Some(s) => filter_first(&Value::String(s)),
            None => filter_first(input),
        },
        "last" => match boxed_string(input) {
            Some(s) => filter_last(&Value::String(s)),
            None => filter_last(input),
        },
        "reverse" => Ok(match boxed_string(input) {
            Some(s) => filter_reverse(&Value::String(s)),
            None => filter_reverse(input),
        }),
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
        "dump" => filter_dump(input, args),
        "list" => match boxed_string(input) {
            Some(s) => filter_list(&Value::String(s)),
            None => filter_list(input),
        },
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
