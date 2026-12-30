//! Async macro body rendering and `{% extends %}` support.

use crate::ast::{Expr, MacroDef, Node};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::loader::TemplateLoader;
use crate::renderer::{
    collect_blocks_in_root, extends_parent_expr, Binding, CallerFrame, CtxStack, RenderState,
};
use crate::value::undefined_value;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::eval::eval_to_value_async;
use super::nodes::{render_children_async, render_children_into_async};

fn expr_calls_caller(expr: &Expr) -> bool {
    crate::stack_guard::grow(|| expr_calls_caller_deep(expr))
}

fn expr_calls_caller_deep(expr: &Expr) -> bool {
    match expr {
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            // caller() runs the call body and super() runs the parent block; either can
            // execute assignments against the macro's context, so both may mutate it.
            matches!(callee.as_ref(), Expr::Variable(n) if n == "caller" || n == "super")
                || expr_calls_caller(callee)
                || args.iter().any(expr_calls_caller)
                || kwargs.iter().any(|(_, e)| expr_calls_caller(e))
        }
        Expr::Unary { expr, .. } => expr_calls_caller(expr),
        Expr::Binary { left, right, .. } => expr_calls_caller(left) || expr_calls_caller(right),
        Expr::Compare { head, rest } => {
            expr_calls_caller(head) || rest.iter().any(|(_, r)| expr_calls_caller(r))
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_calls_caller(cond)
                || expr_calls_caller(then_expr)
                || else_expr.as_deref().is_some_and(expr_calls_caller)
        }
        Expr::GetAttr { base, .. } => expr_calls_caller(base),
        Expr::GetItem { base, index } => expr_calls_caller(base) || expr_calls_caller(index),
        Expr::Comma(items) => items.iter().any(expr_calls_caller),
        Expr::Slice { start, stop, step } => {
            start.as_deref().is_some_and(expr_calls_caller)
                || stop.as_deref().is_some_and(expr_calls_caller)
                || step.as_deref().is_some_and(expr_calls_caller)
        }
        Expr::Filter {
            input,
            args,
            kwargs,
            ..
        } => {
            expr_calls_caller(input)
                || args.iter().any(expr_calls_caller)
                || kwargs.iter().any(|(_, e)| expr_calls_caller(e))
        }
        Expr::List(items) => items.iter().any(expr_calls_caller),
        Expr::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_calls_caller(k) || expr_calls_caller(v)),
        Expr::Variable(_) | Expr::Literal(_) | Expr::RegexLiteral { .. } => false,
    }
}

fn expr_contains_call(expr: &Expr) -> bool {
    crate::stack_guard::grow(|| expr_contains_call_deep(expr))
}

fn expr_contains_call_deep(expr: &Expr) -> bool {
    match expr {
        Expr::Call { .. } => true,
        Expr::Unary { expr, .. } => expr_contains_call(expr),
        Expr::Binary { left, right, .. } => expr_contains_call(left) || expr_contains_call(right),
        Expr::Compare { head, rest } => {
            expr_contains_call(head) || rest.iter().any(|(_, r)| expr_contains_call(r))
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_contains_call(cond)
                || expr_contains_call(then_expr)
                || else_expr.as_deref().is_some_and(expr_contains_call)
        }
        Expr::GetAttr { base, .. } => expr_contains_call(base),
        Expr::GetItem { base, index } => expr_contains_call(base) || expr_contains_call(index),
        Expr::Comma(items) => items.iter().any(expr_contains_call),
        Expr::Slice { start, stop, step } => {
            start.as_deref().is_some_and(expr_contains_call)
                || stop.as_deref().is_some_and(expr_contains_call)
                || step.as_deref().is_some_and(expr_contains_call)
        }
        Expr::Filter {
            input,
            args,
            kwargs,
            ..
        } => {
            expr_contains_call(input)
                || args.iter().any(expr_contains_call)
                || kwargs.iter().any(|(_, e)| expr_contains_call(e))
        }
        Expr::List(items) => items.iter().any(expr_contains_call),
        Expr::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_contains_call(k) || expr_contains_call(v)),
        Expr::Variable(_) | Expr::Literal(_) | Expr::RegexLiteral { .. } => false,
    }
}

fn nodes_may_mutate_outer(nodes: &[Node]) -> bool {
    crate::stack_guard::grow(|| nodes_may_mutate_outer_deep(nodes))
}

