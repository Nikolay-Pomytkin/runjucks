//! Shared pure-computation helpers used by both the synchronous [`crate::renderer`]
//! and the asynchronous [`crate::async_renderer`] (when the `async` feature is enabled).
//!
//! These functions have no `&mut` state dependencies and can be called from any context.

use crate::ast::{BinOp, CompareOp, Expr};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::renderer::CtxStack;
use crate::value::is_undefined_value;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::Arc;

use crate::globals::{
    builtin_range, cycler_handle_value, is_builtin_marker_value, joiner_handle_value, CyclerState,
    JoinerState,
};

use ahash::AHashMap;

/// Parent expression for an extending template, plus its block bodies.
pub type ExtendsLayout = (Expr, std::collections::HashMap<String, std::sync::Arc<[crate::ast::Node]>>);

/// Nunjucks truthiness: `null`, `false`, `0`/`NaN`, and `""` are falsy.
pub fn is_truthy(v: &Value) -> bool {
    if is_undefined_value(v) {
        return false;
    }
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) => true,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) => true,
        Value::Object(_) => match crate::value::nonfinite_kind(v) {
            Some(crate::value::NonFinite::Nan) => false,
            _ => true,
        },
    }
}

/// Comparison operators with JavaScript semantics (Nunjucks compiles them to JS operators).
pub fn compare_values(left: &Value, op: CompareOp, right: &Value) -> bool {
    match op {
        CompareOp::Eq => js_loose_eq(left, right),
        CompareOp::StrictEq => js_strict_eq(left, right),
        CompareOp::Ne => !js_loose_eq(left, right),
        CompareOp::StrictNe => !js_strict_eq(left, right),
        CompareOp::Lt => js_relational(left, right) == Some(Ordering::Less),
        CompareOp::Gt => js_relational(left, right) == Some(Ordering::Greater),
        CompareOp::Le => js_relational(left, right)
            .is_some_and(|o| matches!(o, Ordering::Less | Ordering::Equal)),
        CompareOp::Ge => js_relational(left, right)
            .is_some_and(|o| matches!(o, Ordering::Greater | Ordering::Equal)),
    }
}

/// Partial ordering for numbers and strings.
pub fn json_partial_cmp(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let xf = x.as_f64()?;
            let yf = y.as_f64()?;
            xf.partial_cmp(&yf)
        }
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

/// Numeric coercion: number, string parse, bool → 0/1.
pub fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Handles `+` operator with JavaScript semantics (see [`js_add`]).
pub fn add_like_js(a: &Value, b: &Value) -> Value {
    js_add(a, b)
}

/// Converts float to int if no fractional part.
pub fn json_num(x: f64) -> Value {
    if let Some(v) = crate::value::nonfinite_value(x) {
        return v;
    }
    if x.fract() == 0.0 && x >= i64::MIN as f64 && x <= i64::MAX as f64 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// JavaScript `Array.prototype.indexOf` element equality (`===` with reference identity for
/// non-primitives). Primitives (`undefined`, `null`, `bool`, numbers including `±Infinity` with
/// `NaN !== NaN`, and `string`) compare by value; arrays, plain objects, `SafeString`, and
/// `RegExp` values never match by structural equality (matching Nunjucks 3.2.4 `[1] in [[1]]`
/// -> `false`).
pub fn js_in_array_eq(elem: &Value, key: &Value) -> bool {
    if std::ptr::eq(elem, key) {
        return crate::value::nonfinite_kind(key) != Some(crate::value::NonFinite::Nan);
    }
    if is_undefined_value(elem) || is_undefined_value(key) {
        return is_undefined_value(elem) && is_undefined_value(key);
    }
    match (
        crate::value::nonfinite_kind(elem),
        crate::value::nonfinite_kind(key),
    ) {
        (Some(a), Some(b)) => return a == b && a != crate::value::NonFinite::Nan,
        (Some(_), None) | (None, Some(_)) => return false,
        (None, None) => {}
    }
    // Unpaired-surrogate strings are stored as wrappers but are JavaScript string primitives.
    let elem_units = crate::value::utf16_units_value(elem);
    let key_units = crate::value::utf16_units_value(key);
    if elem_units.is_some() || key_units.is_some() {
        let units = |v: &Value, wrapped: Option<Vec<u16>>| -> Option<Vec<u16>> {
            if wrapped.is_some() {
                wrapped
            } else if let Value::String(s) = v {
                Some(s.encode_utf16().collect())
            } else if crate::value::is_marked_safe(v) {
                Some(crate::value::value_to_string_raw(v).encode_utf16().collect())
            } else {
                None
            }
        };
        return match (units(elem, elem_units), units(key, key_units)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    }
    // Objects and array-like wrappers carry identity tags that survive cloning.
    if let (Some(a), Some(b)) = (crate::value::ref_id(elem), crate::value::ref_id(key)) {
        return a == b;
    }
    match (elem, key) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::String(a), Value::String(b)) => a == b,
        _ => false,
    }
}

