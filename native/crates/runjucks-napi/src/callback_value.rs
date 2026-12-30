//! Restore public JavaScript values from internal runtime markers before calling JS callbacks.

use napi::bindgen_prelude::{JsValue, ToNapiValue, Unknown};
use napi::{check_pending_exception, check_status, sys, Env, Error, Result, ValueType};
use napi_derive::napi;
use runjucks_core::value::{RJ_BOXED, RJ_DATE, RJ_NONFINITE, RJ_REGEXP, RJ_SAFE, RJ_UNDEFINED};
use serde_json::Value;
use std::collections::HashMap;
use std::ptr;
use std::sync::{Mutex, OnceLock};

// The factory is static: no user data is evaluated as JavaScript.
const FACTORY: &str = r#"
(function (SafeString, getOriginal) {
  if (typeof SafeString !== 'function') {
    SafeString = function SafeString(val) {
      this.val = val;
      this.length = val.length;
    };
    SafeString.prototype = Object.create(String.prototype, {
      length: { writable: true, configurable: true, value: 0 }
    });
    SafeString.prototype.valueOf = function () { return this.val; };
    SafeString.prototype.toString = function () { return this.val; };
  }
  const has = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  function set(o, k, v) {
    if (k === '__proto__') {
      Object.defineProperty(o, k, { value: v, writable: true, enumerable: true, configurable: true });
    } else {
      o[k] = v;
    }
  }
  function copy(out, source, skip) {
    for (const k of Object.keys(source)) {
      // Serialization metadata (a toJSON reference) is never a public property.
      if (k === '__runjucks_tojson_ref' || k === '__runjucks_inherited' || k === '__runjucks_boxed_display') continue;
      if (!skip.includes(k)) set(out, k, restore(source[k]));
    }
    return out;
  }
  function restoreInner(v) {
    if (v === null || typeof v !== 'object') return v;
    if (Array.isArray(v)) {
      for (let i = 0; i < v.length; i++) v[i] = restore(v[i]);
      return v;
    }
    if (has(v, '__runjucks_json_array') && Array.isArray(v.__runjucks_json_array)) {
      return restore(v.__runjucks_json_array);
    }
    if (has(v, '__runjucks_undefined') && v.__runjucks_undefined === true) return undefined;
    if (has(v, '__runjucks_symbol') && typeof v.__runjucks_symbol === 'string') {
      const d = v.__runjucks_symbol;
      return Symbol(d.startsWith('Symbol(') && d.endsWith(')') ? d.slice(7, -1) : d);
    }
    if (has(v, '__runjucks_nonfinite')) {
      switch (v.__runjucks_nonfinite) {
        case 'nan': return NaN;
        case 'inf': return Infinity;
        case '-inf': return -Infinity;
      }
    }
    if (has(v, '__runjucks_safe') && typeof v.__runjucks_safe === 'string') {
      return copy(new SafeString(v.__runjucks_safe), v, ['__runjucks_safe']);
    }
    if (has(v, '__runjucks_date') && typeof v.__runjucks_date === 'string') {
      const d = new Date(typeof v.__runjucks_date_iso === 'string' ? v.__runjucks_date_iso : NaN);
      return copy(d, v, ['__runjucks_date', '__runjucks_date_iso', ...(Array.isArray(v.__runjucks_inherited) ? v.__runjucks_inherited : [])]);
    }
    if (has(v, '__runjucks_boxed')) {
      const inner = restore(v.__runjucks_boxed);
      let boxed;
      switch (typeof inner) {
        case 'string': boxed = new String(inner); break;
        case 'number': boxed = new Number(inner); break;
        case 'boolean': boxed = new Boolean(inner); break;
        default: boxed = Object(inner);
      }
      return copy(boxed, v, ['__runjucks_boxed']);
    }
    if (has(v, '__runjucks_regexp') && v.__runjucks_regexp === true && typeof v.__runjucks_regexp_pattern === 'string') {
      const re = new RegExp(v.__runjucks_regexp_pattern, typeof v.__runjucks_regexp_flags === 'string' ? v.__runjucks_regexp_flags : '');
      return copy(re, v, ['__runjucks_regexp', '__runjucks_regexp_pattern', '__runjucks_regexp_flags']);
    }
    if (has(v, '__runjucks_inherited') && Array.isArray(v.__runjucks_inherited)) {
      for (const k of v.__runjucks_inherited) delete v[k];
      delete v.__runjucks_inherited;
    }
    for (const k of Object.keys(v)) {
      if (k === '__runjucks_inherited' || k === '__runjucks_tojson_ref' || k === '__runjucks_tojson' || k === '__runjucks_tojson_undefined' || k === '__runjucks_tojson_error') {
        delete v[k];
        continue;
      }
      const restored = restore(v[k]);
      if (!Object.is(restored, v[k])) set(v, k, restored);
    }
    return v;
  }
  function restore(v) {
    // restoreInner removes internal metadata from plain objects.
    const ref = v !== null && typeof v === 'object' && !Array.isArray(v)
      && has(v, '__runjucks_tojson_ref') ? v.__runjucks_tojson_ref : undefined;
    const out = restoreInner(v);
    if (ref === undefined
        || out === null || (typeof out !== 'object' && typeof out !== 'function')) {
      return out;
    }
    const original = getOriginal(ref);
    if (original === null || original === undefined
        || (typeof original !== 'object' && typeof original !== 'function')) {
      return out;
    }
    const boxed = has(v, '__runjucks_boxed') ? v.__runjucks_boxed : undefined;
    const coercedBox = typeof boxed === 'string' || typeof boxed === 'number'
      || (boxed !== null && typeof boxed === 'object' && has(boxed, '__runjucks_nonfinite'));
    const date = has(v, '__runjucks_date');
    // Look up the original hook only when serialization or conversion needs it.
    Object.defineProperty(out, 'toJSON', {
      get() {
        const current = original.toJSON;
        if (date && current === Date.prototype.toJSON) return Date.prototype.toJSON;
        if (typeof current === 'function') {
          return function (...args) {
            const result = current.apply(original, args);
            if (result === original) return out;
            return result;
          };
        }
        if (coercedBox) {
          return function () {
            return typeof boxed === 'string' ? String(original) : Number(original);
          };
        }
        return date ? undefined : current;
      },
      set(value) {
        Object.defineProperty(out, 'toJSON', {
          value, writable: true, configurable: true, enumerable: false
        });
      },
      configurable: true,
      enumerable: false
    });
    return out;
  }
  return restore;
})
"#;