fn nodes_may_mutate_outer_deep(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match node {
        Node::Text(_) | Node::MacroDef(_) => false,
        Node::Output(exprs) => exprs.iter().any(expr_calls_caller),
        Node::Set { .. }
        | Node::Include { .. }
        | Node::Import { .. }
        | Node::FromImport { .. }
        | Node::Extends { .. }
        | Node::CallBlock { .. }
        | Node::ExtensionTag { .. } => true,
        Node::If { branches } | Node::IfAsync { branches } => branches.iter().any(|br| {
            br.cond.as_ref().is_some_and(expr_calls_caller) || nodes_may_mutate_outer(&br.body)
        }),
        Node::Switch {
            expr,
            cases,
            default_body,
        } => {
            expr_calls_caller(expr)
                || cases
                    .iter()
                    .any(|c| expr_calls_caller(&c.cond) || nodes_may_mutate_outer(&c.body))
                || default_body.as_deref().is_some_and(nodes_may_mutate_outer)
        }
        Node::For {
            iter,
            body,
            else_body,
            ..
        }
        | Node::AsyncEach {
            iter,
            body,
            else_body,
            ..
        }
        | Node::AsyncAll {
            iter,
            body,
            else_body,
            ..
        } => {
            expr_calls_caller(iter)
                || nodes_may_mutate_outer(body)
                || else_body.as_deref().is_some_and(nodes_may_mutate_outer)
        }
        // A block can be replaced by a child template's override (possibly containing
        // assignments), so its declared body alone cannot prove the macro is read-only.
        Node::Block { .. } => true,
        Node::Root(body) => nodes_may_mutate_outer(body),
        Node::FilterBlock {
            args, kwargs, body, ..
        } => {
            args.iter().any(expr_calls_caller)
                || kwargs.iter().any(|(_, e)| expr_calls_caller(e))
                || nodes_may_mutate_outer(body)
        }
    })
}

fn nodes_contain_call(nodes: &[Node]) -> bool {
    crate::stack_guard::grow(|| nodes_contain_call_deep(nodes))
}

fn nodes_contain_call_deep(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match node {
        Node::Text(_) | Node::MacroDef(_) => false,
        Node::Output(exprs) => exprs.iter().any(expr_contains_call),
        Node::Set { .. } => true,
        Node::If { branches } | Node::IfAsync { branches } => branches.iter().any(|br| {
            br.cond.as_ref().is_some_and(expr_contains_call) || nodes_contain_call(&br.body)
        }),
        Node::Switch {
            expr,
            cases,
            default_body,
        } => {
            expr_contains_call(expr)
                || cases
                    .iter()
                    .any(|c| expr_contains_call(&c.cond) || nodes_contain_call(&c.body))
                || default_body.as_deref().is_some_and(nodes_contain_call)
        }
        Node::For {
            iter,
            body,
            else_body,
            ..
        }
        | Node::AsyncEach {
            iter,
            body,
            else_body,
            ..
        }
        | Node::AsyncAll {
            iter,
            body,
            else_body,
            ..
        } => {
            expr_contains_call(iter)
                || nodes_contain_call(body)
                || else_body.as_deref().is_some_and(nodes_contain_call)
        }
        Node::Block { body, .. } | Node::Root(body) => nodes_contain_call(body),
        Node::FilterBlock {
            args, kwargs, body, ..
        } => {
            args.iter().any(expr_contains_call)
                || kwargs.iter().any(|(_, e)| expr_contains_call(e))
                || nodes_contain_call(body)
        }
        Node::Include { .. }
        | Node::Import { .. }
        | Node::FromImport { .. }
        | Node::Extends { .. }
        | Node::CallBlock { .. }
        | Node::ExtensionTag { .. } => true,
    })
}

fn any_macro_default_contains_call(state: &RenderState<'_>) -> bool {
    let defaults_call = |defs: &HashMap<String, Arc<MacroDef>>| {
        defs.values().any(|m| {
            m.params
                .iter()
                .any(|p| p.default.as_ref().is_some_and(expr_contains_call))
        })
    };
    state.macro_scopes.iter().any(|defs| defaults_call(defs))
        || state
            .macro_namespaces
            .values()
            .any(|defs| defaults_call(defs))
}

/// Same read-only analysis as the sync renderer. The sync renderer caches the
/// body-only result on its render state, but that cache is private to that
/// module, so the async path recomputes it (a cheap AST walk compared with the
/// isolated context fork it avoids).
fn macro_may_mutate_outer(state: &RenderState<'_>, body: &[Node]) -> bool {
    let mut computed = nodes_may_mutate_outer(body);
    if !computed && nodes_contain_call(body) && any_macro_default_contains_call(state) {
        computed = true;
    }
    computed
}