/// Implements membership test: array element (`Array.prototype.indexOf` semantics), string
/// substring (needle coerced with ToString), object key (coerced with ToString, plus
/// `Object.prototype` keys).
pub fn eval_in(key: &Value, container: &Value) -> Result<bool> {
    if is_undefined_value(container) || crate::value::nonfinite_kind(container).is_some() {
        return Err(RunjucksError::new(
            "Cannot use \"in\" operator to search in unexpected type",
        ));
    }
    match container {
        Value::Array(a) => Ok(crate::value::array_elems(a).iter().any(|v| js_in_array_eq(v, key))),
        _ if crate::value::match_items(container).is_some() => {
            let a = crate::value::match_items(container).unwrap();
            Ok(a.iter().any(|v| js_in_array_eq(v, key)))
        }
        _ if crate::value::is_utf16_string(container) => {
            let hay = crate::value::utf16_units_value(container).unwrap();
            let frag: Vec<u16> = match crate::value::utf16_units_value(key) {
                Some(u) => u,
                None => crate::value::js_to_string(key).encode_utf16().collect(),
            };
            Ok(frag.is_empty() || hay.windows(frag.len()).any(|w| w == frag.as_slice()))
        }
        Value::String(s) => {
            if let Some(frag) = crate::value::utf16_units_value(key) {
                let hay: Vec<u16> = s.encode_utf16().collect();
                return Ok(frag.is_empty()
                    || hay.windows(frag.len()).any(|w| w == frag.as_slice()));
            }
            let frag = crate::value::js_to_string(key);
            Ok(s.contains(&frag))
        }
        Value::Object(o) => {
            if crate::value::is_marked_safe(container) {
                if let Some(frag) = crate::value::utf16_units_value(key) {
                    let hay: Vec<u16> = crate::value::value_to_string_raw(container)
                        .encode_utf16()
                        .collect();
                    return Ok(frag.is_empty()
                        || hay.windows(frag.len()).any(|w| w == frag.as_slice()));
                }
                let frag = crate::value::js_to_string(key);
                return Ok(crate::value::value_to_string_raw(container).contains(&frag));
            }
            let k = crate::value::js_to_string(key);
            if crate::value::is_rid_key(&k) {
                return Ok(false);
            }
            const PROTO: [&str; 12] = [
                "constructor",
                "hasOwnProperty",
                "isPrototypeOf",
                "propertyIsEnumerable",
                "toLocaleString",
                "toString",
                "valueOf",
                "__defineGetter__",
                "__defineSetter__",
                "__lookupGetter__",
                "__lookupSetter__",
                "__proto__",
            ];
            Ok(o.contains_key(&k) || PROTO.contains(&k.as_str()))
        }
        _ => Err(RunjucksError::new(
            "Cannot use \"in\" operator to search in unexpected type",
        )),
    }
}

