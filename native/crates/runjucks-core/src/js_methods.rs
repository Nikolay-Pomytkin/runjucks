//! Read-only JavaScript prototype method calls on template values
//! (`s.trim()`, `a.join('-')`, `n.toFixed(2)`, `o.hasOwnProperty(k)`, …), matching
//! Nunjucks 3.2.4, which evaluates them as real JavaScript method calls via
//! `runtime.memberLookup`.
//!
//! Shared by the sync renderer and the async renderer so both dispatch identically.

use crate::errors::{Result, RunjucksError};
use crate::renderer::RenderState;
use crate::value::{
    is_marked_safe, is_regexp_value, is_undefined_value, nonfinite_kind, value_to_string_raw,
};
use serde_json::Value;

/// Prototype methods implemented here (used to decide whether a failed call is a
/// method call at all).
const METHODS: &[&str] = &[
    "trim",
    "trimStart",
    "trimLeft",
    "trimEnd",
    "trimRight",
    "toLowerCase",
    "toUpperCase",
    "toLocaleLowerCase",
    "toLocaleUpperCase",
    "split",
    "slice",
    "substring",
    "substr",
    "startsWith",
    "endsWith",
    "includes",
    "indexOf",
    "lastIndexOf",
    "charAt",
    "charCodeAt",
    "codePointAt",
    "at",
    "repeat",
    "padStart",
    "padEnd",
    "replace",
    "replaceAll",
    "concat",
    "toString",
    "toLocaleString",
    "valueOf",
    "match",
    "search",
    "join",
    "flat",
    "toFixed",
    "hasOwnProperty",
];

const STRING_ONLY: &[&str] = &[
    "trim",
    "trimStart",
    "trimLeft",
    "trimEnd",
    "trimRight",
    "toLowerCase",
    "toUpperCase",
    "toLocaleLowerCase",
    "toLocaleUpperCase",
    "split",
    "substring",
    "substr",
    "startsWith",
    "endsWith",
    "charAt",
    "charCodeAt",
    "codePointAt",
    "repeat",
    "padStart",
    "padEnd",
    "replace",
    "replaceAll",
    "match",
    "search",
];

/// JavaScript `ToString`. Numeric literals such as `0.0` are stored as JSON floats and
/// serialize as `"0.0"`; JavaScript prints them as `"0"`.
fn js_str(v: &Value) -> String {
    crate::value::js_to_string(v)
}

fn not_callable(name: &str) -> RunjucksError {
    RunjucksError::new(format!(
        "unable to call `.{name}()`, which is undefined or not a function"
    ))
}

fn type_error(msg: impl Into<String>) -> RunjucksError {
    RunjucksError::new(format!("TypeError: {}", msg.into()))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Str,
    Safe,
    Arr,
    Num,
    Bool,
    Obj,
    Regexp,
    Nullish,
}

fn kind_of(v: &Value) -> Kind {
    if is_undefined_value(v) || v.is_null() {
        return Kind::Nullish;
    }
    match v {
        Value::String(_) => Kind::Str,
        Value::Array(_) => Kind::Arr,
        Value::Number(_) => Kind::Num,
        Value::Bool(_) => Kind::Bool,
        Value::Object(_) => {
            if is_marked_safe(v) {
                Kind::Safe
            } else if nonfinite_kind(v).is_some() {
                Kind::Num
            } else if is_regexp_value(v) {
                Kind::Regexp
            } else if crate::value::match_items(v).is_some() {
                Kind::Arr
            } else if crate::value::is_utf16_string(v) {
                Kind::Str
            } else {
                Kind::Obj
            }
        }
        Value::Null => Kind::Nullish,
    }
}

/// Canonical array index string (`"0"`, `"12"`, but not `"01"` or `"-1"`).
fn canonical_index(s: &str) -> Option<usize> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse::<usize>().ok()
}

/// `true` if `name` is an own data property of the receiver, which shadows any
/// prototype method of the same name (calling it then throws in JavaScript).
fn own_property_shadows(recv: &Value, kind: Kind, name: &str) -> bool {
    match kind {
        Kind::Obj => recv.get(name).is_some(),
        Kind::Safe => name == "val" || name == "length",
        Kind::Regexp => name == "lastIndex",
        Kind::Str => false,
        _ => {
            if name == "length" && matches!(kind, Kind::Arr) {
                return true;
            }
            if kind == Kind::Arr {
                if crate::value::match_items(recv).is_some()
                    && matches!(name, "index" | "input" | "groups")
                {
                    return true;
                }
                if let (Some(i), Some(a)) = (canonical_index(name), crate::value::array_like(recv)) {
                    return i < a.len();
                }
            }
            false
        }
    }
}

fn string_own_index(s: &str, name: &str) -> bool {
    if name == "length" {
        return true;
    }
    canonical_index(name).is_some_and(|i| i < s.encode_utf16().count())
}

/// JavaScript `ToIntegerOrInfinity` (returns f64; may be ±inf).
fn to_integer(v: Option<&Value>, default: f64) -> f64 {
    let Some(v) = v else {
        return default;
    };
    if is_undefined_value(v) {
        return default;
    }
    let n = crate::render_common::js_to_number(v);
    if n.is_nan() {
        0.0
    } else {
        n.trunc()
    }
}

fn to_uint32(v: Option<&Value>) -> u32 {
    let Some(v) = v else {
        return 0;
    };
    let n = crate::render_common::js_to_number(v);
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    let m = n.trunc() % 4294967296.0;
    let m = if m < 0.0 { m + 4294967296.0 } else { m };
    m as u32
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn from_units(u: &[u16]) -> Value {
    crate::value::string_from_utf16(u)
}

/// Clamp a possibly negative relative index like `slice` does.
fn slice_index(i: f64, len: usize) -> usize {
    let len_f = len as f64;
    if i == f64::NEG_INFINITY {
        return 0;
    }
    if i < 0.0 {
        (len_f + i).max(0.0) as usize
    } else {
        i.min(len_f) as usize
    }
}

fn clamp_pos(i: f64, len: usize) -> usize {
    if i <= 0.0 {
        0
    } else if i >= len as f64 {
        len
    } else {
        i as usize
    }
}

fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// JavaScript string coercion preserving unpaired UTF-16 units, including in arrays.
pub(crate) fn array_js_utf16(v: &Value) -> Option<Vec<u16>> {
    crate::value::array_like(v).map(|_| js_utf16(v))
}

pub(crate) fn js_utf16(v: &Value) -> Vec<u16> {
    let mut out = Vec::new();
    push_js_utf16(&mut out, v);
    out
}

fn push_js_utf16(out: &mut Vec<u16>, v: &Value) {
    if let Some(u) = crate::value::utf16_units_value(v) {
        out.extend(u);
    } else if let Some(a) = crate::value::array_like(v) {
        for (i, el) in a.iter().enumerate() {
            if i > 0 {
                out.push(b',' as u16);
            }
            if !el.is_null() && !is_undefined_value(el) {
                push_js_utf16(out, el);
            }
        }
    } else {
        out.extend(js_str(v).encode_utf16());
    }
}

// Regex patterns are stored as Rust strings. Encode lone surrogates as Unicode
// escapes, unless a preceding escape already makes the character literal.
fn regex_pattern(v: &Value) -> String {
    match String::from_utf16(&js_utf16(v)) {
        Ok(s) => s,
        Err(_) => {
            let mut out = String::new();
            let mut backslashes = 0usize;
            for c in char::decode_utf16(js_utf16(v)) {
                match c {
                    Ok(c) => {
                        out.push(c);
                        if c == '\\' {
                            backslashes += 1;
                        } else {
                            backslashes = 0;
                        }
                    }
                    Err(e) => {
                        if backslashes % 2 == 1 {
                            out.pop();
                        }
                        out.push_str(&format!("\\u{:04x}", e.unpaired_surrogate()));
                        backslashes = 0;
                    }
                }
            }
            out
        }
    }
}

fn arg_utf16(args: &[Value], i: usize) -> Vec<u16> {
    args.get(i)
        .map(js_utf16)
        .unwrap_or_else(|| units("undefined"))
}

fn is_regexp_arg(args: &[Value], i: usize) -> bool {
    args.get(i).is_some_and(is_regexp_value)
}

/// Try to dispatch `recv.name(args)` as a JavaScript prototype method.
///
/// Returns `None` when `name` is not one of the implemented prototype methods, so the
/// caller can continue with its existing "not callable" handling. Otherwise returns the
/// method result or the error JavaScript/Nunjucks would raise.
pub(crate) fn call_value_method(
    state: &mut RenderState<'_>,
    recv: &Value,
    name: &str,
    args: &[Value],
) -> Option<Result<Value>> {
    if !METHODS.contains(&name) {
        return None;
    }
    Some(dispatch(state, recv, name, args).map(|mut v| {
        // Newly built arrays/objects get their own identity; results that alias the
        // receiver (already tagged) keep theirs.
        crate::value::tag_refs(&mut v);
        v
    }))
}

fn dispatch(
    state: &mut RenderState<'_>,
    recv: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let kind = kind_of(recv);
    if kind == Kind::Nullish {
        return Err(not_callable(name));
    }
    let shadowed = if kind == Kind::Str {
        string_own_index(recv.as_str().unwrap_or(""), name)
    } else {
        own_property_shadows(recv, kind, name)
    };
    if shadowed {
        return Err(not_callable(name));
    }
    let is_str = matches!(kind, Kind::Str | Kind::Safe);
    if STRING_ONLY.contains(&name) && !is_str {
        return Err(not_callable(name));
    }
    match name {
        "hasOwnProperty" => Ok(Value::Bool(has_own_property(recv, kind, args.first()))),
        "toString" => to_string_method(recv, kind, args),
        "toLocaleString" => to_locale_string(state, recv, kind, args),
        "valueOf" => Ok(match kind {
            Kind::Safe => Value::String(value_to_string_raw(recv).into_owned()),
            _ => recv.clone(),
        }),
        "toFixed" => {
            if kind != Kind::Num {
                return Err(not_callable(name));
            }
            let x = crate::render_common::js_to_number(recv);
            let f = to_integer(args.first(), 0.0);
            if !(0.0..=100.0).contains(&f) {
                return Err(RunjucksError::new(
                    "RangeError: toFixed() digits argument must be between 0 and 100",
                ));
            }
            Ok(Value::String(number_to_fixed(x, f as usize)))
        }
        "join" | "flat" => {
            if kind != Kind::Arr {
                return Err(not_callable(name));
            }
            let Some(a) = crate::value::array_like(recv) else {
                return Err(not_callable(name));
            };
            if name == "join" {
                let sep = match args.first() {
                    None => units(","),
                    Some(v) if is_undefined_value(v) => units(","),
                    Some(v) => js_utf16(v),
                };
                Ok(array_join(a, &sep))
            } else {
                let depth = match args.first() {
                    None => 1.0,
                    Some(v) if is_undefined_value(v) => 1.0,
                    Some(v) => to_integer(Some(v), 1.0),
                };
                let mut out = Vec::new();
                flatten_into(a, depth, &mut out);
                Ok(Value::Array(out))
            }
        }
        "at" => {
            let idx = to_integer(args.first(), 0.0);
            match kind {
                Kind::Arr => {
                    let a = crate::value::array_like(recv).unwrap();
                    let len = a.len() as f64;
                    let k = if idx < 0.0 { len + idx } else { idx };
                    if k < 0.0 || k >= len {
                        Ok(crate::value::undefined_value())
                    } else {
                        Ok(a[k as usize].clone())
                    }
                }
                Kind::Str | Kind::Safe => {
                    let u = crate::value::value_utf16_units(recv).unwrap_or_else(|| units(&value_to_string_raw(recv)));
                    let len = u.len() as f64;
                    let k = if idx < 0.0 { len + idx } else { idx };
                    if k < 0.0 || k >= len {
                        Ok(crate::value::undefined_value())
                    } else {
                        Ok(from_units(&u[k as usize..k as usize + 1]))
                    }
                }
                _ => Err(not_callable(name)),
            }
        }
        "slice" | "includes" | "indexOf" | "lastIndexOf" | "concat" => match kind {
            Kind::Arr => array_method(crate::value::array_like(recv).unwrap(), name, args),
            Kind::Str | Kind::Safe => string_method_units(state, &crate::value::value_utf16_units(recv).unwrap_or_else(|| units(&value_to_string_raw(recv))), name, args),
            _ => Err(not_callable(name)),
        },
        _ => {
            if is_str {
                string_method_units(state, &crate::value::value_utf16_units(recv).unwrap_or_else(|| units(&value_to_string_raw(recv))), name, args)
            } else {
                Err(not_callable(name))
            }
        }
    }
}

fn has_own_property(recv: &Value, kind: Kind, key: Option<&Value>) -> bool {
    let k = key.map(js_str).unwrap_or_else(|| "undefined".to_string());
    match kind {
        Kind::Obj => !crate::value::is_rid_key(&k) && recv.get(&k).is_some(),
        Kind::Safe => k == "val" || k == "length",
        Kind::Regexp => k == "lastIndex",
        Kind::Arr => {
            if k == "length" {
                return true;
            }
            if crate::value::match_items(recv).is_some()
                && matches!(k.as_str(), "index" | "input" | "groups")
            {
                return true;
            }
            match (canonical_index(&k), crate::value::array_like(recv)) {
                (Some(i), Some(a)) => i < a.len(),
                _ => false,
            }
        }
        Kind::Str => {
                if let Value::String(s) = recv {
                    string_own_index(s, &k)
                } else {
                    k == "length"
                        || canonical_index(&k).is_some_and(|i| {
                            crate::value::value_utf16_units(recv)
                                .is_some_and(|u| i < u.len())
                        })
                }
            }
        _ => false,
    }
}

fn to_string_method(recv: &Value, kind: Kind, args: &[Value]) -> Result<Value> {
    if kind == Kind::Num {
        let x = crate::render_common::js_to_number(recv);
        let radix = match args.first() {
            None => 10.0,
            Some(v) if is_undefined_value(v) => 10.0,
            Some(v) => to_integer(Some(v), 10.0),
        };
        if radix == 10.0 {
            return Ok(Value::String(js_str(recv)));
        }
        if !(2.0..=36.0).contains(&radix) {
            return Err(RunjucksError::new(
                "RangeError: toString() radix argument must be between 2 and 36",
            ));
        }
        return Ok(Value::String(number_to_radix_string(x, radix as u32)));
    }
    if let Some(u) = crate::value::utf16_units_value(recv) {
        return Ok(from_units(&u));
    }
    if kind == Kind::Arr {
        return Ok(from_units(&js_utf16(recv)));
    }
    Ok(Value::String(js_str(recv)))
}

fn to_locale_string(
    state: &mut RenderState<'_>,
    recv: &Value,
    kind: Kind,
    args: &[Value],
) -> Result<Value> {
    match kind {
        Kind::Num => {
            let x = crate::render_common::js_to_number(recv);
            Ok(Value::String(format_locale_number(x, args)?))
        }
        Kind::Arr => {
            let a = crate::value::array_like(recv).unwrap();
            let mut out = Vec::new();
            for (i, el) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',' as u16);
                }
                if !el.is_null() && !is_undefined_value(el) {
                    // Use normal dispatch so own properties that shadow the method are respected.
                    let value = dispatch(state, el, "toLocaleString", args)?;
                    push_js_utf16(&mut out, &value);
                }
            }
            Ok(from_units(&out))
        }
        // Object.prototype.toLocaleString invokes the object's toString method.
        Kind::Obj if own_property_shadows(recv, kind, "toString") => Err(not_callable("toString")),
        _ => Ok(crate::value::utf16_units_value(recv)
            .map(|u| from_units(&u))
            .unwrap_or_else(|| Value::String(js_str(recv)))),
    }
}

