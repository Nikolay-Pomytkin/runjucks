//! JSON [`serde_json::Value`] to display string for template output.
//!
//! Also defines internal runtime markers: Nunjucks-style **safe** strings
//! ([`RJ_SAFE`]) and **undefined** ([`RJ_UNDEFINED`]) for lookup and `default` filter parity.

use serde_json::{json, Map, Value};
use std::borrow::Cow;

/// Object key for HTML-safe output: not re-escaped when [`crate::Environment::autoescape`] is on.

/// Prefix shared by every internal runtime marker key.
pub const RJ_INTERNAL_PREFIX: &str = "__runjucks_";
/// Stored form of a user key that starts with the internal prefix.
///
/// User objects may legitimately contain keys such as __runjucks_user or even
/// __runjucks_safe. Those keys are stored escaped so they are never mistaken for
/// internal metadata, and unescaped whenever keys are exposed to templates.
pub const RJ_ESCAPED_USER_KEY: &str = "__runjucks_u:";

/// Stored key for a user-provided object key.
pub fn escape_user_key(key: &str) -> std::borrow::Cow<'_, str> {
    if key.starts_with(RJ_INTERNAL_PREFIX) {
        std::borrow::Cow::Owned(format!("{RJ_ESCAPED_USER_KEY}{key}"))
    } else {
        std::borrow::Cow::Borrowed(key)
    }
}

/// User-visible key for a stored object key.
pub fn public_key(key: &str) -> &str {
    key.strip_prefix(RJ_ESCAPED_USER_KEY).unwrap_or(key)
}

/// True for internal runtime metadata keys, which templates never observe.
pub fn is_internal_key(key: &str) -> bool {
    key.starts_with(RJ_INTERNAL_PREFIX) && !key.starts_with(RJ_ESCAPED_USER_KEY)
}

fn is_internal_marker_object(o: &Map<String, Value>) -> bool {
    o.keys().any(|k| is_internal_key(k))
}

/// Looks up a user-visible property name on a stored object.
pub fn user_property<'a>(o: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    if key.starts_with(RJ_INTERNAL_PREFIX) {
        let escaped = format!("{RJ_ESCAPED_USER_KEY}{key}");
        if let Some(v) = o.get(&escaped) {
            return Some(v);
        }
        // Raw keys only occur for objects built outside JS conversion.
        return o.get(key).filter(|_| !is_internal_marker_object(o));
    }
    o.get(key)
}

/// True if a stored object has a user-visible property name.
pub fn has_user_property(o: &Map<String, Value>, key: &str) -> bool {
    user_property(o, key).is_some()
}

/// Escapes user keys that collide with the internal prefix, recursively.
pub fn escape_user_keys(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(escape_user_keys),
        Value::Object(o) => {
            for val in o.values_mut() {
                escape_user_keys(val);
            }
            if o.keys().any(|k| k.starts_with(RJ_INTERNAL_PREFIX)) {
                let old = std::mem::take(o);
                for (k, val) in old {
                    o.insert(escape_user_key(&k).into_owned(), val);
                }
            }
        }
        _ => {}
    }
}

/// Restores user keys escaped by escape_user_keys, recursively.
pub fn unescape_user_keys(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(unescape_user_keys),
        Value::Object(o) => {
            for val in o.values_mut() {
                unescape_user_keys(val);
            }
            if o.keys().any(|k| k.starts_with(RJ_ESCAPED_USER_KEY)) {
                let old = std::mem::take(o);
                for (k, val) in old {
                    o.insert(public_key(&k).to_string(), val);
                }
            }
        }
        _ => {}
    }
}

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

/// Marker for a boxed primitive (`new String`, `new Number`, `new Boolean`) passed in the
/// render context. Boxed primitives are objects, so they are always truthy, but they coerce
/// to their primitive value for output, `dump`, arithmetic and comparisons.
/// Shape: `{ "__runjucks_boxed": <primitive | non-finite marker> }`.
pub const RJ_BOXED: &str = "__runjucks_boxed";

/// The primitive value inside a boxed-primitive marker.
/// Boxed Boolean whose own `valueOf` differs from its internal slot: the value that
/// ordinary coercion (display) sees. dump uses the internal slot instead.
pub const RJ_BOXED_DISPLAY: &str = "__runjucks_boxed_display";

pub fn boxed_primitive(v: &Value) -> Option<&Value> {
    if let Value::Object(o) = v {
        if let Some(d) = o.get(RJ_BOXED_DISPLAY) {
            return Some(d);
        }
    }
    match v {
        Value::Object(o) => o.get(RJ_BOXED),
        _ => None,
    }
}

/// Wraps a primitive (or non-finite marker) as a boxed-primitive marker.
pub fn mark_boxed(inner: Value) -> Value {
    let mut m = Map::new();
    m.insert(RJ_BOXED.to_string(), inner);
    Value::Object(m)
}

/// Internal marker for a JS Date passed in the render context.
/// Shape: { "__runjucks_date": Date.prototype.toString(), "iso": toISOString() | null }.
pub const RJ_DATE: &str = "__runjucks_date";
/// Names of enumerable properties inherited from the prototype.
pub const RJ_INHERITED: &str = "__runjucks_inherited";

/// True when `KEY` is an inherited (not own) enumerable property of this object marker.
pub fn is_inherited_key(v: &Value, key: &str) -> bool {
    match v {
        Value::Object(o) => match o.get(RJ_INHERITED) {
            Some(Value::Array(keys)) => keys.iter().any(|k| k.as_str() == Some(key)),
            _ => false,
        },
        _ => false,
    }
}
/// Shape: { "__runjucks_symbol": String(symbol) }, e.g. "Symbol(s)".
pub const RJ_SYMBOL: &str = "__runjucks_symbol";