/// Right-hand side of `is`: identifier, string/null literal, or call (`equalto(3)`).
pub fn is_test_parts(e: &Expr) -> Option<(&str, &[Expr])> {
    match e {
        Expr::Variable(n) => Some((n.as_str(), &[])),
        Expr::Literal(Value::String(s)) => Some((s.as_str(), &[])),
        Expr::Literal(Value::Null) => Some(("null", &[])),
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            if !kwargs.is_empty() {
                return None;
            }
            if let Expr::Variable(n) = callee.as_ref() {
                Some((n.as_str(), args.as_slice()))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Jinja-compat slice (`nunjucks` `sliceLookup`).
pub fn jinja_slice_array(
    obj: &[Value],
    start: Option<i64>,
    stop: Option<i64>,
    step: Option<i64>,
) -> Vec<Value> {
    let len = obj.len() as i64;
    let step = step.unwrap_or(1);
    if step == 0 {
        let mut empty = Value::Array(Vec::new());
        crate::value::tag_new_ref(&mut empty);
        let Value::Array(empty) = empty else { unreachable!() };
        return empty;
    }
    let mut start = start;
    let mut stop = stop;
    if start.is_none() {
        start = Some(if step < 0 { (len - 1).max(0) } else { 0 });
    }
    if stop.is_none() {
        stop = Some(if step < 0 { -1 } else { len });
    } else if let Some(s) = stop {
        if s < 0 {
            stop = Some(s + len);
        }
    }
    if let Some(s) = start {
        if s < 0 {
            start = Some(s + len);
        }
    }
    let start = start.unwrap_or(0);
    let stop = stop.unwrap_or(len);
    let mut results = Vec::new();
    let mut i = start;
    loop {
        if i < 0 || i > len {
            break;
        }
        if step > 0 && i >= stop {
            break;
        }
        if step < 0 && i <= stop {
            break;
        }
        if let Some(item) = obj.get(i as usize) {
            results.push(item.clone());
        }
        i += step;
    }
    let mut result = Value::Array(results);
    crate::value::tag_new_ref(&mut result);
    match result {
        Value::Array(a) => a,
        _ => unreachable!(),
    }
}

/// Iteration abstraction for `for` loops.
pub enum Iterable {
    Rows(Vec<Value>),
    Pairs(Vec<(String, Value)>),
}

/// Returns `Some(n)` if `key` is an ECMAScript array index (`0..=u32::MAX - 1` in canonical
/// decimal form, with no leading zeros except `"0"` itself).
#[inline]
pub fn js_array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || (bytes.len() > 1 && bytes[0] == b'0') {
        return None;
    }
    if !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = key.parse::<u32>().ok()?;
    if n == u32::MAX {
        None
    } else {
        Some(n)
    }
}

/// Returns `true` if `obj` contains any ECMAScript array-index key (requiring numeric-first
/// enumeration instead of raw insertion order).
#[inline]
pub fn object_has_js_array_index_key(obj: &serde_json::Map<String, Value>) -> bool {
    obj.keys().any(|k| js_array_index(k).is_some())
}

/// Returns object keys in ECMAScript `OrdinaryOwnPropertyKeys` order: canonical integer-index
/// keys (`0..=2^32-2`) in ascending numeric order first, followed by all other keys in
/// insertion order.
pub fn js_ordered_object_keys<'a>(obj: &'a serde_json::Map<String, Value>) -> Vec<&'a str> {
    let mut int_keys: Vec<(u32, &'a str)> = Vec::new();
    let mut str_keys: Vec<&'a str> = Vec::with_capacity(obj.len());
    for k in obj.keys().filter(|k| !crate::value::is_rid_key(k)) {
        if let Some(idx) = js_array_index(k) {
            int_keys.push((idx, k.as_str()));
        } else {
            str_keys.push(k.as_str());
        }
    }
    int_keys.sort_unstable_by_key(|&(idx, _)| idx);
    let mut out = Vec::with_capacity(obj.len());
    out.extend(int_keys.into_iter().map(|(_, k)| k));
    out.extend(str_keys);
    out
}

/// Normalize regex matches and strings into the values a template loop iterates.
pub(crate) fn normalize_loop_value(
    shared: Arc<Value>,
    vars: &crate::ast::ForVars,
) -> Arc<Value> {
    if let Some(items) = crate::value::match_items(shared.as_ref()) {
        return Arc::new(Value::Array(items.to_vec()));
    }
    let units = match shared.as_ref() {
        Value::String(s) => s.encode_utf16().collect::<Vec<_>>(),
        v => match crate::value::utf16_units_value(v) {
            Some(u) => u,
            None => return shared,
        },
    };
    let rows = units
        .into_iter()
        .enumerate()
        .map(|(i, u)| {
            let ch = crate::value::string_from_utf16(&[u]);
            match vars {
                crate::ast::ForVars::Single(_) => ch,
                crate::ast::ForVars::Multi(names) => {
                    let mut row = vec![Value::String(i.to_string()), ch];
                    row.resize(names.len().max(2), crate::value::undefined_value());
                    Value::Array(row)
                }
            }
        })
        .collect();
    Arc::new(Value::Array(rows))
}

/// Converts a `Value` to an `Iterable`.
pub fn iterable_from_value(v: Value) -> Iterable {
    match v {
        Value::Null => Iterable::Rows(vec![]),
        Value::Array(a) => Iterable::Rows(crate::value::array_elems(&a).to_vec()),
        _ if crate::value::match_items(&v).is_some() => {
            Iterable::Rows(crate::value::match_items(&v).unwrap().to_vec())
        }
        Value::Object(o) => {
            if !object_has_js_array_index_key(&o) {
                Iterable::Pairs(
                    o.into_iter()
                        .filter(|(k, _)| !crate::value::is_rid_key(k))
                        .collect(),
                )
            } else {
                let mut int_pairs: Vec<(u32, String, Value)> = Vec::new();
                let mut str_pairs: Vec<(String, Value)> = Vec::with_capacity(o.len());
                for (k, val) in o {
                    if crate::value::is_rid_key(&k) {
                        continue;
                    }
                    if let Some(idx) = js_array_index(&k) {
                        int_pairs.push((idx, k, val));
                    } else {
                        str_pairs.push((k, val));
                    }
                }
                int_pairs.sort_unstable_by_key(|(idx, _, _)| *idx);
                let mut pairs = Vec::with_capacity(int_pairs.len() + str_pairs.len());
                pairs.extend(int_pairs.into_iter().map(|(_, k, val)| (k, val)));
                pairs.extend(str_pairs);
                Iterable::Pairs(pairs)
            }
        }
        _ => Iterable::Rows(vec![]),
    }
}

/// Checks if an iterable is empty.
pub fn iterable_empty(it: &Iterable) -> bool {
    match it {
        Iterable::Rows(a) => a.is_empty(),
        Iterable::Pairs(p) => p.is_empty(),
    }
}

/// Fills a `loop` variable object for `for` loops.
pub fn fill_loop_object(m: &mut Map<String, Value>, i: usize, len: usize) {
    m.insert("index".to_string(), Value::Number(((i + 1) as u64).into()));
    m.insert("index0".to_string(), Value::Number((i as u64).into()));
    m.insert("first".to_string(), Value::Bool(i == 0));
    m.insert("last".to_string(), Value::Bool(len > 0 && i + 1 == len));
    m.insert("length".to_string(), Value::Number((len as u64).into()));
    m.insert(
        "revindex".to_string(),
        Value::Number((len.saturating_sub(i) as u64).into()),
    );
    m.insert(
        "revindex0".to_string(),
        Value::Number((len.saturating_sub(1).saturating_sub(i) as u64).into()),
    );
}

/// Reuses the same `loop` object map in the innermost frame when possible.
pub fn inject_loop(frames: &mut Vec<Arc<AHashMap<String, Arc<Value>>>>, i: usize, len: usize) {
    let inner = Arc::make_mut(
        frames
            .last_mut()
            .expect("inject_loop requires an active frame"),
    );
    match inner.get_mut("loop") {
        Some(arc) => match Arc::make_mut(arc) {
            Value::Object(m) => fill_loop_object(m, i, len),
            _ => {
                let mut m = Map::with_capacity(7);
                fill_loop_object(&mut m, i, len);
                *arc = Arc::new(Value::Object(m));
            }
        },
        None => {
            let mut m = Map::with_capacity(7);
            fill_loop_object(&mut m, i, len);
            inner.insert("loop".to_string(), Arc::new(Value::Object(m)));
        }
    }
    // Note: caller must bump_revision() after calling this
}

/// Checks if a name can be dispatched as a builtin function.
pub fn can_dispatch_builtin_check(is_defined: bool, binding: Option<&Value>, name: &str) -> bool {
    matches!(name, "range" | "cycler" | "joiner")
        && (!is_defined
            || binding
                .map(|v| is_builtin_marker_value(v, name))
                .unwrap_or(false))
}

/// Dispatches builtin function calls (`range`, `cycler`, `joiner`).
pub fn try_dispatch_builtin(
    cyclers: &mut Vec<CyclerState>,
    joiners: &mut Vec<JoinerState>,
    is_defined: bool,
    binding: Option<&Value>,
    name: &str,
    arg_vals: &[Value],
) -> Option<Result<Value>> {
    if !can_dispatch_builtin_check(is_defined, binding, name) {
        return None;
    }
    match name {
        "range" => Some(builtin_range(arg_vals).map(|mut v| {
            crate::value::tag_new_ref(&mut v);
            v
        })),
        "cycler" => {
            let id = cyclers.len();
            cyclers.push(CyclerState::new(arg_vals.to_vec()));
            Some(Ok(cycler_handle_value(id)))
        }
        "joiner" => {
            let id = joiners.len();
            joiners.push(JoinerState::from_args(arg_vals));
            Some(Ok(joiner_handle_value(id)))
        }
        _ => None,
    }
}

/// If `e` is a chain of `.attr` segments on a plain variable (`foo.bar.baz`), returns the root
/// name and path segments in order.
pub fn collect_attr_chain_from_getattr<'a>(mut e: &'a Expr) -> Option<(&'a str, Vec<&'a str>)> {
    let mut attrs: Vec<&'a str> = Vec::new();
    loop {
        match e {
            Expr::GetAttr { base, attr } => {
                attrs.push(attr.as_str());
                e = base.as_ref();
            }
            Expr::Variable(name) => {
                attrs.reverse();
                return Some((name.as_str(), attrs));
            }
            _ => return None,
        }
    }
}

/// Resolves a plain variable or dotted attribute chain (`foo.bar.baz`) without cloning the final
/// value when it still points into the live stack/global bindings.
pub fn resolve_plain_value_or_attr_chain_ref<'a, F>(
    env: &'a Environment,
    stack: &'a CtxStack,
    expr: &'a Expr,
    skip_root: F,
) -> Result<Option<Cow<'a, Value>>>
where
    F: FnMut(&str) -> bool,
{
    crate::stack_guard::grow(|| resolve_plain_value_or_attr_chain_ref_deep(env, stack, expr, skip_root))
}