/// en-US grouping of a JS number string (`1234567.891` → `1,234,567.891`).
fn group_en_us(s: &str) -> String {
    if s.contains('e') || s == "NaN" || s.ends_with("Infinity") {
        return s.to_string();
    }
    let (sign, rest) = match s.strip_prefix('-') {
        Some(r) => ("-", r),
        None => ("", s),
    };
    let (int, frac) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let mut grouped = String::new();
    let n = int.len();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

fn array_join(a: &[Value], sep_units: &[u16]) -> Value {
    let mut out: Vec<u16> = Vec::new();
    for (i, el) in a.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(sep_units);
        }
        if el.is_null() || is_undefined_value(el) {
            continue;
        }
        push_js_utf16(&mut out, el);
    }
    from_units(&out)
}

fn flatten_into(a: &[Value], depth: f64, out: &mut Vec<Value>) {
    for el in a {
        match el {
            _ if depth > 0.0 && crate::value::array_like(el).is_some() => {
                flatten_into(crate::value::array_like(el).unwrap(), depth - 1.0, out)
            }
            _ => out.push(el.clone()),
        }
    }
}

/// JavaScript `SameValueZero` (Array `includes`).
fn same_value_zero(a: &Value, b: &Value) -> bool {
    let an = a.is_number() || nonfinite_kind(a).is_some();
    let bn = b.is_number() || nonfinite_kind(b).is_some();
    if an && bn {
        let x = crate::render_common::js_to_number(a);
        let y = crate::render_common::js_to_number(b);
        return x == y || (x.is_nan() && y.is_nan());
    }
    // Non-primitive elements compare by reference identity, as in JavaScript.
    crate::render_common::js_in_array_eq(a, b)
}

fn array_method(a: &[Value], name: &str, args: &[Value]) -> Result<Value> {
    let len = a.len();
    match name {
        "slice" => {
            let start = slice_index(to_integer(args.first(), 0.0), len);
            let end = match args.get(1) {
                None => len,
                Some(v) if is_undefined_value(v) => len,
                Some(v) => slice_index(to_integer(Some(v), 0.0), len),
            };
            Ok(Value::Array(if start < end {
                a[start..end].to_vec()
            } else {
                Vec::new()
            }))
        }
        "concat" => {
            let mut out = a.to_vec();
            for arg in args {
                match arg {
                    other if crate::value::array_like(other).is_some() => {
                        out.extend(crate::value::array_like(other).unwrap().iter().cloned())
                    }
                    other => out.push(other.clone()),
                }
            }
            Ok(Value::Array(out))
        }
        "includes" | "indexOf" => {
            let needle = args
                .first()
                .cloned()
                .unwrap_or_else(crate::value::undefined_value);
            let from = to_integer(args.get(1), 0.0);
            let mut start = if from < 0.0 {
                (len as f64 + from).max(0.0)
            } else {
                from
            };
            if start > len as f64 {
                start = len as f64;
            }
            let found = a
                .iter()
                .enumerate()
                .skip(start as usize)
                .find(|(_, el)| {
                    if name == "includes" {
                        same_value_zero(el, &needle)
                    } else {
                        crate::render_common::js_in_array_eq(el, &needle)
                    }
                })
                .map(|(i, _)| i);
            if name == "includes" {
                Ok(Value::Bool(found.is_some()))
            } else {
                Ok(json_i(found.map(|i| i as i64).unwrap_or(-1)))
            }
        }
        "lastIndexOf" => {
            let needle = args
                .first()
                .cloned()
                .unwrap_or_else(crate::value::undefined_value);
            if len == 0 {
                return Ok(json_i(-1));
            }
            // Omitted fromIndex starts at the end; explicit undefined coerces to 0.
            let from = match args.get(1) {
                None => len as f64 - 1.0,
                Some(v) => to_integer(Some(v), 0.0),
            };
            let start = if from >= 0.0 {
                from.min(len as f64 - 1.0)
            } else {
                len as f64 + from
            };
            if start < 0.0 {
                return Ok(json_i(-1));
            }
            for i in (0..=start as usize).rev() {
                if crate::render_common::js_in_array_eq(&a[i], &needle) {
                    return Ok(json_i(i as i64));
                }
            }
            Ok(json_i(-1))
        }
        _ => Err(not_callable(name)),
    }
}

fn json_i(i: i64) -> Value {
    Value::Number(i.into())
}

