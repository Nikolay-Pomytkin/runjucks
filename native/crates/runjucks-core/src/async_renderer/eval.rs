//! Async expression evaluation: `eval_to_value_async` and `eval_for_output_async`.

use crate::ast::{BinOp, Expr, UnaryOp};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::globals::{parse_cycler_id, parse_joiner_id, RJ_CALLABLE};
use crate::render_common::{
    add_like_js, apply_builtin_filter_chain_on_cow_value, collect_attr_chain_from_getattr,
    compare_values, eval_in, is_test_parts, is_truthy, jinja_slice_array, js_to_number, json_num,
    peel_builtin_upper_lower_length_chain, resolve_plain_value_or_attr_chain_ref,
};
use crate::renderer::{CtxStack, RenderState};
use crate::value::{is_undefined_value, mark_safe, undefined_value};
use serde_json::{json, Map, Value};
use std::borrow::Cow;

use super::macros::{
    render_caller_invocation_async, render_macro_body_async, render_macro_body_bindings_async,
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
                        "length" => return Some(Ok(json!(crate::filters::str_utf16_len(&current)))),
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

pub(crate) fn eval_to_value_async<'a>(
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    e: &'a Expr,
    stack: &'a mut CtxStack,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + 'a>> {
    crate::stack_guard::grow_future(Box::pin(eval_to_value_inner(env, state, e, stack)))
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
            render_macro_body_bindings_async(env, state, mdef, &[], &[], stack, module_closure)
                .await
        }
        [a0] => {
            let arg_vals = [eval_to_binding_async(env, state, a0, stack).await?];
            render_macro_body_bindings_async(
                env,
                state,
                mdef,
                &arg_vals,
                &[],
                stack,
                module_closure,
            )
            .await
        }
        [a0, a1] => {
            let arg_vals = [
                eval_to_binding_async(env, state, a0, stack).await?,
                eval_to_binding_async(env, state, a1, stack).await?,
            ];
            render_macro_body_bindings_async(
                env,
                state,
                mdef,
                &arg_vals,
                &[],
                stack,
                module_closure,
            )
            .await
        }
        [a0, a1, a2] => {
            let arg_vals = [
                eval_to_binding_async(env, state, a0, stack).await?,
                eval_to_binding_async(env, state, a1, stack).await?,
                eval_to_binding_async(env, state, a2, stack).await?,
            ];
            render_macro_body_bindings_async(
                env,
                state,
                mdef,
                &arg_vals,
                &[],
                stack,
                module_closure,
            )
            .await
        }
        _ => {
            let mut arg_vals = Vec::with_capacity(args.len());
            for a in args {
                arg_vals.push(eval_to_binding_async(env, state, a, stack).await?);
            }
            render_macro_body_bindings_async(
                env,
                state,
                mdef,
                &arg_vals,
                &[],
                stack,
                module_closure,
            )
            .await
        }
    }
}

/// Returns true when evaluating the expression cannot invoke macros, callers,
/// globals, or async callbacks, so the async evaluator would only run plain
/// synchronous computation. Calls are excluded conservatively.
pub(super) fn expr_is_pure_sync_pub(env: &Environment, e: &Expr) -> bool {
    crate::stack_guard::grow(|| expr_is_pure_sync_pub_deep(env, e))
}

pub(super) fn expr_is_pure_sync_pub_deep(env: &Environment, e: &Expr) -> bool {
    match e {
        Expr::Literal(_) | Expr::Variable(_) | Expr::RegexLiteral { .. } => true,
        Expr::Unary { expr, .. } => expr_is_pure_sync_pub(env, expr),
        Expr::Binary { op, left, right } => {
            if matches!(op, BinOp::Is) {
                let args_pure = crate::render_common::is_test_parts(right)
                    .is_none_or(|(_, args)| args.iter().all(|a| expr_is_pure_sync_pub(env, a)));
                return args_pure && expr_is_pure_sync_pub(env, left);
            }
            expr_is_pure_sync_pub(env, left) && expr_is_pure_sync_pub(env, right)
        }
        Expr::Compare { head, rest } => {
            expr_is_pure_sync_pub(env, head)
                && rest.iter().all(|(_, r)| expr_is_pure_sync_pub(env, r))
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_is_pure_sync_pub(env, cond)
                && expr_is_pure_sync_pub(env, then_expr)
                && else_expr
                    .as_deref()
                    .is_none_or(|els| expr_is_pure_sync_pub(env, els))
        }
        Expr::GetAttr { base, .. } => expr_is_pure_sync_pub(env, base),
        // Indexing and filters with arguments are evaluated by the boxed async
        // evaluator, which would route pure expressions straight back here, so
        // they are not treated as pure.
        Expr::GetItem { .. } => false,
        Expr::Slice { start, stop, step } => [start, stop, step]
            .iter()
            .all(|b| b.as_deref().is_none_or(|b| expr_is_pure_sync_pub(env, b))),
        Expr::List(items) => items.iter().all(|i| expr_is_pure_sync_pub(env, i)),
        Expr::Dict(pairs) => pairs
            .iter()
            .all(|(k, v)| expr_is_pure_sync_pub(env, k) && expr_is_pure_sync_pub(env, v)),
        Expr::Filter { .. } => false,
        Expr::Call { .. } => false,
    }
}

fn eval_operand_sync<'a>(
    env: &'a Environment,
    state: &mut RenderState<'_>,
    expr: &'a Expr,
    stack: &mut CtxStack,
) -> Result<Cow<'a, Value>> {
    if let Expr::Variable(name) = expr {
        return Ok(Cow::Owned(
            env.resolve_variable_ref(stack, name)?.into_owned(),
        ));
    }
    Ok(Cow::Owned(eval_pure_sync(env, state, expr, stack)?))
}

fn sync_binary_pair<F>(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    left: &Expr,
    right: &Expr,
    f: F,
) -> Result<Value>
where
    F: FnOnce(&Value, &Value) -> Result<Value>,
{
    let a = match left {
        Expr::Variable(name) => env.resolve_variable_ref(stack, name)?,
        Expr::Literal(v) => Cow::Borrowed(v),
        _ => Cow::Owned(eval_pure_sync(env, state, left, stack)?),
    };
    let b = match right {
        Expr::Variable(name) => env.resolve_variable_ref(stack, name)?,
        Expr::Literal(v) => Cow::Borrowed(v),
        _ => {
            let ao = a.into_owned();
            let bv = eval_pure_sync(env, state, right, stack)?;
            return f(&ao, &bv);
        }
    };
    f(a.as_ref(), b.as_ref())
}

