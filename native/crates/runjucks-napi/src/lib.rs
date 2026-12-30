#![deny(clippy::all)]

use napi::bindgen_prelude::ToNapiValue;
use napi::bindgen_prelude::{FromNapiValue, JsValue, Object, Uint8Array, Unknown};
use napi::{check_pending_exception, check_status, sys, Env, Error, Result, Status, ValueType};
use napi_derive::napi;
use runjucks_core::ast::Node;
use runjucks_core::value::value_to_string;
use runjucks_core::{
    file_system_loader, loader::TemplateLoader, map_loader, AsyncCustomFilter, AsyncCustomGlobalFn,
    CustomFilter, CustomGlobalFn, CustomTest, Environment, RunjucksError, Tags,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
#[allow(unused_imports)]
use std::pin::Pin;
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock};

mod env_mutex;

thread_local! {
    static RENDER_NAPI_ENV: Cell<Option<sys::napi_env>> = const { Cell::new(None) };
}

struct RenderEnvGuard(Option<sys::napi_env>);
impl Drop for RenderEnvGuard {
    fn drop(&mut self) {
        RENDER_NAPI_ENV.with(|c| c.set(self.0));
    }
}

fn with_render_napi_env<T>(napi_env: sys::napi_env, f: impl FnOnce() -> T) -> T {
    let previous = RENDER_NAPI_ENV.with(|c| c.replace(Some(napi_env)));
    let _g = RenderEnvGuard(previous);
    f()
}

/// Holds a persistent [`sys::napi_ref`] to a JS function for synchronous calls during render.
///
/// # Safety
///
/// N-API handles are only exercised from the Node main thread during synchronous render (same contract as Nunjucks sync templates).
struct JsFnRef {
    inner: sys::napi_ref,
    env: sys::napi_env,
}

unsafe impl Send for JsFnRef {}
unsafe impl Sync for JsFnRef {}

impl JsFnRef {
    fn new(env: &Env, func: &Unknown) -> Result<Self> {
        if func.get_type()? != ValueType::Function {
            return Err(Error::new(
                Status::InvalidArg,
                "addFilter expects a JavaScript function",
            ));
        }
        let mut reference = ptr::null_mut();
        check_status!(
            unsafe { sys::napi_create_reference(env.raw(), func.value().value, 1, &mut reference) },
            "create function reference"
        )?;
        Ok(Self {
            inner: reference,
            env: env.raw(),
        })
    }

    fn call(&self, args: &[serde_json::Value]) -> Result<serde_json::Value> {
        unsafe {
            let mut func = ptr::null_mut();
            check_status!(
                sys::napi_get_reference_value(self.env, self.inner, &mut func),
                "get function from reference"
            )?;
            let mut raw_this = ptr::null_mut();
            check_status!(
                sys::napi_get_undefined(self.env, &mut raw_this),
                "get undefined"
            )?;
            let mut raw_args: Vec<sys::napi_value> = Vec::with_capacity(args.len());
            let mut refs: CallbackRefs<'_> = Vec::new();
            for a in args {
                raw_args.push(Self::callback_arg_to_napi(self.env, a, &mut refs)?);
            }
            let mut ret = ptr::null_mut();
            check_pending_exception!(
                self.env,
                sys::napi_call_function(
                    self.env,
                    raw_this,
                    func,
                    raw_args.len(),
                    raw_args.as_ptr(),
                    &mut ret,
                )
            )?;
            // Detect Promise returns from async JS functions and reject with a
            // clear error — we cannot await Promises on the synchronous render thread.
            if Self::is_promise(self.env, ret) {
                // A rejected Promise would otherwise surface later as an unhandled
                // rejection (which can crash the Node process). Attach a no-op
                // rejection handler so the render error below is the only outcome.
                Self::mark_rejection_handled(self.env, ret);
                return Err(Error::from_reason(
                    "async filter/global/extension callback returned a Promise. Callbacks \
                     registered via addAsyncFilter/addAsyncGlobal/addExtension must be \
                     synchronous functions, not async functions. The 'async' in the API name \
                     refers to the async rendering mode, not the callback itself.",
                ));
            }
            let lookup = CallbackLookup::new(refs);
            if let Some(mut v) = Self::convert_special_return(self.env, ret)? {
                if matches!(v, serde_json::Value::Object(_)) {
                    if let Some(original) = lookup.lookup(self.env, ret)? {
                        runjucks_core::value::restore_callback_identity(&mut v, original);
                    }
                }
                return Ok(v);
            }
            lookup.convert(self.env, ret)
        }
    }

    /// `undefined` → internal undefined sentinel; Nunjucks `SafeString` → safe marker.
    /// Returns `Ok(None)` when the value should go through normal JSON conversion.
    unsafe fn convert_special_return(
        env: sys::napi_env,
        ret: sys::napi_value,
    ) -> Result<Option<serde_json::Value>> {
        let mut vtype = 0i32;
        if sys::napi_typeof(env, ret, &mut vtype) != sys::Status::napi_ok {
            return Ok(None);
        }
        // napi_undefined = 0
        if vtype == 0 {
            return Ok(Some(runjucks_core::value::undefined_value()));
        }
        // napi_object = 6
        if vtype != 6 || !Self::is_nunjucks_safe_string(env, ret) {
            return Ok(None);
        }
        let Some(val) = Self::get_named(env, ret, "val") else {
            return Ok(None);
        };
        let s = serde_json::Value::from_napi_value(env, val)?;
        Ok(Some(match s {
            serde_json::Value::String(s) => runjucks_core::value::mark_safe(s),
            other => other,
        }))
    }

    unsafe fn get_named(
        env: sys::napi_env,
        obj: sys::napi_value,
        name: &str,
    ) -> Option<sys::napi_value> {
        let mut key = ptr::null_mut();
        if sys::napi_create_string_utf8(env, name.as_ptr().cast(), name.len() as isize, &mut key)
            != sys::Status::napi_ok
        {
            return None;
        }
        let mut out = ptr::null_mut();
        if sys::napi_get_property(env, obj, key, &mut out) != sys::Status::napi_ok {
            return None;
        }
        Some(out)
    }

    /// Convert a template value into the JavaScript value a registered callback
    /// should observe. Internal wrappers become their JavaScript equivalents:
    /// non-global match results become arrays carrying own index/input/groups
    /// properties, unpaired-surrogate strings become JS strings, and the
    /// undefined sentinel becomes undefined.
    unsafe fn callback_arg_to_napi<'a>(
        env: sys::napi_env,
        v: &'a serde_json::Value,
        refs: &mut CallbackRefs<'a>,
    ) -> Result<sys::napi_value> {
        use runjucks_core::value as rv;
        if rv::is_undefined_value(v) {
            let mut out = ptr::null_mut();
            check_status!(sys::napi_get_undefined(env, &mut out), "get undefined")?;
            return Ok(out);
        }
        if let Some(units) = rv::utf16_units_value(v) {
            let mut out = ptr::null_mut();
            check_status!(
                sys::napi_create_string_utf16(env, units.as_ptr(), units.len() as isize, &mut out),
                "create utf16 string"
            )?;
            return Ok(out);
        }
        if let Some(items) = rv::match_items(v) {
            let mut arr = ptr::null_mut();
            check_status!(
                sys::napi_create_array_with_length(env, items.len(), &mut arr),
                "create match array"
            )?;
            for (i, item) in items.iter().enumerate() {
                let el = Self::callback_arg_to_napi(env, item, refs)?;
                check_status!(
                    sys::napi_set_element(env, arr, i as u32, el),
                    "set match element"
                )?;
            }
            if let serde_json::Value::Object(o) = v {
                for key in ["index", "input", "groups"] {
                    if let Some(prop) = o.get(key) {
                        let pv = Self::callback_arg_to_napi(env, prop, refs)?;
                        let mut k = ptr::null_mut();
                        check_status!(
                            sys::napi_create_string_utf8(
                                env,
                                key.as_ptr().cast(),
                                key.len() as isize,
                                &mut k
                            ),
                            "create property name"
                        )?;
                        check_status!(
                            sys::napi_set_property(env, arr, k, pv),
                            "set match property"
                        )?;
                    }
                }
            }
            if rv::ref_id(v).is_some() {
                refs.push((arr, v));
            }
            return Ok(arr);
        }
        match v {
            serde_json::Value::Array(items) => {
                let elems = rv::array_elems(items);
                let mut arr = ptr::null_mut();
                check_status!(
                    sys::napi_create_array_with_length(env, elems.len(), &mut arr),
                    "create array"
                )?;
                for (i, item) in elems.iter().enumerate() {
                    let el = Self::callback_arg_to_napi(env, item, refs)?;
                    check_status!(sys::napi_set_element(env, arr, i as u32, el), "set element")?;
                }
                if rv::ref_id(v).is_some() {
                    refs.push((arr, v));
                }
                Ok(arr)
            }
            serde_json::Value::Object(o) => {
                let mut obj = ptr::null_mut();
                check_status!(sys::napi_create_object(env, &mut obj), "create object")?;
                for (key, val) in o {
                    if key == rv::RJ_RID {
                        continue;
                    }
                    let pv = Self::callback_arg_to_napi(env, val, refs)?;
                    let mut k = ptr::null_mut();
                    check_status!(
                        sys::napi_create_string_utf8(
                            env,
                            key.as_ptr().cast(),
                            key.len() as isize,
                            &mut k
                        ),
                        "create property name"
                    )?;
                    check_status!(sys::napi_set_property(env, obj, k, pv), "set property")?;
                }
                if rv::ref_id(v).is_some() {
                    refs.push((obj, v));
                }
                Ok(obj)
            }
            other => serde_json::Value::to_napi_value(env, other.clone()),
        }
    }

    /// Detects a Nunjucks `SafeString`: an object with an own string `val` whose
    /// prototype's prototype is `String.prototype` (`SafeString.prototype` is
    /// `Object.create(String.prototype)`). Plain objects with a `val` key do not match.
    unsafe fn is_nunjucks_safe_string(env: sys::napi_env, obj: sys::napi_value) -> bool {
        let mut is_array = false;
        if sys::napi_is_array(env, obj, &mut is_array) != sys::Status::napi_ok || is_array {
            return false;
        }
        let mut key = ptr::null_mut();
        if sys::napi_create_string_utf8(env, "val".as_ptr().cast(), 3, &mut key)
            != sys::Status::napi_ok
        {
            return false;
        }
        let mut has_val = false;
        if sys::napi_has_own_property(env, obj, key, &mut has_val) != sys::Status::napi_ok
            || !has_val
        {
            return false;
        }
        let Some(val) = Self::get_named(env, obj, "val") else {
            return false;
        };
        let mut vtype = 0i32;
        // napi_string = 4
        if sys::napi_typeof(env, val, &mut vtype) != sys::Status::napi_ok || vtype != 4 {
            return false;
        }
        let mut proto = ptr::null_mut();
        if sys::napi_get_prototype(env, obj, &mut proto) != sys::Status::napi_ok {
            return false;
        }
        let mut ptype = 0i32;
        if sys::napi_typeof(env, proto, &mut ptype) != sys::Status::napi_ok || ptype != 6 {
            return false;
        }
        let mut proto2 = ptr::null_mut();
        if sys::napi_get_prototype(env, proto, &mut proto2) != sys::Status::napi_ok {
            return false;
        }
        let mut global = ptr::null_mut();
        if sys::napi_get_global(env, &mut global) != sys::Status::napi_ok {
            return false;
        }
        let Some(string_ctor) = Self::get_named(env, global, "String") else {
            return false;
        };
        let Some(string_proto) = Self::get_named(env, string_ctor, "prototype") else {
            return false;
        };
        let mut eq = false;
        sys::napi_strict_equals(env, proto2, string_proto, &mut eq) == sys::Status::napi_ok && eq
    }

    /// Calls the promise's `catch` with a no-op so a rejected Promise is not reported as unhandled.
    unsafe fn mark_rejection_handled(env: sys::napi_env, promise: sys::napi_value) {
        unsafe extern "C" fn noop(
            env: sys::napi_env,
            _info: sys::napi_callback_info,
        ) -> sys::napi_value {
            let mut undef = ptr::null_mut();
            let _ = sys::napi_get_undefined(env, &mut undef);
            undef
        }
        let Some(catch_fn) = Self::get_named(env, promise, "catch") else {
            return;
        };
        let mut ctype = 0i32;
        if sys::napi_typeof(env, catch_fn, &mut ctype) != sys::Status::napi_ok || ctype != 7 {
            return;
        }
        let mut handler = ptr::null_mut();
        if sys::napi_create_function(
            env,
            ptr::null(),
            0,
            Some(noop),
            ptr::null_mut(),
            &mut handler,
        ) != sys::Status::napi_ok
        {
            return;
        }
        let mut ignored = ptr::null_mut();
        let _ = sys::napi_call_function(env, promise, catch_fn, 1, &handler, &mut ignored);
        // Swallow any exception raised while attaching the handler.
        let mut pending = false;
        if sys::napi_is_exception_pending(env, &mut pending) == sys::Status::napi_ok && pending {
            let mut exc = ptr::null_mut();
            let _ = sys::napi_get_and_clear_last_exception(env, &mut exc);
        }
    }

    /// Check whether a napi_value is a Promise (object with a callable `then` property).
    unsafe fn is_promise(env: sys::napi_env, value: sys::napi_value) -> bool {
        let mut vtype = 0i32;
        if sys::napi_typeof(env, value, &mut vtype) != sys::Status::napi_ok {
            return false;
        }
        // napi_object = 6
        if vtype != 6 {
            return false;
        }
        let key = "then\0";
        let mut key_val = ptr::null_mut();
        if sys::napi_create_string_utf8(env, key.as_ptr().cast(), 4isize, &mut key_val)
            != sys::Status::napi_ok
        {
            return false;
        }
        let mut has = false;
        if sys::napi_has_property(env, value, key_val, &mut has) != sys::Status::napi_ok {
            return false;
        }
        if !has {
            return false;
        }
        let mut then_val = ptr::null_mut();
        if sys::napi_get_property(env, value, key_val, &mut then_val) != sys::Status::napi_ok {
            return false;
        }
        let mut then_type = 0i32;
        if sys::napi_typeof(env, then_val, &mut then_type) != sys::Status::napi_ok {
            return false;
        }
        // napi_function = 7
        then_type == 7
    }
}

