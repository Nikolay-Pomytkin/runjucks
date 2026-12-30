//! Async loop and switch rendering.

use crate::ast::{Expr, ForVars, Node, SwitchCase};
use crate::environment::Environment;
use crate::errors::Result;
use crate::render_common::{
    iterable_empty, iterable_from_value, resolve_plain_value_or_attr_chain_ref, Iterable,
};
use crate::renderer::{Binding, CtxStack, RenderState};
use serde_json::Value;
use std::borrow::Cow;
use std::sync::Arc;

use super::eval::eval_to_value_async;
use super::nodes::render_children_into_async;

pub(super) async fn render_for_async_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    vars: &ForVars,
    iter_expr: &Expr,
    body: &[Node],
    else_body: Option<&[Node]>,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    // Zero-copy fast path: iterating a root context array binds each element by
    // (root, key, index) instead of deep-cloning the array and every element.
    if let (ForVars::Single(x), Expr::Variable(var_name)) = (vars, iter_expr) {
        // An active lazy loop (the metadata object) shadows a root binding named loop.
        let lazy_loop_shadows_root =
            var_name == "loop" && !stack.loop_stack.is_empty() && stack.active_loop().is_some();
        if let (false, Some(Binding::RootKey { root, key })) =
            (lazy_loop_shadows_root, stack.get_binding(var_name))
        {
            if let Some(Value::Array(items)) = root.get(key.as_ref()) {
                let len = items.len();
                if len == 0 {
                    return if let Some(eb) = else_body {
                        // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                        stack.push_frame();
                        let res = render_children_into_async(env, state, eb, stack, out).await;
                        stack.pop_frame();
                        res
                    } else {
                        Ok(())
                    };
                }
                stack.push_frame_with_capacity(1);
                out.reserve(len.saturating_mul(16));
                stack.push_loop_frame(len);
                stack.mark_top_frame_loop(vars);
                for i in 0..len {
                    stack.set_loop_index(i);
                    stack.set_local_root_array_elem(x, &root, &key, i);
                    crate::renderer::register_loop_binding(
                        env, state, stack, x, iter_expr, i, None,
                    );
                    render_children_into_async(env, state, body, stack, out).await?;
                }
                stack.pop_loop_frame();
                stack.pop_frame();
                return Ok(());
            }
        }
    }

    let shared = super::eval::eval_to_shared_value_async(env, state, iter_expr, stack).await?;
    match Arc::try_unwrap(shared) {
        Ok(v) => {
            let it = iterable_from_value(v);
            if iterable_empty(&it) {
                return if let Some(eb) = else_body {
                    // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                    stack.push_frame();
                    let res = render_children_into_async(env, state, eb, stack, out).await;
                    stack.pop_frame();
                    res
                } else {
                    Ok(())
                };
            }

            stack.push_frame();

            match (vars, it) {
                (ForVars::Single(x), Iterable::Rows(items)) => {
                    let len = items.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    stack.mark_top_frame_loop(vars);
                    for (i, item) in items.into_iter().enumerate() {
                        stack.set_loop_index(i);
                        stack.set_local(x, item);
                        crate::renderer::register_loop_binding(
                            env, state, stack, x, iter_expr, i, None,
                        );
                        render_children_into_async(env, state, body, stack, out).await?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Iterable::Rows(rows)) if names.len() >= 2 => {
                    let len = rows.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    stack.mark_top_frame_loop(vars);
                    for (i, row) in rows.into_iter().enumerate() {
                        stack.set_loop_index(i);
                        if let Value::Array(cols) = row {
                            for (u, name) in names.iter().enumerate() {
                                let cell = cols.get(u).cloned().unwrap_or(Value::Null);
                                stack.set_local(name, cell);
                                if let Some(source) = cols.get(u) {
                                    crate::renderer:: register_loop_cell_binding(
                                        env, state, stack, name, iter_expr, i, u, source,
                                    );
                                }
                            }
                        } else {
                            for name in names {
                                stack.set_local(name, Value::Null);
                            }
                        }
                        render_children_into_async(env, state, body, stack, out).await?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Iterable::Pairs(pairs)) if names.len() == 2 => {
                    let len = pairs.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    stack.mark_top_frame_loop(vars);
                    for (i, (k, v)) in pairs.into_iter().enumerate() {
                        stack.set_loop_index(i);
                        stack.set_local(&names[0], Value::String(k));
                        let pair_key = match stack.get_ref(&names[0]) {
                            Some(Value::String(pk)) => pk.clone(),
                            _ => String::new(),
                        };
                        stack.set_local(&names[1], v);
                        crate::renderer::register_loop_binding(
                            env,
                            state,
                            stack,
                            &names[1],
                            iter_expr,
                            i,
                            Some(&pair_key),
                        );
                        render_children_into_async(env, state, body, stack, out).await?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Single(_), _) | (ForVars::Multi(_), _) => {
                    stack.pop_frame();
                    return if let Some(eb) = else_body {
                        // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                        stack.push_frame();
                        let res = render_children_into_async(env, state, eb, stack, out).await;
                        stack.pop_frame();
                        res
                    } else {
                        Ok(())
                    };
                }
            }

            stack.pop_frame();
            Ok(())
        }
        Err(arc_v) => {
            // The iterable is still shared with a context binding: bind array
            // elements by index instead of cloning them.
            let empty = match arc_v.as_ref() {
                Value::Array(a) => a.is_empty(),
                Value::Object(o) => o.is_empty(),
                _ => true,
            };
            if empty {
                return if let Some(eb) = else_body {
                    // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                    stack.push_frame();
                    let res = render_children_into_async(env, state, eb, stack, out).await;
                    stack.pop_frame();
                    res
                } else {
                    Ok(())
                };
            }

            stack.push_frame();

            match (vars, arc_v.as_ref()) {
                (ForVars::Single(x), Value::Array(items)) => {
                    let len = items.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    stack.mark_top_frame_loop(vars);
                    for i in 0..len {
                        stack.set_loop_index(i);
                        stack.set_local_array_elem(x, &arc_v, i);
                        crate::renderer::register_loop_binding(
                            env, state, stack, x, iter_expr, i, None,
                        );
                        render_children_into_async(env, state, body, stack, out).await?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Value::Array(rows)) if names.len() >= 2 => {
                    let len = rows.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    stack.mark_top_frame_loop(vars);
                    for (i, row) in rows.iter().enumerate() {
                        stack.set_loop_index(i);
                        if let Value::Array(cols) = row {
                            for (u, name) in names.iter().enumerate() {
                                let cell = cols.get(u).cloned().unwrap_or(Value::Null);
                                stack.set_local(name, cell);
                                if let Some(source) = cols.get(u) {
                                    crate::renderer:: register_loop_cell_binding(
                                        env, state, stack, name, iter_expr, i, u, source,
                                    );
                                }
                            }
                        } else {
                            for name in names {
                                stack.set_local(name, Value::Null);
                            }
                        }
                        render_children_into_async(env, state, body, stack, out).await?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Value::Object(obj)) if names.len() == 2 => {
                    let len = obj.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    stack.mark_top_frame_loop(vars);
                    if !crate::render_common::object_has_js_array_index_key(obj) {
                        for (i, (k, v)) in obj.iter().enumerate() {
                            stack.set_loop_index(i);
                            stack.set_local(&names[0], Value::String(k.clone()));
                            stack.set_local(&names[1], v.clone());
                            crate::renderer::register_loop_binding(
                                env,
                                state,
                                stack,
                                &names[1],
                                iter_expr,
                                i,
                                Some(k),
                            );
                            render_children_into_async(env, state, body, stack, out).await?;
                        }
                    } else {
                        let keys = crate::render_common::js_ordered_object_keys(obj);
                        for (i, k) in keys.into_iter().enumerate() {
                            stack.set_loop_index(i);
                            let v = obj.get(k).cloned().unwrap_or(Value::Null);
                            stack.set_local(&names[0], Value::String(k.to_string()));
                            stack.set_local(&names[1], v);
                            crate::renderer::register_loop_binding(
                                env,
                                state,
                                stack,
                                &names[1],
                                iter_expr,
                                i,
                                Some(k),
                            );
                            render_children_into_async(env, state, body, stack, out).await?;
                        }
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Single(_), _) | (ForVars::Multi(_), _) => {
                    stack.pop_frame();
                    return if let Some(eb) = else_body {
                        // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                        stack.push_frame();
                        let res = render_children_into_async(env, state, eb, stack, out).await;
                        stack.pop_frame();
                        res
                    } else {
                        Ok(())
                    };
                }
            }

            stack.pop_frame();
            Ok(())
        }
    }
}

pub(super) async fn render_switch_async_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    disc_expr: &Expr,
    cases: &[SwitchCase],
    default_body: Option<&[Node]>,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let start = {
        let skip_root = |root_name: &str| {
            state.macro_namespaces.contains_key(root_name)
                || state.macro_namespace_values.contains_key(root_name)
        };
        let mut disc = if let Some(v) =
            resolve_plain_value_or_attr_chain_ref(env, stack, disc_expr, skip_root)?
        {
            v
        } else {
            Cow::Owned(eval_to_value_async(env, state, disc_expr, stack).await?)
        };
        let mut start = None;
        for (i, c) in cases.iter().enumerate() {
            let case_val = match &c.cond {
                Expr::Literal(v) => Cow::Borrowed(v),
                _ => {
                    let skip_root = |root_name: &str| {
                        state.macro_namespaces.contains_key(root_name)
                            || state.macro_namespace_values.contains_key(root_name)
                    };
                    if let Some(v) =
                        resolve_plain_value_or_attr_chain_ref(env, stack, &c.cond, skip_root)?
                    {
                        v
                    } else {
                        disc = Cow::Owned(disc.into_owned());
                        Cow::Owned(eval_to_value_async(env, state, &c.cond, stack).await?)
                    }
                }
            };
            if crate::render_common::js_strict_eq(case_val.as_ref(), disc.as_ref()) {
                start = Some(i);
                break;
            }
        }
        start
    };
    if let Some(mut idx) = start {
        loop {
            let body = &cases[idx].body;
            render_children_into_async(env, state, body, stack, out).await?;
            if !body.is_empty() {
                return Ok(());
            }
            idx += 1;
            if idx >= cases.len() {
                break;
            }
        }
    }
    if let Some(db) = default_body {
        render_children_into_async(env, state, db, stack, out).await?;
    }
    Ok(())
}
