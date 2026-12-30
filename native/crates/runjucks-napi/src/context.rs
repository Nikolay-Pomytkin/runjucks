//! JS render-context → [`serde_json::Value`] conversion with Nunjucks-style handling of
//! values that JSON cannot represent: `SafeString`, `undefined`, `NaN` / `±Infinity`,
//! `Date`, `RegExp`, boxed primitives, and functions.

use napi::bindgen_prelude::FromNapiValue;
use napi::{sys, Error, Result, Status};
use runjucks_core::value::{
    mark_boxed, mark_safe, nonfinite_value, undefined_value, RJ_BOXED, RJ_BOXED_DISPLAY, RJ_REGEXP,
};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::ptr;

/// Internal marker for a JS `Date` passed in the render context.
/// Shape: `{ "__runjucks_date": <Date.prototype.toString()>, "iso": <toISOString() | null> }`.
pub const RJ_DATE: &str = "__runjucks_date";


/// Marker holding the result of JSON.stringify for a context value whose toJSON is callable.
/// dump uses it; ordinary lookups ignore it.
pub const RJ_TOJSON: &str = "__runjucks_tojson_ref";
/// Converted elements of an array that defines toJSON, kept so non-dump uses stay array-like.
pub const RJ_JSON_ARRAY: &str = "__runjucks_json_array";
/// Names of enumerable properties inherited from the prototype (visible to lookup,
/// loops and dictsort, but not own properties for dump, length and list).
pub const RJ_INHERITED: &str = "__runjucks_inherited";

/// Render context argument. Accepts any JS value and converts it like Nunjucks would see it.
pub struct JsContext(pub Value);

impl FromNapiValue for JsContext {
    unsafe fn from_napi_value(env: sys::napi_env, napi_val: sys::napi_value) -> Result<Self> {
        install_tojson_hook();
        let nested = CONVERT_DEPTH.with(|d| d.get()) > 0 || render_is_active();
        if !nested {
            clear_tojson_refs(env);
        }
        CONVERT_DEPTH.with(|d| d.set(d.get() + 1));
        let mut c = Converter {
            env,
            stack: Vec::new(),
            string_proto: ptr::null_mut(),
            regexp_proto: ptr::null_mut(),
            date_proto: ptr::null_mut(),
            object_proto: ptr::null_mut(),
            number_proto: ptr::null_mut(),
            boolean_proto: ptr::null_mut(),
            callback_return: false,
            skip_tojson_root: ptr::null_mut(),
            object_to_string: ptr::null_mut(),
            lazy: LazyConversion::default(),
        };
        let v = unsafe { c.convert(napi_val, true) };
        CONVERT_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        Ok(JsContext(v?))
    }
}

const MAX_DEPTH: usize = 512;

struct Converter {
    env: sys::napi_env,
    /// Ancestors on the current path (cycle detection).
    stack: Vec<sys::napi_value>,
    string_proto: sys::napi_value,
    regexp_proto: sys::napi_value,
    date_proto: sys::napi_value,
    object_proto: sys::napi_value,
    number_proto: sys::napi_value,
    boolean_proto: sys::napi_value,
    callback_return: bool,
    /// Replacement root whose own toJSON must not be captured again (dump only).
    skip_tojson_root: sys::napi_value,
    object_to_string: sys::napi_value,
    lazy: LazyConversion,
}

/// Convert a JS callback result, preserving the same special values as render contexts.
pub(crate) unsafe fn render_context(env: sys::napi_env, v: sys::napi_value) -> Result<Value> {
    Ok(unsafe { JsContext::from_napi_value(env, v) }?.0)
}

pub(crate) unsafe fn callback_return(env: sys::napi_env, v: sys::napi_value) -> Result<Value> {
    // JSON-context renders never convert an object context, so install the dump
    // toJSON resolver here as well.
    install_tojson_hook();
    let mut c = Converter {
        env,
        stack: Vec::new(),
        string_proto: ptr::null_mut(),
        regexp_proto: ptr::null_mut(),
        date_proto: ptr::null_mut(),
        object_proto: ptr::null_mut(),
        number_proto: ptr::null_mut(),
        boolean_proto: ptr::null_mut(),
        callback_return: true,
        skip_tojson_root: ptr::null_mut(),
        object_to_string: ptr::null_mut(),
        lazy: LazyConversion::default(),
    };
    unsafe { c.convert(v, false) }
}

fn err(msg: impl Into<String>) -> Error {
    Error::new(Status::InvalidArg, msg.into())
}

unsafe fn typeof_(env: sys::napi_env, v: sys::napi_value) -> Result<i32> {
    let mut t = 0i32;
    if unsafe { sys::napi_typeof(env, v, &mut t) } != sys::Status::napi_ok {
        return Err(err("Failed to get JS value type"));
    }
    Ok(t)
}

unsafe fn named(env: sys::napi_env, obj: sys::napi_value, name: &str) -> Option<sys::napi_value> {
    let mut out = ptr::null_mut();
    let key: &std::ffi::CStr = match name {
        "val" => c"val",
        "prototype" => c"prototype",
        "String" => c"String",
        "RegExp" => c"RegExp",
        "Date" => c"Date",
        "Number" => c"Number",
        "Boolean" => c"Boolean",
        "Object" => c"Object",
        "source" => c"source",
        "flags" => c"flags",
        "toString" => c"toString",
        "toISOString" => c"toISOString",
        "valueOf" => c"valueOf",
        "getTime" => c"getTime",
        "constructor" => c"constructor",
        "name" => c"name",
        "getOwnPropertyDescriptor" => c"getOwnPropertyDescriptor",
        "get" => c"get",
        _ => return None,
    };
    if unsafe { sys::napi_get_named_property(env, obj, key.as_ptr(), &mut out) }
        != sys::Status::napi_ok
    {
        return None;
    }
    Some(out)
}

unsafe fn global_proto(env: sys::napi_env, ctor: &str) -> sys::napi_value {
    let mut global = ptr::null_mut();
    if unsafe { sys::napi_get_global(env, &mut global) } != sys::Status::napi_ok {
        return ptr::null_mut();
    }
    unsafe { named(env, global, ctor) }
        .and_then(|c| unsafe { named(env, c, "prototype") })
        .unwrap_or(ptr::null_mut())
}

unsafe fn proto_of(env: sys::napi_env, obj: sys::napi_value) -> sys::napi_value {
    let mut p = ptr::null_mut();
    if unsafe { sys::napi_get_prototype(env, obj, &mut p) } != sys::Status::napi_ok {
        return ptr::null_mut();
    }
    p
}

unsafe fn strict_eq(env: sys::napi_env, a: sys::napi_value, b: sys::napi_value) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    let mut eq = false;
    unsafe { sys::napi_strict_equals(env, a, b, &mut eq) == sys::Status::napi_ok && eq }
}

unsafe fn clear_exception(env: sys::napi_env) {
    let mut ignored = ptr::null_mut();
    unsafe { sys::napi_get_and_clear_last_exception(env, &mut ignored) };
}

