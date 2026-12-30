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
    crate::stack_guard::grow_future(Box::pin(render_node_into_inner(env, state, n, stack, out)))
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
            let prev_owner = stack.enter_template_owner();
            let defs = nodes
                .iter()
                .any(|child| matches!(child, Node::MacroDef(_)))
                .then(|| collect_top_level_macros_cached(state, n));
            let scope_base = state.macro_scopes.len();
            if let Some(defs) = defs {
                state.cached_macro_scopes.push(Arc::clone(&defs));
                state.push_macros(defs);
            }
            state.push_lex_macros(false);
            for child in nodes.iter() {
                if let Node::MacroDef(def) = child {
                    state.declare_macro(def, stack.current_owner());
                    crate::renderer::bind_macro_definition(state, stack, def);
                    continue;
                }
                if matches!(child, Node::Extends { .. }) {
                    if state.track_extends {
                        render_node_into_async(env, state, child, stack, out).await?;
                    }
                    continue;
                }
                render_node_into_async(env, state, child, stack, out).await?;
            }
            state.pop_lex_macros();
            // Imports made by an extending child stay visible while its parent renders blocks.
            if !(state.track_extends && state.dynamic_parent.is_some()) {
                while state.macro_scopes.len() > scope_base {
                    state.pop_macros();
                }
            }
            stack.leave_template_owner(prev_owner);
            Ok(())
        }
        Node::Text(s) => {
            out.push_str(s);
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
            state.push_lex_macros(true);
            let scope_base = state.macro_scopes.len();
            let res = render_for_async_into(
                env,
                state,
                vars,
                iter,
                body,
                else_body.as_deref(),
                stack,
                out,
            )
            .await;
            state.macro_scopes.truncate(scope_base);
            state.pop_lex_macros();
            res
        }
        Node::Set {
            targets,
            value,
            body,
        } => {
            state.note_set_export(stack, targets);
            if let Some(expr) = value {
                let shared_binding = if let Expr::Variable(src) = crate::renderer::unwrap_group_expr(expr) {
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
                let copied = shared_binding.is_none();
                let alias_src = match crate::renderer::unwrap_group_expr(expr) {
                    Expr::Variable(src) if shared_binding.is_some() => Some(src.clone()),
                    _ => None,
                };
                let binding = match shared_binding {
                    Some(b) => b,
                    None => crate::renderer::Binding::Owned(std::sync::Arc::new(
                        eval_to_value_async(env, state, expr, stack).await?,
                    )),
                };
                let pending = if copied {
                    let v = crate::renderer::binding_value_for_identity(&binding);
                    Some(crate::renderer::prepare_set_identity(env, state, stack, expr, v))
                } else {
                    None
                };
                for t in targets {
                    stack.set_binding(t, binding.clone());
                    if let Some(pending) = pending.as_ref() {
                        crate::renderer::apply_set_identity(stack, t, pending);
                    }
                    if let Some(src) = alias_src.as_deref() {
                        crate::renderer::register_alias_clone(stack, t, src);
                    }
                }
            } else if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into_async(env, state, nodes, stack, &mut captured).await?;
                let binding =
                    crate::renderer::Binding::Owned(std::sync::Arc::new(Value::String(captured)));
                for t in targets {
                    stack.set_binding(t, binding.clone());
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
            let Value::String(name) = &name_val else {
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
            let saved_defining_path = state.defining_path.take();
            let prev_setup = std::mem::replace(&mut state.inheritance_setup, false);
            let saved_context_macros = state.context_macros.clone();
            let saved_macro_scopes = state.macro_scopes.clone();
            let saved_block_depth = state.block_function_depth;
            let saved_dynamic_parent = state.dynamic_parent.clone();
            state.block_function_depth = 0;
            state.dynamic_parent = None;
            // An included template is rendered on its own: it does not see the includer's
            // block inheritance chains (blocks execute where they stand).
            let saved_chains = state.block_chains.take();
            let saved_chain_owners = state.block_chain_owners.take();
            let saved_chain_nested = state.block_chain_nested.take();
            if let Some(capture) = state.module_capture.as_mut() {
                capture.include_depth += 1;
            }
            let include_publications_mark = state.context_publications.len();
            let rendered = if matches!(with_context, Some(false)) {
                let mut isolated = CtxStack::from_root(Map::new());
                isolated.module_owner = Some(state.next_template_context());
                render_entry_into_async(env, state, included.as_ref(), &mut isolated, out).await
            } else {
                let mut scoped = CtxStack::from_root(stack.flatten());
                crate::renderer::transfer_snapshot_identities(stack, &scoped);
                scoped.module_owner = Some(state.next_template_context());
                render_entry_into_async(env, state, included.as_ref(), &mut scoped, out).await
            };
            state.context_macros = saved_context_macros;
            state.macro_scopes = saved_macro_scopes;
            state.block_function_depth = saved_block_depth;
            state.dynamic_parent = saved_dynamic_parent;
            state.block_chains = saved_chains;
            state.block_chain_owners = saved_chain_owners;
            state.block_chain_nested = saved_chain_nested;
            if state.context_publications.len() > include_publications_mark {
                crate::renderer::replay_context_publications(state, stack, include_publications_mark);
            }
            state.inheritance_setup = prev_setup;
            if let Some(capture) = state.module_capture.as_mut() {
                capture.include_depth = capture.include_depth.saturating_sub(1);
            }
            let rendered = rendered?;
            state.defining_template = saved_defining;
            state.defining_path = saved_defining_path;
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
            let name_val = eval_to_value_async(env, state, template, stack).await?;
            let name = crate::renderer::require_template_name_string(&name_val)?;
            let name = state.resolve_template_ref(&name);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            let saved_defining_path = state.defining_path.take();
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let import_publications_mark = state.context_publications.len();
            let executed =
                execute_imported_module_async(env, state, imported.as_ref(), stack, *with_context)
                    .await;
            state.defining_template = saved_defining;
            state.defining_path = saved_defining_path;
            state.pop_template();
            if state.context_publications.len() > import_publications_mark {
                crate::renderer::replay_context_publications(state, stack, import_publications_mark);
            }
            let (module, mut exports) = executed?;
            crate::renderer::attach_module_scope(state, &module, &mut exports);
            let ns = crate::renderer::namespace_value(state, exports);
            crate::renderer::bind_import_alias(state, stack, alias, ns);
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
            let name_val = eval_to_value_async(env, state, template, stack).await?;
            let name = crate::renderer::require_template_name_string(&name_val)?;
            let name = state.resolve_template_ref(&name);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            let saved_defining_path = state.defining_path.take();
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let import_publications_mark = state.context_publications.len();
            let executed =
                execute_imported_module_async(env, state, imported.as_ref(), stack, *with_context)
                    .await;
            state.defining_template = saved_defining;
            state.defining_path = saved_defining_path;
            state.pop_template();
            if state.context_publications.len() > import_publications_mark {
                crate::renderer::replay_context_publications(state, stack, import_publications_mark);
            }
            let (module, mut exports) = executed?;
            crate::renderer::attach_module_scope(state, &module, &mut exports);
            for (export_name, alias_opt) in names {
                let local = alias_opt.as_ref().unwrap_or(export_name);
                let Some(v) = exports.get(export_name).cloned() else {
                    return Err(RunjucksError::new(format!("cannot import '{export_name}'")));
                };
                crate::renderer::bind_import_alias(state, stack, local, v.clone());
                // Loop-local imports must not leave a name-based registration behind.
                if let Some(r) = state.macro_ref(&v).filter(|_| stack.loop_stack.is_empty()) {
                    let mut scope = HashMap::new();
                    scope.insert(local.clone(), r.def);
                    state.push_macros(std::sync::Arc::new(scope));
                }
            }
            for (export_name, alias_opt) in names {
                let local = alias_opt.as_ref().unwrap_or(export_name);
                let Some(mdef) = exports.get(export_name).and_then(|v| state.macro_ref(v)).map(|r| r.def) else {
                    continue;
                };
                if let Some(frame) = state.lex_macros.last_mut() {
                    // Bind the import in the current function scope so it shadows an outer
                    // declaration, and so loop / caller-body imports stay scoped to that frame.
                    if frame.names.contains_key(local) || frame.has_parent {
                        frame.names.insert(local.clone(), mdef.clone());
                    }
                }
                if state.context_macros.contains_key(local) {
                    state.context_macros.insert(local.clone(), mdef.clone());
                }
            }
            Ok(())
        }
        Node::Extends { parent } => {
            if state.track_extends {
                if state.block_function_depth == 0 {
                    let parent_val =
                        super::eval::eval_to_value_async(env, state, parent, stack).await?;
                    let parent_name =
                        crate::renderer::require_template_name_string(&parent_val)?.to_owned();
                    state.dynamic_parent = Some(parent_name);
                }
                Ok(())
            } else {
                Err(RunjucksError::new(
                    "`extends` is only valid at the top level of a loaded template",
                ))
            }
        }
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
            if state.dynamic_parent.is_some() && state.block_function_depth == 0 {
                return Ok(());
            }
            let nested = state.block_layer_nested(name, 0, state.block_function_depth);
            let prev_super = state.super_context.take();
            state.super_context = Some((name.clone(), 0));
            let prev_defining = std::mem::replace(&mut state.defining_template, owner);
            let block_path = if state.block_chains.is_some() {
                None
            } else {
                state.defining_path.clone()
            };
            let prev_defining_path = std::mem::replace(&mut state.defining_path, block_path);
            // Nunjucks renders block bodies in a frame with `isolateWrites`, so `{% set %}` inside a
            // block stays local to the block.
            stack.enter_block_owner();
            stack.push_isolated_frame();
            stack.isolated_write_frames.push(stack.frames.len() - 1);
            stack.enter_parentless_import_scope();
            state.block_depth += 1;
            stack.mark_top_frame(crate::renderer::FrameRole::Block, Vec::new());
            state.block_function_depth += 1;
            state.push_lex_macros(false);
            state.super_visible.push(if nested { 0 } else { 1 });
            let lifted = if !nested && crate::renderer::nodes_contain_super(&to_render) {
                super::eval::render_lifted_super_async(env, state, name, 0, stack).await
            } else {
                Ok(None)
            };
            let res = match lifted {
                Ok(lifted) => {
                    state.lifted_super.push(lifted);
                    let res = render_children_into_async(env, state, &to_render, stack, out).await;
                    state.lifted_super.pop();
                    res
                }
                Err(e) => Err(e),
            };
            state.super_visible.pop();
            state.pop_lex_macros();
            state.block_function_depth -= 1;
            state.block_depth -= 1;
            stack.leave_parentless_import_scope();
            stack.isolated_write_frames.pop();
            stack.pop_frame();
            stack.leave_block_owner();
            state.defining_template = prev_defining;
            state.defining_path = prev_defining_path;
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
                let v = af(&Value::String(captured), &arg_vals).await?;
                let rendered = crate::value::value_to_string(&v);
                return if env.autoescape && !crate::value::is_marked_safe(&v) {
                    out.push_str(&crate::filters::escape_html(&rendered));
                    Ok(())
                } else {
                    out.push_str(&rendered);
                    Ok(())
                };
            }
            let v = crate::filters::apply_builtin(
                env,
                state.rng(),
                name,
                &Value::String(captured),
                &arg_vals,
            )?;
            let rendered = crate::value::value_to_string(&v);
            if env.autoescape && !crate::value::is_marked_safe(&v) {
                out.push_str(&crate::filters::escape_html(&rendered));
            } else {
                out.push_str(&rendered);
            }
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
            // JavaScript evaluates the call target before its arguments.
            let target_val = eval_to_value_async(env, state, macro_target, stack).await?;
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
            let mref = if let Some(mref) = state.macro_ref(&target_val) {
                mref
            } else {
                crate::renderer::MacroRef {
                    def: resolve_macro_target(state, macro_target)?,
                    module: None,
                    scope_depth: state.caller_saved.len(),
                    defined_in_module: state.module_capture.is_some(),
                }
            };
            let mdef = std::sync::Arc::clone(&mref.def);
            let frame = crate::renderer::CallerFrame {
                defining: state.current_template_name(),
                defining_path: state.capture_template_path(),
                body: std::sync::Arc::clone(body),
                params: std::sync::Arc::clone(caller_params),
                super_visible: state.super_visible.last().copied(),
                lex_macros: state.lex_macros.clone(),
                frame_owner: stack.current_owner(),
                        frame_depth: stack.frames.len(),
                        defining_locals: stack.defining_locals(),
                scope_applied: false,
                scope: if state.caller_saved.is_empty() {
                    None
                } else {
                    Some(crate::renderer::SavedCallerScope {
                        stack: stack.clone(),
                        macro_scopes: state.macro_scopes.clone(),
                        macro_namespaces: state.macro_namespaces.clone(),
                        macro_namespace_values: state.macro_namespace_values.clone(),
                    })
                },
            };
            let call_publications_mark = state.context_publications.len();
            state.caller_stack.push(frame);
            state.next_macro_has_caller = true;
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
            let res = if let Some(module) = mref.module.clone() {
                let mut module_stack = crate::renderer::enter_module_scope(state, stack, &module);
                let res = render_macro_body_async(
                    env,
                    state,
                    mdef.as_ref(),
                    &arg_vals,
                    &kw_vals,
                    &mut module_stack,
                    None,
                )
                .await;
                crate::renderer::leave_module_scope(state);
                res
            } else if let Some(defining) = crate::renderer::local_macro_defining_scope(state, &mref) {
                let previous = crate::renderer::enter_defining_scope(state, &defining);
                let mut body_stack = defining.stack.clone();
                let res = render_macro_body_async(
                    env,
                    state,
                    mdef.as_ref(),
                    &arg_vals,
                    &kw_vals,
                    &mut body_stack,
                    None,
                )
                .await;
                crate::renderer::leave_defining_scope(state, previous);
                res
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
            let res = res?;
            crate::renderer::replay_context_publications(state, stack, call_publications_mark);
            out.push_str(&res);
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
            let ctx_for_handler = Value::Object(stack.flatten());
            let body_s = if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into_async(env, state, nodes, stack, &mut captured).await?;
                Some(captured)
            } else {
                None
            };
            // Drop any stale flag left by a host callback that failed after marking its output.
            let _ = crate::extension::take_last_extension_output_safe();
            let rendered = handler(&ctx_for_handler, args.as_str(), body_s)?;
            let output_marked_safe = crate::extension::take_last_extension_output_safe();
            if !output_marked_safe && env.should_escape_extension_output(extension_name) {
                out.push_str(&crate::filters::escape_html(&rendered));
            } else {
                out.push_str(&rendered);
            }
            Ok(())
        }
        Node::AsyncEach {
            vars,
            iter,
            body,
            else_body,
        } => {
            state.push_lex_macros(true);
            let scope_base = state.macro_scopes.len();
            let res = render_for_async_into(
                env,
                state,
                vars,
                iter,
                body,
                else_body.as_deref(),
                stack,
                out,
            )
            .await;
            state.macro_scopes.truncate(scope_base);
            state.pop_lex_macros();
            res
        }
        Node::AsyncAll {
            vars,
            iter,
            body,
            else_body,
        } => {
            state.push_lex_macros(true);
            let scope_base = state.macro_scopes.len();
            let res = render_for_async_into(
                env,
                state,
                vars,
                iter,
                body,
                else_body.as_deref(),
                stack,
                out,
            )
            .await;
            state.macro_scopes.truncate(scope_base);
            state.pop_lex_macros();
            res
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
            state.declare_macro(def, stack.current_owner());
            crate::renderer::bind_macro_definition(state, stack, def);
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
                out.push_str(t);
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

/// Executes an imported template as a module (async).
async fn execute_imported_module_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    imported: &Node,
    stack: &CtxStack,
    with_context: Option<bool>,
) -> Result<(
    std::sync::Arc<crate::renderer::ModuleScope>,
    Map<String, Value>,
)> {
    let (saved, mut module_stack) =
        crate::renderer::begin_module_execution(state, stack, with_context);
    let rendered = super::entry::render_entry_async(env, state, imported, &mut module_stack).await;
    let result = crate::renderer::finish_module_execution(state, saved, &module_stack);
    rendered?;
    Ok(result)
}
