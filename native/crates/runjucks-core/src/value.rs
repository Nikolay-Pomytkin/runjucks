//! JSON [`serde_json::Value`] to display string for template output.
//!
//! Also defines internal runtime markers: Nunjucks-style **safe** strings
//! ([`RJ_SAFE`]) and **undefined** ([`RJ_UNDEFINED`]) for lookup and `default` filter parity.

use serde_json::{json, Map, Value};
use std::borrow::Cow;

/// Object key for HTML-safe output: not re-escaped when [`crate::Environment::autoescape`] is on.
pub const RJ_SAFE: &str = "__runjucks_safe";

/// Sentinel for “JavaScript `undefined`” (distinct from JSON `null`). Used when a name is not bound
/// in context or globals, and for `default` filter two-argument semantics.
pub const RJ_UNDEFINED: &str = "__runjucks_undefined";

/// Object marker for `r/…/…` regex literals (`.test(string)` in [`crate::renderer`]).
pub const RJ_REGEXP: &str = "__runjucks_regexp";

/// Marker for a template macro referenced as a value (`{% set s = m %}`, imported namespaces).
/// Shape: `{ "__runjucks_macro_ref": <index into RenderState::macro_refs> }`.
pub const RJ_MACRO_REF: &str = "__runjucks_macro_ref";

/// Marker for an imported module namespace (`{% import "x" as ns %}`).
/// Shape: `{ "__runjucks_module_ns": <index into RenderState::module_namespaces> }`.
pub const RJ_MODULE_NS: &str = "__runjucks_module_ns";

fn marker_index(v: &Value, key: &str) -> Option<usize> {
    match v {
        Value::Object(o) if o.len() == 1 => o.get(key).and_then(|x| x.as_u64()).map(|x| x as usize),
        _ => None,
    }
}

/// Index of the macro reference stored in `v`, if `v` is a macro marker.
pub fn macro_ref_index(v: &Value) -> Option<usize> {
    marker_index(v, RJ_MACRO_REF)
}

/// Index of the module namespace stored in `v`, if `v` is a namespace marker.
pub fn module_ns_index(v: &Value) -> Option<usize> {
    marker_index(v, RJ_MODULE_NS)
}

fn marker_value(key: &str, idx: usize) -> Value {
    let mut m = Map::new();
    m.insert(key.to_string(), Value::from(idx as u64));
    Value::Object(m)
}

/// Builds a macro reference marker.
pub fn macro_ref_value(idx: usize) -> Value {
    marker_value(RJ_MACRO_REF, idx)
}

/// Builds a module namespace marker.
pub fn module_ns_value(idx: usize) -> Value {
    marker_value(RJ_MODULE_NS, idx)
}

/// `true` if `v` is a macro reference or module namespace marker.
pub fn is_macro_marker(v: &Value) -> bool {
    macro_ref_index(v).is_some() || module_ns_index(v).is_some()
}

/// Marker for JavaScript `NaN` / `±Infinity`, which JSON cannot represent.
/// Shape: `{ "__runjucks_nonfinite": "nan" | "inf" | "-inf" }`.
pub const RJ_NONFINITE: &str = "__runjucks_nonfinite";

/// Marker for a non-global `String.prototype.match` result, which is an array with
/// own `index`, `input`, and `groups` properties.
/// Shape: `{ "__runjucks_match": [items...], "index": n, "input": s, "groups": ... }`.
pub const RJ_MATCH: &str = "__runjucks_match";

/// Reference-identity tag for objects (including array-like wrappers), preserved by clones so
/// values copied into containers or re-read from bindings still compare equal by identity.
pub const RJ_RID: &str = "__runjucks_rid";
// Separate key: a tagged empty object must remain a real array element.
pub const RJ_ARRAY_RID: &str = "__runjucks_array_rid";

// Tagged values can move between threads, so identities must be process-wide.
static NEXT_RID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// True for the internal identity-tag key, which is not an observable property.
#[inline]
pub fn is_rid_key(k: &str) -> bool {
    k == RJ_RID || k == RJ_ARRAY_RID
}

/// Number of observable own keys of an object (excluding the identity tag).
pub fn visible_key_count(o: &Map<String, Value>) -> usize {
    o.len() - usize::from(o.contains_key(RJ_RID))
}

