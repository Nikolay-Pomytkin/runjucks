//! Async expression evaluation: `eval_to_value_async` and `eval_for_output_async`.

use crate::ast::{BinOp, Expr, UnaryOp};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::globals::{parse_cycler_id, parse_joiner_id, RJ_CALLABLE};
use crate::render_common::{
    add_like_js, apply_builtin_filter_chain_on_cow_value, js_to_number,
    collect_attr_chain_from_getattr, compare_values, eval_in, is_test_parts, is_truthy,
    jinja_slice_array, json_num, peel_builtin_upper_lower_length_chain,
    resolve_plain_value_or_attr_chain_ref,
};
use crate::renderer::{CtxStack, RenderState};
use crate::value::{is_undefined_value, mark_safe, undefined_value};
use serde_json::{json, Map, Value};
use std::borrow::Cow;

use super::macros::{
    render_caller_invocation_async, render_macro_body_async, render_macro_body_shared_async,
};
use super::nodes::render_children_async;

fn try_dispatch_builtin(
    state: &mut RenderState<'_>,
    stack: &CtxStack,
    name: &str,
    arg_vals: &[Value],
) -> Option<Result<Value>> {
    crate::render_common::try_dispatch_builtin(
        &mut state.cyclers,
        &mut state.joiners,
        stack.defined(name),
        stack.get_ref(name),
        name,
        arg_vals,
    )
}

/// Check whether any filter name in an expression chain has an async override registered.
fn filter_chain_has_async_override(env: &Environment, e: &Expr) -> bool {
    let mut cur = e;
    loop {
        match cur {
            Expr::Filter { name, input, .. } => {
                if env.async_custom_filters.contains_key(name) {
                    return true;
                }
                cur = input.as_ref();
            }
            _ => return false,
        }
    }
}

fn try_apply_peeled_builtin_filter_chain_value(
    env: &Environment,
    state: &RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
) -> Option<Result<Value>> {
    if filter_chain_has_async_override(env, e) {
        return None;
    }
    let (rev_names, leaf) = peel_builtin_upper_lower_length_chain(e, &env.custom_filters)?;
    let skip_root = |root_name: &str| {
        state.macro_namespaces.contains_key(root_name)
            || state.macro_namespace_values.contains_key(root_name)
    };
    match resolve_plain_value_or_attr_chain_ref(env, stack, leaf, skip_root) {
        Ok(Some(v)) => Some(apply_builtin_filter_chain_on_cow_value(v, &rev_names)),
        Ok(None) => match leaf {
            Expr::Literal(Value::String(s)) => {
                let mut current = s.clone();
                for n in &rev_names {
                    match *n {
                        "upper" => current = current.to_uppercase(),
                        "lower" => current = current.to_lowercase(),
                        "trim" => {
                            current = current
                                .trim_matches(|c: char| c.is_whitespace())
                                .to_string();
                        }
                        "capitalize" => {
                            current = crate::filters::capitalize_string_slice(&current);
                        }
                        "title" => {
                            current = match crate::filters::filter_title(&Value::String(
                                std::mem::take(&mut current),
                            )) {
                                Value::String(s) => s,
                                o => crate::value::value_to_string(&o),
                            };
                        }
                        "length" => return Some(Ok(json!(current.chars().count()))),
                        _ => unreachable!(),
                    }
                }
                Some(Ok(Value::String(current)))
            }
            Expr::Literal(Value::Array(a)) if rev_names == ["length"] => Some(Ok(json!(a.len()))),
            _ => None,
        },
        Err(e) => Some(Err(e)),
    }
}

async fn eval_slice_bound_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: Option<&Expr>,
    stack: &mut CtxStack,
) -> Result<Option<i64>> {
    let Some(e) = e else {
        return Ok(None);
    };
    let v = eval_to_value_async(env, state, e, stack).await?;
    if v.is_null() || is_undefined_value(&v) {
        return Ok(None);
    }
    let n = v
        .as_i64()
        .or_else(|| v.as_f64().map(|x| x as i64))
        .or_else(|| crate::value::value_to_string(&v).parse().ok());
    match n {
        Some(x) => Ok(Some(x)),
        None => Err(RunjucksError::new("slice bound must be a number")),
    }
}

pub(super) fn eval_to_value_async<'a>(
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    e: &'a Expr,
    stack: &'a mut CtxStack,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + 'a>> {
    Box::pin(eval_to_value_inner(env, state, e, stack))
}

async fn eval_binary_pair_async<F>(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    left: &Box<Expr>,
    right: &Box<Expr>,
    f: F,
) -> Result<Value>
where
    F: FnOnce(&Value, &Value) -> Result<Value>,
{
    let a = match left.as_ref() {
        Expr::Variable(name) => env.resolve_variable_ref(stack, name)?,
        Expr::Literal(v) => Cow::Borrowed(v),
        _ => Cow::Owned(eval_to_value_async(env, state, left.as_ref(), stack).await?),
    };
    let b = match right.as_ref() {
        Expr::Variable(name) => env.resolve_variable_ref(stack, name)?,
        Expr::Literal(v) => Cow::Borrowed(v),
        _ => {
            let ao = a.into_owned();
            let bv = eval_to_value_async(env, state, right.as_ref(), stack).await?;
            return f(&ao, &bv);
        }
    };
    f(a.as_ref(), b.as_ref())
}