type CallbackRefs<'a> = Vec<(sys::napi_value, &'a serde_json::Value)>;

struct CallbackLookup<'a> {
    entries: CallbackRefs<'a>,
    map: std::cell::Cell<Option<(sys::napi_value, sys::napi_value)>>,
}

impl<'a> CallbackLookup<'a> {
    fn new(entries: CallbackRefs<'a>) -> Self {
        Self {
            entries,
            map: std::cell::Cell::new(None),
        }
    }

    unsafe fn invoke(
        env: sys::napi_env,
        receiver: sys::napi_value,
        function: sys::napi_value,
        args: &[sys::napi_value],
    ) -> Result<sys::napi_value> {
        let mut out = ptr::null_mut();
        check_pending_exception!(
            env,
            sys::napi_call_function(env, receiver, function, args.len(), args.as_ptr(), &mut out)
        )?;
        Ok(out)
    }

    unsafe fn kind(env: sys::napi_env, value: sys::napi_value) -> Result<sys::napi_valuetype> {
        let mut ty = 0;
        check_status!(sys::napi_typeof(env, value, &mut ty), "inspect callback value")?;
        Ok(ty)
    }

    unsafe fn create_map(
        &self,
        env: sys::napi_env,
    ) -> Result<Option<(sys::napi_value, sys::napi_value)>> {
        let mut global = ptr::null_mut();
        check_status!(sys::napi_get_global(env, &mut global), "get global")?;
        let Some(ctor) = JsFnRef::get_named(env, global, "Map") else {
            check_pending_exception!(env, sys::Status::napi_ok)?;
            return Ok(None);
        };
        let mut map = ptr::null_mut();
        check_pending_exception!(env, sys::napi_new_instance(env, ctor, 0, ptr::null(), &mut map))?;
        let (Some(set), Some(get)) = (
            JsFnRef::get_named(env, map, "set"),
            JsFnRef::get_named(env, map, "get"),
        ) else {
            return Ok(None);
        };
        for (i, (js, _)) in self.entries.iter().enumerate() {
            let mut index = ptr::null_mut();
            check_status!(
                sys::napi_create_double(env, i as f64, &mut index),
                "create callback reference index"
            )?;
            Self::invoke(env, map, set, &[*js, index])?;
        }
        Ok(Some((map, get)))
    }

    unsafe fn lookup(
        &self,
        env: sys::napi_env,
        value: sys::napi_value,
    ) -> Result<Option<&'a serde_json::Value>> {
        if self.entries.len() > 16 && self.map.get().is_none() {
            if let Some(map) = self.create_map(env)? {
                self.map.set(Some(map));
            } else {
                // Cache failure so later lookups use the linear fallback directly.
                self.map.set(Some((ptr::null_mut(), ptr::null_mut())));
            }
        }
        if let Some((map, get)) = self.map.get().filter(|(map, _)| !map.is_null()) {
            let result = Self::invoke(env, map, get, &[value])?;
            if Self::kind(env, result)? == 3 {
                let mut index = 0.0;
                check_status!(
                    sys::napi_get_value_double(env, result, &mut index),
                    "read callback reference index"
                )?;
                return Ok(self.entries.get(index as usize).map(|(_, v)| *v));
            }
            return Ok(None);
        }
        for (js, original) in &self.entries {
            let mut equal = false;
            check_status!(
                sys::napi_strict_equals(env, *js, value, &mut equal),
                "compare callback references"
            )?;
            if equal {
                return Ok(Some(*original));
            }
        }
        Ok(None)
    }

    /// Convert once, reading each property only once, and retain input identities.
    unsafe fn convert(
        &self,
        env: sys::napi_env,
        js: sys::napi_value,
    ) -> Result<serde_json::Value> {
        use runjucks_core::value as rv;
        rv::with_value_stack(|| {
            if !js.is_null() {
                match Self::kind(env, js)? {
                    // napi_undefined = 0
                    0 => return Ok(rv::undefined_value()),
                    // napi_string = 4
                    4 => {
                        let mut len = 0usize;
                        check_status!(
                            sys::napi_get_value_string_utf16(
                                env,
                                js,
                                ptr::null_mut(),
                                0,
                                &mut len
                            ),
                            "read callback string length"
                        )?;
                        let mut units = vec![0u16; len + 1];
                        let mut written = 0usize;
                        check_status!(
                            sys::napi_get_value_string_utf16(
                                env,
                                js,
                                units.as_mut_ptr(),
                                units.len(),
                                &mut written
                            ),
                            "read callback string"
                        )?;
                        units.truncate(written);
                        return Ok(rv::string_from_utf16(&units));
                    }
                    6 => {}
                    _ => return serde_json::Value::from_napi_value(env, js),
                }
            } else {
                return serde_json::Value::from_napi_value(env, js);
            }
            let mut is_array = false;
            check_pending_exception!(env, sys::napi_is_array(env, js, &mut is_array))?;
            let mut result = if is_array {
                let mut len = 0;
                check_pending_exception!(env, sys::napi_get_array_length(env, js, &mut len))?;
                let mut items = Vec::new();
                for i in 0..len {
                    let mut child = ptr::null_mut();
                    check_pending_exception!(env, sys::napi_get_element(env, js, i, &mut child))?;
                    items.push(self.convert(env, child)?);
                }
                serde_json::Value::Array(items)
            } else {
                let mut names = ptr::null_mut();
                check_pending_exception!(env, sys::napi_get_property_names(env, js, &mut names))?;
                let keys = Vec::<String>::from_napi_value(env, names)?;
                let mut map = serde_json::Map::new();
                for key in keys {
                    let mut js_key = ptr::null_mut();
                    check_status!(
                        sys::napi_create_string_utf8(
                            env,
                            key.as_ptr().cast(),
                            key.len() as isize,
                            &mut js_key
                        ),
                        "create property name"
                    )?;
                    let mut child = ptr::null_mut();
                    check_pending_exception!(
                        env,
                        sys::napi_get_property(env, js, js_key, &mut child)
                    )?;
                    if Self::kind(env, child)? != 0 {
                        let value = self.convert(env, child)?;
                        map.insert(key, value);
                    }
                }
                serde_json::Value::Object(map)
            };
            if let Some(original) = self.lookup(env, js)? {
                rv::restore_callback_identity(&mut result, original);
            }
            Ok(result)
        })
    }
}

impl Drop for JsFnRef {
    fn drop(&mut self) {
        unsafe {
            let _ = sys::napi_delete_reference(self.env, self.inner);
        }
    }
}

/// Nunjucks-style sync loader: JS `(name) => string | null | { src: string }` (main thread only).
struct JsTemplateLoader {
    get_source: Arc<JsFnRef>,
    /// Nunjucks Environment loader mode: relative references are resolved in JS, and the
    /// callback receives the parent template path as its second argument.
    nunjucks_mode: bool,
    /// `path` reported by the callback for each loaded name (`{ src, path }`).
    paths: Mutex<HashMap<String, String>>,
    /// Cycle identity for each loaded name: loader path, otherwise the resolved lookup name.
    identities: Mutex<HashMap<String, String>>,
}

impl JsTemplateLoader {
    fn clear_path(&self, name: &str) {
        self.paths.lock().unwrap().remove(name);
        self.identities.lock().unwrap().remove(name);
    }
}

impl TemplateLoader for JsTemplateLoader {
    fn load(&self, name: &str) -> runjucks_core::errors::Result<String> {
        let args: Vec<serde_json::Value> = if self.nunjucks_mode {
            let parent = runjucks_core::loader::take_relative_lookup_parent(name);
            vec![
                serde_json::json!(name),
                parent.map(serde_json::Value::String).unwrap_or(serde_json::Value::Null),
            ]
        } else {
            vec![serde_json::json!(name)]
        };
        let v = match self.get_source.call(&args) {
            Ok(v) => v,
            Err(e) => {
                self.clear_path(name);
                return Err(RunjucksError::new(e.to_string()));
            }
        };
        let v = if runjucks_core::value::is_undefined_value(&v) {
            serde_json::Value::Null
        } else {
            v
        };
        match v {
            serde_json::Value::Null => {
                self.clear_path(name);
                Err(RunjucksError::new(format!("template not found: {name}")))
            }
            serde_json::Value::String(s) => {
                self.clear_path(name);
                Ok(s)
            }
            serde_json::Value::Object(o) => {
                if self.nunjucks_mode {
                    if let Some(serde_json::Value::String(missing)) = o.get("missingResolvedName") {
                        self.clear_path(name);
                        return Err(RunjucksError::new(format!("template not found: {missing}")));
                    }
                }
                let Some(serde_json::Value::String(src)) = o.get("src") else {
                    self.clear_path(name);
                    return Err(RunjucksError::new(
                        "loader callback must return a string, null, or { src: string }",
                    ));
                };
                let mut paths = self.paths.lock().unwrap();
                let path = match o.get("path") {
                    // Nunjucks permits both absolute and logical relative path metadata.
                    Some(serde_json::Value::String(p)) if !p.is_empty() => {
                        paths.insert(name.to_string(), p.clone());
                        Some(p.clone())
                    }
                    _ => {
                        paths.remove(name);
                        None
                    }
                };
                drop(paths);
                if self.nunjucks_mode {
                    let identity = path.or_else(|| match o.get("resolvedName") {
                        Some(serde_json::Value::String(r)) => Some(r.clone()),
                        _ => None,
                    });
                    let mut ids = self.identities.lock().unwrap();
                    match identity {
                        Some(id) => {
                            ids.insert(name.to_string(), id);
                        }
                        None => {
                            ids.remove(name);
                        }
                    }
                }
                Ok(src.clone())
            }
            _ => {
                self.clear_path(name);
                Err(RunjucksError::new(
                    "loader callback must return a string, null, or { src: string }",
                ))
            }
        }
    }

