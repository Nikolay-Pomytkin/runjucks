//! JSON [`serde_json::Value`] to display string for template output.
//!
//! Also defines internal runtime markers: Nunjucks-style **safe** strings
//! ([`RJ_SAFE`]) and **undefined** ([`RJ_UNDEFINED`]) for lookup and `default` filter parity.

use serde_json::{json, Map, Value};
use std::borrow::Cow;


const SURROGATE_MARK_BASE: u32 = 0xE000;

/// Escape introducer used only inside rendered output buffers.
const OUT_ESC: char = '\u{0001}';
/// Marks an escaped genuine character (the escape char itself or a private-use marker-range char).
const OUT_GENUINE: char = '\u{0002}';
/// Marks a surrogate code unit produced by iterating a string.
const OUT_SURROGATE: char = '\u{0003}';

/// Internal value key holding the UTF-16 code unit of a lone surrogate from string iteration.
pub const RJ_U16: &str = "__runjucks_u16";
/// Internal value key holding already output-encoded text (captured output that contains escapes).
pub const RJ_ENC: &str = "__runjucks_enc";

fn marker_for_unit(unit: u16) -> char {
    char::from_u32(SURROGATE_MARK_BASE + (unit as u32 - 0xD800)).unwrap()
}

fn unit_from_marker(c: char) -> Option<u16> {
    let n = c as u32;
    if (SURROGATE_MARK_BASE..SURROGATE_MARK_BASE + 0x800).contains(&n) {
        Some(0xD800 + (n - SURROGATE_MARK_BASE) as u16)
    } else {
        None
    }
}

fn needs_genuine_escape(c: char) -> bool {
    c == OUT_ESC || unit_from_marker(c).is_some()
}

/// Loop item for one UTF-16 code unit of a string. Lone surrogates become tagged values so they
/// stay distinguishable from genuine private-use characters.
pub fn utf16_unit_value(unit: u16) -> Value {
    if (0xD800..=0xDFFF).contains(&unit) {
        let mut m = Map::new();
        m.insert(RJ_U16.to_string(), Value::from(unit));
        Value::Object(m)
    } else {
        Value::String(char::from_u32(unit as u32).unwrap().to_string())
    }
}

pub fn surrogate_unit_of(v: &Value) -> Option<u16> {
    match v {
        Value::Object(o) if o.len() == 1 => o
            .get(RJ_U16)
            .and_then(|x| x.as_u64())
            .filter(|x| (0xD800..=0xDFFF).contains(x))
            .map(|x| x as u16),
        _ => None,
    }
}

pub fn encoded_output_of(v: &Value) -> Option<&str> {
    match v {
        Value::Object(o) => o.get(RJ_ENC).and_then(|x| x.as_str()),
        _ => None,
    }
}

fn encoded_value(s: String) -> Value {
    let mut m = Map::new();
    m.insert(RJ_ENC.to_string(), Value::String(s));
    Value::Object(m)
}

/// Wraps rendered output (macro, caller, super results) as a safe value, keeping the
/// output encoding when the buffer contains it.
pub fn mark_safe_rendered(s: String) -> Value {
    if s.contains(OUT_ESC) {
        let mut m = Map::new();
        m.insert(RJ_ENC.to_string(), Value::String(s.clone()));
        m.insert(RJ_SAFE.to_string(), Value::String(s));
        Value::Object(m)
    } else {
        mark_safe(s)
    }
}

/// Appends output-encoded text to an output buffer, HTML-escaping the genuine text when
/// autoescape is set while leaving the encoding sequences intact.
fn push_encoded_output(out: &mut String, enc: &str, autoescape: bool) {
    if !autoescape {
        out.push_str(enc);
        return;
    }
    // Escape each genuine segment between encoding sequences; sequences contain no HTML specials.
    let mut seg_start = 0;
    let mut i = 0;
    while i < enc.len() {
        let c = enc[i..].chars().next().unwrap();
        if c == OUT_ESC {
            crate::filters::push_escaped_html(out, &enc[seg_start..i]);
            let mut j = i + c.len_utf8();
            // sequence: OUT_ESC, tag, payload char
            for _ in 0..2 {
                if j < enc.len() {
                    j += enc[j..].chars().next().unwrap().len_utf8();
                }
            }
            out.push_str(&enc[i..j]);
            i = j;
            seg_start = j;
            continue;
        }
        i += c.len_utf8();
    }
    crate::filters::push_escaped_html(out, &enc[seg_start..]);
}