async fn render_macro_call_no_kwargs_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    mdef: &crate::ast::MacroDef,
    args: &[Expr],
    stack: &mut CtxStack,
    module_closure: Option<&std::collections::HashMap<String, Value>>,
) -> Result<String> {
    match args {
        [] => {
            render_macro_body_shared_async(env, state, mdef, &[], &[], stack, module_closure).await
        }
        [a0] => {
            let arg0 = eval_to_shared_value_async(env, state, a0, stack).await?;
            let arg_vals = [arg0];
            render_macro_body_shared_async(env, state, mdef, &arg_vals, &[], stack, module_closure)
                .await
        }
        [a0, a1] => {
            let arg0 = eval_to_shared_value_async(env, state, a0, stack).await?;
            let arg1 = eval_to_shared_value_async(env, state, a1, stack).await?;
            let arg_vals = [arg0, arg1];
            render_macro_body_shared_async(env, state, mdef, &arg_vals, &[], stack, module_closure)
                .await
        }
        [a0, a1, a2] => {
            let arg0 = eval_to_shared_value_async(env, state, a0, stack).await?;
            let arg1 = eval_to_shared_value_async(env, state, a1, stack).await?;
            let arg2 = eval_to_shared_value_async(env, state, a2, stack).await?;
            let arg_vals = [arg0, arg1, arg2];
            render_macro_body_shared_async(env, state, mdef, &arg_vals, &[], stack, module_closure)
                .await
        }
        _ => {
            let mut arg_vals = Vec::with_capacity(args.len());
            for a in args {
                arg_vals.push(eval_to_value_async(env, state, a, stack).await?);
            }
            render_macro_body_async(env, state, mdef, &arg_vals, &[], stack, module_closure).await
        }
    }
}

async fn eval_to_shared_value_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<std::sync::Arc<Value>> {
    match e {
        Expr::Variable(name) => {
            // The lazy loop object lives on the loop stack, not in explicit bindings.
            if name == "loop" && !stack.loop_stack.is_empty() {
                if let Some(v) = stack.materialize_active_loop() {
                    return Ok(std::sync::Arc::new(v));
                }
            }
            if let Some(v) = stack.get_shared(name) {
                Ok(v)
            } else if let Some(v) = env.globals.get(name) {
                Ok(std::sync::Arc::new(v.clone()))
            } else if let Some(v) = crate::globals::jinja_compat_value(name) {
                Ok(std::sync::Arc::new(v.clone()))
            } else if env.throw_on_undefined {
                Err(RunjucksError::new(format!("undefined variable: `{name}`")))
            } else {
                Ok(std::sync::Arc::new(undefined_value()))
            }
        }
        Expr::Literal(v) => Ok(std::sync::Arc::new(v.clone())),
        _ => Ok(std::sync::Arc::new(
            eval_to_value_async(env, state, e, stack).await?,
        )),
    }
}