    fn cache_key(&self, _name: &str) -> Option<String> {
        None
    }

    fn resolved_path(&self, name: &str) -> Option<String> {
        self.paths.lock().unwrap().get(name).cloned()
    }

    fn handles_relative_resolution(&self) -> bool {
        self.nunjucks_mode
    }

    fn loaded_identity(&self, name: &str) -> Option<String> {
        self.identities.lock().unwrap().get(name).cloned()
    }
}

fn json_value_is_truthy(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null | serde_json::Value::Bool(false) => false,
        serde_json::Value::Bool(true) => true,
        serde_json::Value::Number(n) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(true),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(o) => {
            if o.get("__runjucks_undefined") == Some(&serde_json::Value::Bool(true)) {
                return false;
            }
            true
        }
    }
}

fn napi_custom_test(js: Arc<JsFnRef>) -> CustomTest {
    Arc::new(move |value, args| {
        let active = RENDER_NAPI_ENV.with(|c| c.get()).ok_or_else(|| {
            RunjucksError::new("custom test invoked without an active Node N-API render context")
        })?;
        if active != js.env {
            return Err(RunjucksError::new(
                "N-API environment mismatch during custom test call",
            ));
        }
        let mut call_args: Vec<serde_json::Value> = Vec::with_capacity(1 + args.len());
        call_args.push(value.clone());
        call_args.extend_from_slice(args);
        let out = js
            .call(&call_args)
            .map_err(|e: Error| RunjucksError::new(e.to_string()))?;
        Ok(json_value_is_truthy(&out))
    })
}

fn napi_extension_process(js: Arc<JsFnRef>) -> runjucks_core::extension::CustomExtensionHandler {
    Arc::new(move |ctx, args, body| {
        let active = RENDER_NAPI_ENV.with(|c| c.get()).ok_or_else(|| {
            RunjucksError::new(
                "extension process invoked without an active Node N-API render context",
            )
        })?;
        if active != js.env {
            return Err(RunjucksError::new(
                "N-API environment mismatch during extension process call",
            ));
        }
        let call_args = vec![
            ctx.clone(),
            serde_json::Value::String(args.to_string()),
            match body {
                Some(s) => serde_json::Value::String(s),
                None => serde_json::Value::Null,
            },
        ];
        let out = js
            .call(&call_args)
            .map_err(|e: Error| RunjucksError::new(e.to_string()))?;
        // A Nunjucks `SafeString` result is never escaped (`runtime.suppressValue`).
        runjucks_core::extension::set_last_extension_output_safe(
            runjucks_core::value::is_marked_safe(&out),
        );
        Ok(value_to_string(&out))
    })
}

fn napi_custom_global(js: Arc<JsFnRef>) -> CustomGlobalFn {
    Arc::new(move |args, kwargs| {
        let active = RENDER_NAPI_ENV.with(|c| c.get()).ok_or_else(|| {
            RunjucksError::new("custom global invoked without an active Node N-API render context")
        })?;
        if active != js.env {
            return Err(RunjucksError::new(
                "N-API environment mismatch during custom global call",
            ));
        }
        let mut call_args: Vec<serde_json::Value> = args.to_vec();
        if !kwargs.is_empty() {
            let m: serde_json::Map<String, serde_json::Value> = kwargs.iter().cloned().collect();
            call_args.push(serde_json::Value::Object(m));
        }
        js.call(&call_args)
            .map_err(|e: Error| RunjucksError::new(e.to_string()))
    })
}

fn napi_custom_filter(js: Arc<JsFnRef>) -> CustomFilter {
    Arc::new(move |input, args| {
        let active = RENDER_NAPI_ENV.with(|c| c.get()).ok_or_else(|| {
            RunjucksError::new("custom filter invoked without an active Node N-API render context")
        })?;
        if active != js.env {
            return Err(RunjucksError::new(
                "N-API environment mismatch during custom filter call",
            ));
        }
        let mut call_args: Vec<serde_json::Value> = Vec::with_capacity(1 + args.len());
        call_args.push(input.clone());
        call_args.extend_from_slice(args);
        js.call(&call_args)
            .map_err(|e: Error| RunjucksError::new(e.to_string()))
    })
}

/// Creates an [`AsyncCustomFilter`] backed by a synchronous JS function reference.
///
/// The JS function is called synchronously on the Node main thread (same as sync filters).
/// This bridges `addAsyncFilter` so that the async renderer can invoke these filters.
fn napi_async_custom_filter_from_sync(js: Arc<JsFnRef>) -> AsyncCustomFilter {
    Arc::new(
        move |input: &serde_json::Value, args: &[serde_json::Value]| {
            let js = js.clone();
            let input = input.clone();
            let args = args.to_vec();
            Box::pin(async move {
                let active = RENDER_NAPI_ENV.with(|c| c.get()).ok_or_else(|| {
                    RunjucksError::new(
                        "async custom filter invoked without an active Node N-API render context",
                    )
                })?;
                if active != js.env {
                    return Err(RunjucksError::new(
                        "N-API environment mismatch during async custom filter call",
                    ));
                }
                let mut call_args: Vec<serde_json::Value> = Vec::with_capacity(1 + args.len());
                call_args.push(input);
                call_args.extend(args);
                js.call(&call_args)
                    .map_err(|e: Error| RunjucksError::new(e.to_string()))
            })
                as Pin<
                    Box<
                        dyn std::future::Future<
                                Output = runjucks_core::errors::Result<serde_json::Value>,
                            > + Send,
                    >,
                >
        },
    )
}

/// Creates an [`AsyncCustomGlobalFn`] backed by a synchronous JS function reference.
fn napi_async_custom_global_from_sync(js: Arc<JsFnRef>) -> AsyncCustomGlobalFn {
    Arc::new(
        move |args: &[serde_json::Value], kwargs: &[(String, serde_json::Value)]| {
            let js = js.clone();
            let args = args.to_vec();
            let kwargs = kwargs.to_vec();
            Box::pin(async move {
                let active = RENDER_NAPI_ENV.with(|c| c.get()).ok_or_else(|| {
                    RunjucksError::new(
                        "async custom global invoked without an active Node N-API render context",
                    )
                })?;
                if active != js.env {
                    return Err(RunjucksError::new(
                        "N-API environment mismatch during async custom global call",
                    ));
                }
                let mut call_args: Vec<serde_json::Value> = args;
                if !kwargs.is_empty() {
                    let m: serde_json::Map<String, serde_json::Value> =
                        kwargs.into_iter().collect();
                    call_args.push(serde_json::Value::Object(m));
                }
                js.call(&call_args)
                    .map_err(|e: Error| RunjucksError::new(e.to_string()))
            })
                as Pin<
                    Box<
                        dyn std::future::Future<
                                Output = runjucks_core::errors::Result<serde_json::Value>,
                            > + Send,
                    >,
                >
        },
    )
}

thread_local! {
    /// Reused current-thread runtime for async renders on this Node thread.
    /// Building a fresh runtime per `renderStringAsync` / `renderTemplateAsync`
    /// call costs about 1 us, which is a large share of small renders.
    static RENDER_RUNTIME: std::cell::RefCell<Option<tokio::runtime::Runtime>> =
        const { std::cell::RefCell::new(None) };
}

/// Drives an async render to completion on the calling thread, reusing a cached
/// runtime. If a JS callback re-enters async rendering while the cached runtime is
/// in use, a temporary runtime is built for the nested call instead.
fn block_on_render<F: std::future::Future<Output = runjucks_core::errors::Result<String>>>(
    fut: F,
) -> runjucks_core::errors::Result<String> {
    // Tokio cannot start a nested runtime on the same thread. The rendering core
    // does not depend on Tokio, so drive nested renders with a small executor.
    if tokio::runtime::Handle::try_current().is_ok() {
        use std::task::{Context, Poll, Wake, Waker};

        struct ThreadWaker(std::thread::Thread);
        impl Wake for ThreadWaker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }

        let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut fut = std::pin::pin!(fut);
        loop {
            match std::future::Future::poll(fut.as_mut(), &mut cx) {
                Poll::Ready(result) => return result,
                Poll::Pending => std::thread::park(),
            }
        }
    }
    let cached = RENDER_RUNTIME.with(|slot| slot.try_borrow_mut().ok().map(|mut g| g.take()));
    match cached {
        Some(Some(rt)) => {
            let out = rt.block_on(fut);
            RENDER_RUNTIME.with(|slot| {
                if let Ok(mut g) = slot.try_borrow_mut() {
                    *g = Some(rt);
                }
            });
            out
        }
        Some(None) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| runjucks_core::errors::RunjucksError::new(e.to_string()))?;
            let out = rt.block_on(fut);
            RENDER_RUNTIME.with(|slot| {
                if let Ok(mut g) = slot.try_borrow_mut() {
                    *g = Some(rt);
                }
            });
            out
        }
        None => {
            // Re-entrant call: the cached runtime is currently driving a render.
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| runjucks_core::errors::RunjucksError::new(e.to_string()))?;
            rt.block_on(fut)
        }
    }
}

/// Wraps a `Result<String>` as a resolved/rejected JS `Promise`.
fn wrap_result_as_promise(
    napi_env: sys::napi_env,
    result: Result<String>,
) -> Result<Unknown<'static>> {
    unsafe {
        let mut deferred = ptr::null_mut();
        let mut promise = ptr::null_mut();
        check_status!(
            sys::napi_create_promise(napi_env, &mut deferred, &mut promise),
            "create promise"
        )?;
        match result {
            Ok(s) => {
                let mut value = ptr::null_mut();
                check_status!(
                    sys::napi_create_string_utf8(
                        napi_env,
                        s.as_ptr().cast(),
                        s.len() as isize,
                        &mut value,
                    ),
                    "create string"
                )?;
                check_status!(
                    sys::napi_resolve_deferred(napi_env, deferred, value),
                    "resolve"
                )?;
            }
            Err(e) => {
                let msg = e.to_string();
                let mut err_msg = ptr::null_mut();
                check_status!(
                    sys::napi_create_string_utf8(
                        napi_env,
                        msg.as_ptr().cast(),
                        msg.len() as isize,
                        &mut err_msg,
                    ),
                    "create error message"
                )?;
                let mut error_obj = ptr::null_mut();
                check_status!(
                    sys::napi_create_error(napi_env, ptr::null_mut(), err_msg, &mut error_obj),
                    "create error"
                )?;
                check_status!(
                    sys::napi_reject_deferred(napi_env, deferred, error_obj),
                    "reject"
                )?;
            }
        }
        Unknown::from_napi_value(napi_env, promise)
    }
}