#[allow(clippy::too_many_arguments)]
async fn populate_macro_frame_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    frame: &mut ahash::AHashMap<String, Binding>,
) -> Result<()> {
    if let Some(mc) = module_closure {
        for (k, v) in mc {
            frame.insert(k.clone(), Binding::Owned(Arc::new(v.clone())));
        }
    }
    // Default expressions see earlier parameters, as in Nunjucks.
    let needs_param_scope = m.params.iter().any(|p| p.default.is_some());
    let saved_default_scope = if needs_param_scope {
        let saved = outer.take_default_scope();
        outer.restore_default_scope(Some(frame.clone()));
        Some(saved)
    } else {
        None
    };
    let mut result = Ok(());
    for (i, p) in m.params.iter().enumerate() {
        let val = if let Some(v) = positional.get(i) {
            v.clone()
        } else if let Some((_, v)) = kwargs.iter().rev().find(|(k, _)| *k == p.name.as_str()) {
            v.clone()
        } else if let Some(ref d) = p.default {
            match eval_to_value_async(env, state, d, outer).await {
                Ok(v) => {
                    let binding = Binding::Owned(Arc::new(v));
                    crate::renderer::register_default_identity(env, state, outer, &binding, d);
                    binding
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        } else {
            Binding::Owned(Arc::new(undefined_value()))
        };
        if needs_param_scope {
            if let Some(scope) = outer.default_scope_mut() {
                scope.insert(p.name.clone(), val.clone());
            }
        }
        frame.insert(p.name.clone(), val);
    }
    if let Some(saved) = saved_default_scope {
        outer.restore_default_scope(saved);
    }
    result
}

/// Renders a macro body with relative references anchored to the template that defined the macro.
async fn render_macro_body_with_owner_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let prev_defining = state.enter_macro_owner(m);
    state.push_lex_macros(false);
    let hides_super = state
        .block_defined_macros
        .contains(&(m as *const crate::ast::MacroDef as usize));
    state.super_visible.push(if hides_super { 0 } else { -1 });
    let prev_frame_owner = stack.switch_owner(state.macro_frame_owner(m));
    stack.enter_macro_function();
    let res = render_children_into_async(env, state, &m.body, stack, out).await;
    stack.leave_macro_function();
    stack.restore_owner(prev_frame_owner);
    state.super_visible.pop();
    state.pop_lex_macros();
    state.restore_defining_context(prev_defining);
    res
}

/// Renders a macro body directly into the output buffer.
///
/// Read-only macros (no assignments, includes, imports, blocks, or caller/super
/// calls), matching the sync renderer, run on a frame pushed onto the caller's
/// stack instead of forking an isolated context. Macros that may write outer
/// variables keep the isolated fork so their assignments stay local.
#[allow(clippy::too_many_arguments)]
pub(super) async fn render_macro_body_bindings_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    // A macro invoked from another macro's default argument does not see that macro's parameters.
    let _eval_records = crate::renderer::MacroEvalRecords::enter();
    let hidden_outer = outer.take_default_scope();
    let res = render_macro_body_bindings_scoped_into_async(
        env,
        state,
        m,
        positional,
        kwargs,
        outer,
        module_closure,
        out,
    )
    .await;
    outer.restore_default_scope(hidden_outer);
    res
}