/// Synchronous evaluator for expressions accepted by [expr_is_pure_sync].
/// Mirrors the async evaluator arm for arm without allocating boxed futures.
fn eval_pure_sync(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Value> {
    crate::stack_guard::grow(|| eval_pure_sync_deep(env, state, e, stack))
}

fn eval_pure_sync_deep(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Value> {
    match e {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Variable(name) => env.resolve_variable(stack, name),
        Expr::Unary { op, expr } => {
            let v = eval_operand_sync(env, state, expr, stack)?;
            match op {
                UnaryOp::Not => Ok(Value::Bool(!is_truthy(v.as_ref()))),
                UnaryOp::Neg => Ok(json_num(-js_to_number(v.as_ref()))),
                UnaryOp::Pos => Ok(json_num(js_to_number(v.as_ref()))),
                UnaryOp::Group => Ok(v.into_owned()),
            }
        }
        Expr::Binary { op, left, right } => match op {
            BinOp::Add => {
                sync_binary_pair(env, state, stack, left, right, |a, b| Ok(add_like_js(a, b)))
            }
            BinOp::Concat => {
                if let Some(steps) = crate::render_common::concat_rhs_additive_chain(right) {
                    let left_v = eval_pure_sync(env, state, left, stack)?;
                    let mut acc = if crate::value::is_utf16_string(&left_v) {
                        left_v
                    } else {
                        Value::String(crate::value::js_to_string(&left_v))
                    };
                    for step in steps {
                        match step {
                            crate::render_common::ConcatChainStep::First(e)
                            | crate::render_common::ConcatChainStep::Add(e) => {
                                let v = eval_pure_sync(env, state, e, stack)?;
                                acc = crate::render_common::concat_chain_add(acc, &v);
                            }
                            crate::render_common::ConcatChainStep::Sub(e) => {
                                let v = eval_pure_sync(env, state, e, stack)?;
                                acc = crate::render_common::concat_chain_sub(&acc, &v);
                            }
                        }
                    }
                    return Ok(acc);
                }
                let a = eval_pure_sync(env, state, left, stack)?;
                let b = eval_pure_sync(env, state, right, stack)?;
                Ok(crate::render_common::concat_strings(&a, &b))
            }
            BinOp::Sub => sync_binary_pair(env, state, stack, left, right, |a, b| {
                Ok(json_num(js_to_number(a) - js_to_number(b)))
            }),
            BinOp::Mul => sync_binary_pair(env, state, stack, left, right, |a, b| {
                Ok(json_num(js_to_number(a) * js_to_number(b)))
            }),
            BinOp::Div => sync_binary_pair(env, state, stack, left, right, |a, b| {
                Ok(json_num(js_to_number(a) / js_to_number(b)))
            }),
            BinOp::FloorDiv => sync_binary_pair(env, state, stack, left, right, |a, b| {
                Ok(json_num((js_to_number(a) / js_to_number(b)).floor()))
            }),
            BinOp::Mod => sync_binary_pair(env, state, stack, left, right, |a, b| {
                Ok(json_num(js_to_number(a) % js_to_number(b)))
            }),
            BinOp::Pow => sync_binary_pair(env, state, stack, left, right, |a, b| {
                Ok(json_num(js_to_number(a).powf(js_to_number(b))))
            }),
            BinOp::And => {
                let l = eval_pure_sync(env, state, left, stack)?;
                if !is_truthy(&l) {
                    return Ok(l);
                }
                eval_pure_sync(env, state, right, stack)
            }
            BinOp::Or => {
                let l = eval_pure_sync(env, state, left, stack)?;
                if is_truthy(&l) {
                    return Ok(l);
                }
                eval_pure_sync(env, state, right, stack)
            }
            BinOp::In => {
                if let Expr::List(elems) = right.as_ref() {
                    let key_owned = match resolve_plain_value_or_attr_chain_ref(
                        env,
                        stack,
                        left,
                        |root_name| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        },
                    )? {
                        Some(_) => None,
                        None => Some(eval_pure_sync(env, state, left, stack)?),
                    };
                    let mut found = false;
                    for elem_expr in elems {
                        let skip_root = |root_name: &str| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        };
                        if let Some(elem_cow) =
                            resolve_plain_value_or_attr_chain_ref(env, stack, elem_expr, skip_root)?
                        {
                            if !found {
                                if let Some(ref kv) = key_owned {
                                    found =
                                        crate::render_common::js_in_array_eq(elem_cow.as_ref(), kv);
                                } else if let Some(key_cow) = resolve_plain_value_or_attr_chain_ref(
                                    env, stack, left, skip_root,
                                )? {
                                    found = crate::render_common::js_in_array_eq(
                                        elem_cow.as_ref(),
                                        key_cow.as_ref(),
                                    );
                                }
                            }
                        } else {
                            let ev = eval_pure_sync(env, state, elem_expr, stack)?;
                            if !found {
                                if let Some(ref kv) = key_owned {
                                    found = crate::render_common::js_in_array_eq(&ev, kv);
                                } else if let Some(key_cow) = resolve_plain_value_or_attr_chain_ref(
                                    env,
                                    stack,
                                    left,
                                    |root_name| {
                                        state.macro_namespaces.contains_key(root_name)
                                            || state.macro_namespace_values.contains_key(root_name)
                                    },
                                )? {
                                    found =
                                        crate::render_common::js_in_array_eq(&ev, key_cow.as_ref());
                                }
                            }
                        }
                    }
                    return Ok(Value::Bool(found));
                }
                let skip_root = |root_name: &str| {
                    state.macro_namespaces.contains_key(root_name)
                        || state.macro_namespace_values.contains_key(root_name)
                };
                if let (Some(k), Some(c)) = (
                    resolve_plain_value_or_attr_chain_ref(env, stack, left, skip_root)?,
                    resolve_plain_value_or_attr_chain_ref(env, stack, right, skip_root)?,
                ) {
                    return Ok(Value::Bool(eval_in(k.as_ref(), c.as_ref())?));
                }
                let key = eval_pure_sync(env, state, left, stack)?;
                let container = eval_pure_sync(env, state, right, stack)?;
                Ok(Value::Bool(eval_in(&key, &container)?))
            }
            BinOp::Is => {
                let (test_name, arg_exprs) = is_test_parts(right).ok_or_else(|| {
                    RunjucksError::new("`is` test must be an identifier, call, string, or null")
                })?;
                if test_name == "defined" {
                    if let Expr::Variable(n) = &**left {
                        let defined = stack.defined(n)
                            || state.lookup_defined_macro(n)
                            || env.globals.contains_key(n)
                            || crate::globals::jinja_compat_value(n).is_some();
                        return Ok(Value::Bool(defined));
                    }
                }
                if test_name == "callable" {
                    if let Expr::Variable(n) = &**left {
                        if stack.get_ref(n.as_str()).is_none()
                            && state.lookup_macro(n.as_str()).is_some()
                        {
                            return Ok(Value::Bool(true));
                        }
                    }
                }
                let mut arg_vals = Vec::with_capacity(arg_exprs.len());
                for ae in arg_exprs {
                    arg_vals.push(eval_pure_sync(env, state, ae, stack)?);
                }
                let v = match &**left {
                    Expr::Variable(n) => {
                        if stack.get_ref(n.as_str()).is_none()
                            && state.lookup_macro(n.as_str()).is_some()
                        {
                            Cow::Owned(crate::renderer::macro_function_marker())
                        } else {
                            env.resolve_variable_ref(stack, n)?
                        }
                    }
                    _ => Cow::Owned(eval_pure_sync(env, state, left, stack)?),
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
                if let Expr::Variable(n) = head.as_ref() {
                    let r = eval_pure_sync(env, state, rhs_e, stack)?;
                    let left = env.resolve_variable_ref(stack, n)?;
                    return Ok(Value::Bool(compare_values(left.as_ref(), *op, &r)));
                }
                let left = eval_pure_sync(env, state, head, stack)?;
                let r = eval_pure_sync(env, state, rhs_e, stack)?;
                return Ok(Value::Bool(compare_values(&left, *op, &r)));
            }
            let mut acc = eval_pure_sync(env, state, head, stack)?;
            for (op, rhs_e) in rest.iter() {
                let r = eval_pure_sync(env, state, rhs_e, stack)?;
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
                if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, cond, |r| {
                    skip_namespace_root(state, r)
                })? {
                    is_truthy(v.as_ref())
                } else {
                    is_truthy(&eval_pure_sync(env, state, cond, stack)?)
                }
            };
            if cond_truthy {
                eval_pure_sync(env, state, then_expr, stack)
            } else if let Some(els) = else_expr {
                eval_pure_sync(env, state, els, stack)
            } else {
                Ok(Value::Null)
            }
        }
        Expr::GetAttr { base, attr } => {
            if let Expr::Variable(name) = base.as_ref() {
                if let Some(base_val) = stack.get_ref(name) {
                    if let Some(member) = crate::renderer::namespace_member(state, base_val, attr) {
                        return Ok(member);
                    }
                }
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
                        if let Some(member) = crate::renderer::namespace_member(state, cur.as_ref(), a) {
                            cur = Cow::Owned(member);
                            continue;
                        }
                        match cur.as_ref() {
                            Value::Object(o) if !crate::value::is_utf16_string(cur.as_ref()) => {
                                let next = crate::globals::dynamic_property(state, cur.as_ref(), a)
                                    .or_else(|| {
                                        if crate::value::is_rid_key(a) {
                                            None
                                        } else {
                                            o.get(*a).cloned()
                                        }
                                    })
                                    .unwrap_or_else(undefined_value);
                                cur = Cow::Owned(next);
                            }
                            Value::Object(_) | Value::String(_) | Value::Array(_) => {
                                let next = crate::globals::dynamic_property(state, cur.as_ref(), a)
                                    .unwrap_or_else(|| {
                                        crate::render_common::js_member_lookup(
                                            cur.as_ref(),
                                            &Value::String((*a).to_string()),
                                        )
                                    });
                                cur = Cow::Owned(next);
                            }
                            _ => return Ok(undefined_value()),
                        }
                    }
                    return Ok(cur.into_owned());
                }
            }
            let b = eval_pure_sync(env, state, base, stack)?;
            if let Some(member) = crate::renderer::namespace_member(state, &b, attr) {
                return Ok(member);
            }
            if is_undefined_value(&b) || b.is_null() {
                return Ok(undefined_value());
            }
            if let Some(v) = crate::globals::dynamic_property(state, &b, attr) {
                return Ok(v);
            }
            match b {
                Value::Object(ref o) if !crate::value::is_utf16_string(&b) => {
                    if crate::value::is_rid_key(attr) {
                        return Ok(undefined_value());
                    }
                    Ok(o.get(attr).cloned().unwrap_or_else(undefined_value))
                }
                Value::Object(o) => Ok(crate::render_common::js_member_lookup(
                    &Value::Object(o),
                    &Value::String(attr.clone()),
                )),
                Value::String(_) | Value::Array(_) => Ok(crate::render_common::js_member_lookup(
                    &b,
                    &Value::String(attr.clone()),
                )),
                _ => Ok(undefined_value()),
            }
        }
        Expr::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(eval_pure_sync(env, state, it, stack)?);
            }
            let mut v = crate::value::checked_literal(Value::Array(out))?;
            crate::value::tag_new_ref(&mut v);
            Ok(v)
        }
        Expr::Dict(pairs) => {
            let mut m = Map::new();
            for (k, v) in pairs {
                let key = match k {
                    Expr::Variable(name) => name.clone(),
                    _ => match eval_pure_sync(env, state, k, stack)? {
                        Value::String(s) => s,
                        other => crate::value::value_to_string(&other),
                    },
                };
                m.insert(key, eval_pure_sync(env, state, v, stack)?);
            }
            let mut v = crate::value::checked_literal(Value::Object(m))?;
            crate::value::tag_new_ref(&mut v);
            Ok(v)
        }
        Expr::RegexLiteral { pattern, flags } => {
            crate::js_regex::literal_value(state, pattern, flags)
        }
        // Indexing and filters are excluded by expr_is_pure_sync_pub.
        Expr::GetItem { .. } | Expr::Filter { .. } => {
            unreachable!("indexing and filters are excluded by expr_is_pure_sync_pub")
        }
        Expr::Slice { .. } => Err(RunjucksError::new(
            "slice expression is only valid inside the index brackets",
        )),
        Expr::Call { .. } => unreachable!("calls are excluded by expr_is_pure_sync"),
    }
}