unsafe fn read_js_string(env: sys::napi_env, v: sys::napi_value) -> Result<String> {
    let mut len = 0usize;
    if unsafe { sys::napi_get_value_string_utf8(env, v, ptr::null_mut(), 0, &mut len) }
        != sys::Status::napi_ok
    {
        return Err(err("Failed to read JS string length"));
    }
    let mut buf = vec![0u8; len + 1];
    let mut written = 0usize;
    if unsafe {
        sys::napi_get_value_string_utf8(env, v, buf.as_mut_ptr().cast(), len + 1, &mut written)
    } != sys::Status::napi_ok
    {
        return Err(err("Failed to read JS string"));
    }
    buf.truncate(written);
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

unsafe fn coerce_to_string(env: sys::napi_env, v: sys::napi_value) -> Option<String> {
    let mut s = ptr::null_mut();
    if unsafe { sys::napi_coerce_to_string(env, v, &mut s) } == sys::Status::napi_ok {
        unsafe { read_js_string(env, s) }.ok()
    } else {
        unsafe { clear_exception(env) };
        None
    }
}

/// Calls `obj[method]()` and returns the string result (`None` if it throws or is not a function).
unsafe fn call_string_method(
    env: sys::napi_env,
    obj: sys::napi_value,
    method: &str,
) -> Option<String> {
    let f = unsafe { named(env, obj, method) }?;
    if unsafe { typeof_(env, f) }.ok()? != 7 {
        return None;
    }
    let mut ret = ptr::null_mut();
    let status = unsafe { sys::napi_call_function(env, obj, f, 0, ptr::null(), &mut ret) };
    if status != sys::Status::napi_ok {
        // e.g. RangeError from `toISOString` on an Invalid Date.
        unsafe { clear_exception(env) };
        return None;
    }
    if unsafe { typeof_(env, ret) }.ok()? != 4 {
        return None;
    }
    unsafe { read_js_string(env, ret) }.ok()
}

/// Calls `obj.valueOf()` and returns the raw result.
unsafe fn call_value_of(env: sys::napi_env, obj: sys::napi_value) -> Option<sys::napi_value> {
    let f = unsafe { named(env, obj, "valueOf") }?;
    if unsafe { typeof_(env, f) }.ok()? != 7 {
        return None;
    }
    let mut ret = ptr::null_mut();
    if unsafe { sys::napi_call_function(env, obj, f, 0, ptr::null(), &mut ret) }
        != sys::Status::napi_ok
    {
        unsafe { clear_exception(env) };
        return None;
    }
    Some(ret)
}

/// JS `String(sym)` for a symbol (`Symbol(description)`), via the global `String` function.
unsafe fn symbol_to_string(env: sys::napi_env, v: sys::napi_value) -> Option<String> {
    let mut global = ptr::null_mut();
    if unsafe { sys::napi_get_global(env, &mut global) } != sys::Status::napi_ok {
        return None;
    }
    let f = unsafe { named(env, global, "String") }?;
    if unsafe { typeof_(env, f) }.ok()? != 7 {
        return None;
    }
    let mut undef = ptr::null_mut();
    unsafe { sys::napi_get_undefined(env, &mut undef) };
    let mut ret = ptr::null_mut();
    if unsafe { sys::napi_call_function(env, undef, f, 1, &v, &mut ret) } != sys::Status::napi_ok {
        unsafe { clear_exception(env) };
        return None;
    }
    if unsafe { typeof_(env, ret) }.ok()? != 4 {
        return None;
    }
    unsafe { read_js_string(env, ret) }.ok()
}

fn number_value(n: f64) -> Value {
    if let Some(v) = nonfinite_value(n) {
        return v;
    }
    // Same integer normalization as napi-rs' serde_json conversion.
    if n.trunc() == n {
        if (0.0..=u32::MAX as f64).contains(&n) {
            return Value::Number((n as u32).into());
        } else if n < 0.0 && n >= i32::MIN as f64 {
            return Value::Number((n as i32).into());
        }
    }
    serde_json::Number::from_f64(n)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

unsafe fn boxed_from_napi(env: sys::napi_env, v: sys::napi_value, expected: i32) -> Option<Value> {
    if unsafe { typeof_(env, v) }.ok()? != expected {
        return None;
    }
    match expected {
        4 => unsafe { read_js_string(env, v) }.ok().map(Value::String),
        3 => {
            let mut n = 0f64;
            unsafe { sys::napi_get_value_double(env, v, &mut n) };
            Some(number_value(n))
        }
        2 => {
            let mut b = false;
            unsafe { sys::napi_get_value_bool(env, v, &mut b) };
            Some(Value::Bool(b))
        }
        _ => None,
    }
}

unsafe fn try_call(
    env: sys::napi_env,
    f: Option<sys::napi_value>,
    this: sys::napi_value,
    args: &[sys::napi_value],
) -> Option<sys::napi_value> {
    let f = f?;
    if f.is_null() || unsafe { typeof_(env, f) }.ok()? != 7 {
        return None;
    }
    let mut out = ptr::null_mut();
    let argv = if args.is_empty() { ptr::null() } else { args.as_ptr() };
    if unsafe { sys::napi_call_function(env, this, f, args.len(), argv, &mut out) }
        != sys::Status::napi_ok
    {
        unsafe { clear_exception(env) };
        return None;
    }
    Some(out)
}

impl Converter {
    fn string_proto(&mut self) -> sys::napi_value {
        if self.string_proto.is_null() {
            self.string_proto = unsafe { global_proto(self.env, "String") };
        }
        self.string_proto
    }

    fn regexp_proto(&mut self) -> sys::napi_value {
        if self.regexp_proto.is_null() {
            self.regexp_proto = unsafe { global_proto(self.env, "RegExp") };
        }
        self.regexp_proto
    }

    fn date_proto(&mut self) -> sys::napi_value {
        if self.date_proto.is_null() {
            self.date_proto = unsafe { global_proto(self.env, "Date") };
        }
        self.date_proto
    }

    fn object_proto(&mut self) -> sys::napi_value {
        if self.object_proto.is_null() {
            self.object_proto = unsafe { global_proto(self.env, "Object") };
        }
        self.object_proto
    }

    fn number_proto(&mut self) -> sys::napi_value {
        if self.number_proto.is_null() {
            self.number_proto = unsafe { global_proto(self.env, "Number") };
        }
        self.number_proto
    }

    fn boolean_proto(&mut self) -> sys::napi_value {
        if self.boolean_proto.is_null() {
            self.boolean_proto = unsafe { global_proto(self.env, "Boolean") };
        }
        self.boolean_proto
    }

    unsafe fn object_tag(&mut self, obj: sys::napi_value) -> String {
        let env = self.env;
        let op = self.object_proto();
        if self.object_to_string.is_null() && !op.is_null() {
            self.object_to_string = unsafe { named(env, op, "toString") }.unwrap_or(ptr::null_mut());
        }
        unsafe { try_call(env, Some(self.object_to_string), obj, &[]) }
            .filter(|v| unsafe { typeof_(env, *v) }.ok() == Some(4))
            .and_then(|v| unsafe { read_js_string(env, v) }.ok())
            .unwrap_or_default()
    }

    /// Foreign-realm SafeString objects inherit from that realm's String.prototype.
    unsafe fn foreign_string_ancestry(&mut self, obj: sys::napi_value) -> bool {
        let env = self.env;
        let mut p = unsafe { proto_of(env, obj) };
        for _ in 0..4 {
            if p.is_null() || unsafe { typeof_(env, p) }.ok() != Some(6) {
                return false;
            }
            if unsafe { self.object_tag(p) } == "[object String]" {
                if let Some(ctor) = unsafe { named(env, p, "constructor") } {
                    if unsafe { typeof_(env, ctor) }.ok() == Some(7) {
                        let proto = unsafe { named(env, ctor, "prototype") }.unwrap_or(ptr::null_mut());
                        let name = unsafe { named(env, ctor, "name") }
                            .filter(|v| unsafe { typeof_(env, *v) }.ok() == Some(4))
                            .and_then(|v| unsafe { read_js_string(env, v) }.ok());
                        if unsafe { strict_eq(env, proto, p) } && name.as_deref() == Some("String") {
                            return true;
                        }
                    }
                }
            }
            p = unsafe { proto_of(env, p) };
        }
        false
    }

    /// Recognize built-in objects from other JS realms using intrinsic brand checks.
    unsafe fn convert_cross_realm(&mut self, obj: sys::napi_value) -> Option<Value> {
        let env = self.env;
        let tag = unsafe { self.object_tag(obj) };
        match tag.as_str() {
            "[object Date]" => {
                let dp = self.date_proto();
                let f = unsafe { named(env, dp, "getTime") };
                let time = unsafe { try_call(env, f, obj, &[]) }?;
                if unsafe { typeof_(env, time) }.ok()? != 3 {
                    return None;
                }
                let display = unsafe { call_string_method(env, obj, "toString") }.unwrap_or_default();
                let iso = unsafe { call_string_method(env, obj, "toISOString") };
                let mut m = Map::new();
                m.insert(RJ_DATE.to_string(), Value::String(display));
                m.insert(runjucks_core::value::RJ_DATE_ISO.to_string(), iso.map(Value::String).unwrap_or(Value::Null));
                Some(Value::Object(m))
            }
            "[object RegExp]" => {
                let mut global = ptr::null_mut();
                if unsafe { sys::napi_get_global(env, &mut global) } != sys::Status::napi_ok {
                    return None;
                }
                let object = unsafe { named(env, global, "Object") }?;
                let descriptor_fn = unsafe { named(env, object, "getOwnPropertyDescriptor") };
                let rp = self.regexp_proto();
                let mut key = ptr::null_mut();
                if unsafe { sys::napi_create_string_utf8(env, c"source".as_ptr(), 6, &mut key) }
                    != sys::Status::napi_ok
                {
                    return None;
                }
                let descriptor = unsafe { try_call(env, descriptor_fn, object, &[rp, key]) }?;
                let getter = unsafe { named(env, descriptor, "get") };
                let source = unsafe { try_call(env, getter, obj, &[]) }?;
                let source = unsafe { read_js_string(env, source) }.ok()?;
                let flags = unsafe { named(env, obj, "flags") }
                    .filter(|s| unsafe { typeof_(env, *s) }.ok() == Some(4))
                    .and_then(|s| unsafe { read_js_string(env, s) }.ok())
                    .unwrap_or_default();
                let mut m = Map::new();
                m.insert(RJ_REGEXP.to_string(), Value::Bool(true));
                m.insert(runjucks_core::value::RJ_REGEXP_PATTERN.to_string(), Value::String(source));
                m.insert(runjucks_core::value::RJ_REGEXP_FLAGS.to_string(), Value::String(flags));
                Some(Value::Object(m))
            }
            "[object String]" | "[object Number]" | "[object Boolean]" => {
                let (base, primitive_type) = match tag.as_str() {
                    "[object String]" => (self.string_proto(), 4),
                    "[object Number]" => (self.number_proto(), 3),
                    _ => (self.boolean_proto(), 2),
                };
                let f = unsafe { named(env, base, "valueOf") };
                let value = unsafe { try_call(env, f, obj, &[]) }?;
                unsafe { boxed_from_napi(env, value, primitive_type) }.map(mark_boxed)
            }
            _ => None,
        }
    }

    /// Walks the prototype chain (bounded) looking for `target`.
    unsafe fn proto_chain_has(&self, obj: sys::napi_value, target: sys::napi_value) -> bool {
        let env = self.env;
        let mut p = unsafe { proto_of(env, obj) };
        for _ in 0..4 {
            if p.is_null() || unsafe { typeof_(env, p) }.ok() != Some(6) {
                return false;
            }
            if unsafe { strict_eq(env, p, target) } {
                return true;
            }
            p = unsafe { proto_of(env, p) };
        }
        false
    }

    /// Nunjucks `SafeString`: own string `val`, and a prototype chain reaching `String.prototype`
    /// (Nunjucks sets `SafeString.prototype = Object.create(String.prototype)`). Plain objects
    /// with a `val` key do not match.
    /// Returns the `val` payload when `obj` is a Nunjucks `SafeString`, reading `val` once.
    unsafe fn safe_string_payload(&mut self, obj: sys::napi_value) -> Option<sys::napi_value> {
        let env = self.env;
        let mut key = ptr::null_mut();
        if unsafe { sys::napi_create_string_utf8(env, c"val".as_ptr(), 3, &mut key) }
            != sys::Status::napi_ok
        {
            return None;
        }
        let mut has_val = false;
        if unsafe { sys::napi_has_own_property(env, obj, key, &mut has_val) }
            != sys::Status::napi_ok
            || !has_val
        {
            return None;
        }
        // Check ancestry first so ordinary objects read their `val` getter only once.
        let sp = self.string_proto();
        if !unsafe { self.proto_chain_has(obj, sp) }
            && !unsafe { self.foreign_string_ancestry(obj) }
        {
            return None;
        }
        // Boxed strings (including subclasses) also inherit from String.prototype.
        // Their own `val` property does not make them SafeString instances.
        if unsafe { strict_eq(env, proto_of(env, obj), sp) } {
            return None;
        }
        if let Some(value_of) = unsafe { named(env, sp, "valueOf") } {
            if unsafe { typeof_(env, value_of) }.ok() == Some(7) {
                let mut result = ptr::null_mut();
                let status = unsafe {
                    sys::napi_call_function(env, obj, value_of, 0, ptr::null(), &mut result)
                };
                if status == sys::Status::napi_ok {
                    return None;
                }
                unsafe { clear_exception(env) };
            }
        }
        let val = unsafe { named(env, obj, "val") }?;
        if unsafe { typeof_(env, val) }.ok() == Some(4) {
            Some(val)
        } else {
            None
        }
    }

    fn enter(&mut self, obj: sys::napi_value) -> Result<()> {
        if self.stack.len() >= MAX_DEPTH {
            return Err(err(
                "Render context is nested too deeply (limit 512 levels)",
            ));
        }
        if self
            .stack
            .iter()
            .any(|&a| unsafe { strict_eq(self.env, a, obj) })
        {
            return Err(err(
                "Render context contains a circular reference, which cannot be converted",
            ));
        }
        self.stack.push(obj);
        Ok(())
    }

    /// Convert a JS value. At the root, `undefined` / `null` mean "no context" (`{}`) like Nunjucks.
    unsafe fn convert(&mut self, v: sys::napi_value, root: bool) -> Result<Value> {
        let env = self.env;
        let t = unsafe { typeof_(env, v) }?;
        match t {
            0 | 1 if root => Ok(Value::Object(Map::new())),
            0 => Ok(undefined_value()),
            1 => Ok(Value::Null),
            2 => {
                let mut b = false;
                unsafe { sys::napi_get_value_bool(env, v, &mut b) };
                Ok(Value::Bool(b))
            }
            3 => {
                let mut n = 0f64;
                unsafe { sys::napi_get_value_double(env, v, &mut n) };
                Ok(number_value(n))
            }
            4 => Ok(Value::String(unsafe { read_js_string(env, v) }?)),
            5 if self.callback_return => Value::from_napi_value(env, v),
            5 => {
                // Symbol: `ToString` throws, but JS `String(sym)` yields `Symbol(desc)`.
                // Keep a marker so dump can apply JSON.stringify symbol semantics.
                Ok(unsafe { symbol_to_string(env, v) }
                    .map(runjucks_core::value::symbol_value)
                    .unwrap_or_else(undefined_value))
            }
            9 => {
                // BigInt: preserve numeric semantics for values representable by serde_json.
                let Some(s) = (unsafe { coerce_to_string(env, v) }) else {
                    return Ok(undefined_value());
                };
                if let Ok(n) = s.parse::<i64>() {
                    Ok(Value::Number(n.into()))
                } else if let Ok(n) = s.parse::<u64>() {
                    Ok(Value::Number(n.into()))
                } else {
                    Ok(Value::String(s))
                }
            }
            7 if self.callback_return => Value::from_napi_value(env, v),
            7 => {
                // Functions in context are not callable (JSON-shaped context); expose `undefined`
                // instead of failing the whole render.
                Ok(undefined_value())
            }
            6 => {
            let previous = std::mem::replace(&mut self.lazy.converting_root, root);
            let result = unsafe { self.convert_object_prepared(v) };
            self.lazy.converting_root = previous;
            result
        }
            _ => Ok(undefined_value()),
        }
    }

    unsafe fn convert_object_prepared(&mut self, obj: sys::napi_value) -> Result<Value> {
        let root = std::mem::take(&mut self.lazy.converting_root);
        if root {
            return unsafe { self.convert_object(obj) };
        }
        let env = self.env;
        let mut key = ptr::null_mut();
        let mut tj = ptr::null_mut();
        let mut has_tojson = false;
        unsafe { sys::napi_create_string_utf8(env, c"toJSON".as_ptr(), 6, &mut key) };
        if !key.is_null() {
            if unsafe { sys::napi_get_property(env, obj, key, &mut tj) } == sys::Status::napi_ok {
                has_tojson = unsafe { typeof_(env, tj) }.ok() == Some(7);
            } else {
                // A throwing toJSON accessor is reported by dump, as JSON.stringify does.
                // Keep the reference so serialization looks the hook up again and fails.
                unsafe { clear_exception(env) };
                has_tojson = true;
            }
        }
        let replacement = !self.skip_tojson_root.is_null()
            && unsafe { strict_eq(env, obj, self.skip_tojson_root) };
        let previous = self.lazy.current.replace(LazyObject {
            obj,
            has_tojson,
            defer: has_tojson && !replacement,
            owner_id: 0,
        });
        let result = unsafe { self.convert_object(obj) };
        self.lazy.current = previous;
        result
    }

    unsafe fn deferred_accessor_indices(
        &mut self,
        obj: sys::napi_value,
        names: sys::napi_value,
    ) -> std::collections::HashSet<u32> {
        let mut found = std::collections::HashSet::new();
        let enabled = self.lazy.current.as_ref().is_some_and(|p| {
            p.defer && unsafe { strict_eq(self.env, p.obj, obj) }
        });
        if !enabled {
            return found;
        }
        let env = self.env;
        let helper = unsafe { accessor_helper(env) };
        let Some(result) = (unsafe { try_call(env, Some(helper), obj, &[obj, names]) }) else {
            return found;
        };
        let mut len = 0u32;
        if unsafe { sys::napi_get_array_length(env, result, &mut len) } != sys::Status::napi_ok {
            return found;
        }
        for i in 0..len {
            let mut item = ptr::null_mut();
            let mut index = 0u32;
            unsafe { sys::napi_get_element(env, result, i, &mut item) };
            if unsafe { sys::napi_get_value_uint32(env, item, &mut index) } == sys::Status::napi_ok {
                found.insert(index);
            }
        }
        found
    }

    unsafe fn deferred_marker(&mut self, obj: sys::napi_value, key: String) -> Value {
        let mut owner_id = self.lazy.current.as_ref().map_or(0, |p| p.owner_id);
        if owner_id == 0 {
            owner_id = remember_tojson_object(self.env, obj);
            if let Some(p) = self.lazy.current.as_mut() {
                p.owner_id = owner_id;
            }
        }
        let callback_return = self.callback_return;
        let env = self.env;
        let id = DEFERRED_PROPS.with(|props| {
            let mut props = props.borrow_mut();
            props.push(DeferredProperty {
                env,
                owner_id,
                key,
                callback_return,
                cached: None,
                reading: false,
            });
            props.len() as u64
        });
        runjucks_core::deferred::marker(id)
    }

    unsafe fn convert_object(&mut self, obj: sys::napi_value) -> Result<Value> {
        let env = self.env;
        let mut is_arr = false;
        unsafe { sys::napi_is_array(env, obj, &mut is_arr) };
        if is_arr {
            self.enter(obj)?;
            let mut len = 0u32;
            unsafe { sys::napi_get_array_length(env, obj, &mut len) };
            let mut out = Vec::with_capacity(len as usize);
            let mut failure = None;
            let mut deferred = std::collections::HashSet::new();
            if len > 0 && self.lazy.current.as_ref().is_some_and(|p| p.defer) {
                // An undefined names argument tells the helper to inspect array indices.
                let mut undef = ptr::null_mut();
                unsafe { sys::napi_get_undefined(env, &mut undef) };
                deferred = unsafe { self.deferred_accessor_indices(obj, undef) };
            }
            let mut any_deferred = false;
            for i in 0..len {
                if deferred.contains(&i) {
                    out.push(unsafe { self.deferred_marker(obj, i.to_string()) });
                    any_deferred = true;
                    continue;
                }
                let mut el = ptr::null_mut();
                if unsafe { sys::napi_get_element(env, obj, i, &mut el) } != sys::Status::napi_ok {
                    failure = Some(err("Failed to read JS array element"));
                    break;
                }
                match unsafe { self.convert(el, false) } {
                    Ok(v) => out.push(v),
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            self.stack.pop();
            return match failure {
                Some(e) => Err(e),
                None => {
                    let mut captured = unsafe { self.capture_to_json(obj, Value::Array(out)) }?;
                    if any_deferred {
                        if let Value::Object(m) = &mut captured {
                            m.insert(
                                runjucks_core::deferred::RJ_DEFERRED_PARENT.to_string(),
                                Value::Bool(true),
                            );
                        }
                    }
                    Ok(captured)
                }
            };
        }

        let proto = unsafe { proto_of(env, obj) };
        let plain_proto = proto.is_null()
            || unsafe { typeof_(env, proto) }.ok() != Some(6)
            || unsafe { strict_eq(env, proto, self.object_proto()) };
        if !plain_proto {
            if let Some(v) = unsafe { self.convert_exotic(obj) }? {
                self.enter(obj)?;
                let result = unsafe { self.with_extra_properties(obj, v) };
                self.stack.pop();
                return match result {
                    Ok(v) => unsafe { self.capture_to_json(obj, v) },
                    Err(e) => Err(e),
                };
            }
        }

        self.enter(obj)?;
        let result = unsafe { self.convert_plain_object(obj) };
        self.stack.pop();
        match result {
            Ok(v) => unsafe { self.capture_to_json(obj, v) },
            Err(e) => Err(e),
        }
    }

    /// If obj.toJSON is callable, keep a reference so dump can call JSON.stringify later.
    /// Conversion itself must not call toJSON: Nunjucks only does that from dump.
    unsafe fn capture_to_json(&mut self, obj: sys::napi_value, converted: Value) -> Result<Value> {
        let env = self.env;
        let prepared = self
            .lazy
            .current
            .as_ref()
            .filter(|p| unsafe { strict_eq(env, p.obj, obj) })
            .map(|p| p.has_tojson);
        if let Some(has_tojson) = prepared {
            if !self.skip_tojson_root.is_null()
                && unsafe { strict_eq(env, obj, self.skip_tojson_root) }
            {
                return Ok(converted);
            }
            let boxed = self.lazy_boxed_coercion(obj, &converted);
            if boxed.is_none() && !has_tojson {
                return Ok(converted);
            }
            let id = remember_tojson_object(env, obj);
            if id != 0 {
                if let Some(t) = boxed {
                    BOXED_JSON_REFS.with(|refs| refs.borrow_mut().insert(id, t));
                }
            }
            return Ok(attach_tojson_ref(converted, id));
        }
        let mut key = ptr::null_mut();
        if unsafe { sys::napi_create_string_utf8(env, c"toJSON".as_ptr(), 6, &mut key) }
            != sys::Status::napi_ok
        {
            return Ok(converted);
        }
        let mut tj = ptr::null_mut();
        let mut lookup_threw = false;
        if unsafe { sys::napi_get_property(env, obj, key, &mut tj) } != sys::Status::napi_ok {
            unsafe { clear_exception(env) };
            lookup_threw = true;
        }
        if !self.skip_tojson_root.is_null() && unsafe { strict_eq(env, obj, self.skip_tojson_root) } {
            return Ok(converted);
        }
        if lookup_threw {
            let id = remember_tojson_object(env, obj);
            return Ok(attach_tojson_ref(converted, id));
        }
        let boxed = self.lazy_boxed_coercion(obj, &converted);
        if boxed.is_none() && unsafe { typeof_(env, tj) }.ok() != Some(7) {
            return Ok(converted);
        }
        let id = remember_tojson_object(env, obj);
        if id != 0 {
            if let Some(t) = boxed {
                BOXED_JSON_REFS.with(|refs| refs.borrow_mut().insert(id, t));
            }
        }
        Ok(attach_tojson_ref(converted, id))
    }

    /// Number and String wrappers defer JSON coercion until dump.
    fn lazy_boxed_coercion(&mut self, _obj: sys::napi_value, converted: &Value) -> Option<i32> {
        boxed_json_type(converted)
    }

    /// Handles SafeString, Date, RegExp, and boxed primitives. Returns Ok(None) for ordinary objects.
    unsafe fn convert_exotic(&mut self, obj: sys::napi_value) -> Result<Option<Value>> {
        let env = self.env;
        // SafeString (Nunjucks `runtime.SafeString` or runjucks `runtime.SafeString`).
        if let Some(val) = unsafe { self.safe_string_payload(obj) } {
            return Ok(Some(mark_safe(unsafe { read_js_string(env, val) }?)));
        }

        let dp = self.date_proto();
        // A Date returned by toJSON() is the replacement root: JSON.stringify does not call
        // its toJSON again, so it serializes as a plain object of enumerable properties.
        let replacement_root = !self.skip_tojson_root.is_null()
            && unsafe { strict_eq(env, obj, self.skip_tojson_root) };
        if !replacement_root && unsafe { self.proto_chain_has(obj, dp) } {
            let display = unsafe { call_string_method(env, obj, "toString") }.unwrap_or_default();
            let iso = unsafe { call_string_method(env, obj, "toISOString") };
            let mut m = Map::new();
            m.insert(RJ_DATE.to_string(), Value::String(display));
            m.insert(
                runjucks_core::value::RJ_DATE_ISO.to_string(),
                iso.map(Value::String).unwrap_or(Value::Null),
            );
            return Ok(Some(Value::Object(m)));
        }

        let rp = self.regexp_proto();
        if unsafe { self.proto_chain_has(obj, rp) } {
            let read = |name: &str| {
                unsafe { named(env, obj, name) }
                    .filter(|s| unsafe { typeof_(env, *s) }.ok() == Some(4))
                    .and_then(|s| unsafe { read_js_string(env, s) }.ok())
                    .unwrap_or_default()
            };
            let source = read("source");
            let flags = read("flags");
            let mut m = Map::new();
            m.insert(RJ_REGEXP.to_string(), Value::Bool(true));
            m.insert(runjucks_core::value::RJ_REGEXP_PATTERN.to_string(), Value::String(source));
            m.insert(runjucks_core::value::RJ_REGEXP_FLAGS.to_string(), Value::String(flags));
            return Ok(Some(Value::Object(m)));
        }

        // Boxed primitives (`new String`, `new Number`, `new Boolean`).
        let proto = unsafe { proto_of(env, obj) };
        if !proto.is_null() && unsafe { typeof_(env, proto) }.ok() == Some(6) {
            let types = [
                (self.string_proto(), 4),
                (self.number_proto(), 3),
                (self.boolean_proto(), 2),
            ];
            for (base, primitive_type) in types {
                let direct = unsafe { strict_eq(env, proto, base) };
                if !direct && !unsafe { self.proto_chain_has(obj, base) } {
                    continue;
                }
                if direct {
                    if primitive_type == 4 {
                        if let Some(s) = unsafe { call_string_method(env, obj, "toString") } {
                            return Ok(Some(mark_boxed(Value::String(s))));
                        }
                        continue;
                    }
                    // JSON serialization reads a boxed Boolean's internal slot, so use the
                    // prototype's valueOf rather than an own override.
                    let own_ret = if primitive_type == 2 {
                        unsafe { call_value_of(env, obj) }
                    } else {
                        None
                    };
                    let ret = if primitive_type == 2 {
                        match unsafe { named(env, base, "valueOf") } {
                            Some(f) if unsafe { typeof_(env, f) }.ok() == Some(7) => {
                                let mut result = ptr::null_mut();
                                let status = unsafe {
                                    sys::napi_call_function(env, obj, f, 0, ptr::null(), &mut result)
                                };
                                if status != sys::Status::napi_ok {
                                    unsafe { clear_exception(env) };
                                    None
                                } else {
                                    Some(result)
                                }
                            }
                            _ => None,
                        }
                    } else {
                        unsafe { call_value_of(env, obj) }
                    };
                    let Some(ret) = ret else {
                        continue;
                    };
                    if let Some(v) = unsafe { boxed_from_napi(env, ret, primitive_type) } {
                        let mut marker = mark_boxed(v.clone());
                        if let Some(own) = own_ret {
                            if let Some(display) = unsafe { boxed_from_napi(env, own, primitive_type) } {
                                if display != v {
                                    if let Value::Object(m) = &mut marker {
                                        m.insert(RJ_BOXED_DISPLAY.to_string(), display);
                                    }
                                }
                            }
                        }
                        return Ok(Some(marker));
                    }
                } else if let Some(value_of) = unsafe { named(env, base, "valueOf") } {
                    // Use the base prototype's valueOf to verify the internal primitive slot.
                    if unsafe { typeof_(env, value_of) }.ok() != Some(7) {
                        continue;
                    }
                    let mut result = ptr::null_mut();
                    let status = unsafe {
                        sys::napi_call_function(env, obj, value_of, 0, ptr::null(), &mut result)
                    };
                    if status != sys::Status::napi_ok {
                        unsafe { clear_exception(env) };
                        continue;
                    }
                    if let Some(v) = unsafe { boxed_from_napi(env, result, primitive_type) } {
                        return Ok(Some(mark_boxed(v)));
                    }
                }
            }
        }

        if replacement_root && unsafe { self.object_tag(obj) } == "[object Date]" {
            return Ok(None);
        }
        Ok(unsafe { self.convert_cross_realm(obj) })
    }

    /// Copies user-defined enumerable properties of an exotic object (Date, RegExp, boxed
    /// primitive, SafeString) onto its marker so `{{ x.label }}` and `for` still see them.
    /// Marker keys and a boxed string's own character indices are skipped.
    unsafe fn with_extra_properties(
        &mut self,
        obj: sys::napi_value,
        marker: Value,
    ) -> Result<Value> {
        let Value::Object(mut m) = marker else {
            return Ok(marker);
        };
        let env = self.env;
        let is_safe = m.contains_key(runjucks_core::value::RJ_SAFE);
        let is_date = m.contains_key(RJ_DATE);
        let mut inherited: Vec<Value> = Vec::new();
        let boxed_string = matches!(m.get(RJ_BOXED), Some(Value::String(_)));
        let mut names = ptr::null_mut();
        if unsafe { sys::napi_get_property_names(env, obj, &mut names) } != sys::Status::napi_ok {
            return Err(err("Failed to get property names of given object"));
        }
        let mut len = 0u32;
        unsafe { sys::napi_get_array_length(env, names, &mut len) };
        let deferred = if len > 0 {
            unsafe { self.deferred_accessor_indices(obj, names) }
        } else {
            std::collections::HashSet::new()
        };
        let mut any_deferred = false;
        for i in 0..len {
            let mut k = ptr::null_mut();
            unsafe { sys::napi_get_element(env, names, i, &mut k) };
            let key = if unsafe { typeof_(env, k) }? == 4 {
                unsafe { read_js_string(env, k) }?
            } else {
                unsafe { coerce_to_string(env, k) }.unwrap_or_default()
            };
            // Skip before reading, so e.g. a SafeString `val` getter is not invoked again.
            if m.contains_key(&key) {
                continue;
            }
            // `val` is the payload marker itself. A SafeString's own `length` is kept as
            // stored: it is writable and may differ from the payload length.
            if is_safe && key == "val" {
                continue;
            }
            if boxed_string
                && key.parse::<usize>().is_ok_and(|i| {
                    i.to_string() == key
                        && m.get(RJ_BOXED)
                            .and_then(Value::as_str)
                            .is_some_and(|s| i < s.encode_utf16().count())
                })
            {
                continue;
            }
            let converted = if deferred.contains(&i) {
                any_deferred = true;
                unsafe { self.deferred_marker(obj, key.clone()) }
            } else {
                let mut val = ptr::null_mut();
                if unsafe { sys::napi_get_property(env, obj, k, &mut val) } != sys::Status::napi_ok {
                    return Err(Error::from_reason("Failed to read JS object property"));
                }
                let vt = unsafe { typeof_(env, val) }?;
                if vt == 0 || vt == 7 {
                    continue;
                }
                unsafe { self.convert(val, false) }?
            };
            if is_date {
                let mut own = true;
                if unsafe { sys::napi_has_own_property(env, obj, k, &mut own) } != sys::Status::napi_ok {
                    unsafe { clear_exception(env) };
                    own = true;
                }
                if !own {
                    inherited.push(Value::String(runjucks_core::value::escape_user_key(&key).into_owned()));
                }
            }
            m.insert(runjucks_core::value::escape_user_key(&key).into_owned(), converted);
        }
        if !inherited.is_empty() {
            m.insert(RJ_INHERITED.to_string(), Value::Array(inherited));
        }
        if any_deferred {
            m.insert(
                runjucks_core::deferred::RJ_DEFERRED_PARENT.to_string(),
                Value::Bool(true),
            );
        }
        Ok(Value::Object(m))
    }

    unsafe fn convert_plain_object(&mut self, obj: sys::napi_value) -> Result<Value> {
        let env = self.env;
        let mut names = ptr::null_mut();
        if unsafe { sys::napi_get_property_names(env, obj, &mut names) } != sys::Status::napi_ok {
            return Err(err("Failed to get property names of given object"));
        }
        let mut len = 0u32;
        unsafe { sys::napi_get_array_length(env, names, &mut len) };
        let mut map = Map::new();
        let mut inherited: Vec<Value> = Vec::new();
        let deferred = if len > 0 {
            unsafe { self.deferred_accessor_indices(obj, names) }
        } else {
            std::collections::HashSet::new()
        };
        let mut any_deferred = false;
        for i in 0..len {
            let mut k = ptr::null_mut();
            unsafe { sys::napi_get_element(env, names, i, &mut k) };
            let mut own = true;
            if unsafe { sys::napi_has_own_property(env, obj, k, &mut own) } != sys::Status::napi_ok {
                unsafe { clear_exception(env) };
                own = true;
            }
            if deferred.contains(&i) {
                let key = if unsafe { typeof_(env, k) }? == 4 {
                    unsafe { read_js_string(env, k) }?
                } else {
                    unsafe { coerce_to_string(env, k) }.unwrap_or_default()
                };
                let marker = unsafe { self.deferred_marker(obj, key.clone()) };
                if !own {
                    inherited.push(Value::String(runjucks_core::value::escape_user_key(&key).into_owned()));
                }
                map.insert(runjucks_core::value::escape_user_key(&key).into_owned(), marker);
                any_deferred = true;
                continue;
            }
            let mut val = ptr::null_mut();
            if unsafe { sys::napi_get_property(env, obj, k, &mut val) } != sys::Status::napi_ok {
                return Err(Error::from_reason("Failed to read JS object property"));
            }
            let vt = unsafe { typeof_(env, val) }?;
            if vt == 0 || (vt == 7 && !self.callback_return) {
                // Nunjucks: a key whose value is undefined is not "defined" when read as a
                // top-level variable, so omit it (missing keys read as undefined). Functions in
                // context are not callable here (JSON-shaped context) and are omitted the same way.
                continue;
            }
            let converted = unsafe { self.convert(val, false) }?;
            let key = if unsafe { typeof_(env, k) }? == 4 {
                unsafe { read_js_string(env, k) }?
            } else {
                unsafe { coerce_to_string(env, k) }.unwrap_or_default()
            };
            if !own {
                inherited.push(Value::String(runjucks_core::value::escape_user_key(&key).into_owned()));
            }
            map.insert(runjucks_core::value::escape_user_key(&key).into_owned(), converted);
        }
        if !inherited.is_empty() {
            map.insert(RJ_INHERITED.to_string(), Value::Array(inherited));
        }
        if any_deferred {
            map.insert(
                runjucks_core::deferred::RJ_DEFERRED_PARENT.to_string(),
                Value::Bool(true),
            );
        }
        Ok(Value::Object(map))
    }
}

unsafe fn take_exception_message(env: sys::napi_env) -> String {
    let mut exc = ptr::null_mut();
    if unsafe { sys::napi_get_and_clear_last_exception(env, &mut exc) } != sys::Status::napi_ok
        || exc.is_null()
    {
        return "toJSON threw".into();
    }
    let mut msg_key = ptr::null_mut();
    unsafe { sys::napi_create_string_utf8(env, c"message".as_ptr(), 7, &mut msg_key) };
    let mut msg = ptr::null_mut();
    if unsafe { sys::napi_get_property(env, exc, msg_key, &mut msg) } == sys::Status::napi_ok
        && unsafe { typeof_(env, msg) }.ok() == Some(4)
    {
        if let Ok(text) = unsafe { read_js_string(env, msg) } {
            if !text.is_empty() {
                return text;
            }
        }
    }
    unsafe { coerce_to_string(env, exc) }.unwrap_or_else(|| "toJSON threw".into())
}

thread_local! {
    static CONVERT_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static TOJSON_REFS: RefCell<Vec<(u64, sys::napi_ref)>> = const { RefCell::new(Vec::new()) };
    static TOJSON_NEXT: RefCell<u64> = const { RefCell::new(1) };
    static TOJSON_ENV: RefCell<sys::napi_env> = const { RefCell::new(ptr::null_mut()) };
    /// Serialization references whose boxed Number/String coercion is deferred to dump.
    static BOXED_JSON_REFS: RefCell<std::collections::HashMap<u64, i32>> =
        RefCell::new(std::collections::HashMap::new());
}

fn boxed_json_type(v: &Value) -> Option<i32> {
    match v.as_object()?.get(RJ_BOXED)? {
        Value::String(_) => Some(4),
        Value::Number(_) => Some(3),
        inner if runjucks_core::value::nonfinite_kind(inner).is_some() => Some(3),
        _ => None,
    }
}

/// JSON.stringify applies ToNumber to Number objects and ToString to String objects.
unsafe fn coerce_boxed_for_json(
    env: sys::napi_env,
    obj: sys::napi_value,
    primitive_type: i32,
) -> std::result::Result<Value, String> {
    let mut result = ptr::null_mut();
    let status = if primitive_type == 3 {
        unsafe { sys::napi_coerce_to_number(env, obj, &mut result) }
    } else {
        unsafe { sys::napi_coerce_to_string(env, obj, &mut result) }
    };
    if status != sys::Status::napi_ok {
        return Err(unsafe { take_exception_message(env) });
    }
    unsafe { boxed_from_napi(env, result, primitive_type) }
        .ok_or_else(|| "Failed to coerce boxed primitive for JSON serialization".to_string())
}

fn remember_tojson_object(env: sys::napi_env, obj: sys::napi_value) -> u64 {
    let mut reference = ptr::null_mut();
    if unsafe { sys::napi_create_reference(env, obj, 1, &mut reference) } != sys::Status::napi_ok {
        return 0;
    }
    TOJSON_ENV.with(|e| *e.borrow_mut() = env);
    let id = TOJSON_NEXT.with(|n| {
        let mut n = n.borrow_mut();
        let id = *n;
        *n += 1;
        id
    });
    TOJSON_REFS.with(|refs| refs.borrow_mut().push((id, reference)));
    id
}

fn attach_tojson_ref(converted: Value, id: u64) -> Value {
    if id == 0 {
        return converted;
    }
    let mut m = match converted {
        Value::Object(m) => m,
        Value::Array(items) => {
            let mut m = Map::new();
            m.insert(RJ_JSON_ARRAY.to_string(), Value::Array(items));
            m
        }
        other => {
            let mut m = Map::new();
            m.insert(RJ_JSON_ARRAY.to_string(), other);
            m
        }
    };
    m.insert(RJ_TOJSON.to_string(), Value::Number(id.into()));
    Value::Object(m)
}

/// Drop references retained for dump from the previous render.
pub(crate) fn clear_tojson_refs(env: sys::napi_env) {
    BOXED_JSON_REFS.with(|refs| refs.borrow_mut().clear());
    DEFERRED_PROPS.with(|props| props.borrow_mut().clear());
    runjucks_core::deferred::reset();
    TOJSON_REFS.with(|refs| {
        for (_, reference) in refs.borrow_mut().drain(..) {
            unsafe { sys::napi_delete_reference(env, reference) };
        }
    });
}

pub(crate) fn stringify_tojson_ref(id: u64, key: &str) -> std::result::Result<Option<Value>, String> {
    let env = TOJSON_ENV.with(|e| *e.borrow());
    if env.is_null() {
        return Err("toJSON reference is unavailable".into());
    }
    let reference = TOJSON_REFS.with(|refs| {
        let refs = refs.borrow();
        refs.binary_search_by_key(&id, |(stored, _)| *stored)
            .ok()
            .map(|i| refs[i].1)
    });
    let Some(reference) = reference else {
        return Err("toJSON reference is unavailable".into());
    };
    let mut obj = ptr::null_mut();
    if unsafe { sys::napi_get_reference_value(env, reference, &mut obj) } != sys::Status::napi_ok {
        return Err("toJSON reference is unavailable".into());
    }
    let mut global = ptr::null_mut();
    unsafe { sys::napi_get_global(env, &mut global) };
    let mut json_key = ptr::null_mut();
    unsafe { sys::napi_create_string_utf8(env, c"JSON".as_ptr(), 4, &mut json_key) };
    let mut json_obj = ptr::null_mut();
    unsafe { sys::napi_get_property(env, global, json_key, &mut json_obj) };
    let mut stringify_key = ptr::null_mut();
    unsafe { sys::napi_create_string_utf8(env, c"stringify".as_ptr(), 9, &mut stringify_key) };
    let mut stringify = ptr::null_mut();
    unsafe { sys::napi_get_property(env, json_obj, stringify_key, &mut stringify) };
    let mut tojson_key = ptr::null_mut();
    unsafe { sys::napi_create_string_utf8(env, c"toJSON".as_ptr(), 6, &mut tojson_key) };
    let mut tojson = ptr::null_mut();
    if unsafe { sys::napi_get_property(env, obj, tojson_key, &mut tojson) } != sys::Status::napi_ok {
        return Err(unsafe { take_exception_message(env) });
    }
    let mut key_value = ptr::null_mut();
    if unsafe {
        sys::napi_create_string_utf8(env, key.as_ptr().cast(), key.len() as isize, &mut key_value)
    } != sys::Status::napi_ok
    {
        return Err("Failed to create toJSON key".into());
    }
    let mut replaced = obj;
    if unsafe { typeof_(env, tojson) }.ok() != Some(7) {
        if let Some(t) = BOXED_JSON_REFS.with(|refs| refs.borrow().get(&id).copied()) {
            return unsafe { coerce_boxed_for_json(env, obj, t) }.map(Some);
        }
    }
    if unsafe { typeof_(env, tojson) }.ok() == Some(7) {
        let status = unsafe { sys::napi_call_function(env, obj, tojson, 1, &key_value, &mut replaced) };
        if status != sys::Status::napi_ok {
            return Err(unsafe { take_exception_message(env) });
        }
    }
    if replaced.is_null() || unsafe { typeof_(env, replaced) }.ok() == Some(0) {
        return Ok(None);
    }
    let mut c = Converter {
        env,
        stack: Vec::new(),
        string_proto: ptr::null_mut(),
        regexp_proto: ptr::null_mut(),
        date_proto: ptr::null_mut(),
        object_proto: ptr::null_mut(),
        number_proto: ptr::null_mut(),
        boolean_proto: ptr::null_mut(),
        callback_return: false,
        skip_tojson_root: replaced,
        object_to_string: ptr::null_mut(),
        lazy: LazyConversion::default(),
    };
    let converted = unsafe { c.convert(replaced, false) }.map_err(|e| e.to_string())?;
    if let Some(t) = c.lazy_boxed_coercion(replaced, &converted) {
        return unsafe { coerce_boxed_for_json(env, replaced, t) }.map(Some);
    }
    if runjucks_core::value::is_undefined_value(&converted) {
        return Ok(None);
    }
    Ok(Some(converted))

}

/// Original JS object behind a serialization reference, used to preserve hidden hooks
/// on values passed to JS callbacks.
pub(crate) fn serialization_original(env: sys::napi_env, id: u64) -> Option<sys::napi_value> {
    if TOJSON_ENV.with(|e| *e.borrow()) != env {
        return None;
    }
    let reference = TOJSON_REFS.with(|refs| {
        let refs = refs.borrow();
        refs.binary_search_by_key(&id, |(stored, _)| *stored)
            .ok()
            .map(|i| refs[i].1)
    })?;
    let mut obj = ptr::null_mut();
    if unsafe { sys::napi_get_reference_value(env, reference, &mut obj) } == sys::Status::napi_ok {
        Some(obj)
    } else {
        None
    }
}

pub(crate) fn install_tojson_hook() {
    runjucks_core::filters::set_tojson_resolver(stringify_tojson_ref);
    runjucks_core::deferred::set_resolver(resolve_deferred_property);
}

pub(crate) fn conversion_is_active() -> bool {
    CONVERT_DEPTH.with(|d| d.get() > 0)
}

fn render_is_active() -> bool {
    crate::render_scope_active()
}

thread_local! {
    static STRINGIFY_REPLACEMENT: RefCell<sys::napi_ref> = const { RefCell::new(ptr::null_mut()) };
}

fn stringify_replacement_helper(env: sys::napi_env) -> sys::napi_value {
    let existing = STRINGIFY_REPLACEMENT.with(|slot| *slot.borrow());
    if !existing.is_null() {
        let mut value = ptr::null_mut();
        if unsafe { sys::napi_get_reference_value(env, existing, &mut value) } == sys::Status::napi_ok {
            return value;
        }
    }
    let source = c"(function(value){ if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return JSON.stringify(value); var proxy = new Proxy(value, { get: function(target, prop, receiver) { if (prop === 'toJSON') return undefined; return Reflect.get(target, prop, receiver); }, getOwnPropertyDescriptor: function(target, prop) { if (prop === 'toJSON') return undefined; return Reflect.getOwnPropertyDescriptor(target, prop); } }); return JSON.stringify(proxy); })";
    let mut script = ptr::null_mut();
    if unsafe { sys::napi_create_string_utf8(env, source.as_ptr(), source.to_bytes().len() as isize, &mut script) } != sys::Status::napi_ok {
        return ptr::null_mut();
    }
    let mut helper = ptr::null_mut();
    if unsafe { sys::napi_run_script(env, script, &mut helper) } != sys::Status::napi_ok {
        unsafe { clear_exception(env) };
        return ptr::null_mut();
    }
    let mut reference = ptr::null_mut();
    if unsafe { sys::napi_create_reference(env, helper, 1, &mut reference) } == sys::Status::napi_ok {
        STRINGIFY_REPLACEMENT.with(|slot| *slot.borrow_mut() = reference);
    }
    helper
}

#[derive(Default)]
struct LazyConversion {
    converting_root: bool,
    current: Option<LazyObject>,
}

struct LazyObject {
    obj: sys::napi_value,
    has_tojson: bool,
    defer: bool,
    owner_id: u64,
}

struct DeferredProperty {
    env: sys::napi_env,
    owner_id: u64,
    key: String,
    callback_return: bool,
    cached: Option<Value>,
    reading: bool,
}

thread_local! {
    static DEFERRED_PROPS: RefCell<Vec<DeferredProperty>> = const { RefCell::new(Vec::new()) };
    static ACCESSOR_HELPERS: RefCell<std::collections::HashMap<usize, usize>> =
        RefCell::new(std::collections::HashMap::new());
}

unsafe extern "C" fn cleanup_accessor_helper(data: *mut std::ffi::c_void) {
    ACCESSOR_HELPERS.with(|h| {
        if let Some(r) = h.borrow_mut().remove(&(data as usize)) {
            unsafe { sys::napi_delete_reference(data as sys::napi_env, r as sys::napi_ref) };
        }
    });
}

unsafe fn accessor_helper(env: sys::napi_env) -> sys::napi_value {
    let existing = ACCESSOR_HELPERS.with(|h| h.borrow().get(&(env as usize)).copied());
    if let Some(r) = existing {
        let mut value = ptr::null_mut();
        unsafe { sys::napi_get_reference_value(env, r as sys::napi_ref, &mut value) };
        return value;
    }
    let source = c"(function(obj, names) { var out = []; var array = names === undefined; var len = array ? obj.length : names.length; for (var i = 0; i < len; i++) { var k = array ? String(i) : names[i]; var cur = obj; while (cur !== null && (typeof cur === 'object' || typeof cur === 'function')) { var d = Object.getOwnPropertyDescriptor(cur, k); if (d !== undefined) { if (d.get !== undefined || d.set !== undefined) out.push(i); break; } cur = Object.getPrototypeOf(cur); } } return out; })";
    let mut script = ptr::null_mut();
    let mut helper = ptr::null_mut();
    let mut reference = ptr::null_mut();
    if unsafe { sys::napi_create_string_utf8(env, source.as_ptr(), source.to_bytes().len() as isize, &mut script) } != sys::Status::napi_ok
        || unsafe { sys::napi_run_script(env, script, &mut helper) } != sys::Status::napi_ok
    {
        unsafe { clear_exception(env) };
        return ptr::null_mut();
    }
    if unsafe { sys::napi_create_reference(env, helper, 1, &mut reference) } == sys::Status::napi_ok {
        ACCESSOR_HELPERS.with(|h| {
            h.borrow_mut().insert(env as usize, reference as usize);
        });
        unsafe {
            sys::napi_add_env_cleanup_hook(env, Some(cleanup_accessor_helper), env.cast());
        }
    }
    helper
}

fn resolve_deferred_property(id: u64) -> std::result::Result<Value, String> {
    let index = (id as usize).wrapping_sub(1);
    enum Start {
        Cached(Value),
        Read(sys::napi_env, u64, String, bool),
    }
    let start = DEFERRED_PROPS.with(|props| -> std::result::Result<Start, String> {
        let mut props = props.borrow_mut();
        let p = props
            .get_mut(index)
            .ok_or_else(|| "Deferred property is unavailable".to_string())?;
        if let Some(v) = &p.cached {
            return Ok(Start::Cached(v.clone()));
        }
        if p.reading {
            return Err("Render context contains a circular reference, which cannot be converted".into());
        }
        p.reading = true;
        Ok(Start::Read(p.env, p.owner_id, p.key.clone(), p.callback_return))
    })?;
    let (env, owner_id, key, callback_return) = match start {
        Start::Cached(v) => return Ok(v),
        Start::Read(env, owner_id, key, callback_return) => (env, owner_id, key, callback_return),
    };

    CONVERT_DEPTH.with(|d| d.set(d.get() + 1));
    let result = unsafe {
        (|| -> std::result::Result<Value, String> {
            let reference = TOJSON_REFS.with(|refs| {
                let refs = refs.borrow();
                refs.binary_search_by_key(&owner_id, |(stored, _)| *stored)
                    .ok()
                    .map(|i| refs[i].1)
            });
            let reference = reference.ok_or_else(|| "Deferred property is unavailable".to_string())?;
            let mut obj = ptr::null_mut();
            if sys::napi_get_reference_value(env, reference, &mut obj) != sys::Status::napi_ok {
                return Err("Deferred property is unavailable".into());
            }
            let mut k = ptr::null_mut();
            if sys::napi_create_string_utf8(env, key.as_ptr().cast(), key.len() as isize, &mut k)
                != sys::Status::napi_ok
            {
                return Err("Failed to create deferred property key".into());
            }
            let mut value = ptr::null_mut();
            if sys::napi_get_property(env, obj, k, &mut value) != sys::Status::napi_ok {
                return Err(take_exception_message(env));
            }
            let vt = typeof_(env, value).map_err(|e| e.to_string())?;
            if vt == 0 || (vt == 7 && !callback_return) {
                return Ok(undefined_value());
            }
            let mut c = Converter {
                env,
                stack: Vec::new(),
                string_proto: ptr::null_mut(),
                regexp_proto: ptr::null_mut(),
                date_proto: ptr::null_mut(),
                object_proto: ptr::null_mut(),
                number_proto: ptr::null_mut(),
                boolean_proto: ptr::null_mut(),
                callback_return,
                skip_tojson_root: ptr::null_mut(),
                object_to_string: ptr::null_mut(),
                lazy: LazyConversion::default(),
            };
            c.convert(value, false).map_err(|e| e.to_string())
        })()
    };
    CONVERT_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    DEFERRED_PROPS.with(|props| {
        if let Some(p) = props.borrow_mut().get_mut(index) {
            p.reading = false;
            if let Ok(v) = &result {
                p.cached = Some(v.clone());
            }
        }
    });
    result
}