pub fn fresh_rid() -> u64 {
    NEXT_RID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn rid_marker(n: u64) -> Value {
    let mut m = Map::new();
    m.insert(RJ_ARRAY_RID.to_string(), Value::Number(n.into()));
    Value::Object(m)
}

fn is_rid_marker(v: &Value) -> bool {
    matches!(v, Value::Object(o) if o.len() == 1 && o.contains_key(RJ_ARRAY_RID))
}

/// Identity tag of an array, object, or array-like wrapper, if it has one.
pub fn ref_id(v: &Value) -> Option<u64> {
    match v {
        Value::Array(a) => a
            .last()
            .filter(|x| is_rid_marker(x))
            .and_then(|x| x.get(RJ_ARRAY_RID))
            .and_then(Value::as_u64),
        Value::Object(o) => o.get(RJ_RID).and_then(Value::as_u64),
        _ => None,
    }
}

/// Elements of an array, excluding its trailing identity tag.
#[inline]
pub fn array_elems(a: &[Value]) -> &[Value] {
    match a.last() {
        Some(x) if is_rid_marker(x) => &a[..a.len() - 1],
        _ => a,
    }
}

/// Owned copy of an array's elements, excluding its identity tag.
pub fn array_elems_owned(a: &[Value]) -> Vec<Value> {
    array_elems(a).to_vec()
}

fn is_primitive_marker(o: &Map<String, Value>) -> bool {
    o.contains_key(RJ_UNDEFINED)
        || o.contains_key(RJ_NONFINITE)
        || o.contains_key(RJ_UTF16)
        || (o.len() == 1
            && (o.contains_key(RJ_MACRO_REF) || o.contains_key(RJ_MODULE_NS)))
}

fn tag_object(o: &mut Map<String, Value>) {
    if !is_primitive_marker(o) && !o.contains_key(RJ_RID) {
        o.insert(RJ_RID.to_string(), Value::Number(fresh_rid().into()));
    }
}

pub(crate) fn root_needs_identity(v: &Value) -> bool {
    match v {
        Value::Array(a) => !a.last().is_some_and(is_rid_marker),
        Value::Object(o) => !is_primitive_marker(o) && !o.contains_key(RJ_RID),
        _ => false,
    }
}

/// Give every untagged object reachable from the context a fresh identity tag.
pub fn tag_refs(v: &mut Value) {
    match v {
        Value::Array(a) => {
            let tagged = a.last().is_some_and(is_rid_marker);
            let end = if tagged { a.len() - 1 } else { a.len() };
            for el in &mut a[..end] {
                tag_refs(el);
            }
            if !tagged {
                a.push(rid_marker(fresh_rid()));
            }
        }
        Value::Object(o) => {
            let internal_array = o.contains_key(RJ_MATCH) || o.contains_key(RJ_UTF16);
            for (k, val) in o.iter_mut() {
                if k == RJ_RID {
                    continue;
                }
                if internal_array && (k == RJ_MATCH || k == RJ_UTF16) {
                    // Internal payload arrays are not JS arrays; tag their children only.
                    if let Value::Array(items) = val {
                        for el in items.iter_mut() {
                            tag_refs(el);
                        }
                    }
                    continue;
                }
                tag_refs(val);
            }
            tag_object(o);
        }
        _ => {}
    }
}

/// Give a freshly built array or object (whose children are already tagged) its own identity.
pub fn tag_new_ref(v: &mut Value) {
    match v {
        Value::Object(o) => tag_object(o),
        Value::Array(a) => {
            if !a.last().is_some_and(is_rid_marker) {
                a.push(rid_marker(fresh_rid()));
            }
        }
        _ => {}
    }
}

/// Structural equality that ignores internal identity tags.
pub fn eq_ignoring_rid(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            let (x, y) = (array_elems(x), array_elems(y));
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| eq_ignoring_rid(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            let xn = x.keys().filter(|k| !is_rid_key(k)).count();
            let yn = y.keys().filter(|k| !is_rid_key(k)).count();
            xn == yn
                && x.iter()
                    .filter(|(k, _)| !is_rid_key(k))
                    .all(|(k, v)| y.get(k).is_some_and(|w| eq_ignoring_rid(v, w)))
        }
        _ => a == b,
    }
}

#[doc(hidden)]
pub fn with_value_stack<R>(f: impl FnOnce() -> R) -> R {
    crate::stack_guard::grow(f)
}