/// Evaluates a macro argument as a binding, keeping zero-copy references to
/// context values (loop items bound by index, root bindings) instead of
/// deep-cloning them into a fresh shared value.
async fn eval_to_binding_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<crate::renderer::Binding> {
    use crate::renderer::Binding;
    match e {
        Expr::Variable(name) => {
            // The lazy loop object lives on the loop stack, not in explicit bindings.
            if name == "loop" {
                if let Some(v) = stack.materialize_active_loop() {
                    return Ok(Binding::Owned(std::sync::Arc::new(v)));
                }
            }
            if let Some(b) = stack.get_binding(name) {
                Ok(b)
            } else if let Some(v) = env.global_value(name) {
                Ok(Binding::Owned(std::sync::Arc::new(v.into_owned())))
            } else if let Some(v) = crate::globals::jinja_compat_value(name) {
                Ok(Binding::Owned(std::sync::Arc::new(v.clone())))
            } else {
                Ok(Binding::Owned(std::sync::Arc::new(undefined_value())))
            }
        }
        Expr::Literal(v) => Ok(Binding::Owned(std::sync::Arc::new(v.clone()))),
        _ => Ok(Binding::Owned(std::sync::Arc::new(
            eval_to_value_async(env, state, e, stack).await?,
        ))),
    }
}

