//! Async AST node dispatch and child rendering.

use crate::ast::{Expr, Node};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::render_common::{is_truthy, resolve_plain_value_or_attr_chain_ref};
use crate::renderer::{
    collect_top_level_macros_cached, scan_literal_import_graph, CtxStack, RenderState,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::entry::render_entry_into_async;
use super::eval::{eval_for_output_into_async, eval_to_value_async};
use super::loops::{render_for_async_into, render_switch_async_into};
use super::macros::render_macro_body_async;

pub(super) fn render_node_async<'a>(
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    n: &'a Node,
    stack: &'a mut CtxStack,
) -> Pin<Box<dyn Future<Output = Result<String>> + 'a>> {
    Box::pin(async move {
        let mut out = String::new();
        match n {
            Node::Root(nodes) => out.reserve(nodes.len().saturating_mul(32)),
            Node::Output(exprs) => out.reserve(exprs.len().saturating_mul(24)),
            _ => {}
        }
        render_node_into_async(env, state, n, stack, &mut out).await?;
        Ok(out)
    })
}

pub(super) fn render_node_into_async<'a>(
    env: &'a Environment,
    state: &'a mut RenderState<'_>,
    n: &'a Node,
    stack: &'a mut CtxStack,
    out: &'a mut String,
) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(render_node_into_inner(env, state, n, stack, out))
}

