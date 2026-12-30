//! JSON [`serde_json::Value`] to display string for template output.
//!
//! Also defines internal runtime markers: Nunjucks-style **safe** strings
//! ([`RJ_SAFE`]) and **undefined** ([`RJ_UNDEFINED`]) for lookup and `default` filter parity.

use serde_json::{json, Map, Value};
use std::borrow::Cow;


const SURROGATE_MARK_BASE: u32 = 0xE000;

pub fn utf16_unit_string(unit: u16) -> String {
    if (0xD800..=0xDFFF).contains(&unit) {
        let marker = char::from_u32(SURROGATE_MARK_BASE + (unit as u32 - 0xD800)).unwrap();
        marker.to_string()
    } else {
        char::from_u32(unit as u32).unwrap().to_string()
    }
}

fn surrogate_from_marker(c: char) -> Option<u16> {
    let n = c as u32;
    if (SURROGATE_MARK_BASE..SURROGATE_MARK_BASE + 0x800).contains(&n) {
        Some(0xD800 + (n - SURROGATE_MARK_BASE) as u16)
    } else {
        None
    }
}

pub fn decode_surrogate_markers(s: String) -> String {
    if !s.chars().any(|c| surrogate_from_marker(c).is_some()) {
        return s;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some(unit) = surrogate_from_marker(chars[i]) {
            if (0xD800..=0xDBFF).contains(&unit) {
                if let Some(next) = chars.get(i + 1).copied().and_then(surrogate_from_marker) {
                    if (0xDC00..=0xDFFF).contains(&next) {
                        let cp = 0x10000 + (((unit as u32 - 0xD800) << 10) | (next as u32 - 0xDC00));
                        out.push(char::from_u32(cp).unwrap());
                        i += 2;
                        continue;
                    }
                }
            }
            out.push('\u{FFFD}');
            i += 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Object key for HTML-safe output: not re-escaped when [`crate::Environment::autoescape`] is on.
pub const RJ_SAFE: &str = "__runjucks_safe";

/// Sentinel for “JavaScript `undefined`” (distinct from JSON `null`). Used when a name is not bound
/// in context or globals, and for `default` filter two-argument semantics.
pub const RJ_UNDEFINED: &str = "__runjucks_undefined";

/// Object marker for `r/…/…` regex literals (`.test(string)` in [`crate::renderer`]).
pub const RJ_REGEXP: &str = "__runjucks_regexp";

/// Marker for JavaScript `NaN` / `±Infinity`, which JSON cannot represent.
/// Shape: `{ "__runjucks_nonfinite": "nan" | "inf" | "-inf" }`.
pub const RJ_NONFINITE: &str = "__runjucks_nonfinite";

/// `true` if `v` is a [`mark_safe`] wrapper.
pub fn is_marked_safe(v: &Value) -> bool {
    matches!(
        v,
        Value::Object(o) if o.get(RJ_SAFE).and_then(|x| x.as_str()).is_some()
    )
}

/// `true` if `v` is the internal undefined sentinel ([`undefined_value`]).
pub fn is_undefined_value(v: &Value) -> bool {
    matches!(
        v,
        Value::Object(o) if o.get(RJ_UNDEFINED) == Some(&Value::Bool(true))
    )
}

/// `true` if `v` is a regex literal value (`r/…/…`).
pub fn is_regexp_value(v: &Value) -> bool {
    matches!(
        v,
        Value::Object(o) if o.get(RJ_REGEXP).and_then(|x| x.as_bool()) == Some(true)
    )
}

/// Pattern and flags strings for [`is_regexp_value`] objects.
pub fn regexp_pattern_flags(v: &Value) -> Option<(String, String)> {
    let Value::Object(o) = v else {
        return None;
    };
    if o.get(RJ_REGEXP).and_then(|x| x.as_bool()) != Some(true) {
        return None;
    }
    let p = o.get("pattern").and_then(|x| x.as_str())?;
    let f = o.get("flags").and_then(|x| x.as_str()).unwrap_or("");
    Some((p.to_string(), f.to_string()))
}

/// Nunjucks `undefined`-like value for unbound names.
pub fn undefined_value() -> Value {
    json!({ RJ_UNDEFINED: true })
}

fn safe_payload(v: &Value) -> Option<&str> {
    match v {
        Value::Object(o) => o.get(RJ_SAFE).and_then(|x| x.as_str()),
        _ => None,
    }
}

/// Wrap a string so autoescape does not re-encode it (Nunjucks `markSafe`).
pub fn mark_safe(s: String) -> Value {
    let mut m = Map::new();
    m.insert(RJ_SAFE.to_string(), Value::String(s));
    Value::Object(m)
}

/// Converts a JSON value to its default string form for template output.
///
/// | Variant | Output |
/// |---------|--------|
/// | [`RJ_UNDEFINED`] sentinel | Empty string |
/// | [`RJ_SAFE`] wrapper | Inner string |
/// | [`Value::Null`] | Empty string |
/// | [`Value::Bool`] | `"true"` or `"false"` |
/// | [`Value::Number`] | Default numeric string |
/// | [`Value::String`] | Cloned |
/// | [`Value::Array`] | Comma-joined elements (JS `Array.prototype.toString`)
/// | plain [`Value::Object`] | `"[object Object]"`

pub fn value_to_string(v: &Value) -> String {
    js_output_string(v)
}

/// Appends `v`'s display form directly into `out`, HTML-escaping when `autoescape` is true
/// and `v` is not marked safe. Avoids intermediate `String` allocations for primitives and strings.
#[inline]
pub fn push_value_for_output(out: &mut String, v: &Value, autoescape: bool) {
    match v {
        Value::Null => {}
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&js_number_to_string(n)),
        Value::String(s) => {
            if autoescape {
                crate::filters::push_escaped_html(out, s);
            } else {
                out.push_str(s);
            }
        }
        Value::Array(_) | Value::Object(_) => {
            if is_undefined_value(v) {
                return;
            }
            if let Some(safe_s) = safe_payload(v) {
                out.push_str(safe_s);
                return;
            }
            if !autoescape {
                push_js_to_string(out, v);
                return;
            }
            let s = js_to_string(v);
            crate::filters::push_escaped_html(out, &s);
        }
    }
}

/// Raw string content for escaping (unwraps safe; undefined → empty).
pub fn value_to_string_raw(v: &Value) -> Cow<'_, str> {
    if is_undefined_value(v) {
        return Cow::Borrowed("");
    }
    if let Some(s) = safe_payload(v) {
        return Cow::Borrowed(s);
    }
    match v {
        Value::Null => Cow::Borrowed(""),
        Value::Bool(b) => Cow::Owned(b.to_string()),
        Value::Number(n) => Cow::Owned(js_number_to_string(n)),
        Value::String(s) => Cow::Borrowed(s.as_str()),
        Value::Array(_) | Value::Object(_) => Cow::Owned(js_to_string(v)),
    }
}

/// JavaScript non-finite number kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonFinite {
    Nan,
    Inf,
    NegInf,
}