#[allow(clippy::too_many_arguments)]
async fn render_macro_body_bindings_scoped_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    // Claim the pending caller before evaluating default arguments (see sync renderer).
    let has_caller = std::mem::take(&mut state.next_macro_has_caller);
    let cap = module_closure.map_or(0, HashMap::len) + m.params.len();

    // Defaults are evaluated against the caller's context and may run caller() (or another
    // macro that does), which can assign outer variables. The isolated snapshot must be taken
    // before that happens so the macro body does not observe those assignments.
    let defaults_may_mutate = m
        .params
        .iter()
        .any(|p| p.default.as_ref().is_some_and(expr_contains_call));
    let publications_mark = state.context_publications.len();

    if has_caller || (!defaults_may_mutate && !macro_may_mutate_outer(state, &m.body)) {
        let mut frame = ahash::AHashMap::with_capacity(cap);
        populate_macro_frame_async(
            env,
            state,
            m,
            positional,
            kwargs,
            outer,
            module_closure,
            &mut frame,
        )
        .await?;
        outer.push_macro_frame(frame);
        outer.set_top_frame_owner(state.macro_frame_owner(m));
        outer.mark_top_frame(crate::renderer::FrameRole::Macro, m.params.iter().filter(|p| p.default.is_none()).map(|p| p.name.clone()).collect());
        outer.enter_parentless_import_scope();
        let hidden = if has_caller {
            outer.bind_caller();
            Vec::new()
        } else {
            outer.hide_caller_binding()
        };
        let res = render_macro_body_with_owner_into_async(env, state, m, outer, out).await;
        // The helper ran on the caller's stack: give an enclosing wrapper its caller back.
        outer.restore_caller_bindings(hidden);
        outer.leave_parentless_import_scope();
        outer.pop_frame();
        crate::renderer::replay_context_publications(state, outer, publications_mark);
        return res;
    }

    let mut stack = outer.fork_isolated();
    let mut frame = ahash::AHashMap::with_capacity(cap);
    populate_macro_frame_async(
        env,
        state,
        m,
        positional,
        kwargs,
        outer,
        module_closure,
        &mut frame,
    )
    .await?;
    stack.push_macro_frame(frame);
    stack.set_top_frame_owner(state.macro_frame_owner(m));
    stack.mark_top_frame(crate::renderer::FrameRole::Macro, m.params.iter().filter(|p| p.default.is_none()).map(|p| p.name.clone()).collect());
    stack.enter_parentless_import_scope();
    if has_caller {
        stack.bind_caller();
    } else {
        stack.hide_caller_binding();
    }
    let res = render_macro_body_with_owner_into_async(env, state, m, &mut stack, out).await;
    stack.leave_parentless_import_scope();
    // The isolated copy drops root writes; context publications (imports in macro bodies)
    // still belong to the caller's template context.
    crate::renderer::replay_context_publications(state, outer, publications_mark);
    res
}

pub(super) async fn render_macro_body_bindings_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
) -> Result<String> {
    let mut out = String::with_capacity(m.body.len().saturating_mul(32));
    render_macro_body_bindings_into_async(
        env,
        state,
        m,
        positional,
        kwargs,
        outer,
        module_closure,
        &mut out,
    )
    .await?;
    Ok(out)
}

pub(super) async fn render_macro_body_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Value],
    kwargs: &[(String, Value)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
) -> Result<String> {
    let positional: Vec<Binding> = positional
        .iter()
        .cloned()
        .map(|v| Binding::Owned(Arc::new(v)))
        .collect();
    let kwargs: Vec<(&str, Binding)> = kwargs
        .iter()
        .map(|(k, v)| (k.as_str(), Binding::Owned(Arc::new(v.clone()))))
        .collect();
    render_macro_body_bindings_async(env, state, m, &positional, &kwargs, outer, module_closure)
        .await
}

pub(super) async fn render_macro_body_shared_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Arc<Value>],
    kwargs: &[(String, Arc<Value>)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
) -> Result<String> {
    // A macro invoked from another macro's default argument does not see that macro's
    // parameters (Nunjucks macro frames do not inherit the caller's scope).
    let _eval_records = crate::renderer::MacroEvalRecords::enter();
    let hidden_outer = outer.take_default_scope();
    let res = render_macro_body_shared_scoped_async(
        env,
        state,
        m,
        positional,
        kwargs,
        outer,
        module_closure,
    )
    .await;
    outer.restore_default_scope(hidden_outer);
    res
}