pub(super) async fn eval_to_shared_value_async(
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
            } else if let Some(v) = env.global_value(name) {
                Ok(std::sync::Arc::new(v.into_owned()))
            } else if let Some(v) = crate::globals::jinja_compat_value(name) {
                Ok(std::sync::Arc::new(v.clone()))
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
    // Pure expressions (no calls) never need async behavior; evaluate them
    // without allocating a boxed future for every sub-expression.
    if !matches!(e, Expr::Literal(_) | Expr::Variable(_)) && expr_is_pure_sync_pub(env, e) {
        return eval_pure_sync(env, state, e, stack);
    }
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
            UnaryOp::Group => eval_to_value_async(env, state, expr, stack).await,
        },
        Expr::Binary { op, left, right } => match op {
            BinOp::Add => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| Ok(add_like_js(a, b)))
                    .await
            }
            BinOp::Concat => {
                if let Some(steps) = crate::render_common::concat_rhs_additive_chain(right) {
                    let left_v = eval_to_value_async(env, state, left, stack).await?;
                    let mut acc = if crate::value::is_utf16_string(&left_v) {
                        left_v
                    } else {
                        Value::String(crate::value::js_to_string(&left_v))
                    };
                    for step in steps {
                        match step {
                            crate::render_common::ConcatChainStep::First(e) => {
                                let v = eval_to_value_async(env, state, e, stack).await?;
                                acc = crate::render_common::concat_chain_add(acc, &v);
                            }
                            crate::render_common::ConcatChainStep::Add(e) => {
                                let v = eval_to_value_async(env, state, e, stack).await?;
                                acc = crate::render_common::concat_chain_add(acc, &v);
                            }
                            crate::render_common::ConcatChainStep::Sub(e) => {
                                let v = eval_to_value_async(env, state, e, stack).await?;
                                acc = crate::render_common::concat_chain_sub(&acc, &v);
                            }
                        }
                    }
                    Ok(acc)
                } else {
                    let a = eval_to_value_async(env, state, left, stack).await?;
                    let b = eval_to_value_async(env, state, right, stack).await?;
                    Ok(crate::render_common::concat_strings(&a, &b))
                }
            }
            BinOp::Sub => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x = js_to_number(a);
                    let y = js_to_number(b);
                    Ok(json_num(x - y))
                })
                .await
            }
            BinOp::Mul => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x = js_to_number(a);
                    let y = js_to_number(b);
                    Ok(json_num(x * y))
                })
                .await
            }
            BinOp::Div => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x = js_to_number(a);
                    let y = js_to_number(b);
                    Ok(json_num(x / y))
                })
                .await
            }
            BinOp::FloorDiv => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x = js_to_number(a);
                    let y = js_to_number(b);
                    Ok(json_num((x / y).floor()))
                })
                .await
            }
            BinOp::Mod => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x = js_to_number(a);
                    let y = js_to_number(b);
                    Ok(json_num(x % y))
                })
                .await
            }
            BinOp::Pow => {
                eval_binary_pair_async(env, state, stack, left, right, |a, b| {
                    let x = js_to_number(a);
                    let y = js_to_number(b);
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
                if let Expr::List(elems) = right.as_ref() {
                    let key_owned = match resolve_plain_value_or_attr_chain_ref(
                        env,
                        stack,
                        left,
                        |root_name| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        },
                    )? {
                        Some(_) => None,
                        None => Some(eval_to_value_async(env, state, left, stack).await?),
                    };
                    let mut found = false;
                    for elem_expr in elems {
                        let skip_root = |root_name: &str| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        };
                        if let Some(elem_cow) =
                            resolve_plain_value_or_attr_chain_ref(env, stack, elem_expr, skip_root)?
                        {
                            if !found {
                                if let Some(ref kv) = key_owned {
                                    found =
                                        crate::render_common::js_in_array_eq(elem_cow.as_ref(), kv);
                                } else if let Some(key_cow) = resolve_plain_value_or_attr_chain_ref(
                                    env, stack, left, skip_root,
                                )? {
                                    found = crate::render_common::js_in_array_eq(
                                        elem_cow.as_ref(),
                                        key_cow.as_ref(),
                                    );
                                }
                            }
                        } else {
                            let ev = eval_to_value_async(env, state, elem_expr, stack).await?;
                            if !found {
                                if let Some(ref kv) = key_owned {
                                    found = crate::render_common::js_in_array_eq(&ev, kv);
                                } else if let Some(key_cow) = resolve_plain_value_or_attr_chain_ref(
                                    env,
                                    stack,
                                    left,
                                    |root_name| {
                                        state.macro_namespaces.contains_key(root_name)
                                            || state.macro_namespace_values.contains_key(root_name)
                                    },
                                )? {
                                    found =
                                        crate::render_common::js_in_array_eq(&ev, key_cow.as_ref());
                                }
                            }
                        }
                    }
                    return Ok(Value::Bool(found));
                }
                let skip_root = |root_name: &str| {
                    state.macro_namespaces.contains_key(root_name)
                        || state.macro_namespace_values.contains_key(root_name)
                };
                if let (Some(k), Some(c)) = (
                    resolve_plain_value_or_attr_chain_ref(env, stack, left, skip_root)?,
                    resolve_plain_value_or_attr_chain_ref(env, stack, right, skip_root)?,
                ) {
                    return Ok(Value::Bool(eval_in(k.as_ref(), c.as_ref())?));
                }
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
                            || state.lookup_defined_macro(n)
                            || env.globals.contains_key(n)
                            || crate::globals::jinja_compat_value(n).is_some();
                        return Ok(Value::Bool(defined));
                    }
                }
                if test_name == "callable" {
                    if let Expr::Variable(n) = &**left {
                        if stack.get_ref(n.as_str()).is_none()
                            && state.lookup_macro(n.as_str()).is_some()
                        {
                            return Ok(Value::Bool(true));
                        }
                    }
                }
                if arg_exprs.is_empty() {
                    let v = match &**left {
                        Expr::Variable(n) => {
                            if stack.get_ref(n.as_str()).is_none()
                                && state.lookup_macro(n.as_str()).is_some()
                            {
                                Cow::Owned(crate::renderer::macro_function_marker())
                            } else {
                                env.resolve_variable_ref(stack, n)?
                            }
                        }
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
                    Expr::Variable(n) => {
                        if stack.get_ref(n.as_str()).is_none()
                            && state.lookup_macro(n.as_str()).is_some()
                        {
                            Cow::Owned(crate::renderer::macro_function_marker())
                        } else {
                            env.resolve_variable_ref(stack, n)?
                        }
                    }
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
            if let Expr::Variable(name) = base.as_ref() {
                if let Some(base_val) = stack.get_ref(name) {
                    if let Some(member) = crate::renderer::namespace_member(state, base_val, attr) {
                        return Ok(member);
                    }
                }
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
                        if let Some(member) =
                            crate::renderer::namespace_member(state, cur.as_ref(), a)
                        {
                            cur = Cow::Owned(member);
                            continue;
                        }
                        match cur.as_ref() {
                            Value::Object(o) if !crate::value::is_utf16_string(cur.as_ref()) => {
                                let next = crate::globals::dynamic_property(state, cur.as_ref(), a)
                                    .or_else(|| {
                                        if crate::value::is_rid_key(a) {
                                            None
                                        } else {
                                            o.get(*a).cloned()
                                        }
                                    })
                                    .unwrap_or_else(undefined_value);
                                cur = Cow::Owned(next);
                            }
                            Value::Object(_) | Value::String(_) | Value::Array(_) => {
                                let next = crate::globals::dynamic_property(state, cur.as_ref(), a)
                                    .unwrap_or_else(|| {
                                        crate::render_common::js_member_lookup(
                                            cur.as_ref(),
                                            &Value::String((*a).to_string()),
                                        )
                                    });
                                cur = Cow::Owned(next);
                            }
                            _ => return Ok(undefined_value()),
                        }
                    }
                    return Ok(cur.into_owned());
                }
            }
            let b = eval_to_value_async(env, state, base, stack).await?;
            if let Some(member) = crate::renderer::namespace_member(state, &b, attr) {
                return Ok(member);
            }
            if is_undefined_value(&b) || b.is_null() {
                return Ok(undefined_value());
            }
            if let Some(v) = crate::globals::dynamic_property(state, &b, attr) {
                return Ok(v);
            }
            match b {
                Value::Object(ref o) if !crate::value::is_utf16_string(&b) => {
                    if crate::value::is_rid_key(attr) {
                        return Ok(undefined_value());
                    }
                    Ok(o.get(attr).cloned().unwrap_or_else(undefined_value))
                }
                Value::Object(o) => Ok(crate::render_common::js_member_lookup(
                    &Value::Object(o),
                    &Value::String(attr.clone()),
                )),
                Value::String(_) | Value::Array(_) => Ok(crate::render_common::js_member_lookup(
                    &b,
                    &Value::String(attr.clone()),
                )),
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
                    if let Some(a) = crate::value::array_like(base_val.as_ref()) {
                        return Ok(Value::Array(jinja_slice_array(a, start_v, stop_v, step_v)));
                    }
                    return Ok(Value::Null);
                }
                let b = eval_to_value_async(env, state, base, stack).await?;
                if is_undefined_value(&b) || b.is_null() {
                    return Ok(undefined_value());
                }
                let Some(a) = crate::value::array_like(&b) else {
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
                        Expr::Literal(k @ (Value::Number(_) | Value::String(_))) => {
                            return Ok(crate::render_common::js_member_lookup_in_state(
                                state,
                                base_val.as_ref(),
                                k,
                            ));
                        }
                        _ => {}
                    }
                }
                let b = eval_to_value_async(env, state, base, stack).await?;
                if is_undefined_value(&b) || b.is_null() {
                    return Ok(undefined_value());
                }
                let i = eval_to_value_async(env, state, idx_e, stack).await?;
                Ok(crate::render_common::js_member_lookup_in_state(
                    state, &b, &i,
                ))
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
            if let Expr::Variable(name) = callee.as_ref() {
                if let Some(mref) = crate::renderer::bound_macro_ref(env, state, stack, name) {
                    {
                        let s = call_macro_ref_async(env, state, mref, args, kwargs, stack).await?;
                        return Ok(mark_safe(s));
                    }
                }
            }
            if kwargs.is_empty() {
                if let Expr::Variable(name) = callee.as_ref() {
                    if let Some(mdef) = state
                        .lookup_macro(name)
                        .cloned()
                        .filter(|_| !crate::renderer::bound_to_non_macro(state, stack, name))
                    {
                        let s = render_macro_call_no_kwargs_async(
                            env,
                            state,
                            mdef.as_ref(),
                            args,
                            stack,
                            None,
                        )
                        .await?;
                        return Ok(mark_safe(s));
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
                            return Ok(mark_safe(s));
                        }
                    }
                }
            }
            // JavaScript evaluates a member-call receiver (and computed key) before the
            // arguments, so `j().replace(j(), 'x')` runs the receiver's `j()` first.
            let mut method_base: Option<Value> = None;
            let mut prepared_member: Option<String> = None;
            // Imported macros (`m.f(...)`) are dispatched later; their namespace is not a
            // context variable, so do not evaluate it as a method receiver here.
            let namespaced_macro = matches!(callee.as_ref(), Expr::GetAttr { base, attr }
                if matches!(base.as_ref(), Expr::Variable(ns)
                    if state.lookup_namespaced_macro(ns, attr).is_some()));
            let member_callee = !namespaced_macro
                && (matches!(callee.as_ref(), Expr::GetAttr { .. })
                    || matches!(callee.as_ref(), Expr::GetItem { index, .. }
                        if !matches!(index.as_ref(), Expr::Slice { .. })));
            if member_callee {
                if let Some((base, attr, key_expr)) =
                    crate::js_methods::member_call_target_async(env, state, callee, stack).await?
                {
                    let recv = eval_to_value_async(env, state, base, stack).await?;
                    let name = match attr {
                        Some(name) => name,
                        None => {
                            let key = eval_to_value_async(env, state, key_expr.unwrap(), stack).await?;
                            crate::js_methods::member_key_name(&key)
                        }
                    };
                    method_base = Some(recv);
                    prepared_member = Some(name);
                }
            }
            // Both indirect macro calls and value methods use the receiver and key
            // evaluated above, before any arguments are evaluated.
            let pre_evaluated_callee: Option<Value> = if matches!(callee.as_ref(), Expr::Variable(_)) {
                None
            } else if let (Some(recv), Some(name)) = (method_base.as_ref(), prepared_member.as_ref()) {
                let mut namespaced = None;
                if let Expr::GetAttr { base, attr } = callee.as_ref() {
                    if let Expr::Variable(ns) = base.as_ref() {
                        if state.macro_namespaces.contains_key(ns)
                            || state.macro_namespace_values.contains_key(ns)
                        {
                            namespaced = state
                                .lookup_namespaced_value(ns, attr)
                                .cloned()
                                .or_else(|| Some(crate::value::undefined_value()));
                        }
                    }
                }
                let namespace = match callee.as_ref() {
                    Expr::GetAttr { attr, .. } => crate::renderer::namespace_member(state, recv, attr),
                    _ => None,
                };
                Some(namespace.or(namespaced).unwrap_or_else(|| {
                    crate::render_common::js_member_lookup_in_state(
                        state,
                        recv,
                        &Value::String(name.clone()),
                    )
                }))
            } else if matches!(callee.as_ref(), Expr::GetAttr { attr, .. }
                if attr == "test"
                    || (matches!(attr.as_str(), "next" | "reset") && kwargs.is_empty()))
            {
                None
            } else {
                Some(eval_to_value_async(env, state, callee, stack).await?)
            };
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
                    let base_v = match method_base.clone() {
                        Some(v) => v,
                        None => eval_to_value_async(env, state, base, stack).await?,
                    };
                    method_base = Some(base_v.clone());
                    if crate::value::is_regexp_value(&base_v) {
                        if !kw_vals.is_empty() {
                            return Err(RunjucksError::new(
                                "regex `.test` does not accept keyword arguments",
                            ));
                        }
                        return crate::js_regex::test_value(state, &base_v, &arg_vals);
                    }
                    if let Some(result) = crate::globals::call_joiner_property(state, &base_v, attr)
                    {
                        return Ok(result);
                    }
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if (attr == "next" || attr == "reset") && kw_vals.is_empty() {
                    let b = match method_base.clone() {
                        Some(v) => v,
                        None => eval_to_value_async(env, state, base, stack).await?,
                    };
                    method_base = Some(b.clone());
                    if let Some(id) = parse_cycler_id(&b) {
                        return Ok(crate::globals::call_cycler(state, id, attr));
                    }
                    if let Some(result) = crate::globals::call_joiner_property(state, &b, attr) {
                        return Ok(result);
                    }
                }
            }
            if crate::globals::is_direct_joiner_call(callee) {
                let v = match pre_evaluated_callee.clone() {
                    Some(v) => v,
                    None => eval_to_value_async(env, state, callee, stack).await?,
                };
                if let Some(result) = crate::globals::call_joiner(state, &v) {
                    return Ok(result);
                }
                return Err(RunjucksError::new("called expression is not callable"));
            }
            if let Expr::Variable(name) = callee.as_ref() {
                if name == "super" {
                    if !args.is_empty() || !kw_vals.is_empty() {
                        return Err(RunjucksError::new("`super()` takes no arguments"));
                    }
                    if state.super_visible.last() == Some(&-1) {
                        return Err(RunjucksError::new(
                            "Unable to call `super`, which is undefined or falsey",
                        ));
                    }
                    if let Some(lifted) = crate::renderer::lifted_super_output(state) {
                        return Ok(mark_safe(lifted));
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
                    let prev_defining_path = state.defining_path.take();
                    // The parent block is its own block function: `frame.push(true)`.
                    stack.enter_block_owner();
                    stack.push_isolated_frame();
                    stack.mark_top_frame(crate::renderer::FrameRole::Block, Vec::new());
                    state.block_function_depth += 1;
                    state.push_lex_macros(false);
                    let s = render_children_async(env, state, &body_to_render, stack).await;
                    state.pop_lex_macros();
                    state.block_function_depth -= 1;
                    stack.pop_frame();
                    stack.leave_block_owner();
                    state.defining_template = prev_defining;
                    state.defining_path = prev_defining_path;
                    let s = s?;
                    state.super_context = prev;
                    return Ok(mark_safe(s));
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
                    return Ok(mark_safe(s));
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
                    return Ok(mark_safe(s));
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
                    return f(&arg_vals, &kw_vals).await.map(|mut v| {
                        crate::value::tag_refs(&mut v);
                        v
                    });
                }
                if let Some(f) = env.custom_globals.get(name) {
                    return f(&arg_vals, &kw_vals).map(|mut v| {
                        crate::value::tag_refs(&mut v);
                        v
                    });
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
                        return Ok(mark_safe(s));
                    }
                }
            }
            let mut joiner_checked_callee: Option<Value> = None;
            if !state.joiners.is_empty() && !matches!(callee.as_ref(), Expr::Variable(_)) {
                // Method calls above may already have evaluated their base. Only evaluate
                // indirect callees that have not been evaluated by those branches.
                let repeated = matches!(callee.as_ref(), Expr::GetAttr { attr, .. }
                    if attr == "test"
                        || (matches!(attr.as_str(), "next" | "reset") && kw_vals.is_empty()));
                if !repeated {
                    let member = matches!(callee.as_ref(), Expr::GetAttr { .. })
                        || matches!(callee.as_ref(), Expr::GetItem { index, .. }
                            if !matches!(index.as_ref(), Expr::Slice { .. }));
                    if member {
                        // Evaluate the receiver once. Evaluating the callee itself would
                        // run a call in the receiver (`j().concat`) and then run it again.
                        if let Some((base, attr, key_expr)) =
                            crate::js_methods::member_call_target_async(env, state, callee, stack).await?
                        {
                            let recv = match method_base.take() {
                                Some(v) => v,
                                None => eval_to_value_async(env, state, base, stack).await?,
                            };
                            let name = match attr {
                                Some(name) => name,
                                None => {
                                    if let Some(prepared) = prepared_member.clone() {
                                        // Already evaluated during member-call preparation.
                                        prepared
                                    } else {
                                        let key = eval_to_value_async(env, state, key_expr.unwrap(), stack).await?;
                                        crate::js_methods::member_key_name(&key)
                                    }
                                }
                            };
                            if let Some(result) = crate::globals::joiner_member_call(state, &recv, &name) {
                                return Ok(result);
                            }
                            // Namespace exports can also refer to joiner instances.
                            if let Some(v) = pre_evaluated_callee.as_ref() {
                                if let Some(result) = crate::globals::call_joiner(state, v) {
                                    return Ok(result);
                                }
                            }
                            method_base = Some(recv);
                            prepared_member = Some(name);
                        }
                    } else {
                        let v = match pre_evaluated_callee.clone() {
                            Some(v) => v,
                            None => eval_to_value_async(env, state, callee, stack).await?,
                        };
                        if let Some(result) = crate::globals::call_joiner(state, &v) {
                            return Ok(result);
                        }
                        // Reuse this value below so a stateful callee is not evaluated twice.
                        joiner_checked_callee = Some(v);
                    }
                }
            }
            if !matches!(callee.as_ref(), Expr::Variable(_)) {
                let callee_val = match joiner_checked_callee.or(pre_evaluated_callee) {
                    Some(v) => v,
                    None => eval_to_value_async(env, state, callee, stack).await?,
                };
                if let Some(mref) = state.macro_ref(&callee_val) {
                    // Arguments were already evaluated above; do not evaluate them again.
                    let s = call_macro_ref_values_async(env, state, mref, &arg_vals, &kw_vals, stack).await?;
                    return Ok(mark_safe(s));
                }
            }
            let member_target = if let Some(name) = prepared_member {
                let base = match callee.as_ref() {
                    Expr::GetAttr { base, .. } | Expr::GetItem { base, .. } => base.as_ref(),
                    _ => callee.as_ref(),
                };
                Some((base, Some(name), None))
            } else {
                crate::js_methods::member_call_target_async(env, state, callee, stack).await?
            };
            if let Some((base, attr, key_expr)) = member_target {
                let recv = match method_base {
                    Some(v) => v,
                    None => eval_to_value_async(env, state, base, stack).await?,
                };
                let name = match attr {
                    Some(name) => name,
                    None => {
                        let key = eval_to_value_async(env, state, key_expr.unwrap(), stack).await?;
                        crate::js_methods::member_key_name(&key)
                    }
                };
                let mut call_args = arg_vals;
                crate::render_common::append_filter_kwargs(&mut call_args, kw_vals);
                if let Some(result) =
                    crate::js_methods::call_value_method(state, &recv, &name, &call_args)
                {
                    return result;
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
                    if let Some(v) = crate::filters::utf16_filter(name, input_v.as_ref()) {
                        return Ok(v);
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
                            return Ok(
                                match crate::filters::value_length_nullable(input_v.as_ref()) {
                                    Some(n) => serde_json::json!(n),
                                    None => crate::value::undefined_value(),
                                },
                            );
                        }
                        "capitalize" => {
                            crate::filters::check_chain_filter_input(
                                "capitalize",
                                input_v.as_ref(),
                            )?;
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
                        "length" => return Ok(json!(crate::filters::str_utf16_len(s))),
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
                return af(&input_v, &arg_vals).await.map(|mut v| {
                    crate::value::tag_refs(&mut v);
                    v
                });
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
            crate::filters::apply_filter_tagged(env, state.rng(), name, &input_v, &arg_vals)
        }
        Expr::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(eval_to_value_async(env, state, it, stack).await?);
            }
            let mut v = crate::value::checked_literal(Value::Array(out))?;
            crate::value::tag_new_ref(&mut v);
            Ok(v)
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
            let mut v = crate::value::checked_literal(Value::Object(m))?;
            crate::value::tag_new_ref(&mut v);
            Ok(v)
        }
        Expr::RegexLiteral { pattern, flags } => {
            crate::js_regex::literal_value(state, pattern, flags)
        }
    }
}