async fn render_node_into_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    n: &Node,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match n {
        Node::Root(nodes) => {
            for child in nodes.iter() {
                if matches!(child, Node::Extends { .. }) {
                    continue;
                }
                render_node_into_async(env, state, child, stack, out).await?;
            }
            Ok(())
        }
        Node::Text(s) => {
            crate::value::push_genuine_output(out, s);
            Ok(())
        }
        Node::Output(exprs) => render_output_into_async(env, state, exprs, stack, out).await,
        Node::If { branches } => {
            for br in branches {
                if let Some(cond) = &br.cond {
                    let cond_truthy = {
                        let skip_root = |root_name: &str| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        };
                        if let Some(v) =
                            resolve_plain_value_or_attr_chain_ref(env, stack, cond, skip_root)?
                        {
                            is_truthy(v.as_ref())
                        } else {
                            is_truthy(&eval_to_value_async(env, state, cond, stack).await?)
                        }
                    };
                    if !cond_truthy {
                        continue;
                    }
                }
                return render_children_into_async(env, state, &br.body, stack, out).await;
            }
            Ok(())
        }
        Node::Switch {
            expr,
            cases,
            default_body,
        } => {
            render_switch_async_into(env, state, expr, cases, default_body.as_deref(), stack, out)
                .await
        }
        Node::For {
            vars,
            iter,
            body,
            else_body,
        } => {
            render_for_async_into(
                env,
                state,
                vars,
                iter,
                body,
                else_body.as_deref(),
                stack,
                out,
            )
            .await
        }
        Node::Set {
            targets,
            value,
            body,
        } => {
            let top_level = stack.frames_are_empty();
            if let Some(expr) = value {
                let shared_binding = if let Expr::Variable(src) = expr {
                    if !state.macro_namespaces.contains_key(src)
                        && !state.macro_namespace_values.contains_key(src)
                        && !(src == "loop"
                            && !stack.loop_stack.is_empty()
                            && stack.active_loop().is_some())
                    {
                        stack.get_binding(src)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let binding = match shared_binding {
                    Some(b) => b,
                    None => crate::renderer::Binding::Owned(std::sync::Arc::new(
                        eval_to_value_async(env, state, expr, stack).await?,
                    )),
                };
                for t in targets {
                    stack.set_binding(t, binding.clone());
                    if top_level {
                        state.note_export(t);
                    }
                }
            } else if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into_async(env, state, nodes, stack, &mut captured).await?;
                let binding = crate::renderer::Binding::Owned(std::sync::Arc::new(
                    crate::value::captured_output_value(captured),
                ));
                for t in targets {
                    stack.set_binding(t, binding.clone());
                    if top_level {
                        state.note_export(t);
                    }
                }
            }
            Ok(())
        }
        Node::Include {
            template,
            ignore_missing,
            with_context,
        } => {
            let loader = state
                .loader
                .ok_or_else(|| RunjucksError::new("`include` requires a template loader"))?;
            let name_val = eval_to_value_async(env, state, template, stack).await?;
            // Nunjucks 'getTemplate': only strings are template names (checked before loading,
            // so 'ignore missing' does not suppress it). Nunjucks SafeStrings are objects too.
            // Captured strings carrying output encoding are still strings in Nunjucks.
            let decoded_name;
            let name: &String = if let Value::String(name) = &name_val {
                name
            } else if !crate::value::is_marked_safe(&name_val)
                && (crate::value::encoded_output_of(&name_val).is_some()
                    || crate::value::surrogate_unit_of(&name_val).is_some())
            {
                decoded_name = crate::value::decoded_surrogate_string(&name_val).unwrap_or_default();
                &decoded_name
            } else {
                return Err(RunjucksError::new(format!(
                    "template names must be a string: {}",
                    crate::value::value_to_string(&name_val)
                )));
            };
            let name = state.resolve_template_ref(name);
            let included = match env.load_and_parse_named(&name, loader) {
                Ok(ast) => ast,
                // 'ignore missing' only ignores templates that were not found; loader errors
                // (e.g. reading a directory) still propagate, like Nunjucks.
                Err(e) if *ignore_missing && e.raw_message().starts_with("template not found") => {
                    return Ok(())
                }
                Err(e) => return Err(e),
            };
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            let prev_setup = std::mem::replace(&mut state.inheritance_setup, false);
            // Included templates have a separate context and cannot add exports to their caller.
            let saved_exports = std::mem::take(&mut state.export_stack);
            let rendered = if matches!(with_context, Some(false)) {
                let mut isolated = CtxStack::from_root(Map::new());
                render_entry_into_async(env, state, included.as_ref(), &mut isolated, out).await
            } else {
                let mut scoped = CtxStack::from_root(stack.flatten());
                render_entry_into_async(env, state, included.as_ref(), &mut scoped, out).await
            };
            state.inheritance_setup = prev_setup;
            state.export_stack = saved_exports;
            let rendered = rendered?;
            state.defining_template = saved_defining;
            state.pop_template();
            Ok(())
        }
        Node::Import {
            template,
            alias,
            with_context,
        } => {
            let loader = state
                .loader
                .ok_or_else(|| RunjucksError::new("`import` requires a template loader"))?;
            let name = crate::value::template_name_from_value(
                &eval_to_value_async(env, state, template, stack).await?,
            );
            let name = state.resolve_template_ref(&name);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let exported = execute_import_module_async(env, state, imported.as_ref(), stack, *with_context).await?;
            state.defining_template = saved_defining;
            state.pop_template();
            let mut ns = serde_json::Map::new();
            ns.insert("__runjucks_import_ns".to_string(), Value::Bool(true));
            for (k, v) in exported {
                ns.insert(k, v);
            }
            crate::renderer::assign_macro_binding(state, stack, alias, Value::Object(ns), false);
            Ok(())
        }
        Node::FromImport {
            template,
            names,
            with_context,
        } => {
            let loader = state
                .loader
                .ok_or_else(|| RunjucksError::new("`from` requires a template loader"))?;
            let name = crate::value::template_name_from_value(
                &eval_to_value_async(env, state, template, stack).await?,
            );
            let name = state.resolve_template_ref(&name);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let exported = execute_import_module_async(env, state, imported.as_ref(), stack, *with_context).await?;
            state.defining_template = saved_defining;
            state.pop_template();
            for (export_name, alias_opt) in names {
                let local = alias_opt.as_ref().unwrap_or(export_name);
                if let Some(v) = exported.get(export_name) {
                    crate::renderer::assign_macro_binding(state, stack, local, v.clone(), false);
                } else {
                    return Err(RunjucksError::new(format!("cannot import '{export_name}'")));
                }
            }
            Ok(())
        }
        Node::Extends { .. } => Err(RunjucksError::new(
            "`extends` is only valid at the top level of a loaded template",
        )),
        Node::Block { .. } if state.inheritance_setup => Ok(()),
        Node::Block { name, body } => {
            let (to_render, owner): (Vec<crate::ast::Node>, Option<String>) =
                if let Some(ref chains) = state.block_chains {
                    match chains.get(name).and_then(|ch| ch.first().cloned()) {
                        Some(layer) => (layer, state.block_owner(name, 0)),
                        None => (body.clone(), state.current_template_name()),
                    }
                } else {
                    // Without inheritance, the block executes where it stands (e.g. an imported macro).
                    (body.clone(), state.defining_template.clone())
                };
            let prev_super = state.super_context.take();
            state.super_context = Some((name.clone(), 0));
            let prev_defining = std::mem::replace(&mut state.defining_template, owner);
            stack.push_isolated_frame();
            state.block_scope_depth += 1;
            state.push_macro_scope(false);
            let res = render_children_into_async(env, state, &to_render, stack, out).await;
            state.pop_macro_scope();
            state.block_scope_depth -= 1;
            stack.pop_frame();
            state.defining_template = prev_defining;
            state.super_context = prev_super;
            res
        }
        Node::FilterBlock {
            name,
            args,
            kwargs,
            body,
        } => {
            let mut captured = String::new();
            captured.reserve(body.len().saturating_mul(32));
            render_children_into_async(env, state, body, stack, &mut captured).await?;
            let captured = crate::value::filter_block_capture_value(captured);
            let mut arg_vals: Vec<Value> = {
                let mut v = Vec::with_capacity(args.len() + usize::from(!kwargs.is_empty()));
                for a in args {
                    v.push(eval_to_value_async(env, state, a, stack).await?);
                }
                v
            };
            if !kwargs.is_empty() {
                let mut kw_vals = Vec::with_capacity(kwargs.len());
                for (k, v) in kwargs {
                    kw_vals.push((k.clone(), eval_to_value_async(env, state, v, stack).await?));
                }
                crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
            }
            // Check async filters first, then fall back to sync/builtin
            if let Some(af) = env.async_custom_filters.get(name.as_str()) {
                let input = crate::value::decode_custom_filter_value(captured);
                let v = af(&input, &arg_vals).await?;
                crate::value::push_value_for_output(out, &v, env.autoescape);
                return Ok(());
            }
            let v = crate::filters::apply_builtin(
                env,
                state.rng(),
                name,
                &captured,
                &arg_vals,
            )?;
            crate::value::push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
        Node::CallBlock {
            caller_params,
            callee,
            body,
        } => {
            let Expr::Call {
                callee: macro_target,
                args,
                kwargs,
            } = callee
            else {
                return Err(RunjucksError::new(
                    "`{% call %}` expects a macro call expression",
                ));
            };
            let arg_vals = {
                let mut v = Vec::with_capacity(args.len());
                for a in args {
                    v.push(eval_to_value_async(env, state, a, stack).await?);
                }
                v
            };
            let kw_vals = {
                let mut v = Vec::with_capacity(kwargs.len());
                for (k, e) in kwargs {
                    v.push((k.clone(), eval_to_value_async(env, state, e, stack).await?));
                }
                v
            };
            let target_v = eval_to_value_async(env, state, macro_target, stack).await?;
            let handle = crate::renderer::parse_macro_id(&target_v).and_then(|id| state.macro_instance(id));
            let (mdef, module_id) = if let Some(inst) = handle {
                (inst.def.clone(), inst.module)
            } else {
                (resolve_macro_target(state, macro_target)?, None)
            };
            let frame = crate::renderer::CallerFrame {
                saved_caller_index: module_id.map(|_| state.saved_caller_stacks.len()),
                defining: state.current_template_name(),
                body: std::sync::Arc::clone(body),
                params: std::sync::Arc::clone(caller_params),
            };
            state.caller_stack.push(frame);
            let module_closure_owned =
                if let Expr::GetAttr { base, attr: _ } = macro_target.as_ref() {
                    if let crate::ast::Expr::Variable(ns) = base.as_ref() {
                        state.macro_namespace_values.get(ns).cloned()
                    } else {
                        None
                    }
                } else {
                    None
                };
            let res = if let Some(mid) = module_id {
                let module = state.macro_modules[mid].clone();
                let mut iso = CtxStack::from_root((*module).clone());
                std::mem::swap(stack, &mut iso);
                state.saved_caller_stacks.push(iso);
                let rendered = render_macro_body_async(env, state, mdef.as_ref(), &arg_vals, &kw_vals, stack, None).await;
                if let Some(caller) = state.saved_caller_stacks.pop() {
                    *stack = caller;
                }
                rendered
            } else {
                render_macro_body_async(
                    env,
                    state,
                    mdef.as_ref(),
                    &arg_vals,
                    &kw_vals,
                    stack,
                    module_closure_owned.as_ref(),
                )
                .await
            };
            state.caller_stack.pop();
            out.push_str(&res?);
            Ok(())
        }
        Node::ExtensionTag {
            extension_name,
            args,
            body,
            ..
        } => {
            let handler = env.custom_extensions.get(extension_name).ok_or_else(|| {
                RunjucksError::new(format!("unknown extension `{extension_name}`"))
            })?;
            let ctx_for_handler = crate::value::decode_extension_context(stack.flatten());
            let body_s = if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into_async(env, state, nodes, stack, &mut captured).await?;
                Some(crate::value::decode_surrogate_markers(captured))
            } else {
                None
            };
            // Drop any stale flag left by a host callback that failed after marking its output.
            let _ = crate::extension::take_last_extension_output_safe();
            let rendered = handler(&ctx_for_handler, args.as_str(), body_s)?;
            let output_marked_safe = crate::extension::take_last_extension_output_safe();
            if !output_marked_safe && env.should_escape_extension_output(extension_name) {
                crate::filters::push_escaped_html(out, &rendered);
            } else {
                crate::value::push_genuine_output(out, &rendered);
            }
            Ok(())
        }
        Node::AsyncEach {
            vars,
            iter,
            body,
            else_body,
        } => {
            render_for_async_into(
                env,
                state,
                vars,
                iter,
                body,
                else_body.as_deref(),
                stack,
                out,
            )
            .await
        }
        Node::AsyncAll {
            vars,
            iter,
            body,
            else_body,
        } => {
            render_for_async_into(
                env,
                state,
                vars,
                iter,
                body,
                else_body.as_deref(),
                stack,
                out,
            )
            .await
        }
        Node::IfAsync { branches } => {
            for br in branches {
                if let Some(cond) = &br.cond {
                    let cond_truthy = {
                        let skip_root = |root_name: &str| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        };
                        if let Some(v) =
                            resolve_plain_value_or_attr_chain_ref(env, stack, cond, skip_root)?
                        {
                            is_truthy(v.as_ref())
                        } else {
                            is_truthy(&eval_to_value_async(env, state, cond, stack).await?)
                        }
                    };
                    if !cond_truthy {
                        continue;
                    }
                }
                return render_children_into_async(env, state, &br.body, stack, out).await;
            }
            Ok(())
        }
        Node::MacroDef(def) => {
            let handle = state.store_macro(std::sync::Arc::new(def.clone()), None);
            crate::renderer::assign_macro_binding(state, stack, &def.name, handle, true);
            Ok(())
        }
    }
}