#[allow(clippy::too_many_arguments)]
async fn render_macro_body_shared_scoped_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Arc<Value>],
    kwargs: &[(String, Arc<Value>)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
) -> Result<String> {
    // Claim the pending caller before evaluating default arguments (see sync renderer).
    let has_caller = std::mem::take(&mut state.next_macro_has_caller);
    // Defaults are evaluated against the caller's context and may run caller() (or another
    // macro that does), which can assign outer variables. The isolated snapshot must be taken
    // before that happens so the macro body does not observe those assignments.
    let mut stack = outer.fork_isolated();
    let mut frame: ahash::AHashMap<String, Binding> = ahash::AHashMap::with_capacity(
        module_closure.map_or(0, HashMap::len) + m.params.len(),
    );
    if let Some(mc) = module_closure {
        for (k, v) in mc {
            frame.insert(k.clone(), Binding::Owned(Arc::new(v.clone())));
        }
    }
    // Nunjucks binds arguments left to right, so a default expression sees earlier
    // parameters (and `undefined` for an omitted one without a value). The partially bound
    // parameters are visible only to the default expressions, not to macro bodies that a
    // default invokes.
    let needs_param_scope = m.params.iter().any(|p| p.default.is_some());
    let saved_default_scope = if needs_param_scope {
        let saved = outer.take_default_scope();
        outer.restore_default_scope(Some(frame.clone()));
        Some(saved)
    } else {
        None
    };
    let bind_res = async {
        for (i, p) in m.params.iter().enumerate() {
            let val = if let Some(v) = positional.get(i) {
                Binding::Owned(Arc::clone(v))
            } else if let Some((_, v)) = kwargs.iter().rev().find(|(k, _)| k.as_str() == p.name.as_str()) {
                Binding::Owned(Arc::clone(v))
            } else if let Some(ref d) = p.default {
                Binding::Owned(Arc::new(eval_to_value_async(env, state, d, outer).await?))
            } else {
                Binding::Owned(Arc::new(undefined_value()))
            };
            if needs_param_scope {
                if let Some(scope) = outer.default_scope_mut() {
                    scope.insert(p.name.clone(), val.clone());
                }
            }
            frame.insert(p.name.clone(), val);
        }
        Ok::<(), RunjucksError>(())
    }
    .await;
    if let Some(saved) = saved_default_scope {
        outer.restore_default_scope(saved);
    }
    bind_res?;
    // A wrapper invoked from {% call %} must run on the caller's stack so assignments made by
    // its caller() body to the defining scope's compile-time locals are not lost with a fork.
    if has_caller {
        stack = std::mem::replace(outer, CtxStack::from_root(Default::default()));
    }
    stack.push_macro_frame(frame);
    stack.set_top_frame_owner(state.macro_frame_owner(m));
    stack.mark_top_frame(crate::renderer::FrameRole::Macro, m.params.iter().filter(|p| p.default.is_none()).map(|p| p.name.clone()).collect());
    if has_caller {
        stack.bind_caller();
    } else {
        stack.hide_caller_binding();
    }
    let prev_defining = state.enter_macro_owner(m);
    state.push_lex_macros(false);
    let hides_super = state
        .block_defined_macros
        .contains(&(m as *const crate::ast::MacroDef as usize));
    state.super_visible.push(if hides_super { 0 } else { -1 });
    let prev_frame_owner = stack.switch_owner(state.macro_frame_owner(m));
    stack.enter_macro_function();
    let res = render_children_async(env, state, &m.body, &mut stack).await;
    stack.leave_macro_function();
    stack.restore_owner(prev_frame_owner);
    state.super_visible.pop();
    state.pop_lex_macros();
    state.restore_defining_context(prev_defining);
    if has_caller {
        stack.pop_frame();
        *outer = stack;
    }
    res
}


pub(super) async fn render_caller_invocation_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    frame: &CallerFrame,
    positional: &[Value],
    kwargs: &[(String, Value)],
    stack: &mut CtxStack,
) -> Result<String> {
    // `caller()` runs in the scope of the `{% call %}` block, so parameters bound by a
    // default argument that invokes it are not visible.
    let hidden_default_scope = stack.take_default_scope();
    let publications_mark = state.context_publications.len();
    let scope_base = state.macro_scopes.len();
    let detached = stack.enter_caller_body(frame.frame_owner, frame.frame_depth);
    let prev_frame_owner = stack.switch_owner(frame.frame_owner);
    let res =
        render_caller_invocation_scoped_async(env, state, frame, positional, kwargs, stack).await;
    stack.restore_owner(prev_frame_owner);
    stack.reattach_frames(detached);
    state.macro_scopes.truncate(scope_base);
    // `{% call %}` bodies may run on a copy of the defining stack; context publications
    // (imports in macro bodies declared there) still reach the template context.
    crate::renderer::replay_context_publications(state, stack, publications_mark);
    stack.restore_default_scope(hidden_default_scope);
    res
}