// Store addresses so the per-environment registry can live in a global mutex.
// Each reference is only dereferenced while running on its own Node thread.
fn registry() -> &'static Mutex<HashMap<usize, usize>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "C" fn cleanup(data: *mut std::ffi::c_void) {
    let key = data as usize;
    let reference = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    if let Some(reference) = reference {
        unsafe {
            sys::napi_delete_reference(key as sys::napi_env, reference as sys::napi_ref);
        }
    }
}

fn lookup(env: sys::napi_env) -> Option<sys::napi_ref> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(env as usize))
        .map(|&r| r as sys::napi_ref)
}

unsafe fn install(env: sys::napi_env, constructor: sys::napi_value) -> Result<()> {
    unsafe {
        let script = <&str as ToNapiValue>::to_napi_value(env, FACTORY)?;
        let mut factory = ptr::null_mut();
        check_pending_exception!(
            env,
            sys::napi_run_script(env, script, &mut factory),
            "create callback converter"
        )?;
        let mut undefined = ptr::null_mut();
        check_status!(sys::napi_get_undefined(env, &mut undefined))?;
        let arg = if constructor.is_null() {
            undefined
        } else {
            constructor
        };
        let mut get_original = ptr::null_mut();
        check_status!(sys::napi_create_function(
            env,
            c"getOriginal".as_ptr(),
            11,
            Some(get_serialization_original),
            ptr::null_mut(),
            &mut get_original
        ))?;
        let factory_args = [arg, get_original];
        let mut converter = ptr::null_mut();
        check_pending_exception!(
            env,
            sys::napi_call_function(env, undefined, factory, 2, factory_args.as_ptr(), &mut converter),
            "initialize callback converter"
        )?;
        let mut reference = ptr::null_mut();
        check_status!(sys::napi_create_reference(
            env,
            converter,
            1,
            &mut reference
        ))?;

        if let Some(previous) = lookup(env) {
            registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(env as usize, reference as usize);
            sys::napi_delete_reference(env, previous);
        } else {
            let status = sys::napi_add_env_cleanup_hook(env, Some(cleanup), env.cast());
            if status != sys::Status::napi_ok {
                sys::napi_delete_reference(env, reference);
                return Err(Error::from_reason(
                    "Failed to register callback converter cleanup",
                ));
            }
            registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(env as usize, reference as usize);
        }
        Ok(())
    }
}

