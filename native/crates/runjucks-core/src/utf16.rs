//! Collision-safe representation of JavaScript UTF-16 strings.
//!
//! Runtime values containing unpaired surrogates are distinct tagged objects.
//! Rendered buffers and individual filter operations use an escaped encoding:
//! every surrogate unit is one private-use character, and any ordinary character
//! in the reserved range is prefixed with an escape character.

use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

const BASE: u32 = 0xE000;
const ESC: char = '\u{E800}';
pub(crate) const KEY: &str = "__runjucks_utf16";
const SAFE_KEY: &str = "__runjucks_utf16_safe";

static CREATED: AtomicBool = AtomicBool::new(false);

#[inline]
fn reserved(c: char) -> bool {
    (BASE..=ESC as u32).contains(&(c as u32))
}

#[inline]
fn first_reserved(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    // EE is the leading UTF-8 byte of U+E000..U+EFFF.
    if !b.contains(&0xEE) {
        return None;
    }
    s.char_indices().find(|&(_, c)| reserved(c)).map(|(i, _)| i)
}

#[inline]
pub(crate) fn push_plain(out: &mut String, s: &str) {
    match first_reserved(s) {
        None => out.push_str(s),
        Some(i) => {
            out.push_str(&s[..i]);
            for c in s[i..].chars() {
                if reserved(c) {
                    out.push(ESC);
                }
                out.push(c);
            }
        }
    }
}

/// Append ordinary, HTML-escaped text to a rendered output buffer.
#[cfg(feature = "async")]
#[inline]
pub(crate) fn push_escaped_plain(out: &mut String, s: &str) {
    let start = out.len();
    crate::filters::push_escaped_html(out, s);
    escape_appended(out, start);
}

/// Escape ordinary text that was just appended to a rendered output buffer.
#[inline]
pub(crate) fn escape_appended(out: &mut String, start: usize) {
    if first_reserved(&out[start..]).is_some() {
        let plain = out.split_off(start);
        push_plain(out, &plain);
    }
}

pub(crate) fn encode_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_plain(&mut out, s);
    out
}

fn marker_unit(c: char) -> Option<u16> {
    let v = c as u32;
    if (BASE..BASE + 0x800).contains(&v) {
        Some(0xD800 + (v - BASE) as u16)
    } else {
        None
    }
}

pub fn decode(s: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == ESC {
            if let Some(next) = chars.next() {
                let mut buf = [0u16; 2];
                units.extend_from_slice(next.encode_utf16(&mut buf));
            }
        } else if let Some(u) = marker_unit(c) {
            units.push(u);
        } else {
            let mut buf = [0u16; 2];
            units.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    units
}

fn encode_units(units: &[u16]) -> String {
    let mut out = String::new();
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok(c) => {
                if reserved(c) {
                    out.push(ESC);
                }
                out.push(c);
            }
            Err(e) => {
                let c = char::from_u32(BASE + u32::from(e.unpaired_surrogate() - 0xD800))
                    .unwrap_or('\u{FFFD}');
                out.push(c);
            }
        }
    }
    out
}

