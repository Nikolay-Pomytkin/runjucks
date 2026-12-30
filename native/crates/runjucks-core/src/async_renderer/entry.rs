//! Async render entry points.

use crate::ast::Node;
use crate::environment::Environment;
use crate::errors::Result;
use crate::renderer::{extract_layout_if_any, CtxStack, RenderState};
use serde_json::{Map, Value};

use super::macros::render_extends_async;
use super::nodes::{render_node_async, render_node_into_async};

/// Main async entry point: parses context, creates state, renders.
pub async fn render_async(env: &Environment, root: &Node, context: Value) -> Result<String> {
    let ctx_map = match context {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let mut stack = CtxStack::from_root(ctx_map);
    let loader_ref = env.loader.as_ref().map(|l| l.as_ref());
    let mut state = RenderState::new(loader_ref, env.random_seed);
    render_entry_async(env, &mut state, root, &mut stack).await
}

/// Entry: handle `{% extends %}` child templates, otherwise normal render.
pub async fn render_entry_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<String> {
    let _obj_ids = crate::renderer::ObjIdScope::enter();
    if let Some((parent_expr, blocks)) = extract_layout_if_any(root)? {
        let macro_base = state.macro_scopes.len();
        let result = async {
            let mut parent_value = None;
            if let Node::Root(children) = root {
                for child in children {
                    if matches!(child, Node::Extends { .. }) {
                        if parent_value.is_none() {
                            let value = super::eval::eval_to_value_async(
                                env,
                                state,
                                &parent_expr,
                                ctx_stack,
                            )
                            .await?;
                            parent_value = Some(crate::value::value_to_string(&value));
                        }
                    } else {
                        super::macros::render_inheritance_setup_node_async(
                            env, state, child, ctx_stack,
                        )
                        .await?;
                    }
                }
            }
            let parent_name = state.resolve_template_ref(&parent_value.unwrap_or_default());
            render_extends_async(env, state, &parent_name, blocks, ctx_stack).await
        }
        .await;
        state.macro_scopes.truncate(macro_base);
        result
    } else {
        render_node_async(env, state, root, ctx_stack).await
    }
}

/// Like [render_entry_async], but appends into `out` so `include` avoids an
/// intermediate `String`. Included output is appended verbatim (already escaped
/// or marked safe by the included template), matching the previous behavior.
pub(super) async fn render_entry_into_async(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    if extract_layout_if_any(root)?.is_some() {
        let rendered = render_entry_async(env, state, root, ctx_stack).await?;
        out.push_str(&rendered);
        Ok(())
    } else {
        render_node_into_async(env, state, root, ctx_stack, out).await
    }
}