fn resolve_plain_value_or_attr_chain_ref_deep<'a, F>(
    env: &'a Environment,
    stack: &'a CtxStack,
    expr: &'a Expr,
    mut skip_root: F,
) -> Result<Option<Cow<'a, Value>>>
where
    F: FnMut(&str) -> bool,
{
    match expr {
        Expr::Variable(name) => {
            if skip_root(name) {
                Ok(None)
            } else {
                env.resolve_variable_ref(stack, name).map(Some)
            }
        }
        Expr::GetAttr { .. } => {
            let mut inline_attrs = [""; 8];
            let mut inline_len = 0usize;
            let mut overflow_attrs: Vec<&str> = Vec::new();
            let mut e = expr;
            let root_name = loop {
                match e {
                    Expr::GetAttr { base, attr } => {
                        if inline_len < inline_attrs.len() && overflow_attrs.is_empty() {
                            inline_attrs[inline_len] = attr.as_str();
                            inline_len += 1;
                        } else {
                            if overflow_attrs.is_empty() {
                                overflow_attrs.extend_from_slice(&inline_attrs[..inline_len]);
                            }
                            overflow_attrs.push(attr.as_str());
                        }
                        e = base.as_ref();
                    }
                    Expr::Variable(name) => break name.as_str(),
                    _ => return Ok(None),
                }
            };
            if skip_root(root_name) {
                return Ok(None);
            }

            if !stack.loop_stack.is_empty() && root_name == "loop" && stack.active_loop().is_some() {
                if inline_len == 1 && overflow_attrs.is_empty() {
                    if let Some(v) = stack.resolve_loop_attr(inline_attrs[0]) {
                        return Ok(Some(Cow::Owned(v)));
                    }
                }
                // Deeper chain like `loop.index.foo` always yields undefined.
                return Ok(Some(Cow::Owned(crate::value::undefined_value())));
            }

            let mut cur = if let Some(v) = stack.get_ref(root_name) {
                v
            } else if let Some(v) = env.globals.get(root_name) {
                if crate::environment::needs_global_identity(v) {
                    return Ok(None);
                }
                v
            } else if let Some(v) = crate::globals::jinja_compat_value(root_name) {
                v
            } else {
                return Ok(Some(Cow::Owned(crate::value::undefined_value())));
            };

            #[inline]
            fn step<'v>(cur: &'v Value, attr: &str) -> Option<&'v Value> {
                if is_undefined_value(cur) || cur.is_null() {
                    return None;
                }
                match cur {
                    Value::Object(_) if crate::value::is_rid_key(attr) => None,
                    Value::Object(obj) => obj.get(attr),
                    _ => None,
                }
            }

            if crate::value::module_ns_index(cur).is_some() {
                return Ok(None);
            }

            let dynamic = crate::globals::has_dynamic_property;
            if overflow_attrs.is_empty() {
                for &attr in inline_attrs[..inline_len].iter().rev() {
                    if dynamic(cur) {
                        return Ok(None);
                    }
                    let Some(next) = step(cur, attr) else {
                        if plain_attr_needs_fallback(cur) {
                            return Ok(None);
                        }
                        return Ok(Some(Cow::Owned(crate::value::undefined_value())));
                    };
                    cur = next;
                }
            } else {
                for &attr in overflow_attrs.iter().rev() {
                    if dynamic(cur) {
                        return Ok(None);
                    }
                    let Some(next) = step(cur, attr) else {
                        if plain_attr_needs_fallback(cur) {
                            return Ok(None);
                        }
                        return Ok(Some(Cow::Owned(crate::value::undefined_value())));
                    };
                    cur = next;
                }
            }

            Ok(Some(Cow::Borrowed(cur)))
        }
        Expr::GetItem { base, index } => {
            let Some(Cow::Borrowed(base_val)) =
                resolve_plain_value_or_attr_chain_ref(env, stack, base, skip_root)?
            else {
                return Ok(None);
            };
            match (base_val, index.as_ref()) {
                (Value::Array(arr), Expr::Literal(Value::Number(n))) => {
                    let Some(f) = n.as_f64() else {
                        return Ok(None);
                    };
                    let arr = crate::value::array_elems(arr);
                    if f >= 0.0 && f.fract() == 0.0 && f < arr.len() as f64 {
                        Ok(Some(Cow::Borrowed(&arr[f as usize])))
                    } else {
                        Ok(None)
                    }
                }
                (Value::Object(obj), Expr::Literal(Value::String(k)))
                    if !is_undefined_value(base_val)
                        && !crate::value::is_marked_safe(base_val)
                        && crate::value::nonfinite_kind(base_val).is_none()
                        && !crate::globals::has_dynamic_property(base_val) =>
                {
                    Ok(obj.get(k).map(Cow::Borrowed))
                }
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

/// Peels a chain of built-in `upper` / `lower` / `capitalize` / `trim` / `title` / `length` filters.
/// Returns filter names in **application** order and the leaf expression.
pub fn peel_builtin_upper_lower_length_chain<'a>(
    mut e: &'a Expr,
    custom_filters: &std::collections::HashMap<String, crate::environment::CustomFilter>,
) -> Option<(Vec<&'a str>, &'a Expr)> {
    let mut names: Vec<&'a str> = Vec::new();
    loop {
        match e {
            Expr::Filter {
                name,
                input,
                args,
                kwargs,
            } if args.is_empty() && kwargs.is_empty() && !custom_filters.contains_key(name) => {
                let n = name.as_str();
                if !matches!(
                    n,
                    "upper" | "lower" | "length" | "trim" | "capitalize" | "title"
                ) {
                    return None;
                }
                names.push(n);
                e = input.as_ref();
            }
            _ => break,
        }
    }
    if names.is_empty() {
        return None;
    }
    names.reverse();
    if !builtin_filter_chain_application_order_valid(&names) {
        return None;
    }
    Some((names, e))
}

/// `length` may only appear as the final step.
pub fn builtin_filter_chain_application_order_valid(rev_names: &[&str]) -> bool {
    if rev_names.is_empty() {
        return false;
    }
    let last = rev_names.len() - 1;
    for (i, &name) in rev_names.iter().enumerate() {
        match name {
            "upper" | "lower" | "trim" | "capitalize" | "title" => {}
            "length" => {
                if i != last {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Applies a chain of builtin filters on a Cow value.
pub fn apply_builtin_filter_chain_on_cow_value(
    mut current: Cow<'_, Value>,
    rev_names: &[&str],
) -> Result<Value> {
    for n in rev_names {
        crate::filters::check_chain_filter_input(n, current.as_ref())?;
        if let Some(v) = crate::filters::utf16_filter(n, current.as_ref()) {
            current = Cow::Owned(v);
            continue;
        }
        match *n {
            "upper" => {
                let t = crate::filters::case_filter_input(current.as_ref()).to_uppercase();
                current = Cow::Owned(Value::String(t));
            }
            "lower" => {
                let t = crate::filters::case_filter_input(current.as_ref()).to_lowercase();
                current = Cow::Owned(Value::String(t));
            }
            "trim" => {
                let t = crate::filters::chain_trim_like_builtin(current.as_ref());
                current = Cow::Owned(t);
            }
            "capitalize" => {
                let t = crate::filters::chain_capitalize_like_builtin(current.as_ref());
                current = Cow::Owned(t);
            }
            "title" => {
                let t = crate::filters::filter_title(current.as_ref());
                current = Cow::Owned(t);
            }
            "length" => {
                return Ok(match crate::filters::value_length_nullable(current.as_ref()) {
                    Some(n) => json!(n),
                    None => crate::value::undefined_value(),
                });
            }
            _ => unreachable!(),
        }
    }
    Ok(current.into_owned())
}


/// Stack-allocated builtin filter chain (up to 8 filters) to avoid heap `Vec` allocation on hot paths.
pub enum SmallBuiltinFilterChain<'a> {
    Inline([&'a str; 8], usize),
    Heap(Vec<&'a str>),
}

impl<'a> SmallBuiltinFilterChain<'a> {
    #[inline]
    pub fn as_slice(&self) -> &[&'a str] {
        match self {
            Self::Inline(buf, len) => &buf[..*len],
            Self::Heap(v) => v.as_slice(),
        }
    }
}

/// Peels a chain of built-in `upper` / `lower` / `capitalize` / `trim` / `title` / `length` filters
/// without heap allocation for chains of length <= 8.
pub fn peel_builtin_filter_chain_small<'a>(
    mut e: &'a Expr,
    custom_filters: &std::collections::HashMap<String, crate::environment::CustomFilter>,
) -> Option<(SmallBuiltinFilterChain<'a>, &'a Expr)> {
    let mut inline = [""; 8];
    let mut len = 0usize;
    let mut heap: Vec<&'a str> = Vec::new();
    loop {
        match e {
            Expr::Filter {
                name,
                input,
                args,
                kwargs,
            } if args.is_empty() && kwargs.is_empty() && !custom_filters.contains_key(name) => {
                let n = name.as_str();
                if !matches!(
                    n,
                    "upper" | "lower" | "length" | "trim" | "capitalize" | "title"
                ) {
                    return None;
                }
                if heap.is_empty() && len < inline.len() {
                    inline[len] = n;
                    len += 1;
                } else {
                    if heap.is_empty() {
                        heap.extend_from_slice(&inline[..len]);
                    }
                    heap.push(n);
                }
                e = input.as_ref();
            }
            _ => break,
        }
    }
    if len == 0 && heap.is_empty() {
        return None;
    }
    if heap.is_empty() {
        inline[..len].reverse();
        if !builtin_filter_chain_application_order_valid(&inline[..len]) {
            return None;
        }
        Some((SmallBuiltinFilterChain::Inline(inline, len), e))
    } else {
        heap.reverse();
        if !builtin_filter_chain_application_order_valid(&heap) {
            return None;
        }
        Some((SmallBuiltinFilterChain::Heap(heap), e))
    }
}

/// Applies a peeled builtin filter chain directly to a borrowed `&Value` and streams the formatted
/// result into `out`, avoiding intermediate `Value::String` wrapping and extra clones.
pub fn push_builtin_filter_chain_output(
    out: &mut String,
    input: &Value,
    rev_names: &[&str],
    autoescape: bool,
) -> Result<()> {
    use std::fmt::Write;
    if rev_names.len() == 1 && rev_names[0] == "length" {
        match crate::filters::value_length_nullable(input) {
            Some(n) => {
                let _ = write!(out, "{n}");
            }
            None => {}
        }
        return Ok(());
    }

    let mut result_safe = crate::value::is_marked_safe(input);
    let mut cur: Cow<'_, str> = match (rev_names[0], input) {
        // Nunjucks normalizes false to '' for upper/lower/capitalize/title.
        ("upper" | "lower" | "capitalize" | "title", Value::Bool(false)) => Cow::Borrowed(""),
        ("trim" | "title", _) => crate::value::value_to_string_raw(input),
        (_, Value::String(s)) => Cow::Borrowed(s.as_str()),
        (_, Value::Null) => Cow::Borrowed(""),
        _ => Cow::Owned(crate::value::value_to_string(input)),
    };

    for (i, &n) in rev_names.iter().enumerate() {
        // Only the first filter receives the original input. Each preceding fused
        // filter (length can only be terminal) produces a string or SafeString,
        // which every fused filter accepts.
        if i == 0 {
            crate::filters::check_chain_filter_input(n, input)?;
        }
        match n {
            "trim" => {
                cur = match cur {
                    Cow::Borrowed(s) => Cow::Borrowed(s.trim_matches(|c: char| c.is_whitespace())),
                    Cow::Owned(s) => {
                        let trimmed = s.trim_matches(|c: char| c.is_whitespace());
                        if trimmed.len() == s.len() {
                            Cow::Owned(s)
                        } else {
                            Cow::Owned(trimmed.to_string())
                        }
                    }
                };
            }
            "upper" => {
                cur = Cow::Owned(cur.to_uppercase());
                result_safe = false;
            }
            "lower" => {
                cur = Cow::Owned(cur.to_lowercase());
                result_safe = false;
            }
            "capitalize" => {
                cur = Cow::Owned(crate::filters::capitalize_string_slice(cur.as_ref()));
            }
            "title" => {
                cur = Cow::Owned(crate::filters::title_string_slice(cur.as_ref()));
            }
            "length" => {
                let _ = write!(out, "{}", crate::filters::str_utf16_len(&cur));
                return Ok(());
            }
            _ => unreachable!(),
        }
    }

    if autoescape && !result_safe {
        crate::filters::push_escaped_html(out, cur.as_ref());
    } else {
        out.push_str(cur.as_ref());
    }
    Ok(())
}

/// JavaScript ToNumber for a string (Nunjucks operators compile to JS operators).
pub fn js_string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| {
        c.is_whitespace() || c == '\u{feff}' || c == '\u{a0}' || c == '\u{2028}' || c == '\u{2029}'
    });
    if t.is_empty() {
        return 0.0;
    }
    let (sign, rest) = if let Some(r) = t.strip_prefix('-') {
        (-1.0, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (1.0, r)
    } else {
        (1.0, t)
    };
    if rest == "Infinity" {
        return sign * f64::INFINITY;
    }
    let radix = |body: &str, radix: u32| -> f64 {
        if body.is_empty() || !body.chars().all(|c| c.is_digit(radix)) {
            return f64::NAN;
        }
        let mut acc = 0.0;
        for c in body.chars() {
            acc = acc * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64;
        }
        acc
    };
    if sign > 0.0 {
        if let Some(b) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
            return radix(b, 16);
        }
        if let Some(b) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
            return radix(b, 8);
        }
        if let Some(b) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
            return radix(b, 2);
        }
    }
    // Decimal literal: digits [. digits] [e exponent]; reject Rust-only forms (inf, nan, ...).
    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return f64::NAN;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return f64::NAN;
        }
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    sign * rest.parse::<f64>().unwrap_or(f64::NAN)
}

/// JavaScript ToNumber over template values.
pub fn js_to_number(v: &Value) -> f64 {
    if is_undefined_value(v) {
        return f64::NAN;
    }
    if let Some(k) = crate::value::nonfinite_kind(v) {
        return crate::value::nonfinite_f64(k);
    }
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_string_to_number(s),
        Value::Array(_) => js_string_to_number(&crate::value::js_to_string(v)),
        Value::Object(_) => {
            if crate::value::is_marked_safe(v)
                || crate::value::is_utf16_string(v)
                || crate::value::match_items(v).is_some()
            {
                // SafeStrings, unpaired-surrogate strings, and non-global match
                // results (arrays) coerce through their string form.
                js_string_to_number(&crate::value::js_to_string(v))
            } else {
                // "[object Object]" / function source -> NaN
                f64::NAN
            }
        }
    }
}