#[inline]
#[doc(hidden)]
pub fn payload(v: &Value) -> Option<(&str, bool)> {
    match v {
        Value::Object(o) if o.len() == 1 || o.len() == 2 => {
            let s = o.get(KEY)?.as_str()?;
            if o.len() == 1 {
                Some((s, false))
            } else if o.get(SAFE_KEY) == Some(&Value::Bool(true)) {
                Some((s, true))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[inline]
pub(crate) fn is_safe(v: &Value) -> bool {
    matches!(payload(v), Some((_, true)))
}

pub(crate) fn from_encoded(s: String, safe: bool) -> Value {
    if first_reserved(&s).is_none() {
        return if safe {
            crate::value::mark_safe(s)
        } else {
            Value::String(s)
        };
    }
    let units = decode(&s);
    match String::from_utf16(&units) {
        Ok(text) => {
            if safe {
                crate::value::mark_safe(text)
            } else {
                Value::String(text)
            }
        }
        Err(_) => {
            let mut o = Map::new();
            o.insert(KEY.to_string(), Value::String(encode_units(&units)));
            if safe {
                o.insert(SAFE_KEY.to_string(), Value::Bool(true));
            }
            Value::Object(o)
        }
    }
}

fn create_unit(u: u16) -> Value {
    if let Some(c) = char::from_u32(u32::from(u)) {
        return Value::String(c.to_string());
    }
    CREATED.store(true, Ordering::Relaxed);
    let c = char::from_u32(BASE + u32::from(u.saturating_sub(0xD800))).unwrap_or('\u{FFFD}');
    let mut o = Map::new();
    o.insert(KEY.to_string(), Value::String(c.to_string()));
    Value::Object(o)
}

pub(crate) fn unit_value(u: u16) -> Value {
    create_unit(u)
}

pub(crate) fn iteration_units(v: &Value) -> Option<Vec<Value>> {
    let (s, _) = payload(v)?;
    Some(decode(s).into_iter().map(create_unit).collect())
}

/// True if a value displays or contains a generated surrogate unit.
#[doc(hidden)]
pub fn contains(v: &Value) -> bool {
    if !CREATED.load(Ordering::Relaxed) {
        return false;
    }
    match v {
        Value::Array(a) => a.iter().any(contains),
        Value::Object(o) => payload(v).is_some() || o.values().any(contains),
        _ => false,
    }
}

/// JavaScript string conversion that preserves surrogate units in escaped form.
pub(crate) fn encoded_string(v: &Value) -> String {
    if let Some((s, _)) = payload(v) {
        return s.to_string();
    }
    if let Value::Array(a) = v {
        let mut out = String::new();
        for (i, item) in a.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if !item.is_null() && !crate::value::is_undefined_value(item) {
                out.push_str(&encoded_string(item));
            }
        }
        return out;
    }
    encode_plain(&crate::value::js_to_string(v))
}

pub(crate) fn string_value(v: &Value) -> Value {
    if contains(v) {
        from_encoded(encoded_string(v), false)
    } else {
        Value::String(crate::value::js_to_string(v))
    }
}

pub(crate) fn concat(a: &Value, b: &Value) -> Value {
    if contains(a) || contains(b) {
        let mut s = encoded_string(a);
        s.push_str(&encoded_string(b));
        from_encoded(s, false)
    } else {
        let mut s = crate::value::js_to_string(a);
        s.push_str(&crate::value::js_to_string(b));
        Value::String(s)
    }
}

pub(crate) fn push_value(out: &mut String, v: &Value, autoescape: bool) -> bool {
    if let Some((s, safe)) = payload(v) {
        if autoescape && !safe {
            out.push_str(&crate::filters::escape_html(s));
        } else {
            out.push_str(s);
        }
        return true;
    }
    if matches!(v, Value::Array(_)) && contains(v) {
        let s = encoded_string(v);
        if autoescape {
            out.push_str(&crate::filters::escape_html(&s));
        } else {
            out.push_str(&s);
        }
        return true;
    }
    false
}

/// Convert a whole runtime value into the uniform encoding used by one filter call.
pub(crate) fn encode_value(v: &Value) -> Value {
    if let Some((s, safe)) = payload(v) {
        return if safe {
            crate::value::mark_safe(s.to_string())
        } else {
            Value::String(s.to_string())
        };
    }
    match v {
        Value::String(s) => Value::String(encode_plain(s)),
        Value::Array(a) => Value::Array(a.iter().map(encode_value).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (encode_plain(k), encode_value(v)))
                .collect(),
        ),
        _ => v.clone(),
    }
}

pub(crate) fn decode_value(v: Value) -> Value {
    if crate::value::is_marked_safe(&v) {
        let s = crate::value::value_to_string_raw(&v);
        if let Value::Object(o) = &v {
            if o.len() == 1 {
                return from_encoded(s.into_owned(), true);
            }
        }
    }
    match v {
        Value::String(s) => from_encoded(s, false),
        Value::Array(a) => Value::Array(a.into_iter().map(decode_value).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, v)| (decode_key(k), decode_value(v)))
                .collect(),
        ),
        other => other,
    }
}

fn decode_key(k: String) -> String {
    if first_reserved(&k).is_none() {
        k
    } else {
        String::from_utf16_lossy(&decode(&k))
    }
}

/// Lossy conversion for host APIs that only accept valid Unicode strings.
pub(crate) fn lossy(v: &Value) -> Option<String> {
    payload(v).map(|(s, _)| String::from_utf16_lossy(&decode(s)))
}

pub(crate) fn decode_lossy(s: String) -> String {
    if first_reserved(&s).is_none() {
        s
    } else {
        String::from_utf16_lossy(&decode(&s))
    }
}

/// Per-filter mapping that represents each surrogate unit as a single unused BMP character.
/// Ordinary characters, including private-use characters, remain unchanged, so positional
/// filters cannot split escape sequences.
pub(crate) struct FilterCodec {
    encode: std::collections::HashMap<u16, char>,
    decode: std::collections::HashMap<char, u16>,
    fallback: bool,
}