/// Appends genuine text (template text or ordinary values) to an output buffer, escaping
/// characters that the output encoding uses.
pub fn push_genuine_output(out: &mut String, s: &str) {
    if !s.chars().any(needs_genuine_escape) {
        out.push_str(s);
        return;
    }
    for c in s.chars() {
        if needs_genuine_escape(c) {
            out.push(OUT_ESC);
            out.push(OUT_GENUINE);
        }
        out.push(c);
    }
}

pub(crate) fn push_surrogate_unit_encoded(out: &mut String, unit: u16) {
    push_surrogate_output(out, unit);
}

fn push_surrogate_output(out: &mut String, unit: u16) {
    out.push(OUT_ESC);
    out.push(OUT_SURROGATE);
    out.push(marker_for_unit(unit));
}

fn encode_genuine(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_genuine_output(&mut out, s);
    out
}

pub fn carries_surrogates(v: &Value) -> bool {
    surrogate_unit_of(v).is_some()
        || encoded_output_of(v).is_some()
        || matches!(v, Value::Array(a) if a.iter().any(carries_surrogates))
}

/// Output-encoded form of a value's string conversion, or None if the value carries no
/// surrogate units and no encoded output (ordinary conversion applies).
fn encoded_form(v: &Value) -> Option<String> {
    if let Some(u) = surrogate_unit_of(v) {
        let mut s = String::new();
        push_surrogate_output(&mut s, u);
        return Some(s);
    }
    if let Some(e) = encoded_output_of(v) {
        return Some(e.to_string());
    }
    match v {
        Value::Array(a) if a.iter().any(carries_surrogates) => {
            let mut s = String::new();
            for (i, el) in a.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                if is_undefined_value(el) || el.is_null() {
                    continue;
                }
                match encoded_form(el) {
                    Some(e) => s.push_str(&e),
                    None => push_genuine_output(&mut s, &js_to_string(el)),
                }
            }
            Some(s)
        }
        _ => None,
    }
}

/// Output-encoded text for a surrogate unit, encoded capture, or array containing them.
fn decoded_or_encoded_output(v: &Value) -> Option<String> {
    encoded_form(v)
}

/// Converts a captured output buffer into the value stored by set blocks.
pub fn captured_output_value(captured: String) -> Value {
    if captured.contains(OUT_ESC) {
        encoded_value(captured)
    } else {
        Value::String(captured)
    }
}

/// Filter-block input: retain unpaired UTF-16 units until the filter and final output process them.
pub fn filter_block_capture_value(captured: String) -> Value {
    let encoded = captured_output_value(captured);
    if has_unpaired_surrogates(&encoded) {
        return encoded;
    }
    match encoded {
        Value::Object(o) => {
            let text = o
                .get(RJ_ENC)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            Value::String(decode_surrogate_markers(text))
        }
        plain => plain,
    }
}

/// String concatenation that preserves surrogate units.
pub fn concat_values(a: &Value, b: &Value) -> Value {
    if !carries_surrogates(a) && !carries_surrogates(b) {
        let mut s = js_to_string(a);
        s.push_str(&js_to_string(b));
        return Value::String(s);
    }
    let mut s = encoded_form(a).unwrap_or_else(|| encode_genuine(&js_to_string(a)));
    match encoded_form(b) {
        Some(e) => s.push_str(&e),
        None => push_genuine_output(&mut s, &js_to_string(b)),
    }
    encoded_value(s)
}

/// Addition when either operand carries surrogate units; None when ordinary addition applies.
pub fn add_surrogate_values(a: &Value, b: &Value) -> Option<Value> {
    if carries_surrogates(a) || carries_surrogates(b) {
        Some(concat_values(a, b))
    } else {
        None
    }
}