pub(super) async fn render_children_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    nodes: &[Node],
    stack: &mut CtxStack,
) -> Result<String> {
    let mut out = String::new();
    out.reserve(nodes.len().saturating_mul(32));
    render_children_into_async(env, state, nodes, stack, &mut out).await?;
    Ok(out)
}

/// Not boxed itself: every recursive cycle goes through the boxed
/// [render_node_into_async], so the future size stays finite and each child list
/// avoids one heap allocation.
pub(super) async fn render_children_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    nodes: &[Node],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    for child in nodes {
        // Plain text and outputs whose expressions resolve synchronously are
        // rendered inline, skipping the boxed node future (and, for outputs,
        // the boxed expression future) that would otherwise be allocated for
        // every node on every render.
        match child {
            Node::Text(t) => {
                crate::value::push_genuine_output(out, t);
                continue;
            }
            Node::Output(exprs) => {
                if !super::eval::try_render_output_sync(env, state, exprs, stack, out)? {
                    for e in exprs {
                        super::eval::eval_for_output_into_async(env, state, e, stack, out).await?;
                    }
                }
                continue;
            }
            _ => {}
        }
        render_node_into_async(env, state, child, stack, out).await?;
    }
    Ok(())
}

async fn render_output_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    exprs: &[Expr],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    for e in exprs {
        eval_for_output_into_async(env, state, e, stack, out).await?;
    }
    Ok(())
}