/// `Some` if `v` is a NaN / ±Infinity marker.
pub fn nonfinite_kind(v: &Value) -> Option<NonFinite> {
    let Value::Object(o) = v else {
        return None;
    };
    match o.get(RJ_NONFINITE)?.as_str()? {
        "nan" => Some(NonFinite::Nan),
        "inf" => Some(NonFinite::Inf),
        "-inf" => Some(NonFinite::NegInf),
        _ => None,
    }
}

/// Numeric value of a NaN / ±Infinity marker.
pub fn nonfinite_f64(k: NonFinite) -> f64 {
    match k {
        NonFinite::Nan => f64::NAN,
        NonFinite::Inf => f64::INFINITY,
        NonFinite::NegInf => f64::NEG_INFINITY,
    }
}

/// Build a marker for a non-finite float, or `None` for finite floats.
pub fn nonfinite_value(x: f64) -> Option<Value> {
    if x.is_nan() {
        Some(json!({ RJ_NONFINITE: "nan" }))
    } else if x.is_infinite() {
        Some(json!({ RJ_NONFINITE: if x > 0.0 { "inf" } else { "-inf" } }))
    } else {
        None
    }
}

/// JavaScript `Number.prototype.toString` formatting (differs from `serde_json` for
/// `1e-6 <= |x| < 1e-5`, which JS prints in decimal form).
pub fn js_number_to_string(n: &serde_json::Number) -> String {
    if let Some(f) = n.as_f64() {
        let a = f.abs();
        if f.is_finite() && (1e-6..1e-5).contains(&a) {
            return format!("{f}");
        }
    }
    n.to_string()
}

fn nonfinite_str(k: NonFinite) -> &'static str {
    match k {
        NonFinite::Nan => "NaN",
        NonFinite::Inf => "Infinity",
        NonFinite::NegInf => "-Infinity",
    }
}

fn is_function_marker(o: &Map<String, Value>) -> bool {
    o.contains_key(crate::globals::RJ_BUILTIN)
        || (o.len() == 1 && o.get(crate::globals::RJ_CALLABLE) == Some(&Value::Bool(true)))
        || o.contains_key(crate::globals::RJ_JOINER)
}

/// JavaScript `ToString` for template values (Nunjucks `~`, `+` with strings, `Array#join`, …).
///
/// `undefined` → `"undefined"`, `null` → `"null"`, arrays → comma-joined elements
/// (`null`/`undefined` elements → empty), plain objects → `"[object Object]"`.
pub fn js_to_string(v: &Value) -> String {
    let mut out = String::new();
    push_js_to_string(&mut out, v);
    out
}

/// Append [`js_to_string`] to `out`.
pub fn push_js_to_string(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&js_number_to_string(n)),
        Value::String(s) => out.push_str(s),
        Value::Array(a) => push_js_array_join(out, a),
        Value::Object(o) => {
            if o.get(RJ_UNDEFINED) == Some(&Value::Bool(true)) {
                out.push_str("undefined");
                return;
            }
            if let Some(k) = nonfinite_kind(v) {
                out.push_str(nonfinite_str(k));
                return;
            }
            if let Some(safe_s) = o.get(RJ_SAFE).and_then(|x| x.as_str()) {
                out.push_str(safe_s);
                return;
            }
            if let Some((p, f)) = regexp_pattern_flags(v) {
                out.push('/');
                out.push_str(&p);
                out.push('/');
                out.push_str(&f);
                return;
            }
            if is_function_marker(o) {
                return;
            }
            out.push_str("[object Object]");
        }
    }
}

/// `Array.prototype.join(",")` semantics: `null` / `undefined` elements stringify to empty.
fn push_js_array_join(out: &mut String, a: &[Value]) {
    for (i, el) in a.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if el.is_null() || is_undefined_value(el) {
            continue;
        }
        push_js_to_string(out, el);
    }
}

/// String form used when a value is written to template output: like [`js_to_string`],
/// except `undefined` and `null` render as empty (Nunjucks `suppressValue`).
pub fn js_output_string(v: &Value) -> String {
    if v.is_null() || is_undefined_value(v) {
        return String::new();
    }
    js_to_string(v)
}
