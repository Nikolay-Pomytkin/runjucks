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
        return Some(value_to_string_raw(input).encode_utf16().count());
    }
    match input {
        Value::String(s) => Some(s.encode_utf16().count()),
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
        return value_to_string_raw(input).encode_utf16().count();
    }
    match input {
        Value::String(s) => s.encode_utf16().count(),
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    }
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
    if last == 0 {
        out.push_str(s);
    } else if last < bytes.len() {
        out.push_str(&s[last..]);
    }
}

/// Escapes a string for safe insertion into HTML text.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_escaped_html_raw(&mut out, s);
    out
}

/// Same encoding as Nunjucks `| escape` filter (entities + backslash).
fn escape_filter_body(s: &str) -> String {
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

fn as_f64_arg(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| value_to_string(v).parse().ok())
}

fn striptags_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<\/?([a-z][a-z0-9]*)\b[^>]*>|<!--[\s\S]*?-->").unwrap())
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\w+").unwrap())
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let mut buf = [0u8; 4];
        for byte in c.encode_utf8(&mut buf).as_bytes() {
            match *byte {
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
                | b')' => out.push(char::from(*byte)),
                _ => out.push_str(&format!("%{:02x}", byte)),
            }
        }
    }
    out
}

fn get_attr_value(v: &Value, attr: &str) -> Value {
    if attr.is_empty() {
        return v.clone();
    }
    let mut cur = v;
    for part in attr.split('.') {
        match cur {
            Value::Object(o) => {
                cur = o.get(part).unwrap_or(&Value::Null);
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
    let def = args.first().cloned().unwrap_or(Value::Null);
    let use_or = args.get(1).and_then(|v| v.as_bool()).unwrap_or(false);

    if use_or {
        if is_undefined_value(input)
            || input.is_null()
            || matches!(input, Value::Bool(false))
            || (matches!(input, Value::String(s) if s.is_empty()))
            || input.as_f64().is_some_and(|x| x == 0.0 && !x.is_nan())
        {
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
    let linecount = args
        .first()
        .and_then(|a| {
            a.as_u64()
                .or_else(|| value_to_string(a).parse().ok().map(|n: u64| n))
        })
        .ok_or_else(|| RunjucksError::new("`batch` filter needs a positive chunk size"))?;
    if linecount == 0 {
        return Err(RunjucksError::new("`batch` chunk size must be positive"));
    }
    let linecount = linecount as usize;
    let fill_with = args
        .get(1)
        .cloned()
        .filter(|v| !v.is_null() && !is_undefined_value(v));

    let mut res: Vec<Value> = Vec::new();
    let mut tmp: Vec<Value> = Vec::new();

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
        // SafeString is an object without `length`: `lib.map` yields [].
        return Value::Array(vec![]);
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
    out.push_str(&it.as_str().to_lowercase());
    out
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
    let (attr_opt, start): (Option<String>, f64) = match args.len() {
        0 => (None, 0.0),
        1 => {
            if let Some(f) = as_f64_arg(&args[0]) {
                (None, f)
            } else {
                (Some(value_to_string(&args[0])), 0.0)
            }
        }
        _ => (
            Some(value_to_string(&args[0])),
            as_f64_arg(&args[1]).unwrap_or(0.0),
        ),
    };

    let mapped: Vec<Value> = if let Some(ref key) = attr_opt {
        arr.iter().map(|v| get_attr_value(v, key)).collect()
    } else {
        arr.clone()
    };

    let sum: f64 = mapped.iter().filter_map(as_f64_arg).sum();
    let total = start + sum;
    Ok(
        if total.fract() == 0.0 && total >= i64::MIN as f64 && total <= i64::MAX as f64 {
            json!(total as i64)
        } else {
            json!(total)
        },
    )
}

fn filter_wordcount(input: &Value) -> Result<Value> {
    check_string_method("wordcount", input)?;
    if is_nullish(input) || input == &Value::Bool(false) {
        return Ok(Value::Null);
    }
    let s = value_to_string_raw(input);
    if s.is_empty() {
        // Nunjucks returns `null` when there is no string to match.
        return Ok(Value::Null);
    }
    let n = word_re().find_iter(&s).count();
    Ok(json!(n))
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
    let width = args
        .first()
        .and_then(|a| a.as_u64().or_else(|| value_to_string(a).parse().ok()))
        .unwrap_or(4) as usize;
    let indent_first = args
        .get(1)
        .map(|v| v.as_bool().unwrap_or(!value_to_string(v).is_empty()))
        .unwrap_or(false);

    let sp = " ".repeat(width);
    let lines: Vec<&str> = s.split('\n').collect();
    let mut res = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            res.push('\n');
        }
        if i == 0 && !indent_first {
            res.push_str(line);
        } else {
            res.push_str(&sp);
            res.push_str(line);
        }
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
            out.push_str(&it.as_str().to_lowercase());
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
    let length = args
        .first()
        .and_then(|a| a.as_u64().or_else(|| value_to_string(a).parse().ok()))
        .unwrap_or(255) as usize;
    if s.chars().count() <= length {
        return Ok(copy_safeness(input, s.into_owned()));
    }
    let killwords = args
        .get(1)
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(false);
    let end = args
        .get(2)
        .map(value_to_string)
        .unwrap_or_else(|| "...".to_string());

    let out: String = if killwords {
        s.chars().take(length).collect()
    } else {
        let prefix: String = s.chars().take(length + 1).collect();
        match prefix.rfind(' ') {
            Some(i) if i > 0 => prefix.chars().take(i).collect(),
            _ => s.chars().take(length).collect(),
        }
    };
    Ok(if args.get(2).is_some_and(crate::value::has_unpaired_surrogates) {
        let mut units: Vec<u16> = out.encode_utf16().collect();
        units.extend(crate::value::filter_utf16(&args[2]));
        crate::value::filter_value_from_utf16(&units, is_marked_safe(input))
    } else {
        copy_safeness(input, format!("{out}{end}"))
    })
}

/// Matches Nunjucks `filters.js` `striptags` (including `preserveLinebreaks`).
fn filter_striptags(input: &Value, args: &[Value]) -> Result<Value> {
    check_string_method("striptags", input)?;
    let input = normalized_string_input(input);
    let input = input.as_ref();
    let s = value_to_string_raw(input);
    let stripped = striptags_re().replace_all(&s, "");
    let trimmed_input = stripped.trim();
    let preserve = args
        .first()
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(false);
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

fn filter_urlencode(input: &Value, _args: &[Value]) -> Result<Value> {
    let enc = |v: &Value| encode_uri_component(&crate::value::js_to_string(v));
    let undef = crate::value::undefined_value();
    Ok(match input {
        Value::String(s) => Value::String(encode_uri_component(s)),
        Value::Array(pairs) => {
            // Nunjucks destructures each element (`[_ref2[0], _ref2[1]]`).
            let mut parts = Vec::new();
            for p in pairs {
                let (k, v) = match p {
                    Value::Array(kv) => (
                        kv.first().cloned().unwrap_or_else(|| undef.clone()),
                        kv.get(1).cloned().unwrap_or_else(|| undef.clone()),
                    ),
                    Value::String(st) => {
                        let units = utf16_units(st);
                        (
                            units.first().cloned().unwrap_or_else(|| undef.clone()),
                            units.get(1).cloned().unwrap_or_else(|| undef.clone()),
                        )
                    }
                    _ if is_nullish(p) => return Err(type_error("urlencode")),
                    _ => (undef.clone(), undef.clone()),
                };
                parts.push(format!("{}={}", enc(&k), enc(&v)));
            }
            Value::String(parts.join("&"))
        }
        _ if is_undefined_value(input) => Value::String(String::new()),
        Value::Object(o) if is_marked_safe(input) => {
            let val = o.get(crate::value::RJ_SAFE).cloned().unwrap_or(Value::Null);
            let len = crate::value::js_to_string(&val).encode_utf16().count();
            Value::String(format!(
                "val={}&length={len}",
                enc(&val)
            ))
        }
        Value::Object(o) => {
            let parts: Vec<String> = if !crate::render_common::object_has_js_array_index_key(o) {
                o.iter()
                    .map(|(k, v)| format!("{}={}", encode_uri_component(k), enc(v)))
                    .collect()
            } else {
                crate::render_common::js_ordered_object_keys(o)
                    .into_iter()
                    .map(|k| format!("{}={}", encode_uri_component(k), enc(&o[k])))
                    .collect()
            };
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

fn filter_sort(input: &Value, args: &[Value]) -> Result<Value> {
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

    let mut keys: Vec<Vec<Value>> = arr
        .iter()
        .map(|item| {
            let key = if attr.is_empty() {
                item.clone()
            } else {
                get_attr_value(item, &attr)
            };
            vec![key, item.clone()]
        })
        .collect();

    keys.sort_by(|a, b| {
        let x = &a[0];
        let y = &b[0];
        let mut ord = compare_sort_keys(x, y, case_sensitive);
        if reversed {
            ord = ord.reverse();
        }
        ord
    });

    Ok(Value::Array(
        keys.into_iter().map(|p| p[1].clone()).collect(),
    ))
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
    let is_string = |v: &Value| {
        matches!(v, Value::String(_))
            || crate::value::encoded_output_of(v).is_some()
            || crate::value::surrogate_unit_of(v).is_some()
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
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(false);
    let by_value = args
        .get(1)
        .map(|v| value_to_string(v) == "value")
        .unwrap_or(false);

    let mut pairs: Vec<(String, Value)> = o.iter().map(|(k, v)| (k.clone(), v.clone())).collect();

    pairs.sort_by(|(k1, v1), (k2, v2)| {
        if by_value {
            compare_sort_keys(v1, v2, case_sensitive)
        } else {
            let (mut a, mut b) = (k1.clone(), k2.clone());
            if !case_sensitive {
                a = a.to_lowercase();
                b = b.to_lowercase();
            }
            a.cmp(&b)
        }
    });

    let out: Vec<Value> = pairs
        .into_iter()
        .map(|(k, v)| Value::Array(vec![Value::String(k), v]))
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
    let width = args
        .first()
        .and_then(|a| a.as_u64().or_else(|| value_to_string(a).parse().ok()))
        .unwrap_or(80) as usize;
    // JS `length`: arrays count elements, strings count UTF-16 units.
    let len = match input {
        Value::Array(a) => a.len(),
        _ => s.encode_utf16().count(),
    };
    if len >= width {
        return copy_safeness(input, s.into_owned());
    }
    let spaces = width - len;
    let pre = spaces / 2;
    let post = spaces - pre;
    let sp_pre = " ".repeat(pre);
    let sp_post = " ".repeat(post);
    copy_safeness(input, format!("{sp_pre}{s}{sp_post}"))
}

fn filter_dump(input: &Value, args: &[Value]) -> Value {
    let spaces = args
        .first()
        .and_then(|a| a.as_u64().or_else(|| value_to_string(a).parse().ok()))
        .unwrap_or(0) as usize;
    if is_undefined_value(input) {
        // JSON.stringify(undefined) is `undefined` (not a string); keep it undefined so
        // `throwOnUndefined` rejects it on output and it renders as empty otherwise.
        return crate::value::undefined_value();
    }
    let cleaned = dump_normalize(input);
    let mut s = String::new();
    dump_write(&cleaned, spaces, 0, &mut s);
    Value::String(s)
}

/// Serialize like `JSON.stringify`, keeping SafeString key order (`val`, `length`).
fn dump_write(v: &Value, spaces: usize, depth: usize, out: &mut String) {
    let newline_indent = |out: &mut String, depth: usize| {
        if spaces > 0 {
            out.push('\n');
            for _ in 0..spaces * depth {
                out.push(' ');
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
                dump_write(el, spaces, depth + 1, out);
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
                if spaces > 0 {
                    out.push(' ');
                }
                dump_write(&o[*k], spaces, depth + 1, out);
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
            Ok(Value::Array(utf16_units(&value_to_string_raw(input))))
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
    let slices = args
        .first()
        .and_then(|a| a.as_u64().or_else(|| value_to_string(a).parse().ok()))
        .ok_or_else(|| RunjucksError::new("`slice` filter needs number of slices"))?;
    if slices == 0 {
        return Ok(Value::Array(vec![]));
    }
    let slices = slices as usize;
    let n = arr.len();
    let slice_length = n / slices;
    let extra = n % slices;
    let fill = args.get(1).cloned();

    let is_string = !matches!(input, Value::Array(_));
    let mut res: Vec<Value> = Vec::new();
    let mut offset = 0_usize;
    for i in 0..slices {
        let start = offset + i * slice_length;
        if i < extra {
            offset += 1;
        }
        let end = offset + (i + 1) * slice_length;
        let mut cur: Vec<Value> = arr.get(start..end).unwrap_or(&[]).to_vec();
        if is_string {
            let joined: String = cur.iter().map(crate::value::js_to_string).collect();
            res.push(Value::String(joined));
            continue;
        }
        if i >= extra {
            if let Some(ref f) = fill {
                if crate::render_common::is_truthy(f) {
                    cur.push(f.clone());
                }
            }
        }
        res.push(Value::Array(cur));
    }
    Ok(Value::Array(res))
}

fn filter_selectattr(input: &Value, args: &[Value]) -> Result<Value> {
    let attr = args.first().map(value_to_string).unwrap_or_default();
    let Value::Array(arr) = input else {
        return Err(type_error("selectattr"));
    };
    let out: Vec<Value> = arr
        .iter()
        .filter(|item| is_truthy_filter(&get_attr_value(item, &attr)))
        .cloned()
        .collect();
    Ok(Value::Array(out))
}

fn filter_rejectattr(input: &Value, args: &[Value]) -> Result<Value> {
    let attr = args.first().map(value_to_string).unwrap_or_default();
    let Value::Array(arr) = input else {
        return Err(type_error("rejectattr"));
    };
    let out: Vec<Value> = arr
        .iter()
        .filter(|item| !is_truthy_filter(&get_attr_value(item, &attr)))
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
    let test_name = args
        .first()
        .map(value_to_string)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RunjucksError::new("`select` filter expects a test name"))?;
    let test_args = &args[1..];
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
    let test_name = args
        .first()
        .map(value_to_string)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RunjucksError::new("`reject` filter expects a test name"))?;
    let test_args = &args[1..];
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

fn filter_groupby(input: &Value, args: &[Value]) -> Result<Value> {
    let attr = args
        .first()
        .map(value_to_string)
        .ok_or_else(|| RunjucksError::new("`groupby` filter needs an attribute name"))?;
    if is_nullish(input) || is_marked_safe(input) {
        return Err(type_error("groupby"));
    }
    let owned_units;
    let arr: &[Value] = match input {
        Value::Array(a) => a,
        _ => {
            owned_units = Vec::new();
            &owned_units
        }
    };
    let mut map: Map<String, Value> = Map::new();
    for item in arr {
        let key_v = get_attr_value(item, &attr);
        // Decode only the grouping key; retain the original item and its encoded attributes.
        let key = crate::value::decoded_surrogate_string(&key_v)
            .unwrap_or_else(|| value_to_string(&key_v));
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
    let len = args
        .first()
        .and_then(|a| {
            if a.is_null() || is_undefined_value(a) {
                None
            } else {
                a.as_u64().or_else(|| value_to_string(a).parse().ok())
            }
        })
        .unwrap_or(u64::MAX) as usize;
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
    let mut out = String::new();
    for m in tok_re.find_iter(&s) {
        let word = m.as_str();
        if word.chars().all(|c| c.is_whitespace()) {
            out.push_str(word);
            continue;
        }
        let mat = punc_re.captures(word);
        let possible = mat
            .as_ref()
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .unwrap_or(word);
        let short: String = possible.chars().take(len).collect();

        let linked = if http_re.is_match(possible) {
            format!(r#"<a href="{possible}"{nf}>{short}</a>"#)
        } else if www_re.is_match(possible) {
            format!(r#"<a href="http://{possible}"{nf}>{short}</a>"#)
        } else if email_re.is_match(possible) {
            format!(r#"<a href="mailto:{possible}">{possible}</a>"#)
        } else if tld_re.is_match(possible) {
            format!(r#"<a href="http://{possible}"{nf}>{short}</a>"#)
        } else {
            word.to_string()
        };
        out.push_str(&linked);
    }
    Ok(Value::String(out))
}

/// Nunjucks `replace` (literal substring, optional max count, empty-needle split behavior).
fn filter_replace_nunjucks(input: &Value, args: &[Value]) -> Result<Value> {
    let from_v = args
        .first()
        .ok_or_else(|| RunjucksError::new("replace filter needs from string"))?;
    enum ReplaceNeedle {
        Literal(String),
    }
    if let Some(result) = crate::js_regex::replace_value(None, input, args) {
        return result;
    }
    let needle = match from_v {
        Value::String(s) => ReplaceNeedle::Literal(s.clone()),
        Value::Number(_) => ReplaceNeedle::Literal(value_to_string(from_v)),
        _ => {
            return Ok(input.clone());
        }
    };
    let to = args.get(1).map(value_to_string).unwrap_or_default();
    let max_count = args
        .get(2)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| value_to_string(v).parse().ok())
                .or_else(|| v.as_f64().map(|x| x as i64))
        })
        .unwrap_or(-1_i64);
    let max_rep = if max_count < 0 {
        usize::MAX
    } else {
        max_count as usize
    };

    let hay = match input {
        Value::String(s) => s.clone(),
        Value::Number(_) => value_to_string(input),
        _ if is_marked_safe(input) => value_to_string_raw(input).into_owned(),
        _ => {
            return Ok(input.clone());
        }
    };

    match needle {
        ReplaceNeedle::Literal(from) => {
            if from.is_empty() {
                // Nunjucks / Python: `new + chars.join(new) + new` (no separator before the first char).
                let chs: Vec<char> = hay.chars().collect();
                let mut res = to.clone();
                for (i, ch) in chs.iter().enumerate() {
                    res.push(*ch);
                    if i + 1 < chs.len() {
                        res.push_str(&to);
                    }
                }
                res.push_str(&to);
                return Ok(copy_safeness(input, res));
            }

            let mut pos = 0usize;
            let mut count = 0usize;
            let mut next = hay.find(&from);
            if max_rep == 0 || next.is_none() {
                return Ok(copy_safeness(input, hay));
            }
            let mut out = String::new();
            while let Some(idx) = next {
                if count >= max_rep {
                    break;
                }
                out.push_str(&hay[pos..idx]);
                out.push_str(&to);
                pos = idx + from.len();
                count += 1;
                next = hay[pos..].find(&from).map(|i| i + pos);
            }
            if pos < hay.len() {
                out.push_str(&hay[pos..]);
            }
            Ok(copy_safeness(input, out))
        }
    }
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
            // Structural filters return elements unchanged; keep tagged surrogate units.
            // Structural filters return elements unchanged; keep tagged surrogate units.
            "first" | "last" | "reverse" | "sort" | "list" | "slice" | "batch" | "select"
            | "reject" | "random" => return apply_builtin_plain(env, rng, name, input, args),
            "default" | "d" => return Ok(filter_default(input, args)),
            "dump" => return Ok(filter_dump(input, args)),
            "join" => {
                let sep = args.first().map(value_to_string).unwrap_or_default();
                let attr = args.get(1).map(value_to_string);
                let mut acc: Option<Value> = None;
                for it in items {
                    let piece = match &attr {
                        Some(a) => get_attr_value(it, a),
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
        let decoded: Vec<Value> = items
            .iter()
            .map(|el| match crate::value::decoded_surrogate_string(el) {
                Some(s) => Value::String(s),
                None => el.clone(),
            })
            .collect();
        return apply_builtin(env, rng, name, &Value::Array(decoded), args);
    }
    if crate::value::surrogate_unit_of(input).is_some() {
        match name {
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
        if name == "urlencode" && !is_marked_safe(input) {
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

// Use temporary BMP characters for unpaired UTF-16 units while applying a string filter.
fn apply_filter_preserving_surrogates(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Option<Result<Value>> {
    use std::collections::{HashMap, HashSet};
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
    if !matches!(needle, Value::String(_) | Value::Number(_))
        && !is_internal_filter_string(needle)
    {
        let decoded: Vec<Value> = args.iter().map(decode_filter_string_arg).collect();
        return filter_replace_nunjucks(input, &decoded);
    }
    let to = args.get(1).map(crate::value::filter_utf16).unwrap_or_default();
    let max_count = args
        .get(2)
        .and_then(|v| {
            let v = decode_filter_string_arg(v);
            v.as_i64()
                .or_else(|| value_to_string(&v).parse().ok())
                .or_else(|| v.as_f64().map(|x| x as i64))
        })
        .unwrap_or(-1);
    let limit = if max_count < 0 { usize::MAX } else { max_count as usize };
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

pub fn apply_builtin(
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
                    crate::value::decode_custom_filter_value(input.clone())
                } else {
                    input.clone()
                };
                let args: Vec<Value> = args
                    .iter()
                    .cloned()
                    .map(crate::value::decode_custom_filter_value)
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

        if !custom && args.iter().any(crate::value::has_unpaired_surrogates) {
            if name == "join" {
                if let Value::Array(items) = input {
                    let sep = args.first().cloned().unwrap_or(Value::String(String::new()));
                    let attr = args.get(1).map(|v| value_to_string(&decode_filter_string_arg(v)));
                    let mut acc: Option<Value> = None;
                    for it in items {
                        let piece = match &attr {
                            Some(a) => get_attr_value(it, a),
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
        // Batch stores its fill value unchanged.
        if !custom && name == "batch" && args.len() > 1 {
            decoded[1] = args[1].clone();
        }
        return apply_builtin_dispatch(env, rng, name, input, &decoded);
    }
    apply_builtin_dispatch(env, rng, name, input, args)
}

fn apply_builtin_dispatch(
    env: &Environment,
    rng: &mut impl Rng,
    name: &str,
    input: &Value,
    args: &[Value],
) -> Result<Value> {
    // join(sep, attribute) reads values stored inside object elements.
    let joined_attribute_is_encoded = name == "join"
        && args.len() > 1
        && !SKIP_SURROGATE.with(|f| f.get())
        && match input {
            Value::Array(items) => {
                let attr = value_to_string(&args[1]);
                items
                    .iter()
                    .any(|item| crate::value::carries_surrogates(&get_attr_value(item, &attr)))
            }
            _ => false,
        };
    if !SKIP_SURROGATE.with(|f| f.get())
        && (crate::value::carries_surrogates(input) || joined_attribute_is_encoded)
        && env.custom_filters.get(name).is_none()
    {
        return apply_surrogate_filter(env, rng, name, input, args);
    }
    if matches!(input, Value::Array(_)) && crate::value::carries_surrogates(input) {
        if let Some(f) = env.custom_filters.get(name) {
            let decoded = crate::value::decode_custom_filter_value(input.clone());
            return f(&decoded, args);
        }
    }
    if let Value::Object(obj) = input {
        if crate::value::encoded_output_of(input).is_none()
            && crate::value::surrogate_unit_of(input).is_none()
        {
            if let Some(f) = env.custom_filters.get(name) {
                if obj.values().any(crate::value::contains_internal_encoding) {
                    let decoded = crate::value::decode_custom_filter_value(input.clone());
                    return f(&decoded, args);
                }
            }
        }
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
            let sep = args.first().map(value_to_string).unwrap_or_default();
            let attr = args.get(1).map(value_to_string);
            let Value::Array(items) = input else {
                return Err(type_error("join"));
            };
            let mut s = String::new();
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    s.push_str(&sep);
                }
                let piece = if let Some(ref a) = attr {
                    get_attr_value(it, a)
                } else {
                    it.clone()
                };
                s.push_str(&value_to_string(&piece));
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
            let prec = args
                .first()
                .and_then(|a| a.as_i64().or_else(|| value_to_string(a).parse().ok()))
                .unwrap_or(0_i64);
            let method = args.get(1).map(value_to_string).unwrap_or_default();
            let factor = 10_f64.powi(prec as i32);
            let r = match method.as_str() {
                "ceil" => (n * factor).ceil() / factor,
                "floor" => (n * factor).floor() / factor,
                _ => js_style_round(n, prec),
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
        "sort" => filter_sort(input, args),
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
        "groupby" => filter_groupby(input, args),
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
