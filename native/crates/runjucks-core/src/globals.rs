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
/// Cyclers are objects; joiners are functions in Nunjucks.
pub fn value_is_callable(v: &Value) -> bool {
    match v {
        Value::Object(o) => {
            o.contains_key(RJ_BUILTIN)
                || o.contains_key(RJ_CALLABLE)
                || crate::value::macro_ref_index(v).is_some()
                || parse_joiner_id(v).is_some()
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

/// Maximum number of elements materialized by one `range` call, preventing runaway
/// templates from exhausting memory (for example, a non-finite bound).
const MAX_RANGE_LEN: usize = 10_000_000;
/// Maximum cumulative string bytes retained by one coerced `range` call.
const MAX_RANGE_STRING_BYTES: usize = 10_000_000;

fn range_error() -> RunjucksError {
    RunjucksError::new("Invalid array length: `range` is infinite or too large")
}

/// Nunjucks `range(start, stop?, step?)` — see `globals.js`.
///
/// Non-numeric arguments follow JavaScript's addition and relational coercion rules.
pub fn builtin_range(args: &[Value]) -> Result<Value> {
    use crate::ast::CompareOp;
    use crate::render_common::{compare_values, is_truthy, js_add, js_to_number};
    use crate::value::{is_undefined_value, undefined_value};

    let undefined = undefined_value();
    let mut start = args.first().unwrap_or(&undefined).clone();
    let stop_arg = args.get(1).unwrap_or(&undefined);
    let (stop, step) = if is_undefined_value(stop_arg) {
        let stop = std::mem::replace(&mut start, json!(0));
        (stop, json!(1))
    } else {
        let step = args
            .get(2)
            .filter(|v| is_truthy(v))
            .cloned()
            .unwrap_or_else(|| json!(1));
        (stop_arg.clone(), step)
    };

    let mut out = Vec::new();

    // Preserve a direct numeric loop for the common case.
    if let (Some(mut i), Some(stop), Some(step)) = (start.as_f64(), stop.as_f64(), step.as_f64()) {
        let ascending = step > 0.0;
        while if ascending { i < stop } else { i > stop } {
            if out.len() >= MAX_RANGE_LEN
                || !i.is_finite()
                || (stop.is_infinite() && step.is_finite())
            {
                return Err(range_error());
            }
            if out.len() == 0 {
                out.push(start.clone());
            } else {
                out.push(json_num(i));
            }
            let next = i + step;
            if next == i {
                return Err(range_error());
            }
            i = next;
        }
        return Ok(Value::Array(out));
    }

    let ascending = js_to_number(&step) > 0.0;
    let mut i = start;
    let mut string_bytes = 0usize;
    while compare_values(
        &i,
        if ascending {
            CompareOp::Lt
        } else {
            CompareOp::Gt
        },
        &stop,
    ) {
        if out.len() >= MAX_RANGE_LEN {
            return Err(range_error());
        }
        let numeric = |v: &Value| v.is_number() || crate::value::nonfinite_kind(v).is_some();
        if numeric(&i) && numeric(&step) && numeric(&stop) {
            let current = js_to_number(&i);
            let bound = js_to_number(&stop);
            let increment = js_to_number(&step);
            if !current.is_finite() || (bound.is_infinite() && increment.is_finite()) {
                return Err(range_error());
            }
        }
        let next = js_add(&i, &step);
        let current_bytes = i.as_str().map_or(0, str::len);
        let next_bytes = next.as_str().map_or(0, str::len);
        string_bytes = string_bytes.saturating_add(current_bytes);
        // Every retained string counts toward the budget. Also avoid continuing when the
        // next string could not fit, although that string may simply terminate the range.
        if string_bytes > MAX_RANGE_STRING_BYTES || next_bytes > MAX_RANGE_STRING_BYTES {
            return Err(range_error());
        }
        out.push(i);
        if next == *out.last().unwrap() {
            return Err(range_error());
        }
        i = next;
    }
    Ok(Value::Array(out))
}

fn json_num(x: f64) -> Value {
    if let Some(v) = crate::value::nonfinite_value(x) {
        return v;
    }
    if x == 0.0 && x.is_sign_negative() {
        return json!(x);
    }
    if x.fract() == 0.0 && x >= i64::MIN as f64 && x < i64::MAX as f64 {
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
        self.pos += 1;
        if self.pos >= self.items.len() as isize {
            self.pos = 0;
        }
        self.current()
    }

    /// `null` initially and after reset; otherwise the value returned by the last `next()`.
    pub fn current(&self) -> Value {
        if self.pos < 0 {
            Value::Null
        } else {
            self.items
                .get(self.pos as usize)
                .cloned()
                .unwrap_or_else(crate::value::undefined_value)
        }
    }

    pub fn reset(&mut self) {
        self.pos = -1;
    }
}

/// State for one `joiner(sep?)` instance.
#[derive(Debug)]
pub struct JoinerState {
    pub sep: String,
    value: Option<Value>,
    first: bool,
}

impl JoinerState {
    pub fn new(sep: String) -> Self {
        Self {
            sep,
            value: None,
            first: true,
        }
    }

    /// Construct a joiner using JavaScript truthiness, preserving the original separator value.
    pub fn from_args(args: &[Value]) -> Self {
        match args.first() {
            Some(v) if crate::render_common::is_truthy(v) => Self {
                sep: crate::value::value_to_string(v),
                value: Some(v.clone()),
                first: true,
            },
            _ => Self::new(",".to_string()),
        }
    }

    pub fn invoke(&mut self) -> String {
        if self.first {
            self.first = false;
            String::new()
        } else {
            self.sep.clone()
        }
    }

    /// Return the separator itself, including non-string and HTML-safe values.
    pub fn invoke_value(&mut self) -> Value {
        if self.first {
            self.first = false;
            Value::String(String::new())
        } else if let Some(v) = &self.value {
            v.clone()
        } else {
            Value::String(self.sep.clone())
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


fn match_result_property(v: &Value, items: &[Value], attr: &str) -> Value {
    if attr == "length" {
        return json!(items.len());
    }
    if matches!(attr, "index" | "input" | "groups") {
        return v
            .get(attr)
            .cloned()
            .unwrap_or_else(crate::value::undefined_value);
    }
    if let Some(i) = canonical_match_index(attr) {
        return items
            .get(i)
            .cloned()
            .unwrap_or_else(crate::value::undefined_value);
    }
    crate::value::undefined_value()
}

fn canonical_match_index(s: &str) -> Option<usize> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<usize>().ok()
}

pub(crate) fn has_dynamic_property(v: &Value) -> bool {
    parse_cycler_id(v).is_some()
        || crate::value::is_regexp_value(v)
        || crate::value::match_items(v).is_some()
}

/// Resolve properties whose values live in per-render state.
pub(crate) fn dynamic_property(
    state: &crate::renderer::RenderState<'_>,
    v: &Value,
    attr: &str,
) -> Option<Value> {
    if let Some(items) = crate::value::match_items(v) {
        return Some(match_result_property(v, items, attr));
    }
    if let Some(id) = parse_cycler_id(v) {
        return Some(match attr {
            "current" => state
                .cyclers
                .get(id)
                .map(CyclerState::current)
                .unwrap_or_else(crate::value::undefined_value),
            _ => v
                .get(attr)
                .cloned()
                .unwrap_or_else(crate::value::undefined_value),
        });
    }
    crate::js_regex::property(state, v, attr)
}

pub(crate) fn call_cycler(
    state: &mut crate::renderer::RenderState<'_>,
    id: usize,
    method: &str,
) -> Value {
    match state.cyclers.get_mut(id) {
        Some(c) if method == "reset" => {
            c.reset();
            crate::value::undefined_value()
        }
        Some(c) => c.next(),
        None => Value::Null,
    }
}

pub(crate) fn is_direct_joiner_call(callee: &crate::ast::Expr) -> bool {
    matches!(callee, crate::ast::Expr::Call { callee: inner, .. }
        if matches!(inner.as_ref(), crate::ast::Expr::Variable(n) if n == "joiner"))
}

pub(crate) fn call_joiner(
    state: &mut crate::renderer::RenderState<'_>,
    v: &Value,
) -> Option<Value> {
    parse_joiner_id(v)
        .and_then(|id| state.joiners.get_mut(id))
        .map(JoinerState::invoke_value)
}

/// Call a joiner stored under a property whose base was already evaluated for method dispatch.

/// If `recv[name]` is a joiner instance, invoke it.
pub(crate) fn joiner_member_call(
    state: &mut crate::renderer::RenderState<'_>,
    recv: &Value,
    name: &str,
) -> Option<Value> {
    if state.joiners.is_empty() {
        return None;
    }
    if let Some(result) = call_joiner_property(state, recv, name) {
        return Some(result);
    }
    if let Value::Array(a) = recv {
        if let Ok(i) = name.parse::<usize>() {
            if name == "0" || !name.starts_with('0') {
                if let Some(v) = a.get(i) {
                    return call_joiner(state, v);
                }
            }
        }
    }
    None
}

pub(crate) fn call_joiner_property(
    state: &mut crate::renderer::RenderState<'_>,
    base: &Value,
    attr: &str,
) -> Option<Value> {
    if state.joiners.is_empty() {
        return None;
    }
    if parse_cycler_id(base).is_some() {
        let value = dynamic_property(state, base, attr)?;
        return call_joiner(state, &value);
    }
    let value = base.as_object()?.get(attr)?;
    call_joiner(state, value)
}

/// Resolve a dotted path through a snapshot if it crosses a cycler or regex.
pub(crate) fn dynamic_path(
    state: &crate::renderer::RenderState<'_>,
    root: &Value,
    expr: &crate::ast::Expr,
) -> Option<Value> {
    let mut attrs = Vec::new();
    let mut e = expr;
    while let crate::ast::Expr::GetAttr { base, attr } = e {
        attrs.push(attr.as_str());
        e = base;
    }
    let mut cur = root;
    let mut owned: Option<Value> = None;
    for attr in attrs.into_iter().rev() {
        if let Some(v) = dynamic_property(state, cur, attr) {
            owned = Some(v);
        } else {
            match cur {
                Value::Object(o) => match o.get(attr) {
                    Some(v) if owned.is_some() => owned = Some(v.clone()),
                    Some(v) => {
                        cur = v;
                        continue;
                    }
                    None => return owned.map(|_| crate::value::undefined_value()),
                },
                _ => return owned.map(|_| crate::value::undefined_value()),
            }
        }
        cur = owned.as_ref().unwrap();
    }
    owned
}

thread_local! {
    // Each Node.js worker owns an independent JavaScript isolate and installation count.
    static JINJA_COMPAT_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Enable or disable Nunjucks-compatible Jinja constants as fallback variable values.
pub fn set_jinja_compat(enabled: bool) {
    JINJA_COMPAT_ENABLED.with(|flag| flag.set(enabled));
}

/// Whether Nunjucks-compatible Jinja constants are enabled on the current thread.
pub fn is_jinja_compat_enabled() -> bool {
    JINJA_COMPAT_ENABLED.with(|flag| flag.get())
}

/// Resolve True, False, and None when Jinja compatibility is enabled.
pub(crate) fn jinja_compat_value(name: &str) -> Option<&'static serde_json::Value> {
    if !JINJA_COMPAT_ENABLED.with(|flag| flag.get()) {
        return None;
    }
    static VALUES: std::sync::OnceLock<[serde_json::Value; 3]> = std::sync::OnceLock::new();
    let values = VALUES.get_or_init(|| {
        [
            serde_json::Value::Bool(true),
            serde_json::Value::Bool(false),
            serde_json::Value::Null,
        ]
    });
    match name {
        "True" => Some(&values[0]),
        "False" => Some(&values[1]),
        "None" => Some(&values[2]),
        _ => None,
    }
}