/// JavaScript ToPrimitive with default hint.
enum Prim<'a> {
    Str(Cow<'a, str>),
    Other(&'a Value),
}

fn to_primitive(v: &Value) -> Prim<'_> {
    match v {
        Value::String(s) => Prim::Str(Cow::Borrowed(s.as_str())),
        Value::Array(_) => Prim::Str(Cow::Owned(crate::value::js_to_string(v))),
        Value::Object(_) => {
            if is_undefined_value(v) || crate::value::nonfinite_kind(v).is_some() {
                Prim::Other(v)
            } else if crate::value::is_marked_safe(v) {
                Prim::Str(crate::value::value_to_string_raw(v))
            } else {
                Prim::Str(Cow::Owned(crate::value::js_to_string(v)))
            }
        }
        _ => Prim::Other(v),
    }
}

fn prim_to_number(p: &Prim<'_>) -> f64 {
    match p {
        Prim::Str(s) => js_string_to_number(s),
        Prim::Other(v) => js_to_number(v),
    }
}

/// JavaScript abstract relational comparison: ordering, or None when undefined (NaN).
fn js_relational(left: &Value, right: &Value) -> Option<Ordering> {
    if crate::value::is_utf16_string(left) || crate::value::is_utf16_string(right) {
        if let (Some(a), Some(b)) = (
            crate::value::value_utf16_units(left),
            crate::value::value_utf16_units(right),
        ) {
            return Some(a.cmp(&b));
        }
    }
    let a = to_primitive(left);
    let b = to_primitive(right);
    if let (Prim::Str(x), Prim::Str(y)) = (&a, &b) {
        return Some(x.encode_utf16().cmp(y.encode_utf16()));
    }
    let x = prim_to_number(&a);
    let y = prim_to_number(&b);
    x.partial_cmp(&y)
}