/// Decodes an output buffer: restores escaped genuine characters and recombines surrogate pairs.
pub fn decode_surrogate_markers(s: String) -> String {
    if !s.contains(OUT_ESC) {
        return s;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut units: Vec<Result<char, u16>> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == OUT_ESC && i + 1 < chars.len() {
            match chars[i + 1] {
                OUT_GENUINE if i + 2 < chars.len() => {
                    units.push(Ok(chars[i + 2]));
                    i += 3;
                    continue;
                }
                OUT_SURROGATE if i + 2 < chars.len() => {
                    if let Some(u) = unit_from_marker(chars[i + 2]) {
                        units.push(Err(u));
                        i += 3;
                        continue;
                    }
                }
                _ => {}
            }
        }
        units.push(Ok(chars[i]));
        i += 1;
    }
    let mut out = String::with_capacity(s.len());
    let mut j = 0;
    while j < units.len() {
        match units[j] {
            Ok(c) => out.push(c),
            Err(unit) => {
                if (0xD800..=0xDBFF).contains(&unit) {
                    if let Some(Err(next)) = units.get(j + 1) {
                        if (0xDC00..=0xDFFF).contains(next) {
                            let cp =
                                0x10000 + (((unit as u32 - 0xD800) << 10) | (*next as u32 - 0xDC00));
                            out.push(char::from_u32(cp).unwrap());
                            j += 2;
                            continue;
                        }
                    }
                }
                out.push('\u{FFFD}');
            }
        }
        j += 1;
    }
    out
}

/// Nunjucks dump of a lone surrogate unit: JSON string with a \uXXXX escape, marked safe.
pub fn dump_surrogate_unit(v: &Value) -> Value {
    let unit = surrogate_unit_of(v).unwrap_or(0);
    Value::String(format!("\"\\u{:04x}\"", unit))
}