impl FilterCodec {
    pub(crate) fn new(values: &[&Value]) -> Self {
        fn scan(
            v: &Value,
            used: &mut std::collections::HashSet<char>,
            surrogates: &mut std::collections::BTreeSet<u16>,
        ) {
            if let Some((s, _)) = payload(v) {
                for c in char::decode_utf16(decode(s)) {
                    match c {
                        Ok(c) => {
                            used.insert(c);
                        }
                        Err(e) => {
                            surrogates.insert(e.unpaired_surrogate());
                        }
                    }
                }
                return;
            }
            match v {
                Value::String(s) => used.extend(s.chars()),
                Value::Array(a) => {
                    for v in a {
                        scan(v, used, surrogates);
                    }
                }
                Value::Object(o) => {
                    for (k, v) in o {
                        used.extend(k.chars());
                        scan(v, used, surrogates);
                    }
                }
                _ => {}
            }
        }
        let mut used = std::collections::HashSet::new();
        let mut surrogates = std::collections::BTreeSet::new();
        for v in values {
            scan(v, &mut used, &mut surrogates);
        }
        let mut candidates = (0xE000..=0xF8FF)
            .rev()
            .chain((0x3400..=0x9FFF).rev())
            .chain((0xA000..=0xD7FF).rev())
            .filter_map(char::from_u32)
            .filter(|c| !used.contains(c));
        let mut codec = Self {
            encode: std::collections::HashMap::new(),
            decode: std::collections::HashMap::new(),
            fallback: false,
        };
        for u in surrogates {
            match candidates.next() {
                Some(c) => {
                    codec.encode.insert(u, c);
                    codec.decode.insert(c, u);
                }
                None => {
                    codec.fallback = true;
                    break;
                }
            }
        }
        codec
    }

    pub(crate) fn clone_reverse(&self) -> std::collections::HashMap<char, u16> {
        self.decode.clone()
    }

    pub(crate) fn encode(&self, v: &Value) -> Value {
        if self.fallback {
            return encode_value(v);
        }
        if let Some((s, safe)) = payload(v) {
            let mut text = String::with_capacity(s.len());
            for c in char::decode_utf16(decode(s)) {
                match c {
                    Ok(c) => text.push(c),
                    Err(e) => text.push(
                        self.encode
                            .get(&e.unpaired_surrogate())
                            .copied()
                            .unwrap_or('\u{FFFD}'),
                    ),
                }
            }
            return if safe {
                crate::value::mark_safe(text)
            } else {
                Value::String(text)
            };
        }
        match v {
            Value::Array(a) => Value::Array(a.iter().map(|v| self.encode(v)).collect()),
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, v)| (k.clone(), self.encode(v))).collect())
            }
            _ => v.clone(),
        }
    }

    fn decoded_text(&self, s: &str) -> Option<String> {
        if self.decode.is_empty() || !s.chars().any(|c| self.decode.contains_key(&c)) {
            return None;
        }
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if let Some(u) = self.decode.get(&c) {
                let marker = char::from_u32(BASE + u32::from(u - 0xD800)).unwrap_or('\u{FFFD}');
                out.push(marker);
            } else {
                if reserved(c) {
                    out.push(ESC);
                }
                out.push(c);
            }
        }
        Some(out)
    }

    pub(crate) fn decode(&self, v: Value) -> Value {
        // Splitting a valid supplementary character can create tagged results
        // containing placeholders for surrogates that were already in the input.
        if let Some((s, safe)) = payload(&v) {
            let mut units = Vec::new();
            let mut fallback_text = String::new();
            for c in char::decode_utf16(decode(s)) {
                match c {
                    Ok(c) if self.fallback => fallback_text.push(c),
                    Ok(c) => {
                        if let Some(u) = self.decode.get(&c) {
                            units.push(*u);
                        } else {
                            let mut buf = [0u16; 2];
                            units.extend_from_slice(c.encode_utf16(&mut buf));
                        }
                    }
                    Err(e) => {
                        if self.fallback {
                            units.extend(decode(&fallback_text));
                            fallback_text.clear();
                        }
                        units.push(e.unpaired_surrogate());
                    }
                }
            }
            if self.fallback {
                units.extend(decode(&fallback_text));
            }
            return match String::from_utf16(&units) {
                Ok(text) if safe => crate::value::mark_safe(text),
                Ok(text) => Value::String(text),
                Err(_) => value_from_units_with_safety(units, safe),
            };
        }
        if self.fallback {
            return decode_value(v);
        }
        let safe = crate::value::is_marked_safe(&v)
            && matches!(&v, Value::Object(o) if o.len() == 1 && o.contains_key(crate::value::RJ_SAFE));
        if safe {
            let s = crate::value::value_to_string_raw(&v);
            return match self.decoded_text(&s) {
                Some(encoded) => from_encoded(encoded, true),
                None => v,
            };
        }
        match v {
            Value::String(s) => match self.decoded_text(&s) {
                Some(encoded) => from_encoded(encoded, false),
                None => Value::String(s),
            },
            Value::Array(a) => Value::Array(a.into_iter().map(|v| self.decode(v)).collect()),
            Value::Object(o) => Value::Object(
                o.into_iter()
                    .map(|(k, v)| {
                        let key = match self.decoded_text(&k) {
                            Some(encoded) => String::from_utf16_lossy(&decode(&encoded)),
                            None => k,
                        };
                        (key, self.decode(v))
                    })
                    .collect(),
            ),
            other => other,
        }
    }
}