fn skip_namespace_root(state: &RenderState<'_>, root_name: &str) -> bool {
    state.macro_namespaces.contains_key(root_name)
        || state.macro_namespace_values.contains_key(root_name)
}

/// Returns true if the output expression can be rendered synchronously by
/// [try_eval_output_expr_sync].
fn output_expr_is_sync(
    env: &Environment,
    state: &RenderState<'_>,
    e: &Expr,
    stack: &CtxStack,
) -> Result<bool> {
    Ok(match e {
        Expr::Literal(_) | Expr::Variable(_) => true,
        Expr::GetAttr { .. } => {
            resolve_plain_value_or_attr_chain_ref(env, stack, e, |r| skip_namespace_root(state, r))?
                .is_some()
        }
        Expr::Filter { args, kwargs, .. } if args.is_empty() && kwargs.is_empty() => {
            if filter_chain_has_async_override(env, e) {
                false
            } else if let Some((chain, leaf)) =
                crate::render_common::peel_builtin_filter_chain_small(e, &env.custom_filters)
            {
                resolve_plain_value_or_attr_chain_ref(env, stack, leaf, |r| {
                    skip_namespace_root(state, r)
                })?
                .is_some()
                    || matches!(leaf, Expr::Literal(Value::String(_)))
                    || (chain.as_slice() == ["length"]
                        && matches!(leaf, Expr::Literal(Value::Array(_))))
            } else {
                false
            }
        }
        _ => expr_is_pure_sync_pub(env, e),
    })
}