/// Decode internal string representations before passing a value to a custom callback,
/// preserving the structure of arrays and ordinary objects.
pub fn decode_custom_filter_value(v: Value) -> Value {
    if encoded_output_of(&v).is_some() || surrogate_unit_of(&v).is_some() {
        if let Some(decoded) = decoded_surrogate_string(&v) {
            return Value::String(decoded);
        }
    }
    match v {
        Value::Array(items) => Value::Array(items.into_iter().map(decode_custom_filter_value).collect()),
        Value::Object(obj) => Value::Object(
            obj.into_iter()
                .map(|(k, v)| (k, decode_custom_filter_value(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Decode a callback value while retaining the SafeString wrapper.
pub fn decode_callback_preserving_safe(v: Value) -> Value {
    if (encoded_output_of(&v).is_some() || surrogate_unit_of(&v).is_some()) && is_marked_safe(&v) {
        if let Some(decoded) = decoded_surrogate_string(&v) {
            return mark_safe(decoded);
        }
    }
    if encoded_output_of(&v).is_some() || surrogate_unit_of(&v).is_some() {
        return decode_custom_filter_value(v);
    }
    match v {
        Value::Array(items) => Value::Array(
            items.into_iter().map(decode_callback_preserving_safe).collect(),
        ),
        Value::Object(obj) => Value::Object(
            obj.into_iter()
                .map(|(k, v)| (k, decode_callback_preserving_safe(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Decode callback values for hosts that can represent unpaired UTF-16 units.
pub fn preserve_custom_filter_value(v: Value) -> Value {
    if is_marked_safe(&v)
        && (encoded_output_of(&v).is_some() || surrogate_unit_of(&v).is_some())
    {
        if has_unpaired_surrogates(&v) {
            return v;
        }
        return decode_callback_preserving_safe(v);
    }
    if has_unpaired_surrogates(&v) {
        return v;
    }
    if encoded_output_of(&v).is_some() || surrogate_unit_of(&v).is_some() {
        return decode_custom_filter_value(v);
    }
    match v {
        Value::Array(items) => {
            Value::Array(items.into_iter().map(preserve_custom_filter_value).collect())
        }
        Value::Object(obj) => Value::Object(
            obj.into_iter()
                .map(|(k, v)| (k, preserve_custom_filter_value(v)))
                .collect(),
        ),
        other => other,
    }
}

/// UTF-16 units represented by an encoded capture, preserving lone surrogate units.
pub fn encoded_units(v: &Value) -> Option<Vec<Value>> {
    let enc = encoded_output_of(v)?;
    let chars: Vec<char> = enc.chars().collect();
    let mut units: Vec<u16> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == OUT_ESC && i + 2 < chars.len() {
            if chars[i + 1] == OUT_GENUINE {
                let mut buf = [0u16; 2];
                units.extend_from_slice(chars[i + 2].encode_utf16(&mut buf));
                i += 3;
                continue;
            }
            if chars[i + 1] == OUT_SURROGATE {
                if let Some(u) = unit_from_marker(chars[i + 2]) {
                    units.push(u);
                    i += 3;
                    continue;
                }
            }
        }
        let mut buf = [0u16; 2];
        units.extend_from_slice(chars[i].encode_utf16(&mut buf));
        i += 1;
    }
    Some(units.into_iter().map(utf16_unit_value).collect())
}

/// Whether a value contains an internal encoded string or surrogate, including nested containers.
pub fn contains_internal_encoding(v: &Value) -> bool {
    encoded_output_of(v).is_some()
        || surrogate_unit_of(v).is_some()
        || match v {
            Value::Array(a) => a.iter().any(contains_internal_encoding),
            Value::Object(o) => o.values().any(contains_internal_encoding),
            _ => false,
        }
}

/// Decode internal strings in an extension callback's context, preserving safe-string wrappers.
pub fn decode_extension_context(mut ctx: Map<String, Value>) -> Value {
    fn decode(v: &mut Value) {
        if encoded_output_of(v).is_some() || surrogate_unit_of(v).is_some() {
            let decoded = decoded_surrogate_string(v).unwrap_or_default();
            *v = if is_marked_safe(v) {
                mark_safe(decoded)
            } else {
                Value::String(decoded)
            };
            return;
        }
        match v {
            Value::Array(items) => items.iter_mut().for_each(decode),
            Value::Object(obj) => obj.values_mut().for_each(decode),
            _ => {}
        }
    }
    ctx.values_mut().for_each(decode);
    Value::Object(ctx)
}

/// Decode positional and keyword arguments for a registered global callback.
pub fn decode_custom_global_args(
    args: Vec<Value>,
    kwargs: Vec<(String, Value)>,
) -> (Vec<Value>, Vec<(String, Value)>) {
    (
        args.into_iter().map(decode_custom_filter_value).collect(),
        kwargs
            .into_iter()
            .map(|(k, v)| (k, decode_custom_filter_value(v)))
            .collect(),
    )
}

/// UTF-16 representation of a string-like filter operand, retaining lone surrogates.
pub fn filter_utf16(v: &Value) -> Vec<u16> {
    if let Some(u) = surrogate_unit_of(v) {
        return vec![u];
    }
    if let Some(units) = encoded_units(v) {
        let mut out = Vec::with_capacity(units.len());
        for unit in units {
            match surrogate_unit_of(&unit) {
                Some(u) => out.push(u),
                None => out.extend(js_to_string(&unit).encode_utf16()),
            }
        }
        return out;
    }
    js_to_string(v).encode_utf16().collect()
}

/// Build a string value from UTF-16 units, encoding it only when needed to retain surrogates.
pub fn filter_value_from_utf16(units: &[u16], safe: bool) -> Value {
    if let Ok(s) = String::from_utf16(units) {
        return if safe { mark_safe(s) } else { Value::String(s) };
    }
    let mut out = String::new();
    for chunk in char::decode_utf16(units.iter().copied()) {
        match chunk {
            Ok(c) => push_genuine_output(&mut out, c.encode_utf8(&mut [0; 4])),
            Err(e) => push_surrogate_output(&mut out, e.unpaired_surrogate()),
        }
    }
    if safe {
        mark_safe_rendered(out)
    } else {
        encoded_value(out)
    }
}

pub fn has_unpaired_surrogates(v: &Value) -> bool {
    if surrogate_unit_of(v).is_some() {
        return true;
    }
    encoded_output_of(v).is_some() && String::from_utf16(&filter_utf16(v)).is_err()
}

/// UTF-16 unit at idx of an encoded capture, as a loop-style unit value.
pub fn encoded_index(v: &Value, idx: usize) -> Option<Value> {
    encoded_units(v)?.into_iter().nth(idx)
}

/// Comparison/string form of an encoded capture or surrogate unit, as UTF-16 units mapped to
/// chars where possible. Lone surrogate units are mapped to distinct private-use markers so two
/// different units never compare equal.
pub fn comparable_surrogate_string(v: &Value) -> Option<String> {
    if let Some(u) = surrogate_unit_of(v) {
        return Some(marker_for_unit(u).to_string());
    }
    let enc = encoded_output_of(v)?;
    // Decode encoded text but keep unpaired surrogate units as their marker chars.
    let chars: Vec<char> = enc.chars().collect();
    let mut units: Vec<Result<char, u16>> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == OUT_ESC && i + 2 < chars.len() {
            if chars[i + 1] == OUT_GENUINE {
                units.push(Ok(chars[i + 2]));
                i += 3;
                continue;
            }
            if chars[i + 1] == OUT_SURROGATE {
                if let Some(u) = unit_from_marker(chars[i + 2]) {
                    units.push(Err(u));
                    i += 3;
                    continue;
                }
            }
        }
        units.push(Ok(chars[i]));
        i += 1;
    }
    let mut out = String::new();
    let mut j = 0;
    while j < units.len() {
        match units[j] {
            Ok(c) => out.push(c),
            Err(u) => {
                if (0xD800..=0xDBFF).contains(&u) {
                    if let Some(Err(n)) = units.get(j + 1) {
                        if (0xDC00..=0xDFFF).contains(n) {
                            let cp = 0x10000 + (((u as u32 - 0xD800) << 10) | (*n as u32 - 0xDC00));
                            out.push(char::from_u32(cp).unwrap());
                            j += 2;
                            continue;
                        }
                    }
                }
                out.push(marker_for_unit(u));
            }
        }
        j += 1;
    }
    Some(out)
}

/// Returns a string-like view for comparisons: encoded captures and surrogate units become strings.
pub fn normalize_surrogate_compare(v: &Value) -> Option<Value> {
    comparable_surrogate_string(v).map(Value::String)
}

/// Decoded text of a value that carries surrogate units (for filters and string conversion).
pub fn decoded_surrogate_string(v: &Value) -> Option<String> {
    encoded_form(v).map(decode_surrogate_markers)
}

/// Convert an encoded property key to a string only when it contains no unpaired surrogates.
/// Rust object keys cannot represent lone surrogates, and must not alias them to U+FFFD.
pub fn encoded_property_key(v: &Value) -> Option<String> {
    fn has_unpaired(v: &Value) -> bool {
        match v {
            Value::Array(items) => items.iter().any(has_unpaired),
            _ => has_unpaired_surrogates(v),
        }
    }
    if has_unpaired(v) {
        return None;
    }
    decoded_surrogate_string(v)
}

/// Distinct representable keys for groups whose UTF-16 keys contain unpaired surrogates.
/// Use private-use markers, falling back to unused keys if genuine keys occupy those markers.
pub fn distinct_surrogate_keys(keys: &[&[u16]], existing: &Map<String, Value>) -> Vec<String> {
    let mut used: std::collections::HashSet<String> = existing.keys().cloned().collect();
    let mut result = Vec::with_capacity(keys.len());
    for units in keys {
        let mut base = String::new();
        for c in char::decode_utf16(units.iter().copied()) {
            match c {
                Ok(c) => base.push(c),
                Err(e) => base.push(marker_for_unit(e.unpaired_surrogate())),
            }
        }
        let mut key = base.clone();
        let mut suffix = 0usize;
        while !used.insert(key.clone()) {
            suffix += 1;
            key = format!("{}{}{}", base, OUT_ESC, suffix);
        }
        result.push(key);
    }
    result
}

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

/// Template name for dynamic include, import, and extends tags.
pub fn template_name_from_value(v: &Value) -> String {
    decoded_surrogate_string(v).unwrap_or_else(|| value_to_string(v))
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
                push_genuine_output(out, s);
            }
        }
        Value::Array(_) | Value::Object(_) => {
            if is_undefined_value(v) || is_macro_marker(v) {
                return;
            }
            if let Some(enc) = decoded_or_encoded_output(v) {
                push_encoded_output(out, &enc, autoescape && !is_marked_safe(v));
                return;
            }
            if let Some(safe_s) = safe_payload(v) {
                push_genuine_output(out, safe_s);
                return;
            }
            if !autoescape {
                let s = js_to_string(v);
                push_genuine_output(out, &s);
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
        Value::Array(a) => push_js_array_join(out, a),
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