const MAX_JS_CONTEXT_DEPTH: usize = 256;

#[inline]
fn check_napi(status: napi::sys::napi_status, msg: &str) -> napi::Result<()> {
    if status == napi::sys::Status::napi_ok {
        Ok(())
    } else {
        Err(Error::from_reason(msg.to_string()))
    }
}

/// Calls `f` with a borrowed UTF-8 `&str` read from a JS string `napi_value`, using a
/// 512-byte stack buffer for short strings to avoid heap allocation.
#[inline]
fn with_js_str<T>(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
    f: impl FnOnce(&str) -> napi::Result<T>,
) -> napi::Result<T> {
    let mut ty = 0;
    check_napi(
        unsafe { napi::sys::napi_typeof(raw_env, raw_val, &mut ty) },
        "failed to inspect JS string argument",
    )?;
    if ty != napi::sys::ValueType::napi_string {
        return Err(Error::from_reason("expected a string"));
    }
    let mut stack_buf = [0u8; 512];
    let mut written: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                raw_val,
                stack_buf.as_mut_ptr() as *mut std::os::raw::c_char,
                stack_buf.len(),
                &mut written,
            )
        },
        "failed to read JS string",
    )?;
    // Max UTF-8 sequence is 4 bytes + 1 NUL terminator; if written <= len - 5, the whole string fit.
    if written <= stack_buf.len() - 5 {
        let s = std::str::from_utf8(&stack_buf[..written])
            .map_err(|e| Error::from_reason(e.to_string()))?;
        return f(s);
    }
    let mut full_len: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                raw_val,
                std::ptr::null_mut(),
                0,
                &mut full_len,
            )
        },
        "failed to measure JS string",
    )?;
    let mut heap_buf = vec![0u8; full_len + 1];
    let mut copied: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                raw_val,
                heap_buf.as_mut_ptr() as *mut std::os::raw::c_char,
                heap_buf.len(),
                &mut copied,
            )
        },
        "failed to read JS string",
    )?;
    heap_buf.truncate(copied);
    let s = String::from_utf8(heap_buf).map_err(|e| Error::from_reason(e.to_string()))?;
    f(&s)
}

#[inline]
fn js_string_to_owned(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> napi::Result<String> {
    let mut stack_buf = [0u8; 256];
    let mut written: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                raw_val,
                stack_buf.as_mut_ptr() as *mut std::os::raw::c_char,
                stack_buf.len(),
                &mut written,
            )
        },
        "failed to read JS string",
    )?;
    if written <= stack_buf.len() - 5 {
        let s = std::str::from_utf8(&stack_buf[..written])
            .map_err(|e| Error::from_reason(e.to_string()))?;
        return Ok(s.to_owned());
    }
    let mut full_len: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                raw_val,
                std::ptr::null_mut(),
                0,
                &mut full_len,
            )
        },
        "failed to measure JS string",
    )?;
    let mut heap_buf = vec![0u8; full_len + 1];
    let mut copied: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                raw_val,
                heap_buf.as_mut_ptr() as *mut std::os::raw::c_char,
                heap_buf.len(),
                &mut copied,
            )
        },
        "failed to read JS string",
    )?;
    heap_buf.truncate(copied);
    String::from_utf8(heap_buf).map_err(|e| Error::from_reason(e.to_string()))
}

/// Validates a top-level render context on static-template fast paths where full context
/// conversion is skipped. Omitted, undefined and null contexts represent an empty context.
#[inline]
fn validate_context_for_static_fast_path(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> napi::Result<()> {
    let mut ty = 0;
    check_napi(
        unsafe { napi::sys::napi_typeof(raw_env, raw_val, &mut ty) },
        "failed to inspect JS context",
    )?;
    match ty {
        napi::sys::ValueType::napi_undefined => Ok(()),
        napi::sys::ValueType::napi_function => Err(Error::from_reason(
            "JS functions cannot be represented as a serde_json::Value",
        )),
        napi::sys::ValueType::napi_null
        | napi::sys::ValueType::napi_boolean
        | napi::sys::ValueType::napi_number
        | napi::sys::ValueType::napi_string
        | napi::sys::ValueType::napi_object => Ok(()),
        _ => Err(Error::from_reason(
            "Unknown JS variables cannot be represented as a serde_json::Value",
        )),
    }
}

/// Returns true iff `raw_val` has `Object.prototype` or `null` as its prototype and no `toJSON`
/// property — guaranteeing that own enumerable property enumeration is semantically identical to
/// `JSON.stringify` when all property values are JSON primitives.
#[inline]
fn is_plain_object_without_to_json(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> bool {
    let mut proto = std::ptr::null_mut();
    if unsafe { napi::sys::napi_get_prototype(raw_env, raw_val, &mut proto) }
        != napi::sys::Status::napi_ok
    {
        return false;
    }
    let mut proto_ty = 0;
    if unsafe { napi::sys::napi_typeof(raw_env, proto, &mut proto_ty) }
        != napi::sys::Status::napi_ok
    {
        return false;
    }
    let is_plain_proto = if proto_ty == napi::sys::ValueType::napi_null {
        true
    } else {
        let mut global = std::ptr::null_mut();
        let mut obj_ctor = std::ptr::null_mut();
        let mut obj_proto = std::ptr::null_mut();
        let mut eq = false;
        unsafe {
            napi::sys::napi_get_global(raw_env, &mut global) == napi::sys::Status::napi_ok
                && napi::sys::napi_get_named_property(
                    raw_env,
                    global,
                    c"Object".as_ptr(),
                    &mut obj_ctor,
                ) == napi::sys::Status::napi_ok
                && napi::sys::napi_get_named_property(
                    raw_env,
                    obj_ctor,
                    c"prototype".as_ptr(),
                    &mut obj_proto,
                ) == napi::sys::Status::napi_ok
                && napi::sys::napi_strict_equals(raw_env, proto, obj_proto, &mut eq)
                    == napi::sys::Status::napi_ok
                && eq
        }
    };
    if !is_plain_proto {
        return false;
    }
    let mut has_to_json = false;
    if unsafe {
        napi::sys::napi_has_named_property(
            raw_env,
            raw_val,
            c"toJSON".as_ptr(),
            &mut has_to_json,
        )
    } != napi::sys::Status::napi_ok
    {
        return false;
    }
    !has_to_json
}

/// Converts a JS value to `serde_json::Value` via `JSON.stringify` + Rust JSON parser
/// (`simd-json` when `fast-json` is enabled, `serde_json` otherwise).
fn js_value_via_json_stringify(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> napi::Result<serde_json::Value> {
    match js_value_via_json_stringify_optional(raw_env, raw_val)? {
        Some(v) => Ok(v),
        None => Err(Error::from_reason(
            "undefined cannot be represented as a serde_json::Value",
        )),
    }
}

/// Parses a JSON hex escape (`\uXXXX`) at `digits`; returns None if it is not four hex digits.
#[inline]
fn parse_hex4(digits: &[u8]) -> Option<u16> {
    if digits.len() < 4 {
        return None;
    }
    let mut v: u16 = 0;
    for &b in &digits[..4] {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | u16::from(d);
    }
    Some(v)
}

/// Rewrites `\uXXXX` escapes for unpaired UTF-16 surrogates in JSON text to `\ufffd` in place.
///
/// `JSON.stringify` (well-formed, ES2019+) emits unpaired surrogates as `\uXXXX` escapes and
/// writes paired surrogates as literal UTF-8, so in its output every surrogate escape is unpaired.
/// `simd-json` otherwise turns a lone high surrogate into U+0000 and rejects a lone low
/// surrogate, whereas reading the same JS string through `napi_get_value_string_utf8` yields
/// U+FFFD. Normalizing keeps both conversion paths consistent. Paired escapes are left untouched.
fn replace_lone_surrogate_escapes(buf: &mut [u8]) {
    if !buf.contains(&b'\\') {
        return;
    }
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] != b'\\' {
            i += 1;
            continue;
        }
        if buf[i + 1] == b'\\' {
            // Escaped backslash: the following characters are literal text.
            i += 2;
            continue;
        }
        if buf[i + 1] != b'u' {
            i += 2;
            continue;
        }
        let Some(unit) = parse_hex4(buf.get(i + 2..).unwrap_or(&[])) else {
            i += 2;
            continue;
        };
        if (0xD800..=0xDBFF).contains(&unit) {
            let paired = buf.get(i + 6) == Some(&b'\\')
                && buf.get(i + 7) == Some(&b'u')
                && parse_hex4(buf.get(i + 8..).unwrap_or(&[]))
                    .is_some_and(|low| (0xDC00..=0xDFFF).contains(&low));
            if paired {
                i += 12;
                continue;
            }
            buf[i + 2..i + 6].copy_from_slice(b"fffd");
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            buf[i + 2..i + 6].copy_from_slice(b"fffd");
        }
        i += 6;
    }
}

/// Like [`js_value_via_json_stringify`], but returns `Ok(None)` when `JSON.stringify` yields
/// `undefined` (e.g. a `toJSON` hook returning `undefined`), which means the value is omitted
/// when it is a property of an enclosing object.
fn js_value_via_json_stringify_optional(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> napi::Result<Option<serde_json::Value>> {
    js_value_via_json_stringify_inner(raw_env, raw_val, None)
}

/// Removes the enclosing single-property object from JSON emitted by `JSON.stringify`.
fn unwrap_json_property(buf: &mut Vec<u8>) -> napi::Result<bool> {
    if buf.as_slice() == b"{}" {
        return Ok(false);
    }
    let invalid = || Error::from_reason("failed to unwrap serialized JS context property");
    if !buf.starts_with(b"{\"") || buf.last() != Some(&b'}') {
        return Err(invalid());
    }
    let mut i = 2;
    while i < buf.len() {
        match buf[i] {
            b'\\' => i += 2,
            b'"' => break,
            _ => i += 1,
        }
    }
    if buf.get(i + 1) != Some(&b':') || i + 2 >= buf.len() {
        return Err(invalid());
    }
    buf.pop();
    buf.drain(..i + 2);
    Ok(true)
}

fn js_value_via_json_stringify_inner(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
    property_key: Option<napi::sys::napi_value>,
) -> napi::Result<Option<serde_json::Value>> {
    // Serialize an already-read property inside a wrapper so that its toJSON hook receives
    // the original property name, exactly as it would when stringifying the whole context.
    let raw_val = if let Some(key) = property_key {
        let mut wrapper = std::ptr::null_mut();
        check_napi(
            unsafe { napi::sys::napi_create_object(raw_env, &mut wrapper) },
            "failed to create JS context property wrapper",
        )?;
        let descriptor = napi::sys::napi_property_descriptor {
            utf8name: std::ptr::null(),
            name: key,
            method: None,
            getter: None,
            setter: None,
            value: raw_val,
            attributes: napi::sys::PropertyAttributes::writable
                | napi::sys::PropertyAttributes::enumerable
                | napi::sys::PropertyAttributes::configurable,
            data: std::ptr::null_mut(),
        };
        // Define an own data property, including for keys such as "__proto__".
        check_napi(
            unsafe { napi::sys::napi_define_properties(raw_env, wrapper, 1, &descriptor) },
            "failed to set JS context property wrapper",
        )?;
        wrapper
    } else {
        raw_val
    };
    let mut global = std::ptr::null_mut();
    check_napi(
        unsafe { napi::sys::napi_get_global(raw_env, &mut global) },
        "failed to access JS global",
    )?;
    let mut json_obj = std::ptr::null_mut();
    check_napi(
        unsafe {
            napi::sys::napi_get_named_property(raw_env, global, c"JSON".as_ptr(), &mut json_obj)
        },
        "failed to access JSON global",
    )?;
    let mut stringify_fn = std::ptr::null_mut();
    check_napi(
        unsafe {
            napi::sys::napi_get_named_property(
                raw_env,
                json_obj,
                c"stringify".as_ptr(),
                &mut stringify_fn,
            )
        },
        "failed to access JSON.stringify",
    )?;
    let mut args = [raw_val];
    let mut result = std::ptr::null_mut();
    let status = unsafe {
        napi::sys::napi_call_function(
            raw_env,
            json_obj,
            stringify_fn,
            1,
            args.as_mut_ptr(),
            &mut result,
        )
    };
    if status != napi::sys::Status::napi_ok {
        let mut exc = std::ptr::null_mut();
        let _ = unsafe { napi::sys::napi_get_and_clear_last_exception(raw_env, &mut exc) };
        let mut msg = "Failed to serialize JS context with JSON.stringify".to_string();
        if !exc.is_null() {
            let mut str_val = std::ptr::null_mut();
            if unsafe { napi::sys::napi_coerce_to_string(raw_env, exc, &mut str_val) }
                == napi::sys::Status::napi_ok
            {
                if let Ok(s) = js_string_to_owned(raw_env, str_val) {
                    msg = s;
                }
            }
        }
        return Err(Error::from_reason(msg));
    }
    let mut ty = 0;
    check_napi(
        unsafe { napi::sys::napi_typeof(raw_env, result, &mut ty) },
        "failed to inspect JSON.stringify result",
    )?;
    if ty != napi::sys::ValueType::napi_string {
        return Ok(None);
    }
    let mut full_len: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                result,
                std::ptr::null_mut(),
                0,
                &mut full_len,
            )
        },
        "failed to measure JSON string",
    )?;
    let mut buf = vec![0u8; full_len + 1];
    let mut copied: usize = 0;
    check_napi(
        unsafe {
            napi::sys::napi_get_value_string_utf8(
                raw_env,
                result,
                buf.as_mut_ptr() as *mut std::os::raw::c_char,
                buf.len(),
                &mut copied,
            )
        },
        "failed to read JSON string",
    )?;
    buf.truncate(copied);
    if property_key.is_some() && !unwrap_json_property(&mut buf)? {
        return Ok(None);
    }
    replace_lone_surrogate_escapes(&mut buf);
    parse_js_context_json(buf).map(Some)
}