/// Convert surrogate units to lossy strings for custom host extensions.
pub(crate) fn host_value(v: &Value) -> std::borrow::Cow<'_, Value> {
    fn convert(v: &Value) -> Value {
        if let Some((s, safe)) = payload(v) {
            let text = String::from_utf16_lossy(&decode(s));
            return if safe {
                crate::value::mark_safe(text)
            } else {
                Value::String(text)
            };
        }
        match v {
            Value::Array(a) => Value::Array(a.iter().map(convert).collect()),
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, v)| (k.clone(), convert(v))).collect())
            }
            _ => v.clone(),
        }
    }
    // Node converts tagged values into exact UTF-16 strings at the callback boundary.
    if contains(v) && !TRANSPORT.with(|t| t.get().0) {
        std::borrow::Cow::Owned(convert(v))
    } else {
        std::borrow::Cow::Borrowed(v)
    }
}

pub(crate) fn json_string(s: &str) -> String {
    let units = decode(s);
    let mut out = String::from("\"");
    for item in char::decode_utf16(units) {
        match item {
            Ok(c) => {
                let encoded = json!(c.to_string()).to_string();
                out.push_str(&encoded[1..encoded.len() - 1]);
            }
            Err(e) => out.push_str(&format!("\\u{:04x}", e.unpaired_surrogate())),
        }
    }
    out.push('"');
    out
}

thread_local! {
    // (transport enabled, last completed render returned encoded UTF-16)
    static TRANSPORT: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

/// Scope used by the Node binding to receive encoded UTF-16 output.
pub struct TransportGuard {
    previous: (bool, bool),
}

pub fn transport() -> TransportGuard {
    let previous = TRANSPORT.with(|t| t.replace((true, false)));
    TransportGuard { previous }
}

impl TransportGuard {
    pub fn is_encoded(&self) -> bool {
        TRANSPORT.with(|t| t.get().1)
    }
}

impl Drop for TransportGuard {
    fn drop(&mut self) {
        TRANSPORT.with(|t| t.set(self.previous));
    }
}

pub(crate) fn finish(s: String) -> String {
    if first_reserved(&s).is_none() {
        TRANSPORT.with(|t| {
            let (enabled, _) = t.get();
            t.set((enabled, false));
        });
        return s;
    }
    let units = decode(&s);
    match String::from_utf16(&units) {
        Ok(text) => {
            TRANSPORT.with(|t| {
                let (enabled, _) = t.get();
                t.set((enabled, false));
            });
            text
        }
        Err(_) => {
            let enabled = TRANSPORT.with(|t| {
                let (enabled, _) = t.get();
                t.set((enabled, enabled));
                enabled
            });
            if enabled {
                s
            } else {
                String::from_utf16_lossy(&units)
            }
        }
    }
}

/// UTF-16 units of a string-like value, including arrays converted to strings.
pub(crate) fn comparison_units(v: &Value) -> Option<Vec<u16>> {
    match v {
        Value::String(s) => Some(s.encode_utf16().collect()),
        Value::Array(_) => Some(decode(&encoded_string(v))),
        Value::Object(_) => {
            if let Some((s, _)) = payload(v) {
                return Some(decode(s));
            }
            if crate::value::is_marked_safe(v) {
                return Some(
                    crate::value::value_to_string_raw(v)
                        .encode_utf16()
                        .collect(),
                );
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn is_string(v: &Value) -> bool {
    v.is_string() || matches!(payload(v), Some((_, false)))
}

/// Convert a value to its JavaScript string as exact UTF-16 units.
pub(crate) fn value_units(v: &Value) -> Vec<u16> {
    if contains(v) {
        decode(&encoded_string(v))
    } else {
        crate::value::js_to_string(v).encode_utf16().collect()
    }
}

fn value_from_units_with_safety(units: Vec<u16>, safe: bool) -> Value {
    from_encoded(encode_units(&units), safe)
}

pub(crate) fn value_from_units(units: Vec<u16>) -> Value {
    match String::from_utf16(&units) {
        Ok(s) => Value::String(s),
        Err(_) => from_host_units(&units, false).unwrap_or(Value::Null),
    }
}

/// Preserve unpaired UTF-16 units returned by a JavaScript callback.
#[doc(hidden)]
pub fn from_host_units(units: &[u16], safe: bool) -> Option<Value> {
    if String::from_utf16(units).is_ok() {
        return None;
    }
    CREATED.store(true, Ordering::Relaxed);
    Some(from_encoded(encode_units(units), safe))
}