/// Internal registration of the public runtime.SafeString constructor for callback arguments.
#[napi(js_name = "__registerSafeString", skip_typescript)]
pub fn register_safe_string(env: Env, constructor: Unknown) -> Result<()> {
    if constructor.get_type()? != ValueType::Function {
        return Err(Error::from_reason(
            "SafeString constructor must be a function",
        ));
    }
    unsafe { install(env.raw(), constructor.value().value) }
}

pub(crate) fn contains_markers(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(contains_markers),
        Value::Object(o) => o.iter().any(|(k, child)| {
            matches!(
                k.as_str(),
                RJ_SAFE | RJ_UNDEFINED | RJ_REGEXP | RJ_NONFINITE | RJ_BOXED | RJ_DATE | "__runjucks_symbol" | "__runjucks_json_array" | "__runjucks_inherited" | "__runjucks_tojson_ref"
            ) || contains_markers(child)
        }),
        _ => false,
    }
}

pub(crate) unsafe fn to_napi(
    env: sys::napi_env,
    v: &Value,
    markers: bool,
) -> Result<sys::napi_value> {
    unsafe {
        let raw = <&Value as ToNapiValue>::to_napi_value(env, v)?;
        if !markers {
            return Ok(raw);
        }
        if lookup(env).is_none() {
            install(env, ptr::null_mut())?;
        }
        let reference =
            lookup(env).ok_or_else(|| Error::from_reason("Missing callback converter"))?;
        let mut converter = ptr::null_mut();
        check_status!(sys::napi_get_reference_value(
            env,
            reference,
            &mut converter
        ))?;
        let mut undefined = ptr::null_mut();
        check_status!(sys::napi_get_undefined(env, &mut undefined))?;
        let mut restored = ptr::null_mut();
        check_pending_exception!(
            env,
            sys::napi_call_function(env, undefined, converter, 1, &raw, &mut restored),
            "restore callback argument"
        )?;
        Ok(restored)
    }
}

unsafe extern "C" fn get_serialization_original(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    unsafe {
        let mut argc = 1usize;
        let mut arg = ptr::null_mut();
        let mut fallback = ptr::null_mut();
        sys::napi_get_undefined(env, &mut fallback);
        if sys::napi_get_cb_info(
            env,
            info,
            &mut argc,
            &mut arg,
            ptr::null_mut(),
            ptr::null_mut(),
        ) != sys::Status::napi_ok
            || argc == 0
            || arg.is_null()
        {
            return fallback;
        }
        let mut id = 0f64;
        if sys::napi_get_value_double(env, arg, &mut id) != sys::Status::napi_ok || id < 0.0 {
            return fallback;
        }
        crate::context::serialization_original(env, id as u64).unwrap_or(fallback)
    }
}
