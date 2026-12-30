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
    render_loop_async_into(
        env, state, vars, iter_expr, body, else_body, stack, out, false,
    )
    .await
}

pub(super) async fn render_loop_async_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    vars: &ForVars,
    iter_expr: &Expr,
    body: &[Node],
    else_body: Option<&[Node]>,
    stack: &mut CtxStack,
    out: &mut String,
    async_loop: bool,
) -> Result<()> {
    if !async_loop {
        if let (ForVars::Single(x), Expr::Variable(var_name)) = (vars, iter_expr) {
            let lazy_loop_shadows_root =
                var_name == "loop" && !stack.loop_stack.is_empty() && stack.active_loop().is_some();
            if let (false, Some(Binding::RootKey { root, key })) =
                (lazy_loop_shadows_root, stack.get_binding(var_name))
            {
                if let Some(Value::Array(items)) = root.get(key.as_ref()) {
                    let len = items.len();
                    if len == 0 {
                        stack.stale_loop_lens.insert(iter_expr as *const Expr as usize, 0);
                        return if let Some(eb) = else_body {
                            // The else body keeps the enclosing loop's metadata, but its
                            // assignments stay local like any other loop body.
                            stack.push_frame();
                            stack.push_loop_else_scope();
                            let res = render_children_into_async(env, state, eb, stack, out).await;
                            stack.pop_loop_frame();
                            stack.pop_frame();
                            res
                        } else {
                            Ok(())
                        };
                    }
                    stack.push_frame_with_capacity(1);
                    out.reserve(len.saturating_mul(16));
                    stack.stale_loop_lens.insert(iter_expr as *const Expr as usize, len);
                    stack.push_loop_frame(len);
                    stack.note_loop_targets(vars);
                    let mut res = Ok(());
                    for i in 0..len {
                        stack.set_loop_index(i);
                        stack.set_local_root_array_elem(x, &root, &key, i);
                        if x == "loop" {
                            if let Some(Value::Array(items)) = root.get(key.as_ref()) {
                                if let Some(item) = items.get(i) {
                                    stack.push_loop_alias(item.clone());
                                }
                            }
                        }
                        if let Err(e) = stack.apply_loop_metadata() {
                            res = Err(e);
                            break;
                        }
                        if x == "loop" {
                            stack.sync_loop_alias_from_binding();
                        }
                        if let Err(e) =
                            render_children_into_async(env, state, body, stack, out).await
                        {
                            res = Err(e);
                            break;
                        }
                    }
                    stack.pop_loop_frame();
                    stack.pop_frame();
                    return res;
                }
            }
        }
    }

    let value = eval_to_value_async(env, state, iter_expr, stack).await?;
    let plan = if async_loop {
        crate::render_common::plan_async_loop(value, vars, else_body.is_some())?
    } else {
        crate::render_common::plan_for_loop(value, vars)?
    };
    if async_loop {
        crate::renderer::write_back_async_unpack_mutation(stack, iter_expr, vars);
    }
    match plan {
        crate::render_common::LoopSource::Error => Err(crate::errors::RunjucksError::new(
            "Cannot read properties of null (reading 'length')",
        )),
        crate::render_common::LoopSource::Empty { run_else, stale_len } => {
            let key = iter_expr as *const Expr as usize;
            let mut run_else = run_else;
            if stale_len {
                if let Some(prev) = stack.stale_loop_lens.get(&key).copied() {
                    if prev != 0 {
                        run_else = false;
                    }
                }
            } else {
                stack.stale_loop_lens.insert(key, 0);
            }
            if run_else {
                if let Some(eb) = else_body {
                    // The else body keeps the enclosing loop's metadata, but its
                    // assignments stay local like any other loop body.
                    stack.push_frame();
                    stack.push_loop_else_scope();
                    let res = render_children_into_async(env, state, eb, stack, out).await;
                    stack.pop_loop_frame();
                    stack.pop_frame();
                    return res;
                }
            }
            Ok(())
        }
        crate::render_common::LoopSource::Rows { items, raw_len } => {
            let len = items.len();
            stack.stale_loop_lens.insert(iter_expr as *const Expr as usize, len);
            stack.push_frame();
            out.reserve(len.saturating_mul(16));
            stack.push_loop_frame(len);
            stack.note_loop_targets(vars);
            stack.set_loop_raw_len(raw_len);
            let mut res = Ok(());
            for (i, item) in items.into_iter().enumerate() {
                stack.set_loop_index(i);
                crate::renderer::bind_loop_vars(stack, vars, item);
                if let Err(e) = stack.apply_loop_metadata() {
                    res = Err(e);
                    break;
                }
                if matches!(vars, ForVars::Single(_)) {
                    stack.sync_loop_alias_from_binding();
                }
                if let Err(e) = render_children_into_async(env, state, body, stack, out).await {
                    res = Err(e);
                    break;
                }
            }
            stack.pop_loop_frame();
            stack.pop_frame();
            res
        }
        crate::render_common::LoopSource::Pairs {
            pairs,
            run_else_after,
        } => {
            let len = pairs.len();
            stack.stale_loop_lens.insert(iter_expr as *const Expr as usize, len);
            stack.push_frame();
            out.reserve(len.saturating_mul(16));
            stack.push_loop_frame(len);
            stack.note_loop_targets(vars);
            let mut res = Ok(());
            for (i, (k, v)) in pairs.into_iter().enumerate() {
                stack.set_loop_index(i);
                crate::renderer::bind_loop_pair(stack, vars, k, v);
                if let Err(e) = stack.apply_loop_metadata() {
                    res = Err(e);
                    break;
                }
                stack.sync_loop_alias_from_binding();
                if let Err(e) = render_children_into_async(env, state, body, stack, out).await {
                    res = Err(e);
                    break;
                }
            }
            stack.pop_loop_frame();
            if res.is_ok() && run_else_after {
                if let Some(eb) = else_body {
                    res = render_children_into_async(env, state, eb, stack, out).await;
                }
            }
            stack.pop_frame();
            res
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