async fn eval_to_value_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Value> {
    match e {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Variable(name) => env.resolve_variable(stack, name),
        Expr::Unary { op, expr } => match op {
            UnaryOp::Not => {
                if let Expr::Variable(name) = expr.as_ref() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    return Ok(Value::Bool(!is_truthy(v.as_ref())));
                }
                let v = eval_to_value_async(env, state, expr, stack).await?;
                Ok(Value::Bool(!is_truthy(&v)))
            }
            UnaryOp::Neg => {
                if let Expr::Variable(name) = expr.as_ref() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    let n = js_to_number(v.as_ref());
                    return Ok(json_num(-n));
                }
                let v = eval_to_value_async(env, state, expr, stack).await?;
                let n = js_to_number(&v);
                Ok(json_num(-n))
            }
            UnaryOp::Pos => {
                if let Expr::Variable(name) = expr.as_ref() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    return Ok(json_num(js_to_number(v.as_ref())));
                }
                let v = eval_to_value_async(env, state, expr, stack).await?;
                Ok(json_num(js_to_number(&v)))
            }
        },
        Expr::Binary { op, left, right } => match op {
            BinOp::Add => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| Ok(add_like_js(a, b)))
                    .await
            }
            BinOp::Concat => {
                let a = eval_to_value_async(env, state, left, stack).await?;
                let b = eval_to_value_async(env, state, right, stack).await?;
                Ok(crate::value::concat_values(&a, &b))
            }
            BinOp::Sub => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x =
                        js_to_number(a);
                    let y =
                        js_to_number(b);
                    Ok(json_num(x - y))
                })
                .await
            }
            BinOp::Mul => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x =
                        js_to_number(a);
                    let y =
                        js_to_number(b);
                    Ok(json_num(x * y))
                })
                .await
            }
            BinOp::Div => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x =
                        js_to_number(a);
                    let y =
                        js_to_number(b);
                    Ok(json_num(x / y))
                })
                .await
            }
            BinOp::FloorDiv => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x =
                        js_to_number(a);
                    let y =
                        js_to_number(b);
                    Ok(json_num((x / y).floor()))
                })
                .await
            }
            BinOp::Mod => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x =
                        js_to_number(a);
                    let y =
                        js_to_number(b);
                    Ok(json_num(x % y))
                })
                .await
            }
            BinOp::Pow => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x =
                        js_to_number(a);
                    let y =
                        js_to_number(b);
                    Ok(json_num(x.powf(y)))
                })
                .await
            }
            BinOp::And => {
                let l = eval_to_value_async(env, state, left, stack).await?;
                if !is_truthy(&l) {
                    return Ok(l);
                }
                eval_to_value_async(env, state, right, stack).await
            }
            BinOp::Or => {
                let l = eval_to_value_async(env, state, left, stack).await?;
                if is_truthy(&l) {
                    return Ok(l);
                }
                eval_to_value_async(env, state, right, stack).await
            }
            BinOp::In => {
                let key = eval_to_value_async(env, state, left, stack).await?;
                let container = eval_to_value_async(env, state, right, stack).await?;
                Ok(Value::Bool(eval_in(&key, &container)?))
            }
            BinOp::Is => {
                let (test_name, arg_exprs) = is_test_parts(right).ok_or_else(|| {
                    RunjucksError::new("`is` test must be an identifier, call, string, or null")
                })?;
                if test_name == "defined" {
                    if let Expr::Variable(n) = &**left {
                        let defined = stack.defined(n)
                            || (!env.globals.contains_key(n)
                                && crate::globals::jinja_compat_value(n).is_some());
                        return Ok(Value::Bool(defined));
                    }
                }
                if test_name == "callable" {
                    if let Expr::Variable(n) = &**left {
                        if state.lookup_macro(n).is_some() {
                            return Ok(Value::Bool(true));
                        }
                    }
                }
                if arg_exprs.is_empty() {
                    let v = match &**left {
                        Expr::Variable(n) => env.resolve_variable_ref(stack, n)?,
                        _ => Cow::Owned(eval_to_value_async(env, state, left, stack).await?),
                    };
                    return Ok(Value::Bool(env.apply_is_test(
                        test_name,
                        v.as_ref(),
                        &[],
                    )?));
                }
                let mut arg_vals = Vec::with_capacity(arg_exprs.len());
                for ae in arg_exprs {
                    arg_vals.push(eval_to_value_async(env, state, ae, stack).await?);
                }
                let v = match &**left {
                    Expr::Variable(n) => env.resolve_variable_ref(stack, n)?,
                    _ => Cow::Owned(eval_to_value_async(env, state, left, stack).await?),
                };
                if matches!(test_name, "equalto" | "eq" | "sameas") && arg_exprs.len() == 1 {
                    if let Expr::Variable(lhs) = &**left {
                        if let Expr::Variable(rhs) = &arg_exprs[0] {
                            if lhs == rhs {
                                return Ok(Value::Bool(true));
                            }
                        }
                    }
                }
                Ok(Value::Bool(env.apply_is_test(
                    test_name,
                    v.as_ref(),
                    &arg_vals,
                )?))
            }
        },
        Expr::Compare { head, rest } => {
            if rest.len() == 1 {
                let (op, rhs_e) = &rest[0];
                match head.as_ref() {
                    Expr::Variable(n) => {
                        let r = eval_to_value_async(env, state, rhs_e, stack).await?;
                        let left = env.resolve_variable_ref(stack, n)?;
                        return Ok(Value::Bool(compare_values(left.as_ref(), *op, &r)));
                    }
                    _ => {
                        let left = eval_to_value_async(env, state, head, stack).await?;
                        let r = eval_to_value_async(env, state, rhs_e, stack).await?;
                        return Ok(Value::Bool(compare_values(&left, *op, &r)));
                    }
                }
            }
            let mut acc = eval_to_value_async(env, state, head, stack).await?;
            for (op, rhs_e) in rest.iter() {
                let r = eval_to_value_async(env, state, rhs_e, stack).await?;
                let ok = compare_values(&acc, *op, &r);
                acc = Value::Bool(ok);
            }
            Ok(acc)
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            let cond_truthy = {
                let skip_root = |root_name: &str| {
                    state.macro_namespaces.contains_key(root_name)
                        || state.macro_namespace_values.contains_key(root_name)
                };
                if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, cond, skip_root)?
                {
                    is_truthy(v.as_ref())
                } else {
                    is_truthy(&eval_to_value_async(env, state, cond, stack).await?)
                }
            };
            if cond_truthy {
                eval_to_value_async(env, state, then_expr, stack).await
            } else if let Some(els) = else_expr {
                eval_to_value_async(env, state, els, stack).await
            } else {
                Ok(Value::Null)
            }
        }
        Expr::GetAttr { base, attr } => {
            let mut preevaluated_base: Option<Value> = None;
            if attr == "current" {
                let b = eval_to_value_async(env, state, base, stack).await?;
                if let Some(id) = parse_cycler_id(&b) {
                    return Ok(state
                        .cyclers
                        .get(id)
                        .map(|c| c.current())
                        .unwrap_or(Value::Null));
                }
                preevaluated_base = Some(b);
            }
            if let Expr::Variable(ns) = base.as_ref() {
                if state.macro_namespaces.contains_key(ns)
                    || state.macro_namespace_values.contains_key(ns)
                {
                    if let Some(v) = state.lookup_namespaced_value(ns, attr) {
                        return Ok(v.clone());
                    }
                    if state.lookup_namespaced_macro(ns, attr).is_some() {
                        let mut m = Map::new();
                        m.insert(RJ_CALLABLE.to_string(), Value::Bool(true));
                        return Ok(Value::Object(m));
                    }
                    return Ok(undefined_value());
                }
            }
            if let Some((root_name, attrs)) = collect_attr_chain_from_getattr(e) {
                if !state.macro_namespaces.contains_key(root_name)
                    && !state.macro_namespace_values.contains_key(root_name)
                {
                    let mut cur = env.resolve_variable_ref(stack, root_name)?;
                    for a in &attrs {
                        if is_undefined_value(cur.as_ref()) || cur.as_ref().is_null() {
                            return Ok(undefined_value());
                        }
                        match cur.as_ref() {
                            Value::Object(o) => {
                                let next = crate::globals::dynamic_property(state, cur.as_ref(), a)
                                    .or_else(|| o.get(*a).cloned())
                                    .unwrap_or_else(undefined_value);
                                cur = Cow::Owned(next);
                            }
                            _ => return Ok(undefined_value()),
                        }
                    }
                    return Ok(cur.into_owned());
                }
            }
            let b = match preevaluated_base {
                Some(b) => b,
                None => eval_to_value_async(env, state, base, stack).await?,
            };
            if is_undefined_value(&b) || b.is_null() {
                return Ok(undefined_value());
            }
            if let Some(v) = crate::globals::dynamic_property(state, &b, attr) {
                return Ok(v);
            }
            match b {
                Value::Object(o) => Ok(o.get(attr).cloned().unwrap_or_else(undefined_value)),
                _ => Ok(undefined_value()),
            }
        }
        Expr::GetItem { base, index } => match index.as_ref() {
            Expr::Slice {
                start: s,
                stop: st,
                step: step_e,
            } => {
                let start_v = eval_slice_bound_async(env, state, s.as_deref(), stack).await?;
                let stop_v = eval_slice_bound_async(env, state, st.as_deref(), stack).await?;
                let step_v = eval_slice_bound_async(env, state, step_e.as_deref(), stack).await?;
                if let Expr::Variable(name) = base.as_ref() {
                    let base_val = env.resolve_variable_ref(stack, name)?;
                    if is_undefined_value(base_val.as_ref()) || base_val.as_ref().is_null() {
                        return Ok(undefined_value());
                    }
                    if let Value::Array(a) = base_val.as_ref() {
                        return Ok(Value::Array(jinja_slice_array(a, start_v, stop_v, step_v)));
                    }
                    return Ok(Value::Null);
                }
                let b = eval_to_value_async(env, state, base, stack).await?;
                if is_undefined_value(&b) || b.is_null() {
                    return Ok(undefined_value());
                }
                let Value::Array(a) = &b else {
                    return Ok(Value::Null);
                };
                Ok(Value::Array(jinja_slice_array(a, start_v, stop_v, step_v)))
            }
            idx_e => {
                if let Expr::Variable(name) = base.as_ref() {
                    let base_val = env.resolve_variable_ref(stack, name)?;
                    if is_undefined_value(base_val.as_ref()) || base_val.as_ref().is_null() {
                        return Ok(undefined_value());
                    }
                    match idx_e {
                        Expr::Literal(Value::Number(n)) => {
                            let idx = n
                                .as_u64()
                                .or_else(|| n.as_f64().map(|x| x as u64))
                                .unwrap_or(0) as usize;
                            if let Some(u) = crate::value::encoded_index(base_val.as_ref(), idx) {
                                return Ok(u);
                            }
                            match base_val.as_ref() {
                                Value::Array(a) => {
                                    return Ok(a.get(idx).cloned().unwrap_or_else(undefined_value));
                                }
                                _ => return Ok(undefined_value()),
                            }
                        }
                        Expr::Literal(Value::String(k)) => match base_val.as_ref() {
                            Value::Object(o) => {
                                if let Some(v) =
                                    crate::globals::dynamic_property(state, base_val.as_ref(), k)
                                {
                                    return Ok(v);
                                }
                                return Ok(o.get(k).cloned().unwrap_or_else(undefined_value));
                            }
                            _ => return Ok(undefined_value()),
                        },
                        _ => {}
                    }
                }
                let b = eval_to_value_async(env, state, base, stack).await?;
                if is_undefined_value(&b) || b.is_null() {
                    return Ok(undefined_value());
                }
                if crate::value::encoded_output_of(&b).is_some() {
                    let i = eval_to_value_async(env, state, idx_e, stack).await?;
                    if let Some(n) = i.as_u64().or_else(|| i.as_f64().filter(|x| *x >= 0.0).map(|x| x as u64)) {
                        return Ok(crate::value::encoded_index(&b, n as usize).unwrap_or_else(undefined_value));
                    }
                    return Ok(undefined_value());
                }
                let i = eval_to_value_async(env, state, idx_e, stack).await?;
                match (&b, &i) {
                    (Value::Array(a), Value::Number(n)) => {
                        let idx = n
                            .as_u64()
                            .or_else(|| n.as_f64().map(|x| x as u64))
                            .unwrap_or(0) as usize;
                        Ok(a.get(idx).cloned().unwrap_or_else(undefined_value))
                    }
                    (Value::Object(o), Value::String(k)) => {
                        if let Some(v) = crate::globals::dynamic_property(state, &b, k) {
                            return Ok(v);
                        }
                        Ok(o.get(k).cloned().unwrap_or_else(undefined_value))
                    }
                    _ => Ok(undefined_value()),
                }
            }
        },
        Expr::Slice { .. } => Err(RunjucksError::new(
            "slice expression is only valid inside `[ ]`",
        )),
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            if kwargs.is_empty() {
                if let Expr::Variable(name) = callee.as_ref() {
                    if let Some(id) = stack.get_ref(name).and_then(crate::renderer::parse_macro_id) {
                        if let Some(inst) = state.macro_instance(id) {
                            let s = if let Some(module_id) = inst.module {
                                let mut arg_vals = Vec::with_capacity(args.len());
                                for a in args {
                                    arg_vals.push(eval_to_value_async(env, state, a, stack).await?);
                                }
                                let module = state.macro_modules[module_id].clone();
                                let mut iso = CtxStack::from_root((*module).clone());
                                std::mem::swap(stack, &mut iso);
                                state.saved_caller_stacks.push(iso);
                                let rendered = render_macro_body_async(env, state, inst.def.as_ref(), &arg_vals, &[], stack, None).await;
                                if let Some(caller) = state.saved_caller_stacks.pop() {
                                    *stack = caller;
                                }
                                rendered?
                            } else {
                                render_macro_call_no_kwargs_async(env, state, inst.def.as_ref(), args, stack, None).await?
                            };
                            return Ok(crate::value::mark_safe_rendered(s));
                        }
                    }
                    if let Some(mdef) = state.lookup_macro(name).cloned() {
                        let s = render_macro_call_no_kwargs_async(
                            env,
                            state,
                            mdef.as_ref(),
                            args,
                            stack,
                            None,
                        )
                        .await?;
                        return Ok(crate::value::mark_safe_rendered(s));
                    }
                }
                if let Expr::GetAttr { base, attr } = callee.as_ref() {
                    if let Expr::Variable(ns) = base.as_ref() {
                        if let Some(mdef) = state.lookup_namespaced_macro(ns, attr).cloned() {
                            let mc = state.macro_namespace_values.get(ns).cloned();
                            let s = render_macro_call_no_kwargs_async(
                                env,
                                state,
                                mdef.as_ref(),
                                args,
                                stack,
                                mc.as_ref(),
                            )
                            .await?;
                            return Ok(crate::value::mark_safe_rendered(s));
                        }
                    }
                }
            }
            // JavaScript evaluates the callee before its arguments. Save the receiver
            // for method calls and the callee itself for other dynamic calls.
            let mut dynamic_callee: Option<Value> = None;
            let mut dynamic_base: Option<Value> = None;
            match callee.as_ref() {
                Expr::Variable(_) => {}
                Expr::GetAttr { base, attr }
                    if attr == "test" || attr == "next" || attr == "reset" =>
                {
                    dynamic_base = Some(eval_to_value_async(env, state, base, stack).await?);
                }
                _ => {
                    dynamic_callee = Some(eval_to_value_async(env, state, callee, stack).await?);
                }
            }
            let mut arg_vals = Vec::with_capacity(args.len());
            for a in args {
                arg_vals.push(eval_to_value_async(env, state, a, stack).await?);
            }
            let mut kw_vals = Vec::with_capacity(kwargs.len());
            for (k, e) in kwargs {
                kw_vals.push((k.clone(), eval_to_value_async(env, state, e, stack).await?));
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if attr == "test" {
                    let base_v = dynamic_base.clone().expect("evaluated method receiver");
                    if crate::value::is_regexp_value(&base_v) {
                        if !kw_vals.is_empty() {
                            return Err(RunjucksError::new(
                                "regex `.test` does not accept keyword arguments",
                            ));
                        }
                        return crate::js_regex::test_value(state, &base_v, &arg_vals);
                    }
                    if let Some(result) = crate::globals::call_joiner_property(state, &base_v, attr) {
                        return Ok(result);
                    }
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if (attr == "next" || attr == "reset") && kw_vals.is_empty() {
                    let b = dynamic_base.clone().expect("evaluated method receiver");
                    if let Some(id) = parse_cycler_id(&b) {
                        return Ok(crate::globals::call_cycler(state, id, attr));
                    }
                    if let Some(result) = crate::globals::call_joiner_property(state, &b, attr) {
                        return Ok(result);
                    }
                }
            }
            if let Expr::Variable(name) = callee.as_ref() {
                if let Some(id) = stack.get_ref(name).and_then(crate::renderer::parse_macro_id) {
                    if let Some(inst) = state.macro_instance(id) {
                        let s = if let Some(module_id) = inst.module {
                            let module = state.macro_modules[module_id].clone();
                            let mut iso = CtxStack::from_root((*module).clone());
                            std::mem::swap(stack, &mut iso);
                            state.saved_caller_stacks.push(iso);
                            let rendered = render_macro_body_async(env, state, inst.def.as_ref(), &arg_vals, &kw_vals, stack, None).await;
                            if let Some(caller) = state.saved_caller_stacks.pop() {
                                *stack = caller;
                            }
                            rendered?
                        } else {
                            render_macro_body_async(env, state, inst.def.as_ref(), &arg_vals, &kw_vals, stack, None).await?
                        };
                        return Ok(crate::value::mark_safe_rendered(s));
                    }
                }
                if name == "super" {
                    if !args.is_empty() || !kw_vals.is_empty() {
                        return Err(RunjucksError::new("`super()` takes no arguments"));
                    }
                    let (block_name, layer) = state.super_context.clone().ok_or_else(|| {
                        RunjucksError::new("`super()` is only valid inside a `{% block %}`")
                    })?;
                    let (body_to_render, next) = {
                        let chains = state.block_chains.as_ref().ok_or_else(|| {
                            RunjucksError::new(
                                "`super()` requires template inheritance (`{% extends %}`)",
                            )
                        })?;
                        let chain = chains.get(&block_name).ok_or_else(|| {
                            RunjucksError::new(format!(
                                "no super block available for `{block_name}`"
                            ))
                        })?;
                        let next = layer + 1;
                        if next >= chain.len() {
                            return Err(RunjucksError::new(
                                "no parent block available for `super()`",
                            ));
                        }
                        (chain[next].clone(), next)
                    };
                    let prev = state.super_context.replace((block_name.clone(), next));
                    let owner = state.block_owner(&block_name, next);
                    let prev_defining = std::mem::replace(&mut state.defining_template, owner);
                    stack.push_isolated_frame();
                    state.block_scope_depth += 1;
                    let s = render_children_async(env, state, &body_to_render, stack).await;
                    state.block_scope_depth -= 1;
                    stack.pop_frame();
                    state.defining_template = prev_defining;
                    let s = s?;
                    state.super_context = prev;
                    return Ok(crate::value::mark_safe_rendered(s));
                }
                if name == "caller" {
                    let frame = state.caller_stack.last().cloned().ok_or_else(|| {
                        RunjucksError::new(
                            "`caller()` is only valid inside a macro invoked from `{% call %}`",
                        )
                    })?;
                    let s = render_caller_invocation_async(
                        env, state, &frame, &arg_vals, &kw_vals, stack,
                    )
                    .await?;
                    return Ok(crate::value::mark_safe_rendered(s));
                }
                if let Some(mdef) = state.lookup_macro(name).cloned() {
                    let s = render_macro_body_async(
                        env,
                        state,
                        mdef.as_ref(),
                        &arg_vals,
                        &kw_vals,
                        stack,
                        None,
                    )
                    .await?;
                    return Ok(crate::value::mark_safe_rendered(s));
                }
                if !state.joiners.is_empty() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    if let Some(id) = parse_joiner_id(v.as_ref()) {
                        if let Some(j) = state.joiners.get_mut(id) {
                            return Ok(j.invoke_value());
                        }
                    }
                }
                if let Some(r) = try_dispatch_builtin(state, stack, name, &arg_vals) {
                    return r;
                }
                // Check async globals first, then sync
                #[cfg(feature = "async")]
                if let Some(f) = env.async_custom_globals.get(name) {
                    let (arg_vals, kw_vals) =
                        crate::value::decode_custom_global_args(arg_vals, kw_vals);
                    return f(&arg_vals, &kw_vals).await;
                }
                if let Some(f) = env.custom_globals.get(name) {
                    let (arg_vals, kw_vals) =
                        crate::value::decode_custom_global_args(arg_vals, kw_vals);
                    return f(&arg_vals, &kw_vals);
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if let Expr::Variable(ns) = base.as_ref() {
                    if let Some(mdef) = state.lookup_namespaced_macro(ns, attr).cloned() {
                        let mc = state.macro_namespace_values.get(ns).cloned();
                        let s = render_macro_body_async(
                            env,
                            state,
                            mdef.as_ref(),
                            &arg_vals,
                            &kw_vals,
                            stack,
                            mc.as_ref(),
                        )
                        .await?;
                        return Ok(crate::value::mark_safe_rendered(s));
                    }
                }
            }
            let callee_v = if let Some(v) = dynamic_callee {
                v
            } else if let (Some(base_v), Expr::GetAttr { attr, .. }) = (dynamic_base, callee.as_ref()) {
                let resolved = Expr::GetAttr {
                    base: Box::new(Expr::Literal(base_v)),
                    attr: attr.clone(),
                };
                eval_to_value_async(env, state, &resolved, stack).await?
            } else {
                eval_to_value_async(env, state, callee, stack).await?
            };
            if !state.joiners.is_empty() && !matches!(callee.as_ref(), Expr::Variable(_)) {
                if let Some(result) = crate::globals::call_joiner(state, &callee_v) {
                    return Ok(result);
                }
            }
            if let Some(id) = crate::renderer::parse_macro_id(&callee_v) {
                if let Some(inst) = state.macro_instance(id) {
                    let s = if let Some(module_id) = inst.module {
                        let module = state.macro_modules[module_id].clone();
                        let mut iso = CtxStack::from_root((*module).clone());
                        std::mem::swap(stack, &mut iso);
                        state.saved_caller_stacks.push(iso);
                        let rendered = render_macro_body_async(env, state, inst.def.as_ref(), &arg_vals, &kw_vals, stack, None).await;
                        if let Some(caller) = state.saved_caller_stacks.pop() {
                            *stack = caller;
                        }
                        rendered?
                    } else {
                        render_macro_body_async(env, state, inst.def.as_ref(), &arg_vals, &kw_vals, stack, None).await?
                    };
                    return Ok(crate::value::mark_safe_rendered(s));
                }
            }
            Err(RunjucksError::new(
                "only template macros, built-in globals (`range`, `cycler`, `joiner`), registered global callables, or `super`/`caller` are supported for `()` expressions",
            ))
        }
        Expr::Filter {
            name,
            input,
            args,
            kwargs,
        } => {
            // Fast-path: builtin filter chain on variable/literal (no async needed)
            if args.is_empty() && kwargs.is_empty() {
                if let Some(r) = try_apply_peeled_builtin_filter_chain_value(env, state, stack, e) {
                    return r;
                }
            }
            if args.is_empty()
                && kwargs.is_empty()
                && !env.custom_filters.contains_key(name)
                && !env.async_custom_filters.contains_key(name)
            {
                if let Expr::Variable(var_name) = input.as_ref() {
                    let input_v = env.resolve_variable_ref(stack, var_name)?;
                    if crate::value::carries_surrogates(input_v.as_ref()) {
                        return crate::filters::apply_builtin(env, state.rng(), name, input_v.as_ref(), &[]);
                    }
                    match name.as_str() {
                        "upper" => {
                            crate::filters::check_chain_filter_input("upper", input_v.as_ref())?;
                            return Ok(Value::String(
                                crate::filters::case_filter_input(input_v.as_ref()).to_uppercase(),
                            ));
                        }
                        "lower" => {
                            crate::filters::check_chain_filter_input("lower", input_v.as_ref())?;
                            return Ok(Value::String(
                                crate::filters::case_filter_input(input_v.as_ref()).to_lowercase(),
                            ));
                        }
                        "length" => {
                            return Ok(match crate::filters::value_length_nullable(input_v.as_ref()) {
                                Some(n) => serde_json::json!(n),
                                None => crate::value::undefined_value(),
                            });
                        }
                        "capitalize" => {
                            crate::filters::check_chain_filter_input("capitalize", input_v.as_ref())?;
                            return Ok(crate::filters::chain_capitalize_like_builtin(
                                input_v.as_ref(),
                            ));
                        }
                        "trim" => {
                            crate::filters::check_chain_filter_input("trim", input_v.as_ref())?;
                            return Ok(crate::filters::chain_trim_like_builtin(input_v.as_ref()));
                        }
                        "title" => {
                            crate::filters::check_chain_filter_input("title", input_v.as_ref())?;
                            return Ok(crate::filters::filter_title(input_v.as_ref()));
                        }
                        _ => {}
                    }
                }
                if let Expr::Literal(Value::String(s)) = input.as_ref() {
                    match name.as_str() {
                        "upper" => return Ok(Value::String(s.to_uppercase())),
                        "lower" => return Ok(Value::String(s.to_lowercase())),
                        "length" => return Ok(json!(s.chars().count())),
                        "capitalize" => {
                            return Ok(Value::String(crate::filters::capitalize_string_slice(s)));
                        }
                        "trim" => {
                            return Ok(crate::filters::chain_trim_like_builtin(&Value::String(
                                s.clone(),
                            )));
                        }
                        "title" => {
                            return Ok(crate::filters::filter_title(&Value::String(s.clone())));
                        }
                        _ => {}
                    }
                }
                if let Expr::Literal(Value::Array(a)) = input.as_ref() {
                    if name == "length" {
                        return Ok(json!(a.len()));
                    }
                }
            }
            // Check async filters first
            #[cfg(feature = "async")]
            if let Some(af) = env.async_custom_filters.get(name) {
                let input_v = eval_to_value_async(env, state, input, stack).await?;
                let mut arg_vals = Vec::with_capacity(args.len() + usize::from(!kwargs.is_empty()));
                for a in args {
                    arg_vals.push(eval_to_value_async(env, state, a, stack).await?);
                }
                if !kwargs.is_empty() {
                    let mut kw_vals = Vec::with_capacity(kwargs.len());
                    for (k, v) in kwargs {
                        kw_vals.push((k.clone(), eval_to_value_async(env, state, v, stack).await?));
                    }
                    crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
                }
                // Custom callbacks receive decoded strings, never the internal output encoding.
                let input_v = crate::value::decode_custom_filter_value(input_v);
                let arg_vals: Vec<_> = arg_vals
                    .into_iter()
                    .map(crate::value::decode_custom_filter_value)
                    .collect();
                return af(&input_v, &arg_vals).await;
            }
            let input_v = eval_to_value_async(env, state, input, stack).await?;
            let mut arg_vals = Vec::with_capacity(args.len() + usize::from(!kwargs.is_empty()));
            for a in args {
                arg_vals.push(eval_to_value_async(env, state, a, stack).await?);
            }
            if !kwargs.is_empty() {
                let mut kw_vals = Vec::with_capacity(kwargs.len());
                for (k, v) in kwargs {
                    kw_vals.push((k.clone(), eval_to_value_async(env, state, v, stack).await?));
                }
                crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
            }
            if let Some(result) =
                crate::js_regex::try_stateful_replace(env, state, name, &input_v, &arg_vals)
            {
                return result;
            }
            crate::filters::apply_builtin(env, state.rng(), name, &input_v, &arg_vals)
        }
        Expr::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(eval_to_value_async(env, state, it, stack).await?);
            }
            Ok(Value::Array(out))
        }
        Expr::Dict(pairs) => {
            let mut m = Map::new();
            for (k, v) in pairs {
                let key = match k {
                    Expr::Variable(name) => name.clone(),
                    _ => match eval_to_value_async(env, state, k, stack).await? {
                        Value::String(s) => s,
                        other => crate::value::value_to_string(&other),
                    },
                };
                m.insert(key, eval_to_value_async(env, state, v, stack).await?);
            }
            Ok(Value::Object(m))
        }
        Expr::RegexLiteral { pattern, flags } => {
            crate::js_regex::literal_value(state, pattern, flags)
        }
    }
}