fn find_units(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

fn rfind_units(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    if needle.len() > hay.len() {
        return None;
    }
    let max_start = (hay.len() - needle.len()).min(from);
    (0..=max_start)
        .rev()
        .find(|&i| hay[i..i + needle.len()] == *needle)
}

/// ECMAScript `GetSubstitution` for a string search value (no captures).
fn substitute_string(
    out: &mut Vec<u16>,
    hay: &[u16],
    pos: usize,
    matched_len: usize,
    repl: &[u16],
) {
    let mut i = 0;
    while i < repl.len() {
        if repl[i] == b'$' as u16 && i + 1 < repl.len() {
            match u8::try_from(repl[i + 1]).unwrap_or(0) {
                b'$' => {
                    out.push(b'$' as u16);
                    i += 2;
                    continue;
                }
                b'&' => {
                    out.extend_from_slice(&hay[pos..pos + matched_len]);
                    i += 2;
                    continue;
                }
                96 => {
                    out.extend_from_slice(&hay[..pos]);
                    i += 2;
                    continue;
                }
                b'\'' => {
                    out.extend_from_slice(&hay[pos + matched_len..]);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(repl[i]);
        i += 1;
    }
}

fn string_replace(hay: &[u16], search: &[u16], repl: &[u16], all: bool) -> Vec<u16> {
    let mut out = Vec::with_capacity(hay.len());
    if search.is_empty() {
        // Empty search: insert before the first unit (replace) or between every unit (replaceAll).
        substitute_string(&mut out, hay, 0, 0, repl);
        if !all {
            out.extend_from_slice(hay);
            return out;
        }
        for (i, u) in hay.iter().enumerate() {
            out.push(*u);
            substitute_string(&mut out, hay, i + 1, 0, repl);
        }
        return out;
    }
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    while let Some(pos) = find_units(hay, search, search_from) {
        out.extend_from_slice(&hay[cursor..pos]);
        substitute_string(&mut out, hay, pos, search.len(), repl);
        cursor = pos + search.len();
        if !all {
            break;
        }
        search_from = cursor;
    }
    out.extend_from_slice(&hay[cursor..]);
    out
}

/// Limit allocated UTF-16 units for strings generated by repetition and padding.
const MAX_GENERATED_STRING_UNITS: usize = 100_000_000;

fn pad(s: &[u16], args: &[Value], at_start: bool) -> Result<Vec<u16>> {
    let target = to_integer(args.first(), 0.0);
    if target <= s.len() as f64 {
        return Ok(s.to_vec());
    }
    let filler = match args.get(1) {
        None => vec![b' ' as u16],
        Some(v) if is_undefined_value(v) => vec![b' ' as u16],
        Some(v) => js_utf16(v),
    };
    if filler.is_empty() {
        return Ok(s.to_vec());
    }
    let error = || RunjucksError::new("RangeError: Invalid string length");
    if target > MAX_GENERATED_STRING_UNITS as f64 {
        return Err(error());
    }
    let target = target as usize;
    let fill_len = target - s.len();
    let mut fill = Vec::new();
    fill.try_reserve_exact(fill_len).map_err(|_| error())?;
    while fill.len() < fill_len {
        let take = (fill_len - fill.len()).min(filler.len());
        fill.extend_from_slice(&filler[..take]);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(target).map_err(|_| error())?;
    if at_start {
        out.extend(fill);
        out.extend_from_slice(s);
    } else {
        out.extend_from_slice(s);
        out.extend(fill);
    }
    Ok(out)
}

fn string_method_units(
    state: &mut RenderState<'_>,
    u: &[u16],
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let s_owned = String::from_utf16_lossy(u);
    let s = s_owned.as_str();
    let len = u.len();
    let str_val = |v: Vec<u16>| Ok(from_units(&v));
    match name {
        "trim" => str_val(crate::value::trim_utf16(u, true, true, is_js_whitespace).to_vec()),
        "trimStart" | "trimLeft" => {
            str_val(crate::value::trim_utf16(u, true, false, is_js_whitespace).to_vec())
        }
        "trimEnd" | "trimRight" => {
            str_val(crate::value::trim_utf16(u, false, true, is_js_whitespace).to_vec())
        }
        "toLowerCase" => str_val(crate::value::transform_utf16(u, str::to_lowercase)),
        "toUpperCase" => str_val(crate::value::transform_utf16(u, str::to_uppercase)),
        "toLocaleLowerCase" => {
            str_val(crate::value::transform_utf16(u, |s| locale_case(s, args, false)))
        }
        "toLocaleUpperCase" => {
            str_val(crate::value::transform_utf16(u, |s| locale_case(s, args, true)))
        }
        "slice" => {
            let start = slice_index(to_integer(args.first(), 0.0), len);
            let end = match args.get(1) {
                None => len,
                Some(v) if is_undefined_value(v) => len,
                Some(v) => slice_index(to_integer(Some(v), 0.0), len),
            };
            str_val(if start < end {
                u[start..end].to_vec()
            } else {
                Vec::new()
            })
        }
        "substring" => {
            let a = clamp_pos(to_integer(args.first(), 0.0), len);
            let b = match args.get(1) {
                None => len,
                Some(v) if is_undefined_value(v) => len,
                Some(v) => clamp_pos(to_integer(Some(v), 0.0), len),
            };
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            str_val(u[lo..hi].to_vec())
        }
        "substr" => {
            let start = slice_index(to_integer(args.first(), 0.0), len);
            let count = match args.get(1) {
                None => len,
                Some(v) if is_undefined_value(v) => len,
                Some(v) => {
                    let n = to_integer(Some(v), 0.0);
                    if n <= 0.0 {
                        0
                    } else {
                        n.min(len as f64) as usize
                    }
                }
            };
            let end = (start + count).min(len);
            str_val(u[start..end].to_vec())
        }
        "charAt" => {
            let i = to_integer(args.first(), 0.0);
            if i < 0.0 || i >= len as f64 {
                Ok(Value::String(String::new()))
            } else {
                str_val(vec![u[i as usize]])
            }
        }
        "charCodeAt" => {
            let i = to_integer(args.first(), 0.0);
            if i < 0.0 || i >= len as f64 {
                Ok(crate::value::nonfinite_value(f64::NAN).unwrap())
            } else {
                Ok(json_i(u[i as usize] as i64))
            }
        }
        "codePointAt" => {
            let i = to_integer(args.first(), 0.0);
            if i < 0.0 || i >= len as f64 {
                return Ok(crate::value::undefined_value());
            }
            let i = i as usize;
            let first = u[i];
            if (0xD800..=0xDBFF).contains(&first) && i + 1 < len {
                let second = u[i + 1];
                if (0xDC00..=0xDFFF).contains(&second) {
                    let cp = 0x10000 + (((first as u32) - 0xD800) << 10) + (second as u32 - 0xDC00);
                    return Ok(json_i(cp as i64));
                }
            }
            Ok(json_i(first as i64))
        }
        "indexOf" | "includes" | "startsWith" => {
            if name != "indexOf" && is_regexp_arg(args, 0) {
                return Err(type_error(format!(
                    "First argument to String.prototype.{name} must not be a regular expression"
                )));
            }
            let needle = arg_utf16(args, 0);
            let pos = clamp_pos(to_integer(args.get(1), 0.0), len);
            match name {
                "indexOf" => {
                    let found = find_units(&u, &needle, pos);
                    Ok(json_i(found.map(|i| i as i64).unwrap_or(-1)))
                }
                "includes" => Ok(Value::Bool(find_units(&u, &needle, pos).is_some())),
                _ => {
                    let ok = pos + needle.len() <= len && u[pos..pos + needle.len()] == needle[..];
                    Ok(Value::Bool(ok))
                }
            }
        }
        "endsWith" => {
            if is_regexp_arg(args, 0) {
                return Err(type_error(
                    "First argument to String.prototype.endsWith must not be a regular expression",
                ));
            }
            let needle = arg_utf16(args, 0);
            let end = match args.get(1) {
                None => len,
                Some(v) if is_undefined_value(v) => len,
                Some(v) => clamp_pos(to_integer(Some(v), 0.0), len),
            };
            let ok = needle.len() <= end && u[end - needle.len()..end] == needle[..];
            Ok(Value::Bool(ok))
        }
        "lastIndexOf" => {
            let needle = arg_utf16(args, 0);
            let pos = match args.get(1) {
                None => f64::INFINITY,
                Some(v) => {
                    let n = crate::render_common::js_to_number(v);
                    if n.is_nan() {
                        f64::INFINITY
                    } else {
                        n.trunc()
                    }
                }
            };
            let from = if pos < 0.0 {
                0
            } else if pos >= len as f64 {
                len
            } else {
                pos as usize
            };
            let found = rfind_units(&u, &needle, from);
            Ok(json_i(found.map(|i| i as i64).unwrap_or(-1)))
        }
        "repeat" => {
            let n = to_integer(args.first(), 0.0);
            if n < 0.0 || n == f64::INFINITY {
                return Err(RunjucksError::new("RangeError: Invalid count value"));
            }
            if u.is_empty() || n == 0.0 {
                return str_val(Vec::new());
            }
            let error = || RunjucksError::new("RangeError: Invalid string length");
            if n > MAX_GENERATED_STRING_UNITS as f64 {
                return Err(error());
            }
            let count = n as usize;
            let length = u
                .len()
                .checked_mul(count)
                .filter(|&length| length <= MAX_GENERATED_STRING_UNITS)
                .ok_or_else(error)?;
            let mut out = Vec::new();
            out.try_reserve_exact(length).map_err(|_| error())?;
            out.extend_from_slice(&u);
            while out.len() < length {
                let take = out.len().min(length - out.len());
                out.extend_from_within(..take);
            }
            str_val(out)
        }
        "padStart" => str_val(pad(&u, args, true)?),
        "padEnd" => str_val(pad(&u, args, false)?),
        "concat" => {
            let mut out = u.to_vec();
            for a in args {
                if let Some(part) = crate::value::value_utf16_units(a) {
                    out.extend(part);
                } else {
                    out.extend(js_utf16(a));
                }
            }
            Ok(from_units(&out))
        }
        "replace" | "replaceAll" => {
            let all = name == "replaceAll";
            let repl = arg_utf16(args, 1);
            if is_regexp_arg(args, 0) {
                let re = args.first().unwrap();
                if all && !crate::js_regex::regexp_is_global(re) {
                    return Err(type_error(
                        "String.prototype.replaceAll called with a non-global RegExp argument",
                    ));
                }
                let replace_args = vec![re.clone(), from_units(&repl)];
                return crate::js_regex::replace_value(
                    Some(state),
                    &from_units(u),
                    &replace_args,
                )
                .unwrap_or_else(|| Ok(Value::String(s.to_string())));
            }
            let search = arg_utf16(args, 0);
            str_val(string_replace(&u, &search, &repl, all))
        }
        "split" => {
            let limit = match args.get(1) {
                None => u32::MAX,
                Some(v) if is_undefined_value(v) => u32::MAX,
                Some(v) => to_uint32(Some(v)),
            };
            let sep = args.first();
            if sep.is_none() || sep.is_some_and(is_undefined_value) {
                if limit == 0 {
                    return Ok(Value::Array(vec![]));
                }
                return Ok(Value::Array(vec![from_units(u)]));
            }
            if let Some(re) = sep.filter(|v| is_regexp_value(v)) {
                return crate::js_regex::regexp_split(re, u, limit);
            }
            if limit == 0 {
                return Ok(Value::Array(vec![]));
            }
            let sep = js_utf16(sep.unwrap());
            let mut parts: Vec<Value> = Vec::new();
            if sep.is_empty() {
                for unit in u.iter().take(limit as usize) {
                    parts.push(from_units(&[*unit]));
                }
                return Ok(Value::Array(parts));
            }
            let mut start = 0usize;
            while (parts.len() as u64) < limit as u64 {
                match find_units(&u, &sep, start) {
                    Some(pos) => {
                        parts.push(from_units(&u[start..pos]));
                        start = pos + sep.len();
                        if parts.len() as u64 >= limit as u64 {
                            return Ok(Value::Array(parts));
                        }
                    }
                    None => break,
                }
            }
            if (parts.len() as u64) < limit as u64 {
                parts.push(from_units(&u[start..]));
            }
            Ok(Value::Array(parts))
        }
        "match" => {
            let re_owned;
            let re = match args.first() {
                None => {
                    re_owned = crate::js_regex::regexp_from_string("")?;
                    &re_owned
                }
                Some(v) if is_undefined_value(v) => {
                    re_owned = crate::js_regex::regexp_from_string("")?;
                    &re_owned
                }
                Some(v) if is_regexp_value(v) => v,
                other => {
                    let pattern = other.map(regex_pattern).unwrap_or_else(|| "undefined".to_string());
                    re_owned = crate::js_regex::regexp_from_string(&pattern)?;
                    &re_owned
                }
            };
            crate::js_regex::regexp_match(state, re, u)
        }
        "search" => {
            let re_owned;
            let re = match args.first() {
                None => {
                    re_owned = crate::js_regex::regexp_from_string("")?;
                    &re_owned
                }
                Some(v) if is_undefined_value(v) => {
                    re_owned = crate::js_regex::regexp_from_string("")?;
                    &re_owned
                }
                Some(v) if is_regexp_value(v) => v,
                other => {
                    let pattern = other.map(regex_pattern).unwrap_or_else(|| "undefined".to_string());
                    re_owned = crate::js_regex::regexp_from_string(&pattern)?;
                    &re_owned
                }
            };
            crate::js_regex::regexp_search(re, u)
        }
        _ => Err(not_callable(name)),
    }
}

// ---------------------------------------------------------------------------
// Big unsigned integers for exact number formatting.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Big(Vec<u32>); // little-endian base 1e9 limbs

const BASE: u64 = 1_000_000_000;

impl Big {
    fn from_u64(mut v: u64) -> Self {
        let mut limbs = Vec::new();
        while v > 0 {
            limbs.push((v % BASE) as u32);
            v /= BASE;
        }
        Big(limbs)
    }

    fn mul_small(&mut self, m: u32) {
        let mut carry = 0u64;
        for limb in self.0.iter_mut() {
            let cur = *limb as u64 * m as u64 + carry;
            *limb = (cur % BASE) as u32;
            carry = cur / BASE;
        }
        while carry > 0 {
            self.0.push((carry % BASE) as u32);
            carry /= BASE;
        }
    }

    fn mul_pow2(&mut self, mut bits: u32) {
        while bits > 0 {
            let step = bits.min(29);
            self.mul_small(1u32 << step);
            bits -= step;
        }
    }

    fn mul_pow10(&mut self, mut n: usize) {
        while n > 0 {
            let step = n.min(9);
            self.mul_small(10u32.pow(step as u32));
            n -= step;
        }
    }

    /// Divide by 2, returning the remainder bit.
    fn div2_rem(&mut self) -> u32 {
        let mut rem = 0u64;
        for limb in self.0.iter_mut().rev() {
            let cur = rem * BASE + *limb as u64;
            *limb = (cur / 2) as u32;
            rem = cur % 2;
        }
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
        rem as u32
    }

    /// Divide by small `d`, returning remainder.
    fn add_small(&mut self, v: u32) {
        let mut carry = v as u64;
        let mut i = 0;
        while carry > 0 {
            if i == self.0.len() {
                self.0.push(0);
            }
            let cur = self.0[i] as u64 + carry;
            self.0[i] = (cur % BASE) as u32;
            carry = cur / BASE;
            i += 1;
        }
    }

    fn to_decimal(&self) -> String {
        if self.0.is_empty() {
            return "0".to_string();
        }
        let mut s = self.0.last().unwrap().to_string();
        for limb in self.0.iter().rev().skip(1) {
            s.push_str(&format!("{limb:09}"));
        }
        s
    }
}

/// Decompose finite non-zero `x` into `mantissa * 2^exp`.
fn decompose(x: f64) -> (u64, i32) {
    let bits = x.abs().to_bits();
    let raw_exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    if raw_exp == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), raw_exp - 1075)
    }
}

/// `Number.prototype.toFixed`.
fn number_to_fixed(x: f64, f: usize) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    let neg = x < 0.0;
    if !x.is_finite() {
        return if neg { "-Infinity" } else { "Infinity" }.to_string();
    }
    if x.abs() >= 1e21 {
        return js_str(&crate::render_common::json_num(x));
    }
    let n_dec = if x == 0.0 {
        "0".to_string()
    } else {
        let (m, e) = decompose(x);
        let mut num = Big::from_u64(m);
        num.mul_pow10(f);
        if e >= 0 {
            num.mul_pow2(e as u32);
            num.to_decimal()
        } else {
            // round(num / 2^k), ties up
            let k = (-e) as u32;
            // quotient via binary long division is slow for big k; use repeated division by 2
            // with remainder tracking: q = num >> k, r = num & (2^k - 1).
            // q = num >> k; round up when the remainder is at least half (ties -> larger n).
            let mut q = num.clone();
            let mut top_rem_bit = 0u32;
            for _ in 0..k {
                // Bits come out lowest first; the highest remainder bit is the last one.
                top_rem_bit = q.div2_rem();
            }
            let round_up = top_rem_bit == 1;
            if round_up {
                q.add_small(1);
            }
            q.to_decimal()
        }
    };
    let mut m = n_dec;
    if f != 0 {
        if m.len() <= f {
            m = format!("{}{}", "0".repeat(f + 1 - m.len()), m);
        }
        let point = m.len() - f;
        m = format!("{}.{}", &m[..point], &m[point..]);
    }
    if neg {
        format!("-{m}")
    } else {
        m
    }
}

const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// Unbiased binary exponent as V8 `Double::Exponent()` computes it for the
/// `integer / radix` check (significand in `[0.5, 1)`).
fn v8_exponent(x: f64) -> i32 {
    let bits = x.to_bits();
    let raw = ((bits >> 52) & 0x7ff) as i32;
    if raw == 0 {
        -1074
    } else {
        raw - 1075
    }
}

/// `Number.prototype.toString(radix)` for radix != 10, replicating V8's
/// `DoubleToRadixStringView` (double arithmetic, so large integers lose low digits).
fn number_to_radix_string(x: f64, radix: u32) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-Infinity" } else { "Infinity" }.to_string();
    }
    if x == 0.0 {
        return "0".to_string();
    }
    let radix_f = radix as f64;
    let negative = x < 0.0;
    let value = if negative { -x } else { x };
    let mut integer = value.floor();
    let mut fraction = value - integer;
    let mut delta = 0.5 * (value.next_up() - value);
    delta = delta.max(f64::from_bits(1));
    let mut frac: Vec<u8> = Vec::new();
    if fraction >= delta {
        frac.push(b'.');
        loop {
            fraction *= radix_f;
            delta *= radix_f;
            let mut digit = fraction.trunc() as u32;
            frac.push(DIGITS[digit as usize]);
            fraction -= digit as f64;
            if (fraction > 0.5 || (fraction == 0.5 && (digit & 1) == 1)) && fraction + delta > 1.0 {
                loop {
                    if frac.last() == Some(&b'.') {
                        frac.pop();
                        integer += 1.0;
                        break;
                    }
                    let c = *frac.last().unwrap();
                    digit = if c > b'9' {
                        (c - b'a' + 10) as u32
                    } else {
                        (c - b'0') as u32
                    };
                    frac.pop();
                    if digit + 1 < radix {
                        frac.push(DIGITS[(digit + 1) as usize]);
                        break;
                    }
                }
                break;
            }
            if fraction < delta {
                break;
            }
        }
    }
    let mut ints: Vec<u8> = Vec::new();
    while v8_exponent(integer / radix_f) > 0 {
        integer /= radix_f;
        ints.push(b'0');
    }
    loop {
        let remainder = integer % radix_f;
        ints.push(DIGITS[remainder.trunc() as usize]);
        integer = (integer - remainder) / radix_f;
        if integer <= 0.0 {
            break;
        }
    }
    ints.reverse();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&ints).unwrap());
    out.push_str(std::str::from_utf8(&frac).unwrap());
    out
}