fn is_object_like(v: &Value) -> bool {
    match v {
        Value::Array(_) => true,
        Value::Object(_) => !is_undefined_value(v) && crate::value::nonfinite_kind(v).is_none(),
        _ => false,
    }
}

fn is_undef_or_null(v: &Value) -> bool {
    v.is_null() || is_undefined_value(v)
}

/// JavaScript abstract equality. Object/array identity is approximated structurally
/// (JS object identity is not tracked across the JSON model).
pub fn js_loose_eq(left: &Value, right: &Value) -> bool {
    if crate::value::is_utf16_string(left) || crate::value::is_utf16_string(right) {
        if let (Some(a), Some(b)) = (
            crate::value::value_utf16_units(left),
            crate::value::value_utf16_units(right),
        ) {
            return a == b;
        }
        // A surrogate wrapper is a string primitive; compare via UTF-16 when the other side is string-like.
        if crate::value::is_utf16_string(left) && (right.is_string() || crate::value::is_marked_safe(right)) {
            return crate::value::value_utf16_units(left) == crate::value::value_utf16_units(right);
        }
        if crate::value::is_utf16_string(right) && (left.is_string() || crate::value::is_marked_safe(left)) {
            return crate::value::value_utf16_units(left) == crate::value::value_utf16_units(right);
        }
    }
    if is_undefined_value(left) || is_undefined_value(right) {
        return is_undef_or_null(left) && is_undef_or_null(right);
    }
    if let (Some(x), Some(y)) = (
        crate::value::nonfinite_kind(left),
        crate::value::nonfinite_kind(right),
    ) {
        return x == y && x != crate::value::NonFinite::Nan;
    }
    if crate::value::nonfinite_kind(left).is_some() || crate::value::nonfinite_kind(right).is_some()
    {
        let x = js_to_number(left);
        let y = js_to_number(right);
        return x == y;
    }
    match (left, right) {
        (Value::Null, Value::Null) => return true,
        (Value::Bool(a), Value::Bool(b)) => return a == b,
        (Value::Number(a), Value::Number(b)) => return a.as_f64() == b.as_f64(),
        (Value::String(a), Value::String(b)) => return a == b,
        _ => {}
    }
    // SafeString == string compares contents.
    if (crate::value::is_marked_safe(left) && matches!(right, Value::String(_)))
        || (crate::value::is_marked_safe(right) && matches!(left, Value::String(_)))
    {
        return crate::value::value_to_string_raw(left) == crate::value::value_to_string_raw(right);
    }
    if is_object_like(left)
        && is_object_like(right)
        && !(crate::value::is_marked_safe(left) && !crate::value::is_marked_safe(right))
        && !(crate::value::is_marked_safe(right) && !crate::value::is_marked_safe(left))
    {
        return crate::value::eq_ignoring_rid(left, right);
    }
    // Boolean -> number
    if let Value::Bool(b) = left {
        return js_loose_eq(&json!(if *b { 1 } else { 0 }), right);
    }
    if let Value::Bool(b) = right {
        return js_loose_eq(left, &json!(if *b { 1 } else { 0 }));
    }
    // Number vs string
    if (left.is_number() && right.is_string()) || (left.is_string() && right.is_number()) {
        return js_to_number(left) == js_to_number(right);
    }
    // Object vs primitive
    if is_object_like(left) && !is_undef_or_null(right) {
        let p = crate::value::js_to_string(left);
        return js_loose_eq(&Value::String(p), right);
    }
    if is_object_like(right) && !is_undef_or_null(left) {
        let p = crate::value::js_to_string(right);
        return js_loose_eq(left, &Value::String(p));
    }
    false
}