#[inline]
fn js_primitive_to_serde(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
    ty: napi::sys::napi_valuetype,
) -> napi::Result<Option<serde_json::Value>> {
    match ty {
        napi::sys::ValueType::napi_null => Ok(Some(serde_json::Value::Null)),
        napi::sys::ValueType::napi_boolean => {
            let mut b = false;
            check_napi(
                unsafe { napi::sys::napi_get_value_bool(raw_env, raw_val, &mut b) },
                "failed to read JS boolean",
            )?;
            Ok(Some(serde_json::Value::Bool(b)))
        }
        napi::sys::ValueType::napi_number => {
            let mut d = 0.0f64;
            check_napi(
                unsafe { napi::sys::napi_get_value_double(raw_env, raw_val, &mut d) },
                "failed to read JS number",
            )?;
            Ok(Some(js_number_value(d)))
        }
        napi::sys::ValueType::napi_string => Ok(Some(serde_json::Value::String(
            js_string_to_owned(raw_env, raw_val)?,
        ))),
        _ => Ok(None),
    }
}

/// Converts a JS context value to `serde_json::Value` with consistent `JSON.stringify` semantics:
/// - Fast direct `napi::sys` path for primitives and small plain objects (`< 16` keys,
///   `Object.prototype` or `null` prototype, no `toJSON`). Each own enumerable property is read
///   exactly once; primitive values are converted directly and nested objects/arrays are converted
///   individually through `JSON.stringify` under their original keys, so getters are never re-read
///   by a restarted conversion and `toJSON` hooks receive the correct property name.
/// - `JSON.stringify` + Rust JSON parse (`simd-json` / `serde_json`) for custom prototypes, `toJSON` hooks, or larger objects — ensuring identical semantics regardless
///   of object size.
/// - Unpaired surrogates in the `JSON.stringify` path are normalized to U+FFFD, matching N-API
///   UTF-8 string conversion.
fn js_value_to_serde(
    raw_env: napi::sys::napi_env,
    raw_val: napi::sys::napi_value,
) -> napi::Result<serde_json::Value> {
    let _ = MAX_JS_CONTEXT_DEPTH;
    let mut ty = 0;
    check_napi(
        unsafe { napi::sys::napi_typeof(raw_env, raw_val, &mut ty) },
        "failed to inspect JS value type",
    )?;
    if ty == napi::sys::ValueType::napi_undefined || ty == napi::sys::ValueType::napi_null {
        // Nunjucks treats an omitted, undefined or null render context as an empty context.
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }
    if let Some(prim) = js_primitive_to_serde(raw_env, raw_val, ty)? {
        return Ok(prim);
    }
    if ty == napi::sys::ValueType::napi_object {
        let mut is_arr = false;
        check_napi(
            unsafe { napi::sys::napi_is_array(raw_env, raw_val, &mut is_arr) },
            "failed to check JS array",
        )?;
        if !is_arr && is_plain_object_without_to_json(raw_env, raw_val) {
            let mut keys = std::ptr::null_mut();
            check_napi(
                unsafe { napi::sys::napi_get_property_names(raw_env, raw_val, &mut keys) },
                "failed to enumerate JS object keys",
            )?;
            let mut len = 0u32;
            check_napi(
                unsafe { napi::sys::napi_get_array_length(raw_env, keys, &mut len) },
                "failed to read JS object keys length",
            )?;
            if len == 0 {
                return Ok(serde_json::Value::Object(serde_json::Map::new()));
            }
            if len < 16 {
                let mut map = serde_json::Map::new();
                for i in 0..len {
                    let mut key_val = std::ptr::null_mut();
                    check_napi(
                        unsafe { napi::sys::napi_get_element(raw_env, keys, i, &mut key_val) },
                        "failed to read JS object key",
                    )?;
                    let mut prop_val = std::ptr::null_mut();
                    check_napi(
                        unsafe {
                            napi::sys::napi_get_property(raw_env, raw_val, key_val, &mut prop_val)
                        },
                        "failed to read JS object property",
                    )?;
                    let mut prop_ty = 0;
                    check_napi(
                        unsafe { napi::sys::napi_typeof(raw_env, prop_val, &mut prop_ty) },
                        "failed to inspect JS property type",
                    )?;
                    if prop_ty == napi::sys::ValueType::napi_undefined
                        || prop_ty == napi::sys::ValueType::napi_function
                        || prop_ty == napi::sys::ValueType::napi_symbol
                    {
                        continue;
                    }
                    if let Some(v) = js_primitive_to_serde(raw_env, prop_val, prop_ty)? {
                        let key_str = js_string_to_owned(raw_env, key_val)?;
                        map.insert(key_str, v);
                    } else {
                        // Nested object/array (or BigInt): convert just this value with
                        // JSON.stringify semantics, keeping the properties already read above
                        // instead of restarting the whole object and invoking getters twice.
                        if let Some(v) =
                            js_value_via_json_stringify_inner(raw_env, prop_val, Some(key_val))?
                        {
                            let key_str = js_string_to_owned(raw_env, key_val)?;
                            map.insert(key_str, v);
                        }
                    }
                }
                return Ok(serde_json::Value::Object(map));
            }
        }
        return js_value_via_json_stringify(raw_env, raw_val);
    }
    if ty == napi::sys::ValueType::napi_function {
        return Err(Error::from_reason(
            "JS functions cannot be represented as a serde_json::Value",
        ));
    }
    Err(Error::from_reason(
        "Unknown JS variables cannot be represented as a serde_json::Value",
    ))
}

#[napi(ts_args_type = "template: string, context?: any")]
pub fn render_string(env: Env, template: Unknown, context: Unknown) -> napi::Result<String> {
    let default_env = global_env();
    with_js_str(env.raw(), template.raw(), |tpl| {
        let ast = {
            let inner = default_env
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            inner
                .parse_or_cached_inline(tpl)
                .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))?
        };
        if let Some(static_text) = Environment::static_template_text(ast.as_ref()) {
            validate_context_for_static_fast_path(env.raw(), context.raw())?;
            return Ok(static_text.to_owned());
        }
        let ctx = js_value_to_serde(env.raw(), context.raw())?;
        let inner = default_env
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        with_render_napi_env(env.raw(), || {
            inner
                .render_parsed(ast.as_ref(), ctx)
                .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
        })
    })
}

/// Internal accessor used by the public JavaScript compatibility layer.
#[napi(js_name = "__defaultEnvironment")]
pub fn default_environment() -> JsEnvironment {
    JsEnvironment {
        inner: global_env(),
    }
}

fn render_with_default_env(
    env: &Env,
    template: String,
    context: serde_json::Value,
) -> napi::Result<String> {
    let default_env = global_env();
    let inner = default_env
        .lock()
        .map_err(|e| Error::from_reason(e.to_string()))?;
    with_render_napi_env(env.raw(), || render_with_env(&inner, template, context))
}

fn render_with_env(
    env: &Environment,
    template: String,
    context: serde_json::Value,
) -> napi::Result<String> {
    env.render_string(template, context)
        .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
}

/// Converts a JavaScript number to the representation used by the original N-API converter.
#[inline]
fn js_number_value(d: f64) -> serde_json::Value {
    if !d.is_finite() {
        // JSON.stringify serializes NaN/Infinity as null.
        return serde_json::Value::Null;
    }
    if d == 0.0 {
        return serde_json::Value::Number(0i32.into());
    }
    if d.fract() == 0.0 {
        if d >= i32::MIN as f64 && d <= i32::MAX as f64 {
            return serde_json::Value::Number((d as i32).into());
        }
        if d >= 0.0 && d <= u32::MAX as f64 {
            return serde_json::Value::Number((d as u32).into());
        }
    }
    serde_json::Number::from_f64(d)
        .map(serde_json::Value::Number)
        .unwrap_or(serde_json::Value::Null)
}

/// JSON produced from a JS value. Numbers are normalized during parsing so they have the same
/// representation as numbers converted directly from JavaScript.
struct JsJsonValue(serde_json::Value);

impl<'de> serde::Deserialize<'de> for JsJsonValue {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct JsJsonVisitor;

        impl<'de> serde::de::Visitor<'de> for JsJsonVisitor {
            type Value = JsJsonValue;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any valid JSON value")
            }

            fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E> {
                Ok(JsJsonValue(serde_json::Value::Bool(v)))
            }

            fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E> {
                if (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&v) {
                    Ok(JsJsonValue(serde_json::Value::Number(v.into())))
                } else {
                    Ok(JsJsonValue(js_number_value(v as f64)))
                }
            }

            fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E> {
                if v <= u64::from(u32::MAX) {
                    Ok(JsJsonValue(serde_json::Value::Number(v.into())))
                } else {
                    Ok(JsJsonValue(js_number_value(v as f64)))
                }
            }

            fn visit_f64<E>(self, v: f64) -> std::result::Result<Self::Value, E> {
                Ok(JsJsonValue(js_number_value(v)))
            }

            fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(JsJsonValue(serde_json::Value::String(v.to_owned())))
            }

            fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(JsJsonValue(serde_json::Value::String(v)))
            }

            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(JsJsonValue(serde_json::Value::Null))
            }

            fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(JsJsonValue(v)) = seq.next_element()? {
                    values.push(v);
                }
                Ok(JsJsonValue(serde_json::Value::Array(values)))
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut values = serde_json::Map::new();
                while let Some((key, JsJsonValue(v))) = map.next_entry::<String, JsJsonValue>()? {
                    values.insert(key, v);
                }
                Ok(JsJsonValue(serde_json::Value::Object(values)))
            }
        }

        deserializer.deserialize_any(JsJsonVisitor)
    }
}

/// Rewrites integer literals outside the 64-bit range in normalized scientific notation.
/// JSON.stringify emits such literals for JavaScript numbers between 10^19 and 10^21.
/// simd-json can reject the integer form or misread long decimal significands.
#[cfg(feature = "fast-json")]
fn normalize_out_of_range_js_integers(buf: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    let mut copied = 0;
    let mut i = 0;
    while i < buf.len() {
        match buf[i] {
            b'"' => {
                i += 1;
                while i < buf.len() && buf[i] != b'"' {
                    if buf[i] == b'\\' {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                i = i.saturating_add(1);
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < buf.len()
                    && matches!(buf[i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    i += 1;
                }
                let token = &buf[start..i];
                let digits = token.strip_prefix(b"-").unwrap_or(token);
                if digits.len() >= 19 && digits.iter().all(u8::is_ascii_digit) {
                    let text = std::str::from_utf8(token).unwrap_or("");
                    let fits = if token[0] == b'-' {
                        text.parse::<i64>().is_ok()
                    } else {
                        text.parse::<u64>().is_ok()
                    };
                    if !fits {
                        if let Ok(value) = text.parse::<f64>() {
                            if value.is_finite() {
                                use std::io::Write;
                                let rewritten =
                                    out.get_or_insert_with(|| Vec::with_capacity(buf.len() + 8));
                                rewritten.extend_from_slice(&buf[copied..start]);
                                write!(rewritten, "{value:e}").expect("writing to a Vec cannot fail");
                                copied = i;
                            }
                        }
                    }
                }
            }
            _ => i += 1,
        }
    }
    if let Some(rewritten) = out.as_mut() {
        rewritten.extend_from_slice(&buf[copied..]);
    }
    out
}

fn parse_js_context_json(bytes: Vec<u8>) -> napi::Result<serde_json::Value> {
    #[cfg(feature = "fast-json")]
    {
        let mut bytes = normalize_out_of_range_js_integers(&bytes).unwrap_or(bytes);
        simd_json::serde::from_slice::<JsJsonValue>(&mut bytes)
            .map(|v| v.0)
            .map_err(|e| Error::from_reason(format!("JSON parse: {e}")))
    }
    #[cfg(not(feature = "fast-json"))]
    {
        serde_json::from_slice::<JsJsonValue>(&bytes)
            .map(|v| v.0)
            .map_err(|e| Error::from_reason(e.to_string()))
    }
}

/// Parses JSON bytes to [`serde_json::Value`]. By default the **`fast-json`** crate feature is enabled
/// and this uses **`simd-json`** (same semantic result for valid JSON; invalid JSON errors may differ
/// slightly in message text vs `serde_json`). Build with `--no-default-features` to use `serde_json`
/// only.
fn parse_json_context_bytes(bytes: Vec<u8>) -> napi::Result<serde_json::Value> {
    #[cfg(feature = "fast-json")]
    {
        let mut bytes = bytes;
        simd_json::serde::from_slice::<serde_json::Value>(&mut bytes)
            .map_err(|e| Error::from_reason(format!("JSON parse: {e}")))
    }
    #[cfg(not(feature = "fast-json"))]
    {
        serde_json::from_slice(&bytes).map_err(|e| Error::from_reason(e.to_string()))
    }
}

fn parse_json_context_string(ctx: String) -> napi::Result<serde_json::Value> {
    parse_json_context_bytes(ctx.into_bytes())
}

/// Like [`render_string`], but the context is **JSON text** (e.g. from `JSON.stringify(ctx)` in JS).
/// Skips N-API object→JSON conversion on the JS side when you already have a string; Rust parses to
/// `serde_json::Value` before render (**`simd-json`** by default; use `--no-default-features` for
/// `serde_json`-only parse).
#[napi(js_name = "renderStringFromJson")]
pub fn render_string_from_json(
    template: String,
    context_json: String,
    env: Env,
) -> napi::Result<String> {
    let ctx = parse_json_context_string(context_json)?;
    render_with_default_env(&env, template, ctx)
}

/// Same as [`render_string_from_json`], but context is **UTF-8 JSON bytes** (e.g. `Buffer` /
/// `Uint8Array`). Avoids an extra Rust `String` allocation when the payload is already binary;
/// still parses to `serde_json::Value` before render.
#[napi(js_name = "renderStringFromJsonBuffer")]
pub fn render_string_from_json_buffer(
    template: String,
    context_json: Uint8Array,
    env: Env,
) -> napi::Result<String> {
    let ctx = parse_json_context_bytes(context_json.as_ref().to_vec())?;
    render_with_default_env(&env, template, ctx)
}

#[derive(Debug, Clone)]
#[napi(object)]
pub struct TagsOptions {
    pub block_start: Option<String>,
    pub block_end: Option<String>,
    pub variable_start: Option<String>,
    pub variable_end: Option<String>,
    pub comment_start: Option<String>,
    pub comment_end: Option<String>,
}

#[napi(object)]
pub struct ConfigureOptions {
    /// Nunjucks accepts truthy/falsy values; normalized to a Rust `bool` for the engine (see `coerce_autoescape_value`).
    #[napi(ts_type = "boolean | string | number | null | undefined")]
    pub autoescape: Option<Unknown<'static>>,
    pub dev: Option<bool>,
    pub throw_on_undefined: Option<bool>,
    pub trim_blocks: Option<bool>,
    pub lstrip_blocks: Option<bool>,
    pub tags: Option<TagsOptions>,
}

#[derive(Debug, Clone)]
#[napi(object)]
pub struct ExtensionDescriptor {
    pub name: String,
    pub tags: Vec<String>,
    pub blocks: HashMap<String, String>,
    /// Per-extension autoescape flag (Nunjucks `ext.autoescape`); `true` unless registered with `{ autoescape: false }`.
    pub autoescape: bool,
}

/// Resolve the per-extension autoescape flag from the optional 5th `addExtension` argument.
///
/// Accepts an options object `{ autoescape?: boolean }` or a bare boolean. Mirrors Nunjucks
/// `compileCallExtension`: only a boolean `false` opts out; omitted / `undefined` / `null` / any
/// non-boolean `autoescape` keeps the default `true`.
fn extension_autoescape_option(options: Option<Unknown>) -> Result<bool> {
    let Some(opts) = options else {
        return Ok(true);
    };
    match opts.get_type()? {
        ValueType::Undefined | ValueType::Null => Ok(true),
        ValueType::Boolean => Ok(FromNapiValue::from_unknown(opts)?),
        ValueType::Object => {
            let obj = Object::from_unknown(opts)?;
            match obj.get::<Unknown>("autoescape")? {
                Some(v) if v.get_type()? == ValueType::Boolean => {
                    Ok(FromNapiValue::from_unknown(v)?)
                }
                _ => Ok(true),
            }
        }
        _ => Ok(true),
    }
}

/// Match Nunjucks `suppressValue` / JS truthiness for `opts.autoescape`: `false`, `0`, `""`, `null`, `undefined` → off; other truthy values (including non-empty strings like `"html"`) → on.
fn coerce_autoescape_value(u: &Unknown) -> Result<bool> {
    match u.get_type()? {
        ValueType::Undefined | ValueType::Null => Ok(false),
        ValueType::Boolean => FromNapiValue::from_unknown(u.clone()),
        ValueType::Number => {
            let n: f64 = FromNapiValue::from_unknown(u.clone())?;
            Ok(n != 0.0 && !n.is_nan())
        }
        ValueType::String => {
            let s: String = FromNapiValue::from_unknown(u.clone())?;
            Ok(!s.is_empty())
        }
        _ => Ok(true),
    }
}

fn apply_configure_opts(env: &mut Environment, opts: &ConfigureOptions) -> Result<()> {
    if let Some(ref a) = opts.autoescape {
        env.autoescape = coerce_autoescape_value(a)?;
    }
    if let Some(d) = opts.dev {
        env.dev = d;
    }
    if let Some(t) = opts.throw_on_undefined {
        env.throw_on_undefined = t;
    }
    if let Some(t) = opts.trim_blocks {
        env.trim_blocks = t;
    }
    if let Some(l) = opts.lstrip_blocks {
        env.lstrip_blocks = l;
    }
    if let Some(t) = &opts.tags {
        let defaults = Tags::default();
        env.tags = Some(Tags {
            block_start: t.block_start.clone().unwrap_or(defaults.block_start),
            block_end: t.block_end.clone().unwrap_or(defaults.block_end),
            variable_start: t.variable_start.clone().unwrap_or(defaults.variable_start),
            variable_end: t.variable_end.clone().unwrap_or(defaults.variable_end),
            comment_start: t.comment_start.clone().unwrap_or(defaults.comment_start),
            comment_end: t.comment_end.clone().unwrap_or(defaults.comment_end),
        });
    }
    Ok(())
}

/// Module-level default environment for Nunjucks-style [`configure`] / [`render`].
static GLOBAL_ENV: OnceLock<Mutex<Option<Arc<env_mutex::EnvMutex>>>> = OnceLock::new();

fn global_env_mutex() -> &'static Mutex<Option<Arc<env_mutex::EnvMutex>>> {
    GLOBAL_ENV.get_or_init(|| Mutex::new(None))
}

fn global_env() -> Arc<env_mutex::EnvMutex> {
    let mut g = global_env_mutex().lock().unwrap();
    if g.is_none() {
        *g = Some(Arc::new(env_mutex::EnvMutex::new(Environment::default())));
    }
    g.as_ref().unwrap().clone()
}

fn set_global_env(env: Arc<env_mutex::EnvMutex>) {
    *global_env_mutex().lock().unwrap() = Some(env);
}

/// Nunjucks-compatible compiled template: inline source or a named template from the environment loader.
#[napi(js_name = "Template")]
pub struct JsTemplate {
    env: Arc<env_mutex::EnvMutex>,
    src: Option<String>,
    name: Option<String>,
    path: Option<String>,
    /// Parsed AST for inline compile() templates; filled on first render or by eager compile.
    cached_ast: Mutex<Option<Arc<Node>>>,
}

fn template_error(path: Option<&str>, err: RunjucksError) -> Error {
    let msg = err.raw_message();
    let err = match path {
        Some(path)
            if !path.is_empty()
                && err.template_name().is_none()
                && !msg.contains(path)
                && !msg.starts_with('(') =>
        {
            err.with_template_name(path)
        }
        _ => err,
    };
    Error::from_reason(err.to_string())
}

impl JsTemplate {
    /// Returns the AST to render. Inline templates retain their own parsed tree.
    fn template_ast(&self) -> Result<Arc<Node>> {
        if let Some(src) = &self.src {
            let mut g = self
                .cached_ast
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            if let Some(ref a) = *g {
                return Ok(Arc::clone(a));
            }
            let inner = self
                .env
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            let a = inner
                .parse_or_cached_inline(src)
                .map_err(|e| template_error(self.path.as_deref(), e))?;
            *g = Some(Arc::clone(&a));
            Ok(a)
        } else if let Some(name) = &self.name {
            let inner = self
                .env
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            inner
                .load_named_ast(name)
                .map_err(|e| Error::from_reason(e.to_string()))
        } else {
            Err(Error::from_reason("invalid Template (no source or name)"))
        }
    }
}

#[napi]
impl JsTemplate {
    /// `new Template(src, env?, path?, eagerCompile?)` — mirror [`compile`].
    #[napi(
        constructor,
        ts_args_type = "src: string | TemplateSource, env?: Environment | undefined | null, path?: string | undefined | null, eagerCompile?: boolean | undefined | null"
    )]
    pub fn new(
        src: String,
        env: Option<&JsEnvironment>,
        path: Option<String>,
        eager_compile: Option<bool>,
    ) -> Result<Self> {
        let _ = global_env();
        let env_arc = if let Some(e) = env {
            e.inner.clone()
        } else {
            let mut fallback = Environment::default();
            fallback.loader =
                runjucks_core::loader::deferred_file_system_loader(Path::new("views"));
            Arc::new(env_mutex::EnvMutex::new(fallback))
        };
        let cached_ast = Mutex::new(if eager_compile.unwrap_or(false) {
            let lock = env_arc
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            Some(
                lock.parse_or_cached_inline(&src)
                    .map_err(|e| template_error(path.as_deref(), e))?,
            )
        } else {
            None
        });
        Ok(Self {
            env: env_arc,
            src: Some(src),
            name: None,
            path,
            cached_ast,
        })
    }

    #[napi(ts_args_type = "context?: any")]
    pub fn render(&self, env: Env, context: Unknown) -> Result<String> {
        let ast = self.template_ast()?;
        if let Some(static_text) = Environment::static_template_text(ast.as_ref()) {
            validate_context_for_static_fast_path(env.raw(), context.raw())?;
            return Ok(static_text.to_owned());
        }
        // Convert JS context before locking self.env so getters calling back into this
        // Environment cannot deadlock on the mutex.
        let ctx = js_value_to_serde(env.raw(), context.raw())?;
        let inner = self
            .env
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        with_render_napi_env(env.raw(), || {
            if self.src.is_some() {
                inner.render_parsed_with_path(ast.as_ref(), ctx, self.path.as_deref())
            } else if let Some(name) = &self.name {
                inner.render_loaded_template(name, ast.as_ref(), ctx)
            } else {
                Err(RunjucksError::new("invalid Template (no source or name)"))
            }
            .map_err(|e| {
                if self.src.is_some() {
                    template_error(self.path.as_deref(), e)
                } else {
                    Error::from_reason(e.to_string())
                }
            })
        })
    }

    /// Renders this template with the asynchronous renderer.
    #[napi(
        js_name = "renderAsync",
        ts_args_type = "context?: any",
        ts_return_type = "Promise<string>"
    )]
    pub fn render_async(&self, env: Env, context: Unknown) -> Result<Unknown<'static>> {
        let result = (|| {
            let ast = self.template_ast()?;
            let ctx = js_value_to_serde(env.raw(), context.raw())?;
            let inner = self
                .env
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            with_render_napi_env(env.raw(), || {
                let result = if self.src.is_some() {
                    block_on_render(inner.render_parsed_async(
                        ast.as_ref(),
                        ctx,
                        self.path.as_deref(),
                    ))
                } else if let Some(name) = &self.name {
                    block_on_render(inner.render_loaded_template_async(name, ast.as_ref(), ctx))
                } else {
                    Err(RunjucksError::new("invalid Template (no source or name)"))
                };
                result.map_err(|e| {
                    if self.src.is_some() {
                        template_error(self.path.as_deref(), e)
                    } else {
                        Error::from_reason(e.to_string())
                    }
                })
            })
        })();
        wrap_result_as_promise(env.raw(), result)
    }

    /// Parses and validates this template without rendering it.
    #[napi]
    pub fn compile(&self) -> Result<()> {
        self.template_ast().map(|_| ())
    }

    /// The environment associated with this template.
    #[napi(getter, js_name = "env")]
    pub fn get_env(&self) -> JsEnvironment {
        JsEnvironment {
            inner: self.env.clone(),
        }
    }

    /// Optional path for this template (Nunjucks uses it for errors; inline [`compile`] / `new Template` only).
    #[napi(getter, js_name = "path")]
    pub fn get_path(&self) -> Option<String> {
        self.path.clone()
    }
}