pub(crate) fn member_key_name(key: &Value) -> String {
    js_str(key)
}

/// If `callee` is a member access (`base.name` or `base[expr]`), return the base
/// expression and the property name.
pub(crate) fn member_call_target<'e>(
    env: &crate::environment::Environment,
    state: &mut RenderState<'_>,
    callee: &'e crate::ast::Expr,
    stack: &mut crate::renderer::CtxStack,
) -> Result<Option<(&'e crate::ast::Expr, Option<String>, Option<&'e crate::ast::Expr>)>> {
    use crate::ast::Expr;
    match callee {
        Expr::GetAttr { base, attr } => Ok(Some((base.as_ref(), Some(attr.clone()), None))),
        Expr::GetItem { base, index } if !matches!(index.as_ref(), Expr::Slice { .. }) => {
            // Leave the key unevaluated so the caller can evaluate the receiver first.
            let _ = (env, state, stack);
            Ok(Some((base.as_ref(), None, Some(index.as_ref()))))
        }
        _ => Ok(None),
    }
}

/// Async counterpart of [`member_call_target`].
#[cfg(feature = "async")]
pub(crate) async fn member_call_target_async<'e>(
    env: &crate::environment::Environment,
    state: &mut RenderState<'_>,
    callee: &'e crate::ast::Expr,
    stack: &mut crate::renderer::CtxStack,
) -> Result<Option<(&'e crate::ast::Expr, Option<String>, Option<&'e crate::ast::Expr>)>> {
    use crate::ast::Expr;
    match callee {
        Expr::GetAttr { base, attr } => Ok(Some((base.as_ref(), Some(attr.clone()), None))),
        Expr::GetItem { base, index } if !matches!(index.as_ref(), Expr::Slice { .. }) => {
            let _ = (env, state, stack);
            Ok(Some((base.as_ref(), None, Some(index.as_ref()))))
        }
        _ => Ok(None),
    }
}

/// en-US `Number.prototype.toLocaleString()` with default options
/// (maximumFractionDigits 3, grouping).
///
/// Locale rounding uses the shortest decimal representation (`ToString`), not the
/// exact binary value used by `toFixed`. So `(1.2345).toLocaleString()` is `1.235`.
fn number_to_locale_string(x: f64) -> String {
    if !x.is_finite() {
        return js_str(&crate::render_common::json_num(x));
    }
    let neg = x.is_sign_negative() && x != 0.0 || (x == 0.0 && x.is_sign_negative());
    let dec = format!("{}", x.abs());
    let (int_part, frac_part) = match dec.split_once('.') {
        Some((i, f)) => (i.to_string(), f.to_string()),
        None => (dec, String::new()),
    };
    let (int, frac) = round_decimal_to(&int_part, &frac_part, 3);
    let grouped = group_en_us(&int);
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&grouped);
    if !frac.is_empty() {
        out.push('.');
        out.push_str(&frac);
    }
    out
}

#[derive(Clone, Copy)]
struct Rounding {
    mode: &'static str,
    negative: bool,
}

impl Rounding {
    const DEFAULT: Self = Self {
        mode: "halfExpand",
        negative: false,
    };

    fn up(&self, last: Option<u8>, rest: &[u8]) -> bool {
        if rest.iter().all(|&b| b == b'0') {
            return false;
        }
        let first = rest[0];
        let above_half = first > b'5' || (first == b'5' && rest[1..].iter().any(|&b| b != b'0'));
        let half = first == b'5' && !above_half;
        match self.mode {
            "ceil" => !self.negative,
            "floor" => self.negative,
            "expand" => true,
            "trunc" => false,
            mode => {
                if above_half {
                    true
                } else if !half {
                    false
                } else {
                    match mode {
                        "halfCeil" => !self.negative,
                        "halfFloor" => self.negative,
                        "halfTrunc" => false,
                        "halfEven" => last
                            .map(|b| (b - b'0') % 2 == 1)
                            .unwrap_or(false),
                        _ => true,
                    }
                }
            }
        }
    }
}