/// Display string of a symbol marker.
pub fn symbol_display(v: &Value) -> Option<&str> {
    match v {
        Value::Object(o) => o.get(RJ_SYMBOL).and_then(|x| x.as_str()),
        _ => None,
    }
}

/// Marker for a context symbol, keeping it distinct from strings for dump.
pub fn symbol_value(display: String) -> Value {
    let mut m = serde_json::Map::new();
    m.insert(RJ_SYMBOL.to_string(), Value::String(display));
    Value::Object(m)
}
/// Internal ISO timestamp of a Date marker (kept apart from a user iso property).
pub const RJ_DATE_ISO: &str = "__runjucks_date_iso";
/// Internal source/flags of a RegExp marker (kept apart from user pattern/flags).
pub const RJ_REGEXP_PATTERN: &str = "__runjucks_regexp_pattern";
pub const RJ_REGEXP_FLAGS: &str = "__runjucks_regexp_flags";

/// Display string (Date.prototype.toString()) if `v` is a Date marker.
pub fn date_display(v: &Value) -> Option<&str> {
    match v {
        Value::Object(o) => o.get(RJ_DATE).and_then(|x| x.as_str()),
        _ => None,
    }
}

/// Dump form of a Date marker: the ISO string, or null for an invalid date.
pub fn date_dump_json(v: &Value) -> Option<String> {
    let Value::Object(o) = v else {
        return None;
    };
    if !o.get(RJ_DATE).is_some_and(|x| x.is_string()) {
        return None;
    }
    Some(match o.get(RJ_DATE_ISO).and_then(|x| x.as_str()) {
        Some(iso) => serde_json::to_string(iso).unwrap_or_else(|_| "null".to_string()),
        None => "null".to_string(),
    })
}

/// Attribute lookup on a SafeString marker (.val is the inner string and .length its
/// UTF-16 length; Nunjucks SafeString exposes both) or on a boxed `new String(..)`
/// (.length and character index properties).
pub fn safe_string_attr(v: &Value, attr: &str) -> Option<Value> {
    if let Some(inner) = safe_payload(v) {
        return match attr {
            "val" => Some(Value::String(inner.to_string())),
            "length" => Some(
                v.get("length")
                    .cloned()
                    .unwrap_or_else(|| Value::Number(inner.encode_utf16().count().into())),
            ),
            _ => None,
        };
    }
    // Boxed `new String(..)`: `.length` and canonical index properties ("0", "1", ...).
    if let Some(Value::String(s)) = boxed_primitive(v) {
        if attr == "length" {
            return Some(Value::Number(s.encode_utf16().count().into()));
        }
        let idx: usize = attr.parse().ok()?;
        if idx.to_string() != attr {
            return None;
        }
        let unit = s.encode_utf16().nth(idx)?;
        return Some(Value::String(String::from_utf16_lossy(&[unit])));
    }
    None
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
    let p = o.get(RJ_REGEXP_PATTERN).and_then(|x| x.as_str())?;
    let f = o.get(RJ_REGEXP_FLAGS).and_then(|x| x.as_str()).unwrap_or("");
    Some((p.to_string(), f.to_string()))
}

/// Nunjucks `undefined`-like value for unbound names.
pub fn undefined_value() -> Value {
    json!({ RJ_UNDEFINED: true })
}

/// Numeric subscript access to a boxed string, such as x[0] for new String("abc").
pub fn boxed_string_numeric_index(v: &Value, n: &serde_json::Number) -> Option<Value> {
    if !matches!(boxed_primitive(v), Some(Value::String(_))) {
        return None;
    }
    let key = js_to_string(&Value::Number(n.clone()));
    v.as_object()
        .and_then(|o| o.get(&key))
        .cloned()
        .or_else(|| safe_string_attr(v, &key))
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
    if crate::deferred::id(v).is_some() {
        return push_js_to_string(out, &crate::deferred::resolve_or_record(v));
    }
    if crate::deferred::has_deferred(v) && json_array_items(v).is_some() {
        return push_js_to_string(out, &crate::deferred::materialize_level(v));
    }
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&js_number_to_string(n)),
        Value::String(s) => out.push_str(s),
        Value::Array(a) => push_js_array_join(out, a),
        Value::Object(_) if json_array_items(v).is_some() => {
            push_js_array_join(out, json_array_items(v).unwrap());
        }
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
            if let Some(d) = date_display(v) {
                out.push_str(d);
                return;
            }
            if let Some(s) = symbol_display(v) {
                out.push_str(s);
                return;
            }
            if let Some(inner) = boxed_primitive(v) {
                push_js_to_string(out, inner);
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

/// Elements of an array that carried a callable toJSON.
pub fn json_array_items(v: &Value) -> Option<&Vec<Value>> {
    match v {
        Value::Object(o) => match o.get("__runjucks_json_array") {
            Some(Value::Array(a)) => Some(a),
            _ => None,
        },
        _ => None,
    }
}

pub fn unwrap_json_array(v: &Value) -> &Value {
    match v {
        Value::Object(o) => match o.get("__runjucks_json_array") {
            Some(a @ Value::Array(_)) => a,
            _ => v,
        },
        _ => v,
    }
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
        Value::Array(items) => items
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
