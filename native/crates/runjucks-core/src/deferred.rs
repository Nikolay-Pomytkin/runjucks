//! Accessor properties of serialization-aware context objects, read only when needed.

use serde_json::{Map, Value};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

pub const RJ_DEFERRED: &str = "__runjucks_deferred";
pub const RJ_DEFERRED_PARENT: &str = "__runjucks_has_deferred";

type Resolver = fn(u64) -> Result<Value, String>;
static RESOLVER: OnceLock<Resolver> = OnceLock::new();

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn set_resolver(resolver: Resolver) {
    let _ = RESOLVER.set(resolver);
}

pub fn mark_active() {
    ACTIVE.with(|a| a.set(true));
}

#[inline]
pub fn active() -> bool {
    ACTIVE.with(|a| a.get())
}

pub fn reset() {
    ACTIVE.with(|a| a.set(false));
    ERROR.with(|e| *e.borrow_mut() = None);
}

pub fn take_error() -> Option<String> {
    ERROR.with(|e| e.borrow_mut().take())
}

pub fn marker(id: u64) -> Value {
    mark_active();
    let mut m = Map::new();
    m.insert(RJ_DEFERRED.to_string(), Value::from(id));
    Value::Object(m)
}

#[inline]
pub fn id(v: &Value) -> Option<u64> {
    if !active() {
        return None;
    }
    match v {
        Value::Object(o) if o.len() == 1 => o.get(RJ_DEFERRED).and_then(Value::as_u64),
        _ => None,
    }
}

pub fn resolve(v: &Value) -> Result<Value, String> {
    match id(v) {
        Some(id) => match RESOLVER.get() {
            Some(r) => r(id),
            None => Ok(crate::value::undefined_value()),
        },
        None => Ok(v.clone()),
    }
}

/// Resolve a deferred property for lookup helpers that do not return Result.
/// Any error is reported when the current render finishes.
pub fn resolve_or_record(v: &Value) -> Value {
    match resolve(v) {
        Ok(v) => v,
        Err(e) => {
            ERROR.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.is_none() {
                    *slot = Some(e);
                }
            });
            crate::value::undefined_value()
        }
    }
}

pub fn property(base: &Value, key: &str) -> Option<Value> {
    if !active() {
        return None;
    }
    let o = base.as_object()?;
    if let Some(items) = crate::value::json_array_items(base) {
        let i = key.parse::<usize>().ok()?;
        if i.to_string() != key {
            return None;
        }
        let v = items.get(i)?;
        return id(v).map(|_| resolve_or_record(v));
    }
    let v = crate::value::user_property(o, key)?;
    id(v).map(|_| resolve_or_record(v))
}

#[inline]
pub fn has_deferred(base: &Value) -> bool {
    active()
        && (id(base).is_some()
            || base
                .as_object()
                .is_some_and(|o| o.contains_key(RJ_DEFERRED_PARENT)))
}

fn contains(v: &Value) -> bool {
    if !active() {
        return false;
    }
    match v {
        Value::Array(a) => a.iter().any(contains),
        Value::Object(o) => {
            id(v).is_some()
                || o.contains_key(RJ_DEFERRED_PARENT)
                || o.values().any(contains)
        }
        _ => false,
    }
}

/// Materialize deferred properties for operations that consume a whole value.
pub fn materialize(v: &Value) -> Result<Cow<'_, Value>, String> {
    if !contains(v) {
        return Ok(Cow::Borrowed(v));
    }
    materialize_owned(v).map(Cow::Owned)
}

fn materialize_owned(v: &Value) -> Result<Value, String> {
    if id(v).is_some() {
        let resolved = resolve(v)?;
        return materialize_owned(&resolved);
    }
    match v {
        Value::Array(a) => Ok(Value::Array(
            a.iter().map(materialize_owned).collect::<Result<_, _>>()?,
        )),
        Value::Object(o) => {
            let mut out = Map::new();
            for (k, val) in o {
                if k == RJ_DEFERRED_PARENT {
                    continue;
                }
                if id(val).is_some() {
                    let resolved = resolve(val)?;
                    if crate::value::is_undefined_value(&resolved) && !crate::value::is_internal_key(k) {
                        // Undefined accessor results were omitted from the original snapshot.
                        // Keep callback functions: the native resolver preserves those.
                        continue;
                    }
                    out.insert(k.clone(), materialize_owned(&resolved)?);
                } else {
                    out.insert(k.clone(), materialize_owned(val)?);
                }
            }
            Ok(Value::Object(out))
        }
        _ => Ok(v.clone()),
    }
}