fn rounding_increment_option(opts: Option<&Value>) -> Result<u32> {
    let Some(v) = opts.and_then(|o| o.get("roundingIncrement")) else {
        return Ok(1);
    };
    if is_undefined_value(v) {
        return Ok(1);
    }
    let n = crate::render_common::js_to_number(v);
    let valid = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000];
    if n.is_finite() && (1.0..=5000.0).contains(&n) {
        let increment = n.trunc() as u32;
        if valid.contains(&increment) {
            return Ok(increment);
        }
    }
    Err(RunjucksError::new(
        "RangeError: roundingIncrement value is out of range.",
    ))
}

fn multiply_decimal(digits: &[u8], multiplier: u32) -> Vec<u8> {
    let mut out = vec![b'0'; digits.len()];
    let mut carry = 0;
    for i in (0..digits.len()).rev() {
        let n = u32::from(digits[i] - b'0') * multiplier + carry;
        out[i] = b'0' + (n % 10) as u8;
        carry = n / 10;
    }
    let mut prefix = Vec::new();
    while carry > 0 {
        prefix.push(b'0' + (carry % 10) as u8);
        carry /= 10;
    }
    prefix.reverse();
    prefix.extend(out);
    prefix
}

fn round_decimal_increment(
    int: &str,
    frac: &str,
    digits: usize,
    increment: u32,
    rounding: Rounding,
) -> (String, String) {
    let mut kept = int.as_bytes().to_vec();
    kept.extend(frac.as_bytes().iter().take(digits).copied());
    kept.resize(int.len() + digits, b'0');
    let rest = if frac.len() > digits { &frac.as_bytes()[digits..] } else { &[] };

    let mut quotient = Vec::with_capacity(kept.len());
    let mut remainder = 0;
    for &d in &kept {
        let n = remainder * 10 + u32::from(d - b'0');
        quotient.push(b'0' + (n / increment) as u8);
        remainder = n % increment;
    }

    let mut numerator = remainder.to_string().into_bytes();
    numerator.extend_from_slice(rest);
    let mut doubled = multiply_decimal(&numerator, 2);
    let mut denominator = increment.to_string().into_bytes();
    denominator.resize(denominator.len() + rest.len(), b'0');
    fn normalize(v: &[u8]) -> &[u8] {
        let start = v.iter().position(|&b| b != b'0').unwrap_or(v.len());
        &v[start..]
    }
    doubled = normalize(&doubled).to_vec();
    let denominator = normalize(&denominator);
    let comparison = doubled
        .len()
        .cmp(&denominator.len())
        .then_with(|| doubled.as_slice().cmp(denominator));
    let fractional = if normalize(&numerator).is_empty() {
        [b'0']
    } else {
        match comparison {
            std::cmp::Ordering::Less => [b'1'],
            std::cmp::Ordering::Equal => [b'5'],
            std::cmp::Ordering::Greater => [b'6'],
        }
    };
    if rounding.up(quotient.last().copied(), &fractional) {
        let mut carry = true;
        for d in quotient.iter_mut().rev() {
            if *d == b'9' {
                *d = b'0';
            } else {
                *d += 1;
                carry = false;
                break;
            }
        }
        if carry {
            quotient.insert(0, b'1');
        }
    }
    let mut result = multiply_decimal(&quotient, increment);
    if result.len() < digits + 1 {
        let missing = digits + 1 - result.len();
        result.splice(0..0, std::iter::repeat_n(b'0', missing));
    }
    let fractional_result = result.split_off(result.len() - digits);
    let integer_result = normalize(&result);
    let integer_result = if integer_result.is_empty() {
        "0".to_string()
    } else {
        String::from_utf8(integer_result.to_vec()).unwrap()
    };
    (
        integer_result,
        String::from_utf8(fractional_result)
            .unwrap()
            .trim_end_matches('0')
            .to_string(),
    )
}

/// Round a non-negative decimal (`int` + `frac`) to at most `digits` fractional digits,
/// half away from zero, then drop trailing fractional zeros.
fn round_decimal_to(int: &str, frac: &str, digits: usize) -> (String, String) {
    round_decimal_mode(int, frac, digits, Rounding::DEFAULT)
}

fn round_decimal_mode(int: &str, frac: &str, digits: usize, rounding: Rounding) -> (String, String) {
    if frac.len() <= digits {
        return (int.to_string(), frac.trim_end_matches('0').to_string());
    }
    let kept: Vec<u8> = frac.as_bytes()[..digits].to_vec();
    let last = kept.last().or_else(|| int.as_bytes().last()).copied();
    let round_up = rounding.up(last, &frac.as_bytes()[digits..]);
    let mut kept = kept;
    let mut int_digits: Vec<u8> = int.as_bytes().to_vec();
    if round_up {
        let mut carry = true;
        for d in kept.iter_mut().rev() {
            if !carry {
                break;
            }
            if *d == b'9' {
                *d = b'0';
            } else {
                *d += 1;
                carry = false;
            }
        }
        if carry {
            for d in int_digits.iter_mut().rev() {
                if *d == b'9' {
                    *d = b'0';
                } else {
                    *d += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                int_digits.insert(0, b'1');
            }
        }
    }
    let frac = String::from_utf8(kept).unwrap_or_default();
    (
        String::from_utf8(int_digits).unwrap_or_else(|_| int.to_string()),
        frac.trim_end_matches('0').to_string(),
    )
}

struct LocaleSpec {
    group: &'static str,
    decimal: &'static str,
    indian: bool,
    minus: &'static str,
    /// Some locales (es-ES, it-IT, pl-PL, pt-PT) do not group four-digit integers.
    min_group_digits: usize,
}

fn locale_spec(tag: &str) -> LocaleSpec {
    let lower = tag.to_ascii_lowercase();
    let lang = lower.split(['-', '_']).next().unwrap_or("");
    let indian = lower.contains("-in") || lower.ends_with("_in") || lang == "hi";
    let (group, decimal, minus) = if indian {
        (",", ".", "-")
    } else if matches!(lang, "de" | "es" | "it" | "pt" | "nl" | "id" | "tr" | "da" | "el" | "ro" | "hr") {
        (".", ",", "-")
    } else if lang == "fr" {
        ("\u{202f}", ",", "-")
    } else if matches!(lang, "ru" | "pl" | "uk" | "cs" | "fi") {
        ("\u{00a0}", ",", "-")
    } else if lang == "sv" {
        ("\u{00a0}", ",", "\u{2212}")
    } else {
        (",", ".", "-")
    };
    // Regional locales can differ from the default formatting of their language.
    // In a standard locale tag the region immediately follows the language.
    let region = lower.split(['-', '_']).nth(1).unwrap_or("");
    let regional: Option<(&'static str, &'static str, usize)> = match (lang, region) {
        ("en", "at") | ("en", "be") | ("en", "dd") | ("en", "de") | ("en", "dk") | ("en", "es") | ("en", "id") | ("en", "it") | ("en", "nl") | ("en", "pl") | ("en", "ro") | ("en", "si") => Some((".", ",", 4)),
        ("en", "ch") => Some(("'", ".", 4)),
        ("en", "cz") | ("en", "ee") | ("en", "fi") | ("en", "hu") | ("en", "lt") | ("en", "lv") | ("en", "no") | ("en", "pt") | ("en", "se") | ("en", "sk") | ("en", "ua") | ("en", "za") => Some(("\u{a0}", ",", 4)),
        ("en", "fr") | ("en", "fx") | ("en", "ge") => Some(("\u{202f}", ",", 4)),
        ("en", "in") => Some((",", ".", 4)),
        ("de", "at") => Some(("\u{a0}", ",", 4)),
        ("de", "ch") | ("de", "li") => Some(("'", ".", 4)),
        ("es", "419") | ("es", "br") | ("es", "bz") | ("es", "cu") | ("es", "do") | ("es", "gt") | ("es", "hn") | ("es", "mx") | ("es", "ni") | ("es", "pa") | ("es", "pe") | ("es", "pr") | ("es", "pz") | ("es", "sv") | ("es", "us") => Some((",", ".", 4)),
        ("es", "ar") | ("es", "bo") | ("es", "cl") | ("es", "co") | ("es", "ec") | ("es", "py") | ("es", "uy") | ("es", "ve") => Some((".", ",", 4)),
        ("es", "cr") => Some(("\u{a0}", ",", 4)),
        ("it", "ch") => Some(("'", ".", 5)),
        ("pt", "ao") => Some(("\u{a0}", ",", 4)),
        ("pt", "ch") | ("pt", "cv") | ("pt", "gq") | ("pt", "gw") | ("pt", "lu") | ("pt", "mo") | ("pt", "mz") | ("pt", "pt") | ("pt", "st") | ("pt", "tl") | ("pt", "tp") => Some(("\u{a0}", ",", 5)),
        ("fr", "ca") => Some(("\u{a0}", ",", 4)),
        ("fr", "ch") => Some(("'", ",", 4)),
        ("fr", "lu") | ("fr", "ma") => Some((".", ",", 4)),
        ("ru", "ua") => Some(("\u{a0}", ",", 5)),
        _ => None,
    };
    // Default Portuguese is Brazilian Portuguese, which groups four-digit numbers.
    let min_group_digits = if matches!(lang, "es" | "it" | "pl") && !lower.contains("mx") {
        5
    } else {
        4
    };
    let (group, decimal, min_group_digits) =
        regional.unwrap_or((group, decimal, min_group_digits));
    let minus = if matches!(lang, "hr" | "fi") { "\u{2212}" } else { minus };
    LocaleSpec {
        group,
        decimal,
        indian,
        minus,
        min_group_digits,
    }
}

fn requested_locale(args: &[Value]) -> Result<String> {
    let Some(v) = args.first() else {
        return Ok("en-US".to_string());
    };
    if is_undefined_value(v) {
        return Ok("en-US".to_string());
    }
    let tag = match v {
        Value::Array(a) => crate::value::array_elems(a)
            .first()
            .map(js_str)
            .unwrap_or_else(|| "en-US".to_string()),
        other => js_str(other),
    };
    if tag.contains('_') {
        return Err(RunjucksError::new(
            "RangeError: Incorrect locale information provided",
        ));
    }
    Ok(tag)
}

fn option_usize(opts: Option<&Value>, key: &str) -> Option<usize> {
    let v = opts?.get(key)?;
    if is_undefined_value(v) || v.is_null() {
        return None;
    }
    let n = crate::render_common::js_to_number(v);
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    Some(n.trunc() as usize)
}

fn locale_grouping(opts: Option<&Value>, notation: &str) -> Result<&'static str> {
    let default = if notation == "compact" { "min2" } else { "auto" };
    let Some(v) = opts.and_then(|o| o.get("useGrouping")) else {
        return Ok(default);
    };
    if is_undefined_value(v) {
        return Ok(default);
    }
    if v == &Value::Bool(true) {
        return Ok("always");
    }
    if !crate::render_common::is_truthy(v) {
        return Ok("false");
    }
    let value = js_str(v);
    match value.as_str() {
        // The literal strings "true" and "false" retain the notation's default.
        "true" | "false" => Ok(default),
        "auto" => Ok("auto"),
        "always" => Ok("always"),
        "min2" => Ok("min2"),
        _ => Err(RunjucksError::new(format!(
            "RangeError: Value {value} out of range for Intl.NumberFormat options property useGrouping"
        ))),
    }
}

