use napi::bindgen_prelude::{FromNapiValue, ToNapiValue};
use napi::{check_status, sys, Result};
use serde_json::{Map, Value};
use std::ptr;

unsafe fn key(env: sys::napi_env, s: &str) -> Result<sys::napi_value> {
    String::to_napi_value(env, s.to_owned())
}

/// Convert callback arguments, emitting unpaired UTF-16 units as actual JavaScript strings.
pub unsafe fn to_js(env: sys::napi_env, v: &Value) -> Result<sys::napi_value> {
    if !runjucks_core::value::contains_internal_encoding(v) {
        return Value::to_napi_value(env, v.clone());
    }
    if (runjucks_core::value::surrogate_unit_of(v).is_some()
        || runjucks_core::value::encoded_output_of(v).is_some())
        && runjucks_core::value::is_marked_safe(v)
    {
        let units = runjucks_core::value::filter_utf16(v);
        let primitive = runjucks_core::value::filter_value_from_utf16(&units, false);
        let text = to_js(env, &primitive)?;
        let mut obj = ptr::null_mut();
        check_status!(sys::napi_create_object(env, &mut obj), "create SafeString callback value")?;
        check_status!(
            sys::napi_set_property(env, obj, key(env, runjucks_core::value::RJ_SAFE)?, text),
            "set SafeString callback value"
        )?;
        return Ok(obj);
    }
    if runjucks_core::value::surrogate_unit_of(v).is_some()
        || runjucks_core::value::encoded_output_of(v).is_some()
    {
        let units = runjucks_core::value::filter_utf16(v);
        let mut out = ptr::null_mut();
        check_status!(
            sys::napi_create_string_utf16(env, units.as_ptr(), units.len() as isize, &mut out),
            "create UTF-16 callback string"
        )?;
        return Ok(out);
    }
    match v {
        Value::Array(items) => {
            let mut out = ptr::null_mut();
            check_status!(
                sys::napi_create_array_with_length(env, items.len(), &mut out),
                "create callback array"
            )?;
            for (i, item) in items.iter().enumerate() {
                let item = to_js(env, item)?;
                check_status!(
                    sys::napi_set_element(env, out, i as u32, item),
                    "set callback array element"
                )?;
            }
            Ok(out)
        }
        Value::Object(obj) => {
            let mut out = ptr::null_mut();
            check_status!(
                sys::napi_create_object(env, &mut out),
                "create callback object"
            )?;
            for (k, item) in obj {
                let k = key(env, k)?;
                let item = to_js(env, item)?;
                check_status!(
                    sys::napi_set_property(env, out, k, item),
                    "set callback object property"
                )?;
            }
            Ok(out)
        }
        _ => Value::to_napi_value(env, v.clone()),
    }
}

unsafe fn read_utf16(env: sys::napi_env, v: sys::napi_value) -> Result<Vec<u16>> {
    let mut len = 0usize;
    check_status!(
        sys::napi_get_value_string_utf16(env, v, ptr::null_mut(), 0, &mut len),
        "measure UTF-16 callback string"
    )?;
    let mut units = vec![0u16; len + 1];
    let mut written = 0usize;
    check_status!(
        sys::napi_get_value_string_utf16(env, v, units.as_mut_ptr(), units.len(), &mut written),
        "read UTF-16 callback string"
    )?;
    units.truncate(written);
    Ok(units)
}

pub unsafe fn string_from_js(env: sys::napi_env, v: sys::napi_value) -> Result<Value> {
    let s = String::from_napi_value(env, v)?;
    if s.contains(char::REPLACEMENT_CHARACTER) {
        let units = read_utf16(env, v)?;
        return Ok(runjucks_core::value::filter_value_from_utf16(&units, false));
    }
    Ok(Value::String(s))
}

unsafe fn typeof_value(env: sys::napi_env, v: sys::napi_value) -> Result<i32> {
    let mut ty = 0i32;
    check_status!(sys::napi_typeof(env, v, &mut ty), "inspect callback result")?;
    Ok(ty)
}

unsafe fn array_len(env: sys::napi_env, v: sys::napi_value) -> Result<u32> {
    let mut len = 0u32;
    check_status!(
        sys::napi_get_array_length(env, v, &mut len),
        "read callback array length"
    )?;
    Ok(len)
}

unsafe fn element(env: sys::napi_env, v: sys::napi_value, i: u32) -> Result<sys::napi_value> {
    let mut out = ptr::null_mut();
    check_status!(
        sys::napi_get_element(env, v, i, &mut out),
        "read callback array element"
    )?;
    Ok(out)
}

/// Read callback results in one pass so getters are not invoked repeatedly.
pub unsafe fn from_js(env: sys::napi_env, v: sys::napi_value) -> Result<Value> {
    match typeof_value(env, v)? {
        // napi_string
        4 => string_from_js(env, v),
        // napi_object
        6 => {
            let mut is_array = false;
            check_status!(
                sys::napi_is_array(env, v, &mut is_array),
                "Failed to detect whether given js is an array"
            )?;
            if is_array {
                let len = array_len(env, v)?;
                let mut items = Vec::new();
                for i in 0..len {
                    items.push(from_js(env, element(env, v, i)?)?);
                }
                Ok(Value::Array(items))
            } else {
                let mut names = ptr::null_mut();
                check_status!(
                    sys::napi_get_property_names(env, v, &mut names),
                    "Failed to get property names of given object"
                )?;
                let len = array_len(env, names)?;
                let mut keys = Vec::with_capacity(len as usize);
                for i in 0..len {
                    keys.push(String::from_napi_value(env, element(env, names, i)?)?);
                }
                let mut obj = Map::new();
                for k in keys {
                    let raw_key = key(env, &k)?;
                    let mut item = ptr::null_mut();
                    check_status!(
                        sys::napi_get_property(env, v, raw_key, &mut item),
                        "read callback object property"
                    )?;
                    if typeof_value(env, item)? != 0 {
                        obj.insert(k, from_js(env, item)?);
                    }
                }
                if obj.len() == 1 {
                    if let Some(inner) = obj.get(runjucks_core::value::RJ_SAFE) {
                        if runjucks_core::value::has_unpaired_surrogates(inner) {
                            return Ok(runjucks_core::value::filter_value_from_utf16(
                                &runjucks_core::value::filter_utf16(inner),
                                true,
                            ));
                        }
                    }
                }
                Ok(Value::Object(obj))
            }
        }
        _ => Value::from_napi_value(env, v),
    }
}