#[napi(js_name = "Environment")]
pub struct JsEnvironment {
    inner: Arc<env_mutex::EnvMutex>,
}

#[napi]
#[allow(clippy::new_without_default)]
impl JsEnvironment {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(env_mutex::EnvMutex::new(Environment::default())),
        }
    }

    /// Renders with this environment. `Env` is required so custom filters can call back into JavaScript synchronously.
    #[napi(ts_args_type = "template: string, context?: any")]
    pub fn render_string(
        &self,
        env: Env,
        template: Unknown,
        context: Unknown,
    ) -> Result<String> {
        with_js_str(env.raw(), template.raw(), |tpl| {
            let ast = {
                let inner = self
                    .inner
                    .lock()
                    .map_err(|e| Error::from_reason(e.to_string()))?;
                inner
                    .parse_or_cached_inline(tpl)
                    .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))?
            };
            if let Some(static_text) = Environment::static_template_text(ast.as_ref()) {
                validate_context_for_static_fast_path(env.raw(), context.raw())?;
                return Ok(static_text.to_owned());
            }
            // Convert JS context outside the Environment lock so re-entrant getters cannot deadlock.
            let ctx = js_value_to_serde(env.raw(), context.raw())?;
            let inner = self
                .inner
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            with_render_napi_env(env.raw(), || {
                inner
                    .render_parsed(ast.as_ref(), ctx)
                    .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
            })
        })
    }

    /// Same as [`render_string`], but context is a JSON string (see [`render_string_from_json`]).
    #[napi(js_name = "renderStringFromJson")]
    pub fn render_string_from_json_env(
        &self,
        env: Env,
        template: String,
        context_json: String,
    ) -> Result<String> {
        let ctx = parse_json_context_string(context_json)?;
        let inner = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        with_render_napi_env(env.raw(), || render_with_env(&inner, template, ctx))
    }

    /// Same as [`render_string_from_json_buffer`] for this environment.
    #[napi(js_name = "renderStringFromJsonBuffer")]
    pub fn render_string_from_json_buffer_env(
        &self,
        env: Env,
        template: String,
        context_json: Uint8Array,
    ) -> Result<String> {
        let ctx = parse_json_context_bytes(context_json.as_ref().to_vec())?;
        let inner = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        with_render_napi_env(env.raw(), || render_with_env(&inner, template, ctx))
    }

    #[napi]
    pub fn set_autoescape(&self, enabled: bool) -> Result<()> {
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        env.autoescape = enabled;
        Ok(())
    }

    #[napi]
    pub fn set_dev(&self, enabled: bool) -> Result<()> {
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        env.dev = enabled;
        Ok(())
    }

    /// Fixes the PRNG used by `| random` for reproducible tests (omit / pass `undefined` to use a fresh non-deterministic seed per render).
    #[napi(js_name = "setRandomSeed")]
    pub fn set_random_seed(&self, seed: Option<u32>) -> Result<()> {
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        env.random_seed = seed.map(u64::from);
        Ok(())
    }

    /// Registers `(input, ...args) => any`. Overrides a built-in filter with the same name.
    #[napi]
    pub fn add_filter(&self, env: Env, name: String, func: Unknown) -> Result<()> {
        let js = Arc::new(JsFnRef::new(&env, &func)?);
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.register_filter(name, napi_custom_filter(js));
        Ok(())
    }

    /// Registers `(value, ...args) => boolean` (truthy return) for `is` tests and for `select` / `reject`. Built-in tests (`odd`, `even`, …) take precedence over the same name.
    #[napi(js_name = "addTest")]
    pub fn add_test(&self, env: Env, name: String, func: Unknown) -> Result<()> {
        let js = Arc::new(JsFnRef::new(&env, &func)?);
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.register_test(name, napi_custom_test(js));
        Ok(())
    }

    /// Custom tag extension (Nunjucks `addExtension`): `tags`, optional `blocks` map (opening tag → end tag name), and `process(context, args, body)` — `body` is `null` for simple tags.
    ///
    /// Optional 5th argument `options`: `{ autoescape?: boolean }` (or a bare boolean). With `autoescape: false`
    /// the extension's output is never HTML-escaped, even when the environment's `autoescape` is on
    /// (Nunjucks `ext.autoescape = false`). Defaults to `true`.
    #[napi(js_name = "addExtension")]
    pub fn add_extension(
        &self,
        env: Env,
        extension_name: String,
        tags: Vec<String>,
        blocks: Option<HashMap<String, String>>,
        process: Unknown,
        options: Option<Unknown>,
    ) -> Result<()> {
        let autoescape = extension_autoescape_option(options)?;
        if tags.is_empty() {
            return Err(Error::from_reason(
                "addExtension: `tags` must list at least one tag name",
            ));
        }
        let js = Arc::new(JsFnRef::new(&env, &process)?);
        let mut tag_specs: Vec<(String, Option<String>)> = Vec::new();
        for t in &tags {
            let end = blocks.as_ref().and_then(|b| b.get(t).cloned());
            tag_specs.push((t.clone(), end));
        }
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner
            .register_extension_with_autoescape(
                extension_name,
                tag_specs,
                napi_extension_process(js),
                autoescape,
            )
            .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
    }

    /// Returns whether a custom extension with this name is registered (Nunjucks `hasExtension`).
    #[napi(js_name = "hasExtension")]
    pub fn has_extension(&self, name: String) -> Result<bool> {
        let env = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(env.has_extension(&name))
    }

    /// Returns an introspection-only descriptor for a registered extension (tags + block end tags).
    #[napi(js_name = "getExtension")]
    pub fn get_extension(&self, name: String) -> Result<Option<ExtensionDescriptor>> {
        let env = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(env
            .get_extension_descriptor(&name)
            .map(|desc| ExtensionDescriptor {
                name: desc.name,
                tags: desc.tags,
                blocks: desc.blocks,
                autoescape: desc.autoescape,
            }))
    }

    /// Unregisters a custom extension by name (Nunjucks `removeExtension`). Returns `true` if it existed.
    #[napi(js_name = "removeExtension")]
    pub fn remove_extension(&self, name: String) -> Result<bool> {
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(env.remove_extension(&name))
    }

    /// Registers a global: JSON-serializable value, or a **JavaScript function** invoked for `{{ name(...) }}` (Nunjucks-style keyword args as a trailing object). See `ai_docs/NUNJUCKS_PARITY.md` (P1).
    #[napi(js_name = "addGlobal")]
    pub fn add_global(&self, env: Env, name: String, value: Unknown) -> Result<()> {
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        if value.get_type()? == ValueType::Function {
            let js = Arc::new(JsFnRef::new(&env, &value)?);
            inner.register_global_callable(name, napi_custom_global(js));
        } else {
            let v = unsafe { serde_json::Value::from_napi_value(env.raw(), value.value().value)? };
            inner.add_global(name, v);
        }
        Ok(())
    }

    /// Subset of Nunjucks `configure`: `autoescape` (truthy/falsy coercion like Nunjucks), `dev`, `throwOnUndefined`, `trimBlocks`, `lstripBlocks`, and `tags` are applied.
    #[napi]
    pub fn configure(&self, opts: ConfigureOptions) -> Result<()> {
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        apply_configure_opts(&mut env, &opts)?;
        Ok(())
    }

    /// Sync callback `(name: string) => string | null | { src: string }`. `null` / `undefined` JSON as
    /// `null` means template not found. Replaces any previous loader (same as `setTemplateMap` /
    /// `setLoaderRoot`). Does not use the named parse cache per key (sources may change arbitrarily).
    #[napi(js_name = "setLoaderCallback")]
    pub fn set_loader_callback(&self, env: Env, callback: Unknown) -> Result<()> {
        let js = Arc::new(JsFnRef::new(&env, &callback)?);
        let loader: Arc<dyn TemplateLoader + Send + Sync> =
            Arc::new(JsTemplateLoader {
                get_source: js,
                nunjucks_mode: false,
                paths: Mutex::new(HashMap::new()),
                identities: Mutex::new(HashMap::new()),
            });
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.loader = Some(loader);
        inner.clear_named_parse_cache();
        Ok(())
    }

    /// Internal: installs a loader callback used by the Nunjucks-compatible Environment loader
    /// support in api.js. The callback is invoked as (name, parentPath | null) and performs
    /// Nunjucks loader lookup, caching, and relative resolution itself.
    #[napi(js_name = "__setNunjucksLoaderCallback")]
    pub fn set_nunjucks_loader_callback(&self, env: Env, callback: Unknown) -> Result<()> {
        let js = Arc::new(JsFnRef::new(&env, &callback)?);
        let loader: Arc<dyn TemplateLoader + Send + Sync> = Arc::new(JsTemplateLoader {
            get_source: js,
            nunjucks_mode: true,
            paths: Mutex::new(HashMap::new()),
            identities: Mutex::new(HashMap::new()),
        });
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.loader = Some(loader);
        inner.clear_named_parse_cache();
        Ok(())
    }

    /// Clears parse caches for named templates and inline `renderString` / `Template` sources (Nunjucks `invalidateCache`).
    #[napi(js_name = "invalidateCache")]
    pub fn invalidate_cache_js(&self) -> Result<()> {
        let inner = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.invalidate_cache();
        Ok(())
    }

    /// Loads a named template from this environment’s loader (same idea as Nunjucks getTemplate).
    #[napi(
        js_name = "getTemplate",
        ts_args_type = "name: string | Template, eagerCompile?: boolean | undefined | null, parentName?: string | undefined | null, ignoreMissing?: boolean | undefined | null"
    )]
    pub fn get_template(
        &self,
        name: String,
        eager_compile: Option<bool>,
        parent_name: Option<String>,
        ignore_missing: Option<bool>,
    ) -> Result<JsTemplate> {
        let _ = global_env();
        let inner = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let loader = inner.loader.as_ref().ok_or_else(|| {
            Error::from_reason(
                "no template loader configured (use setTemplateMap, setLoaderRoot, or setLoaderCallback first)",
            )
        })?;
        let name = match parent_name.as_deref() {
            Some(parent)
                if !parent.is_empty() && runjucks_core::loader::is_relative_template_ref(&name) =>
            {
                runjucks_core::loader::resolve_relative_template_name(parent, &name)
            }
            _ => name,
        };
        let src = match loader.load(&name) {
            Ok(src) => src,
            Err(e)
                if ignore_missing.unwrap_or(false)
                    && e.raw_message().starts_with("template not found: ") =>
            {
                return Ok(JsTemplate {
                    env: self.inner.clone(),
                    src: Some(String::new()),
                    name: None,
                    path: Some(String::new()),
                    cached_ast: Mutex::new(None),
                });
            }
            Err(e) => return Err(Error::from_reason(e.to_string())),
        };
        let path = loader.template_path(&name).filter(|p| !p.is_empty());
        if eager_compile.unwrap_or(false) {
            inner
                .parse_or_cached_inline(&src)
                .map_err(|e| template_error(Some(path.as_deref().unwrap_or(&name)), e))?;
        }
        drop(inner);
        Ok(JsTemplate {
            env: self.inner.clone(),
            src: None,
            path: Some(path.unwrap_or_else(|| name.clone())),
            name: Some(name),
            cached_ast: Mutex::new(None),
        })
    }

    /// Sets an in-memory template map (`name` → source). Enables `renderTemplate`, `{% include %}`, `{% extends %}`, etc.
    #[napi]
    pub fn set_template_map(&self, map: HashMap<String, String>) -> Result<()> {
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        env.loader = Some(map_loader(map));
        env.clear_named_parse_cache();
        Ok(())
    }

    /// Loads named templates from a directory on disk (relative paths under `root`). Replaces any
    /// previous loader. See [`runjucks_core::FileSystemLoader`].
    #[napi(js_name = "setLoaderRoot")]
    pub fn set_loader_root(&self, path: String) -> Result<()> {
        let loader =
            file_system_loader(Path::new(&path)).map_err(|e| Error::from_reason(e.to_string()))?;
        let mut env = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        env.loader = Some(loader);
        env.clear_named_parse_cache();
        Ok(())
    }

    /// Renders a named template from the map set via [`set_template_map`].
    #[napi(js_name = "renderTemplate", ts_args_type = "name: string, context?: any")]
    pub fn render_template(
        &self,
        env: Env,
        name: Unknown,
        context: Unknown,
    ) -> Result<String> {
        with_js_str(env.raw(), name.raw(), |tpl_name| {
            let ast = {
                let inner = self
                    .inner
                    .lock()
                    .map_err(|e| Error::from_reason(e.to_string()))?;
                inner
                    .load_named_ast(tpl_name)
                    .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))?
            };
            if let Some(static_text) = Environment::static_template_text(ast.as_ref()) {
                validate_context_for_static_fast_path(env.raw(), context.raw())?;
                return Ok(static_text.to_owned());
            }
            // Convert JS context outside the Environment lock so re-entrant getters cannot deadlock.
            let ctx = js_value_to_serde(env.raw(), context.raw())?;
            let inner = self
                .inner
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            with_render_napi_env(env.raw(), || {
                inner
                    .render_loaded_template(tpl_name, ast.as_ref(), ctx)
                    .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
            })
        })
    }

    /// Registers an async filter `(input, ...args) => any`.
    /// The function is called synchronously on the main thread during render, but registered
    /// as an async filter so it's available in `renderStringAsync` / `renderTemplateAsync`.
    #[napi(js_name = "addAsyncFilter")]
    pub fn add_async_filter(&self, env: Env, name: String, func: Unknown) -> Result<()> {
        let js = Arc::new(JsFnRef::new(&env, &func)?);
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.register_async_filter(name, napi_async_custom_filter_from_sync(js));
        Ok(())
    }

    /// Registers an async global callable `(...args) => any`.
    #[napi(js_name = "addAsyncGlobal")]
    pub fn add_async_global(&self, env: Env, name: String, func: Unknown) -> Result<()> {
        let js = Arc::new(JsFnRef::new(&env, &func)?);
        let mut inner = self
            .inner
            .lock_mut()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        inner.register_async_global_callable(name, napi_async_custom_global_from_sync(js));
        Ok(())
    }

    /// Async render of an inline template string. Returns a `Promise<string>`.
    ///
    /// Async render of an inline template string. Returns a `Promise<string>`.
    ///
    /// Supports async-only tags (`asyncEach`, `asyncAll`, `ifAsync`) and async filters/globals.
    ///
    /// **Implementation note:** Rendering executes synchronously on the calling thread
    /// (the Node.js main thread) via a current-thread tokio runtime. The result is wrapped
    /// in an already-resolved/rejected Promise. This matches the Nunjucks `renderString`
    /// callback API surface but does **not** yield the event loop during render. This is
    /// an intentional trade-off: the async renderer's future holds `&mut` borrows that are
    /// `!Send`, preventing off-thread execution. True non-blocking rendering would require
    /// an `Arc<Mutex<...>>`-based state design in a future major version.
    #[napi(js_name = "renderStringAsync", ts_return_type = "Promise<string>", ts_args_type = "template: string, context?: any")]
    pub fn render_string_async(
        &self,
        env: Env,
        template: String,
        context: Unknown,
    ) -> Result<Unknown<'static>> {
        let ctx = js_value_to_serde(env.raw(), context.raw())?;
        let inner = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let result = with_render_napi_env(env.raw(), || {
            block_on_render(inner.render_string_async(template, ctx))
                .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
        });
        wrap_result_as_promise(env.raw(), result)
    }

    /// Async render of a named template. Returns a `Promise<string>`.
    /// Same blocking-then-Promise-wrap behavior as [`render_string_async`].
    #[napi(js_name = "renderTemplateAsync", ts_return_type = "Promise<string>", ts_args_type = "name: string, context?: any")]
    pub fn render_template_async(
        &self,
        env: Env,
        name: String,
        context: Unknown,
    ) -> Result<Unknown<'static>> {
        let ctx = js_value_to_serde(env.raw(), context.raw())?;
        let inner = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let result = with_render_napi_env(env.raw(), || {
            block_on_render(inner.render_template_async(&name, ctx))
                .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
        });
        wrap_result_as_promise(env.raw(), result)
    }
}