/// Resolve macro from variable or namespace.attribute.
fn resolve_macro_target(
    state: &RenderState<'_>,
    macro_target: &Expr,
) -> Result<Arc<crate::ast::MacroDef>> {
    if let Expr::Variable(name) = macro_target {
        state
            .lookup_macro(name)
            .cloned()
            .ok_or_else(|| RunjucksError::new(format!("unknown macro `{name}`")))
    } else if let Expr::GetAttr { base, attr } = macro_target {
        if let Expr::Variable(ns) = base.as_ref() {
            state
                .lookup_namespaced_macro(ns, attr)
                .cloned()
                .ok_or_else(|| RunjucksError::new(format!("unknown macro `{ns}.{attr}`")))
        } else {
            Err(RunjucksError::new(
                "`{% call %}` only supports simple macro or `namespace.macro()` calls",
            ))
        }
    } else {
        Err(RunjucksError::new(
            "`{% call %}` only supports simple macro or `namespace.macro()` calls",
        ))
    }
}

/// Async version of eval_exported_top_level_sets.
async fn eval_exported_top_level_sets_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
    with_context: Option<bool>,
) -> Result<HashMap<String, Value>> {
    use crate::renderer::{collect_top_level_set_exports, TopLevelSetExport};
    let mut out = HashMap::new();
    let exports = collect_top_level_set_exports(root);
    let mut import_stack = if matches!(with_context, Some(true)) {
        CtxStack::from_root(ctx_stack.flatten())
    } else {
        CtxStack::from_root(Map::new())
    };
    for ex in exports {
        match ex {
            TopLevelSetExport::FromExpr { targets, expr } => {
                let v = eval_to_value_async(env, state, &expr, &mut import_stack).await?;
                for t in &targets {
                    import_stack.set(t, v.clone());
                }
                for t in &targets {
                    out.insert(t.clone(), v.clone());
                }
            }
            TopLevelSetExport::FromBlock { target, body } => {
                let mut captured = String::new();
                captured.reserve(body.len().saturating_mul(32));
                render_children_into_async(env, state, &body, &mut import_stack, &mut captured)
                    .await?;
                let val = crate::value::captured_output_value(captured);
                import_stack.set(&target, val.clone());
                out.insert(target, val);
            }
        }
    }
    Ok(out)
}