async fn render_caller_invocation_scoped_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    frame: &CallerFrame,
    positional: &[Value],
    kwargs: &[(String, Value)],
    stack: &mut CtxStack,
) -> Result<String> {
    if !frame.scope_applied {
        if let Some(saved) = frame.scope.as_ref().or_else(|| state.caller_saved.last()) {
            let mut caller_stack = saved.stack.clone();
            let module_scopes = std::mem::replace(&mut state.macro_scopes, saved.macro_scopes.clone());
            let module_ns =
                std::mem::replace(&mut state.macro_namespaces, saved.macro_namespaces.clone());
            let module_nsv = std::mem::replace(
                &mut state.macro_namespace_values,
                saved.macro_namespace_values.clone(),
            );
            let mut body_frame = frame.clone();
            body_frame.scope = None;
            body_frame.scope_applied = true;
            let res = Box::pin(render_caller_invocation_async(
                env,
                state,
                &body_frame,
                positional,
                kwargs,
                &mut caller_stack,
            ))
            .await;
            state.macro_scopes = module_scopes;
            state.macro_namespaces = module_ns;
            state.macro_namespace_values = module_nsv;
            return res;
        }
    }
    // `caller` bodies are compiled as macros that keep the frame: `frame.push(true)`.
    stack.push_isolated_frame();
    stack.begin_caller_sync(frame);
    // The call body closes over the `{% call %}` site, not the wrapper macro.
    let saved_lex_macros = std::mem::replace(&mut state.lex_macros, frame.lex_macros.clone());
    state.push_lex_macros(true);
    state.super_visible.push(frame.super_visible.unwrap_or(1));
    stack.enter_caller_import_scope();
    if frame.params.is_empty() {
        if !positional.is_empty() || !kwargs.is_empty() {
            state.super_visible.pop();
            state.pop_lex_macros();
            state.lex_macros = saved_lex_macros;
            stack.end_caller_sync();
            stack.pop_frame();
            stack.leave_caller_import_scope();
            return Err(RunjucksError::new("`caller()` takes no arguments"));
        }
        let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
        let prev_defining_path = std::mem::replace(&mut state.defining_path, frame.defining_path.clone());
        let res = render_children_async(env, state, &frame.body, stack).await;
        state.pop_lex_macros();
            state.lex_macros = saved_lex_macros;
        state.defining_template = prev_defining;
        state.defining_path = prev_defining_path;
        stack.end_caller_sync();
            stack.pop_frame();
        state.super_visible.pop();
        stack.leave_caller_import_scope();
        return res;
    }
    let kw_lookup = (!kwargs.is_empty()).then(|| {
        kwargs
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect::<HashMap<_, _>>()
    });
    for (i, p) in frame.params.iter().enumerate() {
        let val = if let Some(v) = positional.get(i) {
            crate::renderer::clone_shared_with_identity(v)
        } else if let Some(v) = kw_lookup
            .as_ref()
            .and_then(|lookup| lookup.get(p.name.as_str()))
        {
            crate::renderer::clone_shared_with_identity(v)
        } else if let Some(ref d) = p.default {
            match eval_to_value_async(env, state, d, stack).await {
                Ok(v) => Arc::new(v),
                Err(e) => {
                    state.pop_lex_macros();
                    state.lex_macros = saved_lex_macros;
                    state.super_visible.pop();
                    stack.end_caller_sync();
            stack.pop_frame();
                    stack.leave_caller_import_scope();
                    return Err(e);
                }
            }
        } else {
            Arc::new(Value::Null)
        };
        stack.insert_local_shared(&p.name, val);
    }
    let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
    let prev_defining_path = std::mem::replace(&mut state.defining_path, frame.defining_path.clone());
    let out = render_children_async(env, state, &frame.body, stack).await;
    state.pop_lex_macros();
            state.lex_macros = saved_lex_macros;
    state.defining_template = prev_defining;
    state.defining_path = prev_defining_path;
    let out = out?;
    stack.end_caller_sync();
            stack.pop_frame();
    state.super_visible.pop();
    stack.leave_caller_import_scope();
    Ok(out)
}

pub(super) async fn render_inheritance_setup_node_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    node: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<()> {
    if !crate::renderer::inheritance_setup_executes(node) {
        return Ok(());
    }
    if let Node::MacroDef(def) = node {
        crate::renderer::register_inheritance_macro(state, def, ctx_stack);
        return Ok(());
    }
    let prev = std::mem::replace(&mut state.inheritance_setup, true);
    let result = super::nodes::render_node_async(env, state, node, ctx_stack).await;
    state.inheritance_setup = prev;
    result.map(|_| ())
}