/// Appends an output expression that [output_expr_is_sync] accepted.
fn eval_output_expr_sync(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match e {
        Expr::Literal(v) => {
            crate::render_common::push_output_value(env, out, v, env.autoescape)?;
            Ok(())
        }
        Expr::Variable(name) => {
            let v = env.resolve_variable_ref(stack, name)?;
            crate::render_common::push_output_value(env, out, v.as_ref(), env.autoescape)?;
            Ok(())
        }
        Expr::GetAttr { .. } => {
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, e, |r| {
                skip_namespace_root(state, r)
            })? {
                crate::render_common::push_output_value(env, out, v.as_ref(), env.autoescape)?;
            }
            Ok(())
        }
        Expr::Filter { .. } => {
            let (chain, leaf) =
                crate::render_common::peel_builtin_filter_chain_small(e, &env.custom_filters)
                    .expect("validated by output_expr_is_sync");
            let rev_names = chain.as_slice();
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, leaf, |r| {
                skip_namespace_root(state, r)
            })? {
                if rev_names.len() > 1 && rev_names.last() == Some(&"length") {
                    // Preserve the async renderer's UTF-16 length semantics for filter chains.
                    let value = apply_builtin_filter_chain_on_cow_value(v, rev_names)?;
                    crate::render_common::push_output_value(env, out, &value, env.autoescape)?;
                    return Ok(());
                }
                return crate::render_common::push_builtin_filter_chain_output(
                    out,
                    v.as_ref(),
                    rev_names,
                    env.autoescape,
                );
            }
            match leaf {
                Expr::Literal(lit @ Value::String(_)) => {
                    crate::render_common::push_builtin_filter_chain_output(
                        out,
                        lit,
                        rev_names,
                        env.autoescape,
                    )
                }
                Expr::Literal(Value::Array(a)) => {
                    use std::fmt::Write;
                    let _ = write!(out, "{}", a.len());
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        _ => {
            let v = eval_pure_sync(env, state, e, stack)?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
            Ok(())
        }
    }
}

/// Renders every expression of an output node inline when all of them can be
/// resolved synchronously. Returns false (leaving the output untouched) when any
/// expression needs the general async path.
pub(super) fn try_render_output_sync(
    env: &Environment,
    state: &mut RenderState<'_>,
    exprs: &[Expr],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<bool> {
    // Validate first so a partially written output is never duplicated by the fallback.
    for e in exprs {
        if !output_expr_is_sync(env, state, e, stack)? {
            return Ok(false);
        }
    }
    for e in exprs {
        eval_output_expr_sync(env, state, e, stack, out)?;
    }
    Ok(true)
}

/// Evaluates `e` for output, appending directly into `out` (no intermediate `String`).
pub(super) fn eval_for_output_into_async<'a>(
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    e: &'a Expr,
    stack: &'a mut CtxStack,
    out: &'a mut String,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'a>> {
    crate::stack_guard::grow_future(Box::pin(eval_for_output_into_inner(env, state, e, stack, out)))
}

async fn eval_for_output_into_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match e {
        Expr::Literal(v) => {
            crate::render_common::push_output_value(env, out, v, env.autoescape)?;
            Ok(())
        }
        Expr::Variable(name) => {
            let v = env.resolve_variable_ref(stack, name)?;
            crate::render_common::push_output_value(env, out, v.as_ref(), env.autoescape)?;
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
                                crate::render_common::push_output_value(
                                    env,
                                    out,
                                    &val,
                                    env.autoescape,
                                )?;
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
                                        let s = crate::filters::str_utf16_len(&current).to_string();
                                        if env.autoescape {
                                            crate::filters::push_escaped_html(out, &s);
                                        } else {
                                            out.push_str(&s);
                                        }
                                        return Ok(());
                                    }
                                    _ => unreachable!(),
                                }
                            }
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &current);
                            } else {
                                out.push_str(&current);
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
                    if let Some(v) = crate::filters::utf16_filter(name, input_v.as_ref()) {
                        crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                        return Ok(());
                    }
                    match name.as_str() {
                        "upper" => {
                            let s =
                                crate::filters::case_filter_input(input_v.as_ref()).to_uppercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &s);
                            } else {
                                out.push_str(&s);
                            }
                            return Ok(());
                        }
                        "lower" => {
                            let s =
                                crate::filters::case_filter_input(input_v.as_ref()).to_lowercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &s);
                            } else {
                                out.push_str(&s);
                            }
                            return Ok(());
                        }
                        "length" => {
                            use std::fmt::Write;
                            let _ =
                                write!(out, "{}", crate::filters::value_length(input_v.as_ref()));
                            return Ok(());
                        }
                        "capitalize" => {
                            let v = crate::filters::chain_capitalize_like_builtin(input_v.as_ref());
                            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                            return Ok(());
                        }
                        "trim" => {
                            let v = crate::filters::chain_trim_like_builtin(input_v.as_ref());
                            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                            return Ok(());
                        }
                        "title" => {
                            let v = crate::filters::filter_title(input_v.as_ref());
                            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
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
                                out.push_str(&r);
                            }
                            return Ok(());
                        }
                        "lower" => {
                            let r = s.to_lowercase();
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &r);
                            } else {
                                out.push_str(&r);
                            }
                            return Ok(());
                        }
                        "length" => {
                            use std::fmt::Write;
                            let _ = write!(out, "{}", crate::filters::str_utf16_len(s));
                            return Ok(());
                        }
                        "capitalize" => {
                            let r = crate::filters::capitalize_string_slice(s);
                            if env.autoescape {
                                crate::filters::push_escaped_html(out, &r);
                            } else {
                                out.push_str(&r);
                            }
                            return Ok(());
                        }
                        "trim" => {
                            let v =
                                crate::filters::chain_trim_like_builtin(&Value::String(s.clone()));
                            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                            return Ok(());
                        }
                        "title" => {
                            let v = crate::filters::filter_title(&Value::String(s.clone()));
                            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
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
            if expr_is_pure_sync_pub(env, e) {
                let v = eval_pure_sync(env, state, e, stack)?;
                crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                return Ok(());
            }
            let v = eval_to_value_async(env, state, e, stack).await?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
            Ok(())
        }
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            // Macro output is marked safe, so render it straight into the output
            // instead of building an intermediate String and SafeString wrapper.
            if let Expr::Variable(name) = callee.as_ref() {
                if let Some(mref) = crate::renderer::bound_macro_ref(env, state, stack, name) {
                    {
                        let rendered = call_macro_ref_async(env, state, mref, args, kwargs, stack).await?;
                        crate::value::push_value_for_output(out, &crate::value::mark_safe(rendered), env.autoescape);
                        return Ok(());
                    }
                }
                if let Some(mdef) = state.lookup_macro(name).cloned().filter(|_| !crate::renderer::bound_to_non_macro(state, stack, name)) {
                    return render_macro_call_bindings_into_async(
                        env,
                        state,
                        mdef.as_ref(),
                        args,
                        kwargs,
                        stack,
                        None,
                        out,
                    )
                    .await;
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if let Expr::Variable(ns) = base.as_ref() {
                    if let Some(mdef) = state.lookup_namespaced_macro(ns, attr).cloned() {
                        let mc = state.macro_namespace_values.get(ns).cloned();
                        return render_macro_call_bindings_into_async(
                            env,
                            state,
                            mdef.as_ref(),
                            args,
                            kwargs,
                            stack,
                            mc.as_ref(),
                            out,
                        )
                        .await;
                    }
                }
            }
            if expr_is_pure_sync_pub(env, e) {
                let v = eval_pure_sync(env, state, e, stack)?;
                crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                return Ok(());
            }
            let v = eval_to_value_async(env, state, e, stack).await?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
            Ok(())
        }
        _ => {
            if expr_is_pure_sync_pub(env, e) {
                let v = eval_pure_sync(env, state, e, stack)?;
                crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
                return Ok(());
            }
            let v = eval_to_value_async(env, state, e, stack).await?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
            Ok(())
        }
    }
}

