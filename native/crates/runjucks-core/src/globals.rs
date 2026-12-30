//! Nunjucks-style default globals (`range`, `cycler`, `joiner`) and marker values for `is callable`.
//!
//! See [`nunjucks/nunjucks/src/globals.js`](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/globals.js).

use crate::errors::{Result, RunjucksError};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Object key for built-in global function references (Nunjucks `typeof x === 'function'` parity for `is callable`).
pub const RJ_BUILTIN: &str = "__runjucks_builtin";

/// Cycler instance handle (`__runjucks_cycler`: index into [`crate::renderer::RenderState::cyclers`]).
pub const RJ_CYCLER: &str = "__runjucks_cycler";

/// Joiner instance handle (`__runjucks_joiner`: index into [`crate::renderer::RenderState::joiners`]).
pub const RJ_JOINER: &str = "__runjucks_joiner";

/// User `add_global` values that should be treated as callable in `is callable` tests.
pub const RJ_CALLABLE: &str = "__runjucks_callable";

/// Marker object for default globals `range`, `cycler`, `joiner` (variable lookup / callable test).
pub fn builtin_marker(name: &str) -> Value {
    let mut m = Map::new();
    m.insert(RJ_BUILTIN.to_string(), Value::String(name.to_string()));
    Value::Object(m)
}

pub fn default_globals_map() -> HashMap<String, Value> {
    ["range", "cycler", "joiner"]
        .into_iter()
        .map(|n| (n.to_string(), builtin_marker(n)))
        .collect()
}

/// `true` if `v` should be considered callable (built-in function markers, user `add_global` tag).
/// Cycler/joiner **instances** are objects, not functions — Nunjucks `typeof` would be `object`.
pub fn value_is_callable(v: &Value) -> bool {
    match v {
        Value::Object(o) => {
            o.contains_key(RJ_BUILTIN)
                || o.contains_key(RJ_CALLABLE)
                || o.contains_key("__runjucks_macro")
        }
        _ => false,
    }
}

/// `true` if `v` is the default global marker for `expected` (`range`, `cycler`, or `joiner`).
pub fn is_builtin_marker_value(v: &Value, expected: &str) -> bool {
    match v {
        Value::Object(o) => o
            .get(RJ_BUILTIN)
            .and_then(|x| x.as_str())
            .map(|s| s == expected)
            .unwrap_or(false),
        _ => false,
    }
}

/// JS ToNumber for range operands.
fn js_to_number(v: &Value) -> f64 {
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
        Value::String(st) => {
            let t = st.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Array(_) | Value::Object(_) => {
            if crate::value::is_undefined_value(v) {
                f64::NAN
            } else {
                let st = crate::value::js_to_string(v);
                let t = st.trim();
                if t.is_empty() {
                    0.0
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
        }
    }
}

fn js_is_string(v: &Value) -> bool {
    matches!(v, Value::String(_)) || crate::value::is_marked_safe(v)
}

/// JS addition.
fn js_add(a: &Value, b: &Value) -> Value {
    if js_is_string(a) || js_is_string(b) {
        return Value::String(format!(
            "{}{}",
            crate::value::js_to_string(a),
            crate::value::js_to_string(b)
        ));
    }
    json_num_or_nan(js_to_number(a) + js_to_number(b))
}

fn json_num_or_nan(x: f64) -> Value {
    if x.is_finite() {
        json_num(x)
    } else {
        crate::value::nonfinite_value(x).unwrap_or(Value::Null)
    }
}

/// JS abstract relational comparison.
fn js_lt(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return x.encode_utf16().lt(y.encode_utf16());
    }
    js_to_number(a) < js_to_number(b)
}

fn js_gt(a: &Value, b: &Value) -> bool {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return x.encode_utf16().gt(y.encode_utf16());
    }
    js_to_number(a) > js_to_number(b)
}

fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(true),
        Value::String(st) => !st.is_empty(),
        Value::Array(_) => true,
        Value::Object(_) => !crate::value::is_undefined_value(v),
    }
}

/// Nunjucks range(start, stop?, step?) - see globals.js. Extra arguments are ignored and
/// omitted / non-numeric operands follow JavaScript coercion.
pub fn builtin_range(args: &[Value]) -> Result<Value> {
    let undef = crate::value::undefined_value();
    let mut start = args.first().cloned().unwrap_or_else(|| undef.clone());
    let mut stop = args.get(1).cloned().unwrap_or_else(|| undef.clone());
    let mut step = args.get(2).cloned().unwrap_or_else(|| undef.clone());
    if args.len() < 2 {
        stop = start;
        start = json!(0);
        step = json!(1);
    } else if !js_truthy(&step) {
        step = json!(1);
    }

    let mut out = Vec::new();
    const LIMIT: usize = 1_000_000;
    if js_to_number(&step) > 0.0 {
        let mut i = start;
        while js_lt(&i, &stop) {
            if out.len() >= LIMIT {
                return Err(RunjucksError::new("range produced too many values"));
            }
            out.push(i.clone());
            i = js_add(&i, &step);
        }
    } else {
        let mut i = start;
        while js_gt(&i, &stop) {
            if out.len() >= LIMIT {
                return Err(RunjucksError::new("range produced too many values"));
            }
            out.push(i.clone());
            i = js_add(&i, &step);
        }
    }
    Ok(Value::Array(out))
}

fn json_num(x: f64) -> Value {
    if x.fract() == 0.0 && x >= i64::MIN as f64 && x <= i64::MAX as f64 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// State for one `cycler(...)` instance (Nunjucks `cycler` in `globals.js`).
#[derive(Debug)]
pub struct CyclerState {
    pub items: Vec<Value>,
    /// `-1` before any `next()`; then `0..items.len()-1` wrapping.
    pos: isize,
}

impl CyclerState {
    pub fn new(items: Vec<Value>) -> Self {
        Self { items, pos: -1 }
    }

    /// Nunjucks `cycler(...).next()` — not `Iterator::next`.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Value {
        if self.items.is_empty() {
            return Value::Null;
        }
        self.pos += 1;
        if self.pos >= self.items.len() as isize {
            self.pos = 0;
        }
        self.items[self.pos as usize].clone()
    }

    /// Nunjucks cycler.current: null before the first next() / after reset().
    pub fn current(&self) -> Value {
        if self.pos < 0 || self.items.is_empty() {
            Value::Null
        } else {
            self.items[self.pos as usize].clone()
        }
    }

    /// Nunjucks cycler.reset().
    pub fn reset(&mut self) {
        self.pos = -1;
    }
}

/// State for one `joiner(sep?)` instance.
#[derive(Debug)]
pub struct JoinerState {
    pub sep: String,
    first: bool,
}

impl JoinerState {
    pub fn new(sep: String) -> Self {
        Self { sep, first: true }
    }

    pub fn invoke(&mut self) -> String {
        if self.first {
            self.first = false;
            String::new()
        } else {
            self.sep.clone()
        }
    }
}

pub fn cycler_handle_value(id: usize) -> Value {
    json!({ RJ_CYCLER: id })
}

pub fn joiner_handle_value(id: usize) -> Value {
    json!({ RJ_JOINER: id })
}

pub fn parse_cycler_id(v: &Value) -> Option<usize> {
    match v {
        Value::Object(o) => o
            .get(RJ_CYCLER)
            .and_then(|x| x.as_u64())
            .map(|x| x as usize),
        _ => None,
    }
}

pub fn parse_joiner_id(v: &Value) -> Option<usize> {
    match v {
        Value::Object(o) => o
            .get(RJ_JOINER)
            .and_then(|x| x.as_u64())
            .map(|x| x as usize),
        _ => None,
    }
}