/// JavaScript strict equality for JSON-shaped values (objects/arrays structural).
pub fn js_strict_eq(left: &Value, right: &Value) -> bool {
    if crate::value::is_utf16_string(left) || crate::value::is_utf16_string(right) {
        return match (
            crate::value::value_utf16_units(left),
            crate::value::value_utf16_units(right),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    }
    if is_undefined_value(left) || is_undefined_value(right) {
        return is_undefined_value(left) && is_undefined_value(right);
    }
    match (
        crate::value::nonfinite_kind(left),
        crate::value::nonfinite_kind(right),
    ) {
        (Some(a), Some(b)) => return a == b && a != crate::value::NonFinite::Nan,
        (Some(_), None) | (None, Some(_)) => {
            if left.is_number() || right.is_number() {
                return js_to_number(left) == js_to_number(right);
            }
            return false;
        }
        _ => {}
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
            crate::value::eq_ignoring_rid(left, right)
        }
        _ => false,
    }
}

/// JavaScript +: string concatenation when either primitive is a string, otherwise numeric addition.
pub fn js_add(a: &Value, b: &Value) -> Value {
    let pa = to_primitive(a);
    let pb = to_primitive(b);
    if crate::value::is_utf16_string(a) || crate::value::is_utf16_string(b)
        || matches!(pa, Prim::Str(_)) || matches!(pb, Prim::Str(_)) {
        if crate::value::is_utf16_string(a) || crate::value::is_utf16_string(b) {
            let mut out = Vec::new();
            for v in [a, b] {
                if let Some(u) = crate::value::value_utf16_units(v) {
                    out.extend(u);
                } else {
                    out.extend(crate::value::js_to_string(v).encode_utf16());
                }
            }
            return crate::value::string_from_utf16(&out);
        }
        let mut s = String::new();
        match &pa {
            Prim::Str(x) => s.push_str(x),
            Prim::Other(v) => crate::value::push_js_to_string(&mut s, v),
        }
        match &pb {
            Prim::Str(x) => s.push_str(x),
            Prim::Other(v) => crate::value::push_js_to_string(&mut s, v),
        }
        return Value::String(s);
    }
    json_num(prim_to_number(&pa) + prim_to_number(&pb))
}

/// Appends a Nunjucks-style trailing `{ ...kwargs, "__keywords": true }` object to `arg_vals`
/// when `kw_vals` is non-empty.
pub(crate) fn append_filter_kwargs(arg_vals: &mut Vec<Value>, kw_vals: Vec<(String, Value)>) {
    if kw_vals.is_empty() {
        return;
    }
    let mut m = serde_json::Map::with_capacity(kw_vals.len() + 1);
    for (k, v) in kw_vals {
        m.insert(k, v);
    }
    m.insert("__keywords".to_string(), Value::Bool(true));
    arg_vals.push(Value::Object(m));
}

/// One step of the `+`/`-` chain on the right of a `~`.
pub enum ConcatChainStep<'a> {
    /// Leftmost operand of the chain.
    First(&'a Expr),
    /// `+ operand`
    Add(&'a Expr),
    /// `- operand`
    Sub(&'a Expr),
}

/// Nunjucks compiles `a ~ b` to `a + "" + b` and emits binary operators without parentheses.
/// So when `b` is an unparenthesized `+`/`-` chain, JavaScript precedence applies to the
/// emitted `+`: `'a' ~ 1 + 2` is `'a' + "" + 1 + 2` → `"a12"`, and `'a' ~ 1 - 2` is
/// `'a' + "" + 1 - 2` → `NaN`. Returns the chain's steps left to right, or `None` when the
/// right operand is evaluated as a whole (not a `+`/`-` chain, or parenthesized).
pub fn concat_rhs_additive_chain(right: &Expr) -> Option<Vec<ConcatChainStep<'_>>> {
    if !matches!(
        right,
        Expr::Binary {
            op: BinOp::Add | BinOp::Sub,
            ..
        }
    ) {
        return None;
    }
    let mut steps = Vec::new();
    flatten_additive_chain(right, None, &mut steps);
    Some(steps)
}

/// Walks an unparenthesized `+`/`-` tree in source order. `parse_add` nests a following
/// subtraction in the addition's right operand (`0 + 1 - 1` is `Add(0, Sub(1, 1))`), so both
/// children are flattened. `UnaryOp::Group` is not a binary node, so parenthesized
/// sub-chains stay one operand.
fn flatten_additive_chain<'a>(
    expr: &'a Expr,
    incoming: Option<BinOp>,
    steps: &mut Vec<ConcatChainStep<'a>>,
) {
    crate::stack_guard::grow(|| flatten_additive_chain_deep(expr, incoming, steps))
}