/// Restore the identity of an input that a callback returned by reference.
/// Child references must be restored before calling this on their parent.
pub fn restore_callback_identity(result: &mut Value, original: &Value) {
    let Some(id) = ref_id(original) else {
        return;
    };
    if let (Some(items), Value::Array(a)) = (match_items(original), &*result) {
        let a = array_elems(a);
        if a == items {
            *result = original.clone();
            return;
        }
        if let Value::Array(a) = result {
            let len = array_elems(a).len();
            a.truncate(len);
            a.push(rid_marker(id));
        }
        return;
    }
    match result {
        Value::Array(a) if original.is_array() => {
            let len = array_elems(a).len();
            a.truncate(len);
            a.push(rid_marker(id));
        }
        Value::Object(o) if original.is_object() && !is_primitive_marker(o) => {
            o.insert(RJ_RID.to_string(), Value::Number(id.into()));
        }
        _ => {}
    }
}

/// Remove internal identity tags recursively before a value leaves the engine
/// (for example, as an argument to a registered JS callback).
pub fn strip_identity_tags(v: &mut Value) {
    match v {
        Value::Array(a) => {
            if a.last().is_some_and(is_rid_marker) {
                a.pop();
            }
            for el in a.iter_mut() {
                strip_identity_tags(el);
            }
        }
        Value::Object(o) => {
            o.remove(RJ_RID);
            for val in o.values_mut() {
                strip_identity_tags(val);
            }
        }
        _ => {}
    }
}

/// Marker for a string value that contains unpaired UTF-16 surrogate code units,
/// which a Rust `String` cannot hold. Shape: `{ "__runjucks_utf16": [code units...] }`.
pub const RJ_UTF16: &str = "__runjucks_utf16";

pub fn utf16_units_value(v: &Value) -> Option<Vec<u16>> {
    let Value::Object(o) = v else {
        return None;
    };
    let arr = o.get(RJ_UTF16)?.as_array()?;
    Some(arr.iter().filter_map(|x| x.as_u64().map(|n| n as u16)).collect())
}

pub fn is_utf16_string(v: &Value) -> bool {
    utf16_units_value(v).is_some()
}

/// Build a string value, preserving unpaired surrogates in a wrapper when needed.
pub fn string_from_utf16(units: &[u16]) -> Value {
    match String::from_utf16(units) {
        Ok(s) => Value::String(s),
        Err(_) => {
            let mut m = Map::new();
            m.insert(
                RJ_UTF16.to_string(),
                Value::Array(units.iter().map(|u| Value::Number((*u as u64).into())).collect()),
            );
            Value::Object(m)
        }
    }
}

/// Apply a case transformation to valid segments and preserve unpaired surrogates.
pub(crate) fn transform_utf16(units: &[u16], mut f: impl FnMut(&str) -> String) -> Vec<u16> {
    if let Ok(s) = String::from_utf16(units) {
        return f(&s).encode_utf16().collect();
    }
    let mut out = Vec::with_capacity(units.len());
    let mut segment = String::new();
    for c in char::decode_utf16(units.iter().copied()) {
        match c {
            Ok(c) => segment.push(c),
            Err(e) => {
                if !segment.is_empty() {
                    out.extend(f(&segment).encode_utf16());
                    segment.clear();
                }
                out.push(e.unpaired_surrogate());
            }
        }
    }
    if !segment.is_empty() {
        out.extend(f(&segment).encode_utf16());
    }
    out
}

pub(crate) fn trim_utf16(
    mut units: &[u16],
    start: bool,
    end: bool,
    whitespace: impl Fn(char) -> bool,
) -> &[u16] {
    let ws = |u: &u16| char::from_u32(*u as u32).is_some_and(&whitespace);
    if start {
        while units.first().is_some_and(ws) {
            units = &units[1..];
        }
    }
    if end {
        while units.last().is_some_and(ws) {
            units = &units[..units.len() - 1];
        }
    }
    units
}

/// UTF-16 code units of a string, safe string, or surrogate wrapper.
pub fn value_utf16_units(v: &Value) -> Option<Vec<u16>> {
    if let Some(u) = utf16_units_value(v) {
        return Some(u);
    }
    match v {
        Value::String(s) => Some(s.encode_utf16().collect()),
        _ if is_marked_safe(v) => Some(value_to_string_raw(v).encode_utf16().collect()),
        _ => None,
    }
}