pub(super) async fn render_lifted_super_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    block_name: &str,
    layer: usize,
    stack: &mut CtxStack,
) -> Result<Option<String>> {
    let out = Box::pin(render_parent_block_async(
        env, state, block_name, layer, stack,
    ))
    .await?;
    Ok(Some(out))
}

async fn render_parent_block_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    block_name: &str,
    layer: usize,
    stack: &mut CtxStack,
) -> Result<String> {
    let (body_to_render, next) = {
        let chains = state.block_chains.as_ref().ok_or_else(|| {
            RunjucksError::new(format!("no super block available for \"{block_name}\""))
        })?;
        let chain = chains.get(block_name).ok_or_else(|| {
            RunjucksError::new(format!("no super block available for \"{block_name}\""))
        })?;
        let next = layer + 1;
        if next >= chain.len() {
            return Err(RunjucksError::new(format!(
                "no super block available for \"{block_name}\""
            )));
        }
        (chain[next].clone(), next)
    };
    let nested = state.block_layer_nested(block_name, next, 0);
    let prev = state.super_context.replace((block_name.to_string(), next));
    let owner = state.block_owner(block_name, next);
    let prev_defining = std::mem::replace(&mut state.defining_template, owner);
    let prev_defining_path = state.defining_path.take();
    stack.enter_block_owner();
    stack.push_isolated_frame();
    stack.isolated_write_frames.push(stack.frames.len() - 1);
    stack.mark_top_frame(crate::renderer::FrameRole::Block, Vec::new());
    state.block_function_depth += 1;
    state.push_lex_macros(false);
    state.super_visible.push(if nested { 0 } else { 1 });
    let lifted = if !nested && crate::renderer::nodes_contain_super(&body_to_render) {
        Box::pin(render_lifted_super_async(
            env, state, block_name, next, stack,
        ))
        .await
    } else {
        Ok(None)
    };
    let res = match lifted {
        Ok(lifted) => {
            state.lifted_super.push(lifted);
            let res = render_children_async(env, state, &body_to_render, stack).await;
            state.lifted_super.pop();
            res
        }
        Err(e) => Err(e),
    };
    state.super_visible.pop();
    state.pop_lex_macros();
    state.block_function_depth -= 1;
    stack.isolated_write_frames.pop();
    stack.pop_frame();
    stack.leave_block_owner();
    state.defining_template = prev_defining;
    state.defining_path = prev_defining_path;
    state.super_context = prev;
    res
}