fn flatten_additive_chain_deep<'a>(
    expr: &'a Expr,
    incoming: Option<BinOp>,
    steps: &mut Vec<ConcatChainStep<'a>>,
) {
    match expr {
        Expr::Binary {
            op: op @ (BinOp::Add | BinOp::Sub),
            left,
            right,
        } => {
            flatten_additive_chain(left, incoming, steps);
            flatten_additive_chain(right, Some(*op), steps);
        }
        _ => steps.push(match incoming {
            None => ConcatChainStep::First(expr),
            Some(BinOp::Add) => ConcatChainStep::Add(expr),
            Some(BinOp::Sub) => ConcatChainStep::Sub(expr),
            Some(_) => unreachable!("additive chain only records + or -"),
        }),
    }
}

/// Applies one `+` step of a concat chain with JavaScript `+` semantics.

/// Concatenate two values as JavaScript strings, preserving unpaired surrogates.
pub fn concat_strings(a: &Value, b: &Value) -> Value {
    if crate::value::is_utf16_string(a) || crate::value::is_utf16_string(b) {
        let mut out = Vec::new();
        for v in [a, b] {
            if let Some(u) = crate::value::value_utf16_units(v) {
                out.extend(u);
            } else {
                out.extend(crate::value::js_to_string(v).encode_utf16());
            }
        }
        return crate::value::string_from_utf16(&out);
    }
    let mut s = crate::value::js_to_string(a);
    s.push_str(&crate::value::js_to_string(b));
    Value::String(s)
}

pub fn concat_chain_add(acc: Value, rhs: &Value) -> Value {
    add_like_js(&acc, rhs)
}

/// Applies one `-` step of a concat chain with JavaScript `-` semantics (numeric).
pub fn concat_chain_sub(acc: &Value, rhs: &Value) -> Value {
    json_num(js_to_number(acc) - js_to_number(rhs))
}

/// Canonical array index string (`"0"`, `"1"`, … `< 2^32 - 1`, no leading zeros).
fn canonical_index(k: &str) -> Option<usize> {
    if k.is_empty() || (k.len() > 1 && k.starts_with('0')) || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = k.parse().ok()?;
    (n < 4_294_967_295).then_some(n as usize)
}

/// JavaScript property access `base[key]` as used by Nunjucks `runtime.memberLookup`.
///
/// The key is coerced with `ToString`: arrays and strings only expose canonical indices
/// (so `arr[-1]`, `arr[1.5]` are `undefined`) plus `length`; objects look up the string key
/// (so `o[-1]` reads `o["-1"]`).
pub fn js_member_lookup(base: &Value, key: &Value) -> Value {
    use crate::value::undefined_value;
    if is_undefined_value(base) || base.is_null() {
        return undefined_value();
    }
    match base {
        Value::Array(a) => {
            let a = crate::value::array_elems(a);
            let k = crate::value::js_to_string(key);
            if k == "length" {
                return json!(a.len());
            }
            canonical_index(&k)
                .and_then(|i| a.get(i).cloned())
                .unwrap_or_else(undefined_value)
        }
        Value::String(s) => {
            let k = crate::value::js_to_string(key);
            if k == "length" {
                return json!(s.encode_utf16().count());
            }
            canonical_index(&k)
                .and_then(|i| s.encode_utf16().nth(i))
                .map(|u| crate::value::string_from_utf16(&[u]))
                .unwrap_or_else(undefined_value)
        }
        Value::Object(o) => {
            if let Some(safe_s) = o.get(crate::value::RJ_SAFE).and_then(|x| x.as_str()) {
                return js_member_lookup(&Value::String(safe_s.to_string()), key);
            }
            if let Some(units) = crate::value::utf16_units_value(base) {
                // Unpaired-surrogate string wrapper: behaves like a JS string.
                let k = crate::value::js_to_string(key);
                if k == "length" {
                    return json!(units.len());
                }
                return canonical_index(&k)
                    .and_then(|i| units.get(i).copied())
                    .map(|u| crate::value::string_from_utf16(&[u]))
                    .unwrap_or_else(undefined_value);
            }
            let k = crate::value::js_to_string(key);
            if crate::value::is_rid_key(&k) {
                return undefined_value();
            }
            o.get(&k).cloned().unwrap_or_else(undefined_value)
        }
        _ => undefined_value(),
    }
}

/// Whether dot access on `cur` may resolve to something other than an own object
/// property (string/array `length` and indices, safe strings, surrogate wrappers),
/// so the borrowed attribute-chain walk must defer to full evaluation.
fn plain_attr_needs_fallback(cur: &Value) -> bool {
    match cur {
        Value::String(_) | Value::Array(_) => true,
        Value::Object(_) => {
            crate::value::is_marked_safe(cur) || crate::value::is_utf16_string(cur)
        }
        _ => false,
    }
}

/// [`js_member_lookup`] plus properties that live in per-render state (cycler `current`,
/// regex `source` / `flags` / …), which Nunjucks exposes through normal JS property access.
pub fn js_member_lookup_in_state(
    state: &crate::renderer::RenderState<'_>,
    base: &Value,
    key: &Value,
) -> Value {
    if crate::value::module_ns_index(base).is_some() {
        let k = crate::value::js_to_string(key);
        return crate::renderer::namespace_member(state, base, &k)
            .unwrap_or_else(crate::value::undefined_value);
    }
    if crate::globals::has_dynamic_property(base) {
        let k = crate::value::js_to_string(key);
        if let Some(v) = crate::globals::dynamic_property(state, base, &k) {
            return v;
        }
    }
    js_member_lookup(base, key)
}

/// Nunjucks `runtime.ensureDefined` under `throwOnUndefined`: outputting `null` or `undefined`
/// is an error. Unbound names themselves are *not* errors; only the final output value is checked.
#[inline]
pub fn check_output_defined(env: &crate::Environment, v: &Value) -> Result<()> {
    if env.throw_on_undefined && (v.is_null() || is_undefined_value(v)) {
        return Err(crate::errors::RunjucksError::new(
            "attempted to output null or undefined value",
        ));
    }
    Ok(())
}

/// [`push_value_for_output`] preceded by [`check_output_defined`].
#[inline]
pub fn push_output_value(
    env: &crate::Environment,
    out: &mut String,
    v: &Value,
    autoescape: bool,
) -> Result<()> {
    check_output_defined(env, v)?;
    crate::value::push_value_for_output(out, v, autoescape);
    Ok(())
}