/// Resolve only array elements that contribute to a value's string representation.
pub fn materialize_for_string(v: &Value) -> Result<Cow<'_, Value>, String> {
    if !active() {
        return Ok(Cow::Borrowed(v));
    }
    if id(v).is_some() {
        let resolved = resolve(v)?;
        return Ok(Cow::Owned(materialize_for_string(&resolved)?.into_owned()));
    }
    let items = match v {
        Value::Array(items) => items,
        _ => match crate::value::json_array_items(v) {
            Some(items) => items,
            None => return Ok(Cow::Borrowed(v)),
        },
    };
    let mut out: Option<Vec<Value>> = None;
    for (i, item) in items.iter().enumerate() {
        let resolved = materialize_for_string(item)?;
        match resolved {
            Cow::Owned(value) => {
                let out = out.get_or_insert_with(|| items.clone());
                out[i] = value;
            }
            Cow::Borrowed(_) => {}
        }
    }
    Ok(match out {
        Some(items) => Cow::Owned(Value::Array(items)),
        None if crate::value::json_array_items(v).is_some() => {
            Cow::Borrowed(crate::value::unwrap_json_array(v))
        }
        None => Cow::Borrowed(v),
    })
}

/// Shallow materialization for iteration and string conversion.
pub fn materialize_level(v: &Value) -> Value {
    if !active() {
        return v.clone();
    }
    if id(v).is_some() {
        return resolve_or_record(v);
    }
    let local = |val: &Value| {
        if id(val).is_some() {
            resolve_or_record(val)
        } else {
            val.clone()
        }
    };
    match v {
        Value::Array(a) => Value::Array(a.iter().map(local).collect()),
        Value::Object(o) if o.contains_key(RJ_DEFERRED_PARENT) => {
            let mut out = Map::new();
            for (k, val) in o {
                if k == RJ_DEFERRED_PARENT {
                    continue;
                }
                if k == "__runjucks_json_array" {
                    if let Value::Array(a) = val {
                        out.insert(k.clone(), Value::Array(a.iter().map(local).collect()));
                        continue;
                    }
                }
                if id(val).is_some() {
                    let resolved = resolve_or_record(val);
                    if crate::value::is_undefined_value(&resolved) {
                        continue;
                    }
                    out.insert(k.clone(), resolved);
                } else {
                    out.insert(k.clone(), val.clone());
                }
            }
            Value::Object(out)
        }
        _ => v.clone(),
    }
}

/// Preserve nested objects when a filter only counts keys or selects elements.
pub fn materialize_for_selection(
    v: &Value,
    resolve_level: bool,
) -> Result<Cow<'_, Value>, String> {
    if id(v).is_some() {
        let resolved = resolve(v)?;
        return Ok(Cow::Owned(
            materialize_for_selection(&resolved, resolve_level)?.into_owned(),
        ));
    }
    if !resolve_level {
        return Ok(Cow::Borrowed(v));
    }
    match v {
        Value::Object(o) if has_deferred(v) => {
            let mut out = Map::new();
            for (k, val) in o {
                if k == RJ_DEFERRED_PARENT {
                    continue;
                }
                if k == "__runjucks_json_array" {
                    if let Value::Array(items) = val {
                        out.insert(
                            k.clone(),
                            Value::Array(items.iter().map(resolve).collect::<Result<_, _>>()?),
                        );
                        continue;
                    }
                }
                let resolved = resolve(val)?;
                if id(val).is_some() && crate::value::is_undefined_value(&resolved) {
                    continue;
                }
                out.insert(k.clone(), resolved);
            }
            Ok(Cow::Owned(Value::Object(out)))
        }
        Value::Array(items) if items.iter().any(|item| id(item).is_some()) => Ok(Cow::Owned(
            Value::Array(items.iter().map(resolve).collect::<Result<_, _>>()?),
        )),
        _ => Ok(Cow::Borrowed(v)),
    }
}