fn shift_decimal(int: &str, frac: &str, places: usize) -> (String, String) {
    let mut digits = String::from(int);
    digits.push_str(frac);
    let point = int.len() + places;
    if digits.len() < point {
        digits.push_str(&"0".repeat(point - digits.len()));
    }
    let (i, f) = digits.split_at(point);
    let i = i.trim_start_matches('0');
    (
        if i.is_empty() { "0".to_string() } else { i.to_string() },
        f.to_string(),
    )
}

fn group_digits(int: &str, sep: &str, indian: bool) -> String {
    let chars: Vec<char> = int.chars().collect();
    let n = chars.len();
    if n <= 3 {
        return int.to_string();
    }
    let mut out = String::new();
    if !indian {
        for (i, c) in chars.iter().enumerate() {
            if i > 0 && (n - i) % 3 == 0 {
                out.push_str(sep);
            }
            out.push(*c);
        }
        return out;
    }
    // Indian grouping: last three digits, then groups of two.
    let head = n - 3;
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && i < head && (head - i) % 2 == 0 {
            out.push_str(sep);
        }
        if i == head {
            out.push_str(sep);
        }
        out.push(*c);
    }
    out
}


#[derive(Clone, Copy, PartialEq)]
enum CurrencyLayout {
    /// `$1,234.50`, negative `-$1,234.50`.
    Prefix,
    /// Symbol, NBSP, sign, number: nl-NL `\u{20ac}\u{a0}1.234,50`, negative `\u{20ac}\u{a0}-1.234,50`.
    PrefixSpaced,
    /// `1.234,50 \u{20ac}`, negative `-1.234,50 \u{20ac}`.
    Suffix,
    /// de-CH `EUR 1'234.50`, negative `EUR-1'234.50`.
    PrefixSpacedSignAfter,
}

fn currency_fraction_digits(code: &str) -> usize {
    match code {
        "CLF" | "UYW" => 4,
        "BHD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "ADP" | "AFN" | "ALL" | "BIF" | "BYR" | "CLP" | "COP" | "DJF" | "ESP" | "GNF"
        | "HUF" | "IDR" | "IQD" | "IRR" | "ISK" | "ITL" | "JPY" | "KMF" | "KPW" | "KRW"
        | "LAK" | "LBP" | "LUF" | "MGA" | "MGF" | "MMK" | "MRO" | "PKR" | "PYG" | "RWF"
        | "SLL" | "SOS" | "STD" | "SYP" | "TMM" | "TRL" | "UGX" | "UYI" | "VND" | "VUV"
        | "XAF" | "XOF" | "XPF" | "YER" | "ZMK" | "ZWD" => 0,
        _ => 2,
    }
}

fn currency_layout(tag: &str) -> CurrencyLayout {
    let lower = tag.to_ascii_lowercase().replace('_', "-");
    let lang = lower.split('-').next().unwrap_or("");
    let region = lower.split('-').nth(1).unwrap_or("");
    if lower == "de-ch" {
        return CurrencyLayout::PrefixSpacedSignAfter;
    }
    if lang == "nl"
        || lower == "pt-br"
        || (lang == "pt" && region.is_empty())
        || lower == "de-at"
        || lower == "es-mx"
        || lower == "en-au"
    {
        return CurrencyLayout::PrefixSpaced;
    }
    if matches!(
        lang,
        "de" | "fr" | "es" | "it" | "pt" | "ru" | "sv" | "pl" | "da" | "fi" | "cs" | "nb"
            | "no" | "uk" | "el" | "ro" | "hu" | "vi" | "ca" | "sk" | "bg" | "hr" | "lt"
            | "sl" | "et" | "lv" | "sr" | "is"
    ) {
        return CurrencyLayout::Suffix;
    }
    CurrencyLayout::Prefix
}

/// Currency symbol as ICU/CLDR renders it for `locale` (symbol display).
fn currency_symbol(tag: &str, code: &str) -> String {
    currency_symbol_mode(tag, code, false)
}

fn currency_symbol_mode(tag: &str, code: &str, narrow: bool) -> String {
    type Symbols = std::collections::HashMap<
        &'static str,
        (&'static str, std::collections::HashMap<&'static str, &'static str>),
    >;
    static DATA: std::sync::OnceLock<Symbols> = std::sync::OnceLock::new();
    static NARROW: std::sync::OnceLock<Symbols> = std::sync::OnceLock::new();
    let (cell, source) = if narrow {
        (&NARROW, include_str!("js_currency_narrow_symbols.tsv"))
    } else {
        (&DATA, include_str!("js_currency_symbols.tsv"))
    };
    let data = cell.get_or_init(|| {
        source
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let mut fields = line.split('\t');
                let locale = fields.next().unwrap();
                let parent = fields.next().unwrap();
                let symbols = fields.filter_map(|field| field.split_once('=')).collect();
                (locale, (parent, symbols))
            })
            .collect()
    });
    let lower = tag.to_ascii_lowercase().replace('_', "-");
    let code = code.to_ascii_uppercase();
    let mut parts: Vec<&str> = lower.split('-').collect();
    // Extensions and private-use subtags do not affect the currency symbol locale.
    if let Some(i) = parts.iter().enumerate().skip(1).find(|(_, p)| p.len() == 1).map(|(i, _)| i) {
        parts.truncate(i);
    }
    let mut locale = "en";
    while !parts.is_empty() {
        let key = parts.join("-");
        if let Some((&k, _)) = data.get_key_value(key.as_str()) {
            locale = k;
            break;
        }
        parts.pop();
    }
    loop {
        let Some((parent, symbols)) = data.get(locale) else {
            return code;
        };
        if let Some(symbol) = symbols.get(code.as_str()) {
            return (*symbol).to_string();
        }
        if *parent == "-" {
            return code;
        }
        locale = parent;
    }
}

/// Read an explicit fraction-digit option, rejecting values outside 0..=100 like Intl.
fn fraction_digits_option(opts: Option<&Value>, key: &str) -> Result<Option<usize>> {
    let Some(v) = opts.and_then(|o| o.get(key)) else {
        return Ok(None);
    };
    if is_undefined_value(v) {
        return Ok(None);
    }
    let n = crate::render_common::js_to_number(v);
    let t = n.trunc();
    if !n.is_finite() || t < 0.0 || t > 100.0 {
        return Err(RunjucksError::new(format!(
            "RangeError: {key} value is out of range."
        )));
    }
    Ok(Some(t as usize))
}

/// Read significant-digit options. Intl in the reference runtime accepts 1..=21.
fn significant_digits(opts: Option<&Value>) -> Result<Option<(usize, usize)>> {
    let get = |key: &str| -> Result<Option<usize>> {
        let Some(v) = opts.and_then(|o| o.get(key)) else {
            return Ok(None);
        };
        if is_undefined_value(v) {
            return Ok(None);
        }
        let n = crate::render_common::js_to_number(v);
        let t = n.trunc();
        if !n.is_finite() || t < 1.0 || t > 21.0 {
            return Err(RunjucksError::new(format!(
                "RangeError: {key} value is out of range."
            )));
        }
        Ok(Some(t as usize))
    };
    let min = get("minimumSignificantDigits")?;
    let max = get("maximumSignificantDigits")?;
    if min.is_none() && max.is_none() {
        return Ok(None);
    }
    let min = min.unwrap_or(1);
    let max = max.unwrap_or(21);
    if min > max {
        return Err(RunjucksError::new(
            "RangeError: maximumSignificantDigits value is out of range.",
        ));
    }
    Ok(Some((min, max)))
}