/// Async version of `render_extends` — handles `{% extends "parent.html" %}`.
pub(super) async fn render_extends_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    parent_name: &str,
    blocks: HashMap<String, Vec<Node>>,
    ctx_stack: &mut CtxStack,
) -> Result<String> {
    let loader = state
        .loader
        .ok_or_else(|| RunjucksError::new("`extends` requires a template loader"))?;
    let child_name = state
        .current_template()
        .map(str::to_string)
        .unwrap_or_default();
    let child_cycle_id = state.current_template_cycle_id();
    let parent_ast = env.load_and_parse_named(parent_name, loader)?;
    state.note_loaded_template(parent_name);
    state.push_extends_template(parent_name);
    let mut visited = HashSet::new();
    if let Some(child_id) = child_cycle_id {
        visited.insert(child_id);
    }
    let macro_base = state.macro_scopes.len();
    let saved_descendants = std::mem::take(&mut state.descendant_overrides);
    let leaf_nested = state.pending_child_nested.clone();
    for (name, body) in &blocks {
        state.descendant_overrides.entry(name.clone()).or_default().push((
            body.clone(),
            child_name.clone(),
            leaf_nested.get(name).copied().unwrap_or(false),
        ));
    }
    let (chains, owners, root_ast, pre_rendered) = match build_block_chains_async(
        parent_name,
        &child_name,
        parent_ast,
        &blocks,
        loader,
        &mut visited,
        false,
        env,
        state,
        ctx_stack,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            state.macro_scopes.truncate(macro_base);
            state.descendant_overrides = saved_descendants;
            return Err(e);
        }
    };
    let prev_chains = state.block_chains.take();
    let prev_owners = state.block_chain_owners.take();
    let prev_nested = state.block_chain_nested.take();
    state.block_chains = Some(chains);
    state.block_chain_owners = Some(owners);
    state.block_chain_nested = Some(std::mem::take(&mut state.built_nested));
    // References outside blocks in the root ancestor resolve against that ancestor.
    let root_owner = state.block_root_owner();
    let prev_defining = std::mem::replace(&mut state.defining_template, root_owner);
    let prev_defining_path = state.defining_path.take();
    let out = match pre_rendered {
        Some(out) => Ok(out),
        None => super::nodes::render_node_async(env, state, root_ast.as_ref(), ctx_stack).await,
    };
    state.defining_template = prev_defining;
    state.defining_path = prev_defining_path;
    state.macro_scopes.truncate(macro_base);
    state.descendant_overrides = saved_descendants;
    let out = out?;
    state.block_chains = prev_chains;
    state.block_chain_owners = prev_owners;
    state.block_chain_nested = prev_nested;
    state.pop_template();
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn build_block_chains_async<'a>(
    parent_name: &'a str,
    child_name: &'a str,
    parent_ast: Arc<Node>,
    immediate_child_overrides: &'a HashMap<String, Vec<Node>>,
    loader: &'a (dyn TemplateLoader + Send + Sync),
    visited: &'a mut HashSet<String>,
    push_frame: bool,
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    ctx_stack: &'a mut CtxStack,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<crate::renderer::BuiltChains>> + 'a>>
{
    Box::pin(build_block_chains_inner(
        parent_name,
        child_name,
        parent_ast,
        immediate_child_overrides,
        loader,
        visited,
        push_frame,
        env,
        state,
        ctx_stack,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn build_block_chains_inner(
    parent_name: &str,
    child_name: &str,
    parent_ast: Arc<Node>,
    immediate_child_overrides: &HashMap<String, Vec<Node>>,
    loader: &(dyn TemplateLoader + Send + Sync),
    visited: &mut HashSet<String>,
    push_frame: bool,
    env: &Environment,
    state: &mut RenderState<'_>,
    ctx_stack: &mut CtxStack,
) -> Result<crate::renderer::BuiltChains> {
    // Key by resolved identity: the same relative name can refer to different files
    // from different directories.
    let visit_key = state.cycle_identity(parent_name);
    if !visited.insert(visit_key.clone()) {
        return Err(RunjucksError::new(format!(
            "circular `{{% extends %}}` involving `{parent_name}`"
        )));
    }

    if push_frame {
        state.push_extends_template(parent_name);
    }
    let result = async {
        let local_blocks = collect_blocks_in_root(parent_ast.as_ref());
        let local_nested = crate::renderer::collect_block_nesting_in_root(parent_ast.as_ref());
        let child_nested = std::mem::take(&mut state.pending_child_nested);
        let mut rendered_here: Option<String> = None;
        let gp_parent = if matches!(parent_ast.as_ref(), Node::Root(children) if crate::renderer::nodes_contain_extends(children)) {
                // Render this parent fully, exactly once (see sync build_block_chains).
                let partial = crate::renderer::partial_block_chains(
                    parent_name,
                    child_name,
                    &local_blocks,
                    &local_nested,
                    &state.descendant_overrides,
                );
                let prev_chains = state.block_chains.replace(partial.0);
                let prev_owners = state.block_chain_owners.replace(partial.1);
                let prev_nested = state.block_chain_nested.replace(partial.2);
                let prev_defining =
                    std::mem::replace(&mut state.defining_template, Some(parent_name.to_string()));
                let prev_defining_path = state.defining_path.take();
                let prev_track = std::mem::replace(&mut state.track_extends, true);
                let prev_dynamic = state.dynamic_parent.take();
                let rendered =
                    super::nodes::render_node_async(env, state, parent_ast.as_ref(), ctx_stack).await;
                let gp_name = state.dynamic_parent.take();
                state.track_extends = prev_track;
                state.dynamic_parent = prev_dynamic;
                state.defining_template = prev_defining;
                state.defining_path = prev_defining_path;
                state.block_chains = prev_chains;
                state.block_chain_owners = prev_owners;
                state.block_chain_nested = prev_nested;
                let rendered = rendered?;
                if gp_name.is_none() {
                    rendered_here = Some(rendered);
                }
                gp_name
            } else {
                None
            };
        let (inherited, inherited_owners, root_ast, inherited_rendered): crate::renderer::BuiltChains = if let Some(gp_name) = gp_parent {
                let gp_name = state.resolve_template_ref(&gp_name);
                let gp_ast = env.load_and_parse_named(&gp_name, loader)?;
                state.note_loaded_template(&gp_name);
                for (name, body) in &local_blocks {
                    state.descendant_overrides.entry(name.clone()).or_default().push((
                        body.clone(),
                        parent_name.to_string(),
                        local_nested.get(name).copied().unwrap_or(false),
                    ));
                }
                state.pending_child_nested = local_nested.clone();
                build_block_chains_async(
                    &gp_name,
                    parent_name,
                    gp_ast,
                    &local_blocks,
                    loader,
                    visited,
                    true,
                    env,
                    state,
                    ctx_stack,
                )
                .await?
            } else {
                (
                    HashMap::new(),
                    HashMap::new(),
                    Arc::clone(&parent_ast),
                    rendered_here,
                )
            };

        let mut all_names: HashSet<String> = immediate_child_overrides.keys().cloned().collect();
        all_names.extend(local_blocks.keys().cloned());
        all_names.extend(
            inherited
                .keys()
                .filter(|k| k.as_str() != crate::renderer::BLOCK_ROOT_OWNER_KEY)
                .cloned(),
        );

        let inherited_nested = std::mem::take(&mut state.built_nested);
        let mut out = HashMap::new();
        let mut owners_out: HashMap<String, Vec<String>> = HashMap::new();
        let mut nested_out: HashMap<String, Vec<bool>> = HashMap::new();
        for name in all_names {
            let mut chain: Vec<Vec<Node>> = Vec::new();
            let mut owners: Vec<String> = Vec::new();
            let mut nested_flags: Vec<bool> = Vec::new();
            if let Some(c) = immediate_child_overrides.get(&name) {
                chain.push(c.clone());
                owners.push(child_name.to_string());
                nested_flags.push(child_nested.get(&name).copied().unwrap_or(false));
            }
            if let Some(rest) = inherited.get(&name) {
                chain.extend(rest.iter().cloned());
                if let Some(rest_owners) = inherited_owners.get(&name) {
                    owners.extend(rest_owners.iter().cloned());
                }
                if let Some(rest_nested) = inherited_nested.get(&name) {
                    nested_flags.extend(rest_nested.iter().copied());
                }
            } else if let Some(l) = local_blocks.get(&name) {
                chain.push(l.clone());
                owners.push(parent_name.to_string());
                nested_flags.push(local_nested.get(&name).copied().unwrap_or(false));
            }
            if !chain.is_empty() {
                owners_out.insert(name.clone(), owners);
                nested_out.insert(name.clone(), nested_flags);
                out.insert(name, chain);
            }
        }
        state.built_nested = nested_out;
        let root_owner = inherited_owners
            .get(crate::renderer::BLOCK_ROOT_OWNER_KEY)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_else(|| parent_name.to_string());
        owners_out.insert(
            crate::renderer::BLOCK_ROOT_OWNER_KEY.to_string(),
            vec![root_owner],
        );
        Ok((out, owners_out, root_ast, inherited_rendered))
    }
    .await;

    if push_frame {
        state.pop_template();
    }
    visited.remove(&visit_key);
    result
}
