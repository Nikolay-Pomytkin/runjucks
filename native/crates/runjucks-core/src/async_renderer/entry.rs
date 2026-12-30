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
    crate::renderer::isolate_async_identities(async move {
        let _obj_ids = crate::renderer::ObjIdScope::enter();
        let has_extends =
            matches!(root, Node::Root(children) if crate::renderer::nodes_contain_extends(children));
        if !has_extends {
            return render_node_async(env, state, root, ctx_stack).await;
        }
        let macro_base = state.macro_scopes.len();
        let prev_track = std::mem::replace(&mut state.track_extends, true);
        let prev_parent = state.dynamic_parent.take();
        let result = async {
            let rendered = render_node_async(env, state, root, ctx_stack).await?;
            let Some(parent_value) = state.dynamic_parent.take() else {
                return Ok(rendered);
            };
            let parent_name = state.resolve_template_ref(&parent_value);
            state.pending_child_nested = crate::renderer::collect_block_nesting_in_root(root);
            render_extends_async(
                env,
                state,
                &parent_name,
                crate::renderer::collect_blocks_in_root(root),
                ctx_stack,
            )
            .await
        }
        .await;
        state.track_extends = prev_track;
        state.dynamic_parent = prev_parent;
        state.macro_scopes.truncate(macro_base);
        result
    })
    .await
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
    if matches!(root, Node::Root(children) if crate::renderer::nodes_contain_extends(children)) {
        let rendered = render_entry_async(env, state, root, ctx_stack).await?;
        out.push_str(&rendered);
        Ok(())
    } else {
        render_node_into_async(env, state, root, ctx_stack, out).await
    }
}