/// Evaluates macro call arguments as bindings and renders the macro into the output.
#[allow(clippy::too_many_arguments)]
async fn render_macro_call_bindings_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    mdef: &crate::ast::MacroDef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    module_closure: Option<&std::collections::HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    use super::macros::render_macro_body_bindings_into_async;
    if kwargs.is_empty() && args.len() <= 3 {
        match args {
            [] => {
                return render_macro_body_bindings_into_async(
                    env,
                    state,
                    mdef,
                    &[],
                    &[],
                    stack,
                    module_closure,
                    out,
                )
                .await;
            }
            [a0] => {
                let arg_vals = [eval_to_binding_async(env, state, a0, stack).await?];
                return render_macro_body_bindings_into_async(
                    env,
                    state,
                    mdef,
                    &arg_vals,
                    &[],
                    stack,
                    module_closure,
                    out,
                )
                .await;
            }
            [a0, a1] => {
                let arg_vals = [
                    eval_to_binding_async(env, state, a0, stack).await?,
                    eval_to_binding_async(env, state, a1, stack).await?,
                ];
                return render_macro_body_bindings_into_async(
                    env,
                    state,
                    mdef,
                    &arg_vals,
                    &[],
                    stack,
                    module_closure,
                    out,
                )
                .await;
            }
            [a0, a1, a2] => {
                let arg_vals = [
                    eval_to_binding_async(env, state, a0, stack).await?,
                    eval_to_binding_async(env, state, a1, stack).await?,
                    eval_to_binding_async(env, state, a2, stack).await?,
                ];
                return render_macro_body_bindings_into_async(
                    env,
                    state,
                    mdef,
                    &arg_vals,
                    &[],
                    stack,
                    module_closure,
                    out,
                )
                .await;
            }
            _ => {}
        }
    }
    let mut arg_vals = Vec::with_capacity(args.len());
    for a in args {
        arg_vals.push(eval_to_binding_async(env, state, a, stack).await?);
    }
    let mut kw_vals = Vec::with_capacity(kwargs.len());
    for (k, e) in kwargs {
        kw_vals.push((
            k.as_str(),
            eval_to_binding_async(env, state, e, stack).await?,
        ));
    }
    render_macro_body_bindings_into_async(
        env,
        state,
        mdef,
        &arg_vals,
        &kw_vals,
        stack,
        module_closure,
        out,
    )
    .await
}

/// Calls a macro reference value (async). Arguments are evaluated in the caller's scope.
pub(super) async fn call_macro_ref_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: crate::renderer::MacroRef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
) -> Result<String> {
    let mark = state.context_publications.len();
    let res = call_macro_ref_async_inner(env, state, mref, args, kwargs, stack).await;
    if state.context_publications.len() > mark {
        crate::renderer::replay_context_publications(state, stack, mark);
    }
    res
}

async fn call_macro_ref_async_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: crate::renderer::MacroRef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
) -> Result<String> {
    let mut arg_vals = Vec::with_capacity(args.len());
    for a in args {
        arg_vals.push(eval_to_shared_value_async(env, state, a, stack).await?);
    }
    let mut kw_vals = Vec::with_capacity(kwargs.len());
    for (k, e) in kwargs {
        kw_vals.push((
            k.clone(),
            crate::renderer::Binding::Owned(eval_to_shared_value_async(env, state, e, stack).await?),
        ));
    }
    let arg_vals: Vec<crate::renderer::Binding> = arg_vals
        .into_iter()
        .map(crate::renderer::Binding::Owned)
        .collect();
    let kw_vals: Vec<(&str, crate::renderer::Binding)> = kw_vals
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    if let Some(module) = mref.module.clone() {
        let mut module_stack = crate::renderer::enter_module_scope(state, stack, &module);
        let res = super::macros::render_macro_body_bindings_async(
            env,
            state,
            mref.def.as_ref(),
            &arg_vals,
            &kw_vals,
            &mut module_stack,
            None,
        )
        .await;
        crate::renderer::leave_module_scope(state);
        res
    } else if let Some(defining) = crate::renderer::local_macro_defining_scope(state, &mref) {
        // A local macro passed into an imported module runs in its defining scope.
        let previous = crate::renderer::enter_defining_scope(state, &defining);
        let mut body_stack = defining.stack.clone();
        let res = super::macros::render_macro_body_bindings_async(
            env,
            state,
            mref.def.as_ref(),
            &arg_vals,
            &kw_vals,
            &mut body_stack,
            None,
        )
        .await;
        crate::renderer::leave_defining_scope(state, previous);
        res
    } else {
        super::macros::render_macro_body_bindings_async(
            env,
            state,
            mref.def.as_ref(),
            &arg_vals,
            &kw_vals,
            stack,
            None,
        )
        .await
    }
}

/// Calls a macro reference value (async) with arguments already evaluated in the caller's scope.
pub(super) async fn call_macro_ref_values_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: crate::renderer::MacroRef,
    arg_vals: &[Value],
    kw_vals: &[(String, Value)],
    stack: &mut CtxStack,
) -> Result<String> {
    let mark = state.context_publications.len();
    let res = call_macro_ref_values_async_inner(env, state, mref, arg_vals, kw_vals, stack).await;
    if state.context_publications.len() > mark {
        crate::renderer::replay_context_publications(state, stack, mark);
    }
    res
}

async fn call_macro_ref_values_async_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: crate::renderer::MacroRef,
    arg_vals: &[Value],
    kw_vals: &[(String, Value)],
    stack: &mut CtxStack,
) -> Result<String> {
    if let Some(module) = mref.module.clone() {
        let mut module_stack = crate::renderer::enter_module_scope(state, stack, &module);
        let res = super::macros::render_macro_body_async(
            env,
            state,
            mref.def.as_ref(),
            arg_vals,
            kw_vals,
            &mut module_stack,
            None,
        )
        .await;
        crate::renderer::leave_module_scope(state);
        res
    } else if let Some(defining) = crate::renderer::local_macro_defining_scope(state, &mref) {
        // A local macro passed into an imported module runs in its defining scope.
        let previous = crate::renderer::enter_defining_scope(state, &defining);
        let mut body_stack = defining.stack.clone();
        let res = super::macros::render_macro_body_async(
            env,
            state,
            mref.def.as_ref(),
            arg_vals,
            kw_vals,
            &mut body_stack,
            None,
        )
        .await;
        crate::renderer::leave_defining_scope(state, previous);
        res
    } else {
        super::macros::render_macro_body_async(
            env,
            state,
            mref.def.as_ref(),
            arg_vals,
            kw_vals,
            stack,
            None,
        )
        .await
    }
}