/// Items of a match-result wrapper, if `v` is one.
pub fn match_items(v: &Value) -> Option<&[Value]> {
    match v {
        Value::Object(o) => o.get(RJ_MATCH).and_then(Value::as_array).map(Vec::as_slice),
        _ => None,
    }
}

/// Array elements, including non-global match results.
pub fn array_like(v: &Value) -> Option<&[Value]> {
    match v {
        Value::Array(a) => Some(array_elems(a)),
        _ => match_items(v),
    }
}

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
    m.insert(RJ_RID.to_string(), Value::Number(fresh_rid().into()));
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
            if is_undefined_value(v) || is_macro_marker(v) {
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
        // Whole-number floats (`1.0`) print like JS `String(1.0)` → "1"; `serde_json` keeps
        // the `.0`. Only floats reach here with a fractional marker, and JS switches to
        // exponential notation at 1e21 (which `serde_json` already does).
        if n.as_i64().is_none() && n.as_u64().is_none() && f.is_finite() && f.fract() == 0.0 {
            if f == 0.0 {
                return "0".to_string();
            }
            if a < 1e21 {
                return format!("{f}");
            }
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
    crate::stack_guard::grow(|| push_js_to_string_deep(out, v))
}

fn push_js_to_string_deep(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&js_number_to_string(n)),
        Value::String(s) => out.push_str(s),
        Value::Array(a) => push_js_array_join(out, array_elems(a)),
        Value::Object(o) => {
            if o.get(RJ_UNDEFINED) == Some(&Value::Bool(true)) {
                out.push_str("undefined");
                return;
            }
            if is_macro_marker(v) {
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
                out.push_str(&crate::js_regex::source(&p));
                out.push('/');
                out.push_str(&crate::js_regex::canonical_flags(&f));
                return;
            }
            if is_function_marker(o) {
                return;
            }
            if let Some(items) = o.get(RJ_MATCH).and_then(Value::as_array) {
                push_js_array_join(out, items);
                return;
            }
            if let Some(units) = o.get(RJ_UTF16).and_then(Value::as_array) {
                let units: Vec<u16> = units.iter().filter_map(|x| x.as_u64().map(|n| n as u16)).collect();
                out.push_str(&String::from_utf16_lossy(&units));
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
    if v.is_null() || is_undefined_value(v) || is_macro_marker(v) {
        return String::new();
    }
    js_to_string(v)
}

/// Maximum container nesting allowed for values constructed by list and dictionary literals.
/// Standard serde_json::Value operations (clone, compare, serialize, drop) recurse with depth.
pub(crate) const MAX_LITERAL_NESTING: usize = 128;

/// Returns a list or dictionary literal, or a normal error if it exceeds the nesting limit.
/// Rejected values are dismantled iteratively so returning the error cannot overflow the stack.
pub(crate) fn checked_literal(value: Value) -> crate::errors::Result<Value> {
    // Most literals contain only scalars; avoid recursive work for those.
    let scalar_only = match &value {
        Value::Array(items) => !items.iter().any(|v| v.is_array() || v.is_object()),
        Value::Object(map) => !map.values().any(|v| v.is_array() || v.is_object()),
        _ => true,
    };
    if scalar_only || crate::stack_guard::grow(|| within_literal_depth(&value, 1)) {
        return Ok(value);
    }
    drop_value_iteratively(value);
    Err(crate::errors::RunjucksError::new(format!(
        "list or dictionary nesting exceeds the maximum depth of {MAX_LITERAL_NESTING}"
    )))
}

fn within_literal_depth(value: &Value, depth: usize) -> bool {
    if depth > MAX_LITERAL_NESTING {
        return false;
    }
    match value {
        Value::Array(items) => array_elems(items)
            .iter()
            .all(|v| !(v.is_array() || v.is_object()) || within_literal_depth(v, depth + 1)),
        Value::Object(map) => map
            .values()
            .all(|v| !(v.is_array() || v.is_object()) || within_literal_depth(v, depth + 1)),
        _ => true,
    }
}

fn drop_value_iteratively(value: Value) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => {
                pending.extend(items.into_iter().filter(|v| v.is_array() || v.is_object()))
            }
            Value::Object(map) => {
                pending.extend(map.into_values().filter(|v| v.is_array() || v.is_object()))
            }
            _ => {}
        }
    }
}