async fn execute_import_module_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    imported: &Node,
    stack: &mut CtxStack,
    with_context: Option<bool>,
) -> Result<HashMap<String, Value>> {
    let mut module_stack = if matches!(with_context, Some(true)) {
        CtxStack::from_root(stack.flatten())
    } else {
        CtxStack::from_root(serde_json::Map::new())
    };
    let saved_scope = std::mem::take(&mut state.macro_scope_stack);
    state.export_stack.push(std::collections::HashSet::new());
    let first_module_macro = state.macro_instances.len();
    let saved_inheritance = state.take_import_inheritance();
    let rendered = super::entry::render_entry_async(env, state, imported, &mut module_stack).await;
    let exports = state.export_stack.pop().unwrap_or_default();
    state.restore_import_inheritance(saved_inheritance);
    state.macro_scope_stack = saved_scope;
    rendered?;
    let mut root = module_stack.flatten();
    let module_id = state.macro_modules.len();
    state.macro_modules.push(std::sync::Arc::new(serde_json::Map::new()));
    crate::renderer::bind_module_macros(state, &mut root, module_id, first_module_macro);
    state.macro_modules[module_id] = std::sync::Arc::new(root.clone());
    let mut out = HashMap::new();
    for name in exports {
        if let Some(v) = root.get(&name) {
            out.insert(name, v.clone());
        }
    }
    Ok(out)
}