/// Evaluates `e` for output, appending directly into `out` (no intermediate `String`).
pub(super) async fn eval_for_output_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match e {
        Expr::Literal(v) => {
            crate::value::push_value_for_output(out, v, false);
            Ok(())
        }
        Expr::Variable(name) => {
            let v = env.resolve_variable_ref(stack, name)?;
            crate::value::push_value_for_output(out, v.as_ref(), env.autoescape);
            Ok(())
        }
        Expr::Filter {
            name,
            input,
            args,
            kwargs,
        } => {
            if args.is_empty() && kwargs.is_empty() && !filter_chain_has_async_override(env, e) {
                if let Some((rev_names, leaf)) =
                    peel_builtin_upper_lower_length_chain(e, &env.custom_filters)
                {
                    let skip_root = |root_name: &str| {
                        state.macro_namespaces.contains_key(root_name)
                            || state.macro_namespace_values.contains_key(root_name)
                    };
                    if let Some(v) =
                        resolve_plain_value_or_attr_chain_ref(env, stack, leaf, skip_root)?
                    {
                        match apply_builtin_filter_chain_on_cow_value(v, &rev_names) {
                            Ok(val) => {
                                crate::value::push_value_for_output(out, &val, env.autoescape);
                                return Ok(());
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    match leaf {
                        Expr::Literal(Value::String(s)) => {
                            let mut current = s.clone();
                            for n in &rev_names {
                                match *n {
                                    "upper" => current = current.to_uppercase(),
                                    "lower" => current = current.to_lowercase(),
                                    "trim" => {
                                        current = current
                                            .trim_matches(|c: char| c.is_whitespace())
                                            .to_string();
                                    }
                                    "capitalize" => {
                                        current = crate::filters::capitalize_string_slice(&current);
                                    }
                                    "title" => {
                                        current = match crate::filters::filter_title(
                                            &Value::String(std::mem::take(&mut current)),
                                        ) {
                                            Value::String(s) => s,
                                            o => crate::value::value_to_string(&o),
                                        };
                                    }
                                    "length" => {
                                        let s = current.chars().count().to_string();
                                        if env.autoescape {
                                            crate::filters::push_escaped_html(out, &s);
                                        } else {
                                            crate::value::push_genuine_output(out, &s);
                                        }
                                        return Ok(());
                                    }
                                    _ => unreachable!(),
                                }
                            }
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &current);
                            } else {
                                crate::value::push_genuine_output(out, &current);
                            }
                            return Ok(());
                        }
                        Expr::Literal(Value::Array(a)) if rev_names == ["length"] => {
                            use std::fmt::Write;
                            let _ = write!(out, "{}", a.len());
                            return Ok(());
                        }
                        _ => {}
                    }
                }
            }
            if args.is_empty()
                && !env.custom_filters.contains_key(name)
                && !env.async_custom_filters.contains_key(name)
            {
                if let Expr::Variable(var_name) = input.as_ref() {
                    let input_v = env.resolve_variable_ref(stack, var_name)?;
                    match name.as_str() {
                        "upper" => {
                            let s =
                                crate::filters::case_filter_input(input_v.as_ref()).to_uppercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &s);
                            } else {
                                crate::value::push_genuine_output(out, &s);
                            }
                            return Ok(());
                        }
                        "lower" => {
                            let s =
                                crate::filters::case_filter_input(input_v.as_ref()).to_lowercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &s);
                            } else {
                                crate::value::push_genuine_output(out, &s);
                            }
                            return Ok(());
                        }
                        "length" => {
                            use std::fmt::Write;
                            let _ = write!(out, "{}", crate::filters::value_length(input_v.as_ref()));
                            return Ok(());
                        }
                        "capitalize" => {
                            let v = crate::filters::chain_capitalize_like_builtin(input_v.as_ref());
                            crate::value::push_value_for_output(out, &v, env.autoescape);
                            return Ok(());
                        }
                        "trim" => {
                            let v = crate::filters::chain_trim_like_builtin(input_v.as_ref());
                            crate::value::push_value_for_output(out, &v, env.autoescape);
                            return Ok(());
                        }
                        "title" => {
                            let v = crate::filters::filter_title(input_v.as_ref());
                            crate::value::push_value_for_output(out, &v, env.autoescape);
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                if let Expr::Literal(Value::String(s)) = input.as_ref() {
                    match name.as_str() {
                        "upper" => {
                            let r = s.to_uppercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &r);
                            } else {
                                crate::value::push_genuine_output(out, &r);
                            }
                            return Ok(());
                        }
                        "lower" => {
                            let r = s.to_lowercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &r);
                            } else {
                                crate::value::push_genuine_output(out, &r);
                            }
                            return Ok(());
                        }
                        "length" => {
                            use std::fmt::Write;
                            let _ = write!(out, "{}", s.chars().count());
                            return Ok(());
                        }
                        "capitalize" => {
                            let r = crate::filters::capitalize_string_slice(s);
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &r);
                            } else {
                                crate::value::push_genuine_output(out, &r);
                            }
                            return Ok(());
                        }
                        "trim" => {
                            let v =
                                crate::filters::chain_trim_like_builtin(&Value::String(s.clone()));
                            crate::value::push_value_for_output(out, &v, env.autoescape);
                            return Ok(());
                        }
                        "title" => {
                            let v =
                                crate::filters::filter_title(&Value::String(s.clone()));
                            crate::value::push_value_for_output(out, &v, env.autoescape);
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                if let Expr::Literal(Value::Array(a)) = input.as_ref() {
                    if name == "length" {
                        use std::fmt::Write;
                        let _ = write!(out, "{}", a.len());
                        return Ok(());
                    }
                }
            }
            let v = eval_to_value_async(env, state, e, stack).await?;
            crate::value::push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
        _ => {
            let v = eval_to_value_async(env, state, e, stack).await?;
            crate::value::push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
    }
}