/// Nunjucks-style module `configure(opts?)` — sets the default environment used by [`render`].
#[napi(js_name = "configure")]
pub fn configure_default(opts: Option<ConfigureOptions>) -> Result<JsEnvironment> {
    let env = Arc::new(env_mutex::EnvMutex::new(Environment::default()));
    if let Some(o) = opts {
        let mut inner = env.lock_mut().map_err(|e| Error::from_reason(e.to_string()))?;
        apply_configure_opts(&mut inner, &o)?;
    }
    set_global_env(env.clone());
    Ok(JsEnvironment { inner: env })
}

/// `compile(src, env?, path?, eagerCompile?)` — Nunjucks-compatible factory for [`Template`].
#[napi]
pub fn compile(
    src: String,
    env: Option<&JsEnvironment>,
    path: Option<String>,
    eager_compile: Option<bool>,
) -> Result<JsTemplate> {
    let _ = global_env();
    JsTemplate::new(src, env, path, eager_compile)
}

/// Top-level `render(name, ctx)` using the environment from [`configure_default`].
#[napi(js_name = "render", ts_args_type = "name: string, context?: any")]
pub fn render_named_template(
    name: Unknown,
    context: Unknown,
    env: Env,
) -> Result<String> {
    let env_arc = global_env();
    with_js_str(env.raw(), name.raw(), |tpl_name| {
        let ast = {
            let inner = env_arc
                .lock()
                .map_err(|e| Error::from_reason(e.to_string()))?;
            inner
                .load_named_ast(tpl_name)
                .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))?
        };
        if let Some(static_text) = Environment::static_template_text(ast.as_ref()) {
            validate_context_for_static_fast_path(env.raw(), context.raw())?;
            return Ok(static_text.to_owned());
        }
        // Convert JS context outside the Environment lock so re-entrant getters cannot deadlock.
        let ctx = js_value_to_serde(env.raw(), context.raw())?;
        let inner = env_arc
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        with_render_napi_env(env.raw(), || {
            inner
                .render_loaded_template(tpl_name, ast.as_ref(), ctx)
                .map_err(|e: RunjucksError| Error::from_reason(e.to_string()))
        })
    })
}

/// Clears the module-level default environment (for tests; matches Nunjucks `reset`).
#[napi]
pub fn reset() {
    *global_env_mutex().lock().unwrap() = None;
}

/// Internal support for the per-thread install-jinja-compat switch.
#[napi(js_name = "__setJinjaCompat")]
pub fn set_jinja_compat(enabled: bool) {
    runjucks_core::globals::set_jinja_compat(enabled);
}

#[napi(js_name = "__getJinjaCompat")]
pub fn get_jinja_compat() -> bool {
    runjucks_core::globals::is_jinja_compat_enabled()
}