fn round_significant_digits(int: &str, frac: &str, min: usize, max: usize, rounding: Rounding) -> (String, String) {
    let mut all = Vec::with_capacity(int.len() + frac.len());
    all.extend_from_slice(int.as_bytes());
    all.extend_from_slice(frac.as_bytes());
    let Some(first) = all.iter().position(|&b| b != b'0') else {
        return ("0".to_string(), "0".repeat(min - 1));
    };
    // Position of the decimal point relative to the first significant digit.
    let mut point = int.len() as isize - first as isize;
    let mut digits = all[first..].to_vec();
    if digits.len() > max {
        let last = if max > 0 { Some(digits[max - 1]) } else { None };
        let round_up = rounding.up(last, &digits[max..]);
        digits.truncate(max);
        if round_up {
            let mut carry = true;
            for d in digits.iter_mut().rev() {
                if *d == b'9' {
                    *d = b'0';
                } else {
                    *d += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                digits.insert(0, b'1');
                point += 1;
            }
        }
    }
    while digits.len() > min && digits.last() == Some(&b'0') {
        digits.pop();
    }
    if digits.len() < min {
        digits.resize(min, b'0');
    }
    let (out_int, out_frac) = if point <= 0 {
        let mut f = vec![b'0'; (-point) as usize];
        f.extend(digits);
        (b"0".to_vec(), f)
    } else {
        let p = point as usize;
        if digits.len() < p {
            digits.resize(p, b'0');
        }
        let f = digits.split_off(p);
        (digits, f)
    };
    (
        String::from_utf8(out_int).unwrap(),
        String::from_utf8(out_frac).unwrap(),
    )
}

fn locale_enum_option(
    opts: Option<&Value>,
    key: &str,
    allowed: &[&'static str],
    default: &'static str,
) -> Result<&'static str> {
    let Some(v) = opts.and_then(|o| o.get(key)) else {
        return Ok(default);
    };
    if is_undefined_value(v) {
        return Ok(default);
    }
    let value = js_str(v);
    allowed.iter().copied().find(|a| *a == value).ok_or_else(|| {
        RunjucksError::new(format!(
            "RangeError: Value {value} out of range for Intl.NumberFormat options property {key}"
        ))
    })
}

fn currency_uses_accounting(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase().replace('_', "-");
    let mut parts = lower.split('-');
    let lang = parts.next().unwrap_or("");
    let region = parts.next().unwrap_or("");
    let regional = format!("{lang}-{region}");
    if matches!(
        regional.as_str(),
        "en-ch" | "en-at" | "en-fr" | "en-de" | "en-nl" | "en-be" | "en-no"
            | "en-se" | "en-ua" | "en-es" | "en-pt"
    ) {
        return false;
    }
    if matches!(regional.as_str(), "es-ar" | "pt-ch" | "pt-lu" | "pt-pt") {
        return true;
    }
    matches!(
        lang,
        "af" | "ak" | "am" | "ar" | "as" | "bg" | "bm" | "bn" | "br" | "ca"
            | "cy" | "ee" | "en" | "eo" | "et" | "eu" | "fa" | "fo" | "fr" | "fy"
            | "ga" | "gd" | "gl" | "gu" | "ia" | "ig" | "ja" | "km" | "kn" | "ko"
            | "ku" | "ml" | "mr" | "ms" | "nd" | "nl" | "nn" | "no" | "nb" | "or"
            | "pl" | "ps" | "rm" | "ro" | "si" | "sk" | "sl" | "sn" | "so" | "sq"
            | "sr" | "ss" | "ta" | "te" | "th" | "tr" | "ug" | "ur" | "uz" | "vai"
            | "yo" | "yue" | "zh" | "zu"
    )
}

fn requested_numbering(tag: &str, opts: Option<&Value>) -> Result<Option<(&'static str, &'static str)>> {
    let requested = match opts.and_then(|o| o.get("numberingSystem")) {
        Some(v) if !is_undefined_value(v) => {
            let name = js_str(v);
            if !name.split('-').all(|p| {
                (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())
            }) {
                return Err(RunjucksError::new(format!(
                    "RangeError: Invalid numberingSystem : {name}"
                )));
            }
            // An explicit option takes precedence over the locale extension.
            Some(name)
        }
        _ => {
            let parts: Vec<&str> = tag.split('-').collect();
            let mut found = None;
            let mut in_unicode = false;
            for (i, p) in parts.iter().enumerate().skip(1) {
                if p.len() == 1 {
                    if in_unicode || p.eq_ignore_ascii_case("x") {
                        break;
                    }
                    in_unicode = p.eq_ignore_ascii_case("u");
                } else if in_unicode && p.eq_ignore_ascii_case("nu") {
                    found = parts
                        .get(i + 1)
                        .filter(|v| v.len() > 2)
                        .map(|v| v.to_ascii_lowercase());
                    break;
                }
            }
            found
        }
    };
    Ok(requested.as_deref().and_then(|name| {
        crate::js_locale::numbering_system(name)
    }))
}

fn map_numbering_digits(s: &str, digits: &str) -> String {
    let digits: Vec<char> = digits.chars().collect();
    s.chars()
        .map(|c| {
            if c.is_ascii_digit() {
                digits[(c as u8 - b'0') as usize]
            } else {
                c
            }
        })
        .collect()
}

fn format_locale_number(x: f64, args: &[Value]) -> Result<String> {
    let tag = requested_locale(args)?;
    let mut spec = locale_spec(&tag);
    let opts = args.get(1).filter(|v| v.is_object() && !is_undefined_value(v));
    let numbering = requested_numbering(&tag, opts)?;
    let numbering_name = numbering.map(|(name, _)| name).unwrap_or("");
    match numbering_name {
        "arab" => {
            spec.group = "\u{066c}";
            spec.decimal = "\u{066b}";
        }
        "arabext" => {
            spec.group = "\u{066c}";
            spec.decimal = "\u{066b}";
        }
        _ => {}
    }
    let style = opts
        .and_then(|o| o.get("style"))
        .and_then(|v| v.as_str())
        .unwrap_or("decimal");
    let percent = style == "percent";
    let currency = style == "currency";
    let currency_code = opts
        .and_then(|o| o.get("currency"))
        .map(js_str)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let notation = locale_enum_option(
        opts,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
        "standard",
    )?;
    let compact_display = locale_enum_option(opts, "compactDisplay", &["short", "long"], "short")?;
    let sign_display = locale_enum_option(
        opts,
        "signDisplay",
        &["auto", "always", "never", "exceptZero", "negative"],
        "auto",
    )?;
    let loc = crate::js_locale::locale(&tag);
    let unit = if style == "unit" {
        let Some(v) = opts
            .and_then(|o| o.get("unit"))
            .filter(|v| !is_undefined_value(v))
        else {
            return Err(RunjucksError::new(
                "TypeError: Invalid unit argument for Intl.NumberFormat() ''",
            ));
        };
        let u = js_str(v);
        if !crate::js_locale::valid_unit(&u) {
            return Err(RunjucksError::new(format!(
                "RangeError: Invalid unit argument for Intl.NumberFormat() '{u}'"
            )));
        }
        Some(u)
    } else {
        None
    };
    let unit_display = if unit.is_some() {
        locale_enum_option(opts, "unitDisplay", &["short", "long", "narrow"], "short")?
    } else {
        "short"
    };
    let currency_digits = currency_fraction_digits(&currency_code);
    let default_max = if percent {
        0
    } else if currency && notation == "standard" {
        currency_digits
    } else {
        3
    };
    let default_min = if currency && notation == "standard" { currency_digits } else { 0 };
    // By default, significant-digit precision takes precedence over
    // fractional-digit precision.
    let rounding_priority = locale_enum_option(
        opts,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
        "auto",
    )?;
    let combined_rounding = rounding_priority != "auto";
    let significant = significant_digits(opts)?;
    let fraction_opts = if significant.is_some() && !combined_rounding {
        None
    } else {
        opts
    };
    let explicit_max = fraction_digits_option(fraction_opts, "maximumFractionDigits")?;
    let explicit_min = fraction_digits_option(fraction_opts, "minimumFractionDigits")?;
    let mut max_frac = explicit_max.unwrap_or(default_max);
    let mut min_frac = explicit_min.unwrap_or(default_min);
    if let (Some(lo), Some(hi)) = (explicit_min, explicit_max) {
        if lo > hi {
            return Err(RunjucksError::new(
                "RangeError: maximumFractionDigits value is out of range.",
            ));
        }
    }
    if explicit_min.is_none()
        && explicit_max.is_some()
        && min_frac > max_frac
    {
        // An explicit maximum below the default minimum lowers the minimum.
        min_frac = max_frac;
    }
    if min_frac > max_frac {
        max_frac = min_frac;
    }
    if max_frac > 100 {
        max_frac = 100;
    }
    if min_frac > 100 {
        min_frac = 100;
    }
    let min_int = match opts.and_then(|o| o.get("minimumIntegerDigits")) {
        None => 1,
        Some(v) if is_undefined_value(v) => 1,
        Some(v) => {
            let n = crate::render_common::js_to_number(v);
            if !n.is_finite() || n < 1.0 || n > 21.0 {
                return Err(RunjucksError::new(
                    "RangeError: minimumIntegerDigits value is out of range.",
                ));
            }
            n.trunc() as usize
        }
    };
    let grouping_mode = locale_grouping(opts, notation)?;

    let non_finite = !x.is_finite();
    let neg = x.is_sign_negative() && !x.is_nan();
    let dec = format!("{}", x.abs());
    let (mut int_part, mut frac_part) = match dec.split_once('.') {
        Some((i, f)) => (i.to_string(), f.to_string()),
        None => (dec, String::new()),
    };
    if percent {
        let shifted = shift_decimal(&int_part, &frac_part, 2);
        int_part = shifted.0;
        frac_part = shifted.1;
    }
    let default_compact_rounding = notation == "compact"
        && !combined_rounding
        && significant.is_none()
        && explicit_max.is_none()
        && explicit_min.is_none();
    let rounding_increment = rounding_increment_option(opts)?;
    if rounding_increment != 1 {
        if min_frac != max_frac {
            return Err(RunjucksError::new(
                "RangeError: maximumFractionDigits value is out of range.",
            ));
        }
        if significant.is_some() || combined_rounding {
            return Err(RunjucksError::new("TypeError: RoundingType is not fractionDigits"));
        }
    }
    let rounding = Rounding {
        mode: locale_enum_option(
            opts,
            "roundingMode",
            &[
                "ceil",
                "floor",
                "expand",
                "trunc",
                "halfCeil",
                "halfFloor",
                "halfExpand",
                "halfTrunc",
                "halfEven",
            ],
            "halfExpand",
        )?,
        negative: neg,
    };
    let round = |i: &str, f: &str| -> (String, String) {
        if combined_rounding {
            let (min, max) = significant.unwrap_or((1, 21));
            let significant_result = round_significant_digits(i, f, min, max, rounding);
            // Compare rounding magnitudes after significant-digit carry.
            let significant_magnitude =
                crate::js_locale::magnitude(&significant_result.0, &significant_result.1)
                    .unwrap_or(0)
                    - max as i32
                    + 1;
            let fixed_is_more_precise = -(max_frac as i32) < significant_magnitude;
            let use_fixed = if rounding_priority == "morePrecision" {
                fixed_is_more_precise
            } else {
                !fixed_is_more_precise
            };
            if use_fixed {
                let (fixed_int, mut fixed_frac) = round_decimal_mode(i, f, max_frac, rounding);
                while fixed_frac.len() < min_frac {
                    fixed_frac.push('0');
                }
                (fixed_int, fixed_frac)
            } else {
                significant_result
            }
        } else if let Some((min, max)) = significant {
            round_significant_digits(i, f, min, max, rounding)
        } else if default_compact_rounding {
            if crate::js_locale::magnitude(i, f).is_some_and(|m| m >= 2) {
                round_decimal_mode(i, f, 0, rounding)
            } else {
                round_significant_digits(i, f, 1, 2, rounding)
            }
        } else {
            let (i, mut f) = if rounding_increment == 1 {
                round_decimal_mode(i, f, max_frac, rounding)
            } else {
                round_decimal_increment(i, f, max_frac, rounding_increment, rounding)
            };
            while f.len() < min_frac {
                f.push('0');
            }
            (i, f)
        }
    };

    let mut exponent = None;
    let mut compact_pattern: Option<&'static str> = None;
    let mut compact_scale = 0;
    let (mut int, mut frac) = if non_finite {
        ("0".to_string(), String::new())
    } else if matches!(notation, "scientific" | "engineering") {
        let engineering = notation == "engineering";
        let normalize = |m: i32| if engineering { m.div_euclid(3) * 3 } else { m };
        let mut exp = crate::js_locale::magnitude(&int_part, &frac_part)
            .map(normalize)
            .unwrap_or(0);
        let (i, f) = crate::js_locale::scale(&int_part, &frac_part, -exp);
        let mut rounded = round(&i, &f);
        let limit = if engineering { 3 } else { 1 };
        if rounded.0.len() > limit {
            exp += if engineering { 3 } else { 1 };
            let (i, f) = crate::js_locale::scale(&int_part, &frac_part, -exp);
            rounded = round(&i, &f);
        }
        exponent = Some(exp);
        rounded
    } else if notation == "compact" {
        let compact_loc = &loc;
        let display = if currency { "short" } else { compact_display };
        let mut entry = crate::js_locale::compact(
            compact_loc,
            display,
            crate::js_locale::magnitude(&int_part, &frac_part),
            "other",
        );
        let mut scale = entry.map(|e| e.0).unwrap_or(0);
        let (i, f) = crate::js_locale::scale(&int_part, &frac_part, -scale);
        let mut rounded = round(&i, &f);
        if let Some(m) = crate::js_locale::magnitude(&rounded.0, &rounded.1) {
            let next = crate::js_locale::compact(compact_loc, display, Some(m + scale), "other");
            let next_scale = next.map(|e| e.0).unwrap_or(0);
            if next_scale != scale {
                scale = next_scale;
                let (i, f) = crate::js_locale::scale(&int_part, &frac_part, -scale);
                rounded = round(&i, &f);
            }
            entry = next;
        }
        if let Some((_, pattern)) = entry {
            let mut plural = crate::js_locale::plural(&loc, &rounded.0, &rounded.1);
            if rounded.0 == "1"
                && rounded.1.is_empty()
                && crate::js_locale::compact(&loc, display, Some(scale), "exact1")
                    .is_some_and(|(scale_one, pattern_one)| {
                        scale_one == scale && !pattern_one.contains("{0}")
                    })
            {
                plural = "exact1";
            }
            compact_pattern = Some(pattern);
            compact_scale = scale;
            if let Some(m) = crate::js_locale::magnitude(&rounded.0, &rounded.1) {
                if let Some((s, pattern)) =
                    crate::js_locale::compact(&loc, display, Some(m + scale), plural)
                {
                    if s == scale {
                        compact_pattern = Some(pattern);
                    }
                }
            }
        }
        rounded
    } else {
        round(&int_part, &frac_part)
    };
    while int.len() < min_int {
        int.insert(0, '0');
    }
    let grouping = grouping_mode != "false";
    let min_group_digits = match grouping_mode {
        "always" => 4,
        "min2" => spec.min_group_digits.max(5),
        "auto" if notation == "compact" => spec.min_group_digits.max(5),
        _ => spec.min_group_digits,
    };
    let plural = crate::js_locale::plural(&loc, &int, &frac);
    // Compact currency names follow the plural category of the full amount.
    let currency_plural = if notation == "compact" && compact_scale != 0 && !non_finite {
        let (expanded_int, expanded_frac) =
            crate::js_locale::scale(&int, &frac, compact_scale);
        crate::js_locale::plural(&loc, &expanded_int, &expanded_frac)
    } else {
        plural
    };
    let rounded_zero = !non_finite
        && int.bytes().all(|b| b == b'0')
        && frac.bytes().all(|b| b == b'0');
    let grouped = if grouping && int.len() >= min_group_digits {
        group_digits(&int, spec.group, spec.indian)
    } else {
        int
    };
    let mut number = String::new();
    if non_finite {
        number.push_str(if x.is_nan() { "NaN" } else { "∞" });
    } else {
        number.push_str(&grouped);
        if !frac.is_empty() {
            number.push_str(spec.decimal);
            number.push_str(&frac);
        }
    }
    if let Some(exp) = exponent {
        match numbering_name {
            "arab" if exp < 0 => number.push_str(&format!("\u{0627}\u{0633}\u{061c}-{}", exp.unsigned_abs())),
            "arab" => number.push_str(&format!("\u{0627}\u{0633}{exp}")),
            "arabext" if exp < 0 => number.push_str(&format!(
                "\u{00d7}\u{06f1}\u{06f0}^\u{200e}-\u{200e}{}",
                exp.unsigned_abs()
            )),
            "arabext" => number.push_str(&format!("\u{00d7}\u{06f1}\u{06f0}^{exp}")),
            _ => number.push_str(&crate::js_locale::exponent(&loc, exp)),
        }
    }
    if let Some((_, digits)) = numbering {
        number = map_numbering_digits(&number, digits);
    }
    if let Some(pattern) = compact_pattern {
        number = pattern.replacen("{0}", &number, 1);
    }
    let negative_sign = if neg { spec.minus } else { "" };
    let signed_value = if neg { spec.minus } else { "+" };
    let sign = match sign_display {
        "never" => "",
        "always" => signed_value,
        "exceptZero" => {
            if rounded_zero || x.is_nan() {
                ""
            } else {
                signed_value
            }
        }
        "negative" => {
            if rounded_zero {
                ""
            } else {
                negative_sign
            }
        }
        _ => negative_sign,
    };
    let currency_sign =
        locale_enum_option(opts, "currencySign", &["standard", "accounting"], "standard")?;
    let currency_display = opts
        .and_then(|o| o.get("currencyDisplay"))
        .and_then(Value::as_str);
    let accounting = currency
        && numbering_name != "arab"
        && currency_sign == "accounting"
        && neg
        && !sign.is_empty()
        && compact_pattern.is_none()
        && currency_display != Some("name")
        && currency_uses_accounting(&tag);
    let localized_sign;
    let sign = if accounting {
        ""
    } else if !sign.is_empty() && numbering_name == "arab" {
        localized_sign = format!("\u{061c}{sign}");
        localized_sign.as_str()
    } else if !sign.is_empty() && numbering_name == "arabext" {
        localized_sign = format!("\u{200e}{sign}\u{200e}");
        localized_sign.as_str()
    } else {
        sign
    };

    let mut out = String::new();
    if currency
        && !currency_code.is_empty()
        && opts.and_then(|o| o.get("currencyDisplay")).and_then(|v| v.as_str()) == Some("name")
    {
        let plural = if non_finite { "other" } else { currency_plural };
        let (pattern, name) = crate::js_locale::currency_name(
            &loc,
            &tag,
            plural,
            &currency_code,
            compact_pattern.is_some(),
        );
        out.push_str(sign);
        let mut rest = pattern;
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            if rest[i..].starts_with("{0}") {
                out.push_str(&number);
                rest = &rest[i + 3..];
            } else if rest[i..].starts_with("{1}") {
                out.push_str(&name);
                rest = &rest[i + 3..];
            } else {
                out.push('{');
                rest = &rest[i + 1..];
            }
        }
        out.push_str(rest);
    } else if currency {
        if currency_code.is_empty() {
            return Err(RunjucksError::new(
                "TypeError: Currency code is required with currency style.",
            ));
        }
        let display = opts
            .and_then(|o| o.get("currencyDisplay"))
            .and_then(|v| v.as_str())
            .unwrap_or("symbol");
        let symbol = if display == "code" {
            currency_code.clone()
        } else if display == "narrowSymbol" {
            currency_symbol_mode(&tag, &currency_code, true)
        } else {
            currency_symbol(&tag, &currency_code)
        };
        // A symbol spelled as the ISO code is separated from the amount by a space
        // in prefix layouts that otherwise abut the symbol.
        let code_like = symbol == currency_code
            || symbol.chars().last().is_some_and(|c| c.is_alphabetic() || c == '.');
        let layout = if numbering_name == "arab" {
            CurrencyLayout::Suffix
        } else {
            currency_layout(&tag)
        };
        match layout {
            CurrencyLayout::Prefix => {
                out.push_str(sign);
                out.push_str(&symbol);
                if code_like && !non_finite {
                    out.push('\u{00a0}');
                }
                out.push_str(&number);
            }
            CurrencyLayout::PrefixSpaced | CurrencyLayout::PrefixSpacedSignAfter => {
                let lower = tag.to_ascii_lowercase().replace('_', "-");
                let sign_after = lower == "nl" || lower.starts_with("nl-") || lower == "de-ch";
                if !sign_after {
                    out.push_str(sign);
                }
                out.push_str(&symbol);
                out.push('\u{00a0}');
                if sign_after {
                    out.push_str(sign);
                }
                out.push_str(&number);
            }
            CurrencyLayout::Suffix
                if accounting
                    && matches!(
                        tag.to_ascii_lowercase().split('-').next().unwrap_or(""),
                        "nb" | "no" | "nn"
                    ) =>
            {
                out.push_str(&symbol);
                out.push('\u{00a0}');
                out.push_str(&number);
            }
            CurrencyLayout::Suffix => {
                out.push_str(sign);
                out.push_str(&number);
                out.push('\u{00a0}');
                out.push_str(&symbol);
            }
        }
    } else {
        out.push_str(sign);
        out.push_str(&number);
    }
    if accounting {
        out = format!("({out})");
    }
    if percent && numbering_name == "arab" {
        out.push_str("\u{066a}\u{061c}");
    } else if percent && numbering_name == "arabext" {
        let lower = tag.to_ascii_lowercase();
        let mut parts = lower.split(['-', '_']);
        let lang = parts.next().unwrap_or("");
        let region = parts.next().unwrap_or("");
        // Some regional variants attach the percent sign directly to the number.
        let attached = match lang {
            "de" | "fr" => region == "ch" || (lang == "de" && region == "li"),
            "es" => matches!(
                region,
                "ar" | "bo" | "cl" | "co" | "ec" | "py" | "uy" | "ve"
                    | "br" | "bz" | "cu" | "do" | "gt" | "hn" | "mx" | "ni" | "pa"
                    | "pe" | "pr" | "pz" | "sv" | "us" | "cr" | "419"
            ),
            _ => false,
        };
        if matches!(lang, "de" | "fr" | "es" | "ru") && !attached {
            out.push('\u{00a0}');
        }
        out.push('\u{066a}');
    } else if percent {
        let lower = tag.to_ascii_lowercase();
        let mut parts = lower.split(['-', '_']);
        let lang = parts.next().unwrap_or("");
        let region = parts.next().unwrap_or("");
        // Some regional variants attach the percent sign directly to the number.
        let attached = match lang {
            "de" | "fr" => region == "ch" || (lang == "de" && region == "li"),
            "es" => matches!(
                region,
                "ar" | "bo" | "cl" | "co" | "ec" | "py" | "uy" | "ve"
                    | "br" | "bz" | "cu" | "do" | "gt" | "hn" | "mx" | "ni" | "pa"
                    | "pe" | "pr" | "pz" | "sv" | "us" | "cr" | "419"
            ),
            _ => false,
        };
        if matches!(lang, "de" | "fr" | "es" | "ru") && !attached {
            out.push('\u{00a0}');
        }
        out.push('%');
    }
    if let Some(unit) = unit {
        let plural = if non_finite { "other" } else { plural };
        let pattern = crate::js_locale::unit_pattern(&loc, unit_display, plural, &unit);
        if let Some((prefix, suffix)) = pattern.split_once("{0}") {
            out = format!("{prefix}{out}{suffix}");
        } else {
            out = pattern;
        }
    }
    Ok(out)
}

fn locale_case(s: &str, args: &[Value], upper: bool) -> String {
    let tag = requested_locale(args).unwrap_or_else(|_| "en-US".to_string());
    let lang = tag.to_ascii_lowercase();
    let lang = lang.split(['-', '_']).next().unwrap_or("");
    let turkic = matches!(lang, "tr" | "az");
    if !turkic {
        return if upper {
            s.to_uppercase()
        } else {
            s.to_lowercase()
        };
    }
    if !upper {
        return crate::js_locale::turkic_lowercase(s);
    }
    let mut out = String::new();
    for c in s.chars() {
        match c {
            'i' => out.push('İ'),
            'ı' => out.push('I'),
            _ => out.extend(c.to_uppercase()),
        }
    }
    out
}
