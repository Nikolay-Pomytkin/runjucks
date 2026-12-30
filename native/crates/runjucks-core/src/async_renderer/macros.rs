//! Async macro body rendering and `{% extends %}` support.

use crate::ast::{MacroDef, Node};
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
use super::nodes::render_children_async;

pub(super) async fn render_macro_body_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Value],
    kwargs: &[(String, Value)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
) -> Result<String> {
    let positional: Vec<Arc<Value>> = positional.iter().cloned().map(Arc::new).collect();
    let kwargs: Vec<(String, Arc<Value>)> = kwargs
        .iter()
        .map(|(k, v)| (k.clone(), Arc::new(v.clone())))
        .collect();
    render_macro_body_shared_async(env, state, m, &positional, &kwargs, outer, module_closure).await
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
    stack.push_macro_frame(frame);
    if std::mem::take(&mut state.next_macro_has_caller) {
        stack.bind_caller();
    } else {
        stack.hide_caller_binding();
    }
    let owner = state.macro_owner(m);
    let prev_defining = if owner.is_some() {
        Some(std::mem::replace(&mut state.defining_template, owner))
    } else {
        None
    };
    state.push_lex_macros(false);
    let hides_super = state
        .block_defined_macros
        .contains(&(m as *const crate::ast::MacroDef as usize));
    state.super_visible.push(if hides_super { 0 } else { -1 });
    let res = render_children_async(env, state, &m.body, &mut stack).await;
    state.super_visible.pop();
    state.pop_lex_macros();
    if let Some(prev) = prev_defining {
        state.defining_template = prev;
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
    let res =
        render_caller_invocation_scoped_async(env, state, frame, positional, kwargs, stack).await;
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
    // `caller` bodies are compiled as macros that keep the frame: `frame.push(true)`.
    stack.push_isolated_frame();
    state.push_lex_macros(true);
    state.super_visible.push(frame.super_visible.unwrap_or(1));
    if frame.params.is_empty() {
        if !positional.is_empty() || !kwargs.is_empty() {
            state.super_visible.pop();
            state.pop_lex_macros();
            stack.pop_frame();
            return Err(RunjucksError::new("`caller()` takes no arguments"));
        }
        let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
        let res = render_children_async(env, state, &frame.body, stack).await;
        state.pop_lex_macros();
        state.defining_template = prev_defining;
        stack.pop_frame();
        state.super_visible.pop();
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
            Arc::new(v.clone())
        } else if let Some(v) = kw_lookup
            .as_ref()
            .and_then(|lookup| lookup.get(p.name.as_str()))
        {
            Arc::new((*v).clone())
        } else if let Some(ref d) = p.default {
            Arc::new(eval_to_value_async(env, state, d, stack).await?)
        } else {
            Arc::new(Value::Null)
        };
        stack.insert_local_shared(&p.name, val);
    }
    let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
    let out = render_children_async(env, state, &frame.body, stack).await;
    state.pop_lex_macros();
    state.defining_template = prev_defining;
    let out = out?;
    stack.pop_frame();
    state.super_visible.pop();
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
        crate::renderer::register_inheritance_macro(state, def);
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
    let parent_ast = env.load_and_parse_named(parent_name, loader)?;
    state.note_loaded_template(parent_name);
    state.push_template(parent_name)?;
    let mut visited = HashSet::new();
    let macro_base = state.macro_scopes.len();
    let child_name = match state.stack.len() {
        1 => state.root_template.map(str::to_string),
        len if len >= 2 => Some(state.stack[len - 2].clone()),
        _ => None,
    }
    .unwrap_or_default();
    let (chains, owners, root_ast) = match build_block_chains_async(
        parent_name,
        &child_name,
        parent_ast,
        &blocks,
        loader,
        &mut visited,
        env,
        state,
        ctx_stack,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            state.macro_scopes.truncate(macro_base);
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
    let out = super::nodes::render_node_async(env, state, root_ast.as_ref(), ctx_stack).await;
    state.defining_template = prev_defining;
    state.macro_scopes.truncate(macro_base);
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
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    ctx_stack: &'a mut CtxStack,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<crate::renderer::BlockChains>> + 'a>>
{
    Box::pin(build_block_chains_inner(
        parent_name,
        child_name,
        parent_ast,
        immediate_child_overrides,
        loader,
        visited,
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
    env: &Environment,
    state: &mut RenderState<'_>,
    ctx_stack: &mut CtxStack,
) -> Result<crate::renderer::BlockChains> {
    if !visited.insert(parent_name.to_string()) {
        return Err(RunjucksError::new(format!(
            "circular `{{% extends %}}` involving `{parent_name}`"
        )));
    }

    let pushed = state.push_template_lenient(parent_name);
    let result = async {
        let local_blocks = collect_blocks_in_root(parent_ast.as_ref());
        let local_nested = crate::renderer::collect_block_nesting_in_root(parent_ast.as_ref());
        let child_nested = std::mem::take(&mut state.pending_child_nested);
        let gp_parent = if matches!(parent_ast.as_ref(), Node::Root(children) if crate::renderer::nodes_contain_extends(children)) {
                let prev_track = std::mem::replace(&mut state.track_extends, true);
                let prev_dynamic = state.dynamic_parent.take();
                if let Node::Root(children) = parent_ast.as_ref() {
                    for child in children {
                        if matches!(child, Node::Extends { .. }) {
                            super::nodes::render_node_into_async(
                                env, state, child, ctx_stack, &mut String::new(),
                            )
                            .await?;
                        } else {
                            render_inheritance_setup_node_async(env, state, child, ctx_stack)
                                .await?;
                        }
                    }
                }
                let gp_name = state.dynamic_parent.take();
                state.track_extends = prev_track;
                state.dynamic_parent = prev_dynamic;
                gp_name
            } else {
                None
            };
        let (inherited, inherited_owners, root_ast): crate::renderer::BlockChains = if let Some(gp_name) = gp_parent {
                let gp_name = state.resolve_template_ref(&gp_name);
                let gp_ast = env.load_and_parse_named(&gp_name, loader)?;
                state.note_loaded_template(&gp_name);
                state.pending_child_nested = local_nested.clone();
                build_block_chains_async(
                    &gp_name,
                    parent_name,
                    gp_ast,
                    &local_blocks,
                    loader,
                    visited,
                    env,
                    state,
                    ctx_stack,
                )
                .await?
            } else {
                (HashMap::new(), HashMap::new(), Arc::clone(&parent_ast))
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
        Ok((out, owners_out, root_ast))
    }
    .await;

    if pushed {
        state.pop_template();
    }
    visited.remove(parent_name);
    result
}
