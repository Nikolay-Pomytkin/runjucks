//! Walks [`crate::ast::Node`] trees and produces output strings using an [`crate::Environment`] and JSON context.

use crate::ast::{BinOp, Expr, ForVars, MacroDef, MacroParam, Node, SwitchCase, UnaryOp};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::globals::{parse_cycler_id, parse_joiner_id, CyclerState, JoinerState, RJ_CALLABLE};
use crate::loader::TemplateLoader;
use crate::render_common::{
    add_like_js, apply_builtin_filter_chain_on_cow_value, as_number, compare_values, eval_in,
    is_test_parts, is_truthy, iterable_empty, iterable_from_value, jinja_slice_array, json_num,
    peel_builtin_filter_chain_small, push_builtin_filter_chain_output,
    resolve_plain_value_or_attr_chain_ref, ExtendsLayout, Iterable,
};
use crate::value::{is_undefined_value, mark_safe, push_value_for_output, undefined_value};
use ahash::AHashMap;
use rand::rngs::SmallRng;
use rand::SeedableRng;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;

type MacroScopeMap = HashMap<String, Arc<MacroDef>>;

/// Nunjucks-style frame stack: inner frames shadow outer; `set` updates the innermost existing binding.
///
/// Values are stored as [`Arc`] so repeated reads and shallow copies of bindings can share the same
/// [`Value`] allocation when the stack is cloned or merged (see [`Self::flatten`]).
///
/// Frame maps use [`ahash::AHashMap`] for faster string-key lookup on hot paths (many distinct variables).
#[derive(Debug, Clone)]
pub struct CtxStack {
    pub(crate) frames: Vec<Arc<AHashMap<String, Arc<Value>>>>,
    stack_id: u64,
    /// Incremented on any binding change (frames, `set`, `set_local`, `loop` injection).
    /// Used to reuse merged extension context snapshots when the stack is unchanged.
    revision: u64,
}

impl CtxStack {
    fn next_stack_id() -> u64 {
        static NEXT_STACK_ID: AtomicU64 = AtomicU64::new(1);
        NEXT_STACK_ID.fetch_add(1, Ordering::Relaxed)
    }

    pub fn from_root(root: Map<String, Value>) -> Self {
        let mapped: AHashMap<String, Arc<Value>> =
            root.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
        Self::from_shared_root(mapped)
    }

    pub(crate) fn from_shared_root(root: AHashMap<String, Arc<Value>>) -> Self {
        Self {
            frames: vec![Arc::new(root)],
            stack_id: Self::next_stack_id(),
            revision: 0,
        }
    }

    /// Isolated fork that reuses existing frame maps until a write occurs.
    pub(crate) fn fork_isolated(&self) -> Self {
        Self {
            frames: self.frames.clone(),
            stack_id: Self::next_stack_id(),
            revision: self.revision,
        }
    }

    #[inline]
    pub(crate) fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Monotonic counter; changes whenever template bindings or frames change.
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn push_frame(&mut self) {
        self.push_frame_with_capacity(0);
    }

    pub(crate) fn push_frame_with_capacity(&mut self, capacity: usize) {
        self.frames
            .push(Arc::new(AHashMap::with_capacity(capacity)));
        self.bump_revision();
    }

    pub fn pop_frame(&mut self) {
        if self.frames.len() > 1 {
            self.frames.pop();
            self.bump_revision();
        }
    }

    /// Borrows the innermost binding for `name` across frames (template context shadows outer).
    pub fn get_ref(&self, name: &str) -> Option<&Value> {
        for f in self.frames.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(v.as_ref());
            }
        }
        None
    }

    /// Clones the shared handle for the innermost binding of `name`.
    pub fn get_shared(&self, name: &str) -> Option<Arc<Value>> {
        for f in self.frames.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(Arc::clone(v));
            }
        }
        None
    }

    pub fn get(&self, name: &str) -> Value {
        self.get_ref(name).cloned().unwrap_or(Value::Null)
    }

    pub fn defined(&self, name: &str) -> bool {
        self.frames.iter().rev().any(|f| f.contains_key(name))
    }

    pub fn set(&mut self, name: &str, value: Value) {
        let arc = Arc::new(value);
        if let Some(idx) = (0..self.frames.len())
            .rev()
            .find(|&idx| self.frames[idx].contains_key(name))
        {
            Arc::make_mut(&mut self.frames[idx]).insert(name.to_string(), arc);
            self.bump_revision();
            return;
        }
        if let Some(inner) = self.frames.last_mut() {
            Arc::make_mut(inner).insert(name.to_string(), arc);
            self.bump_revision();
        }
    }

    /// Assign in the innermost frame only (for `for` / `loop.*` bindings so inner loops can shadow).
    pub fn set_local(&mut self, name: &str, value: Value) {
        self.insert_local_shared(name, Arc::new(value));
        self.bump_revision();
    }

    pub(crate) fn insert_local_shared(&mut self, name: &str, value: Arc<Value>) {
        if let Some(inner) = self.frames.last_mut() {
            Arc::make_mut(inner).insert(name.to_string(), value);
        }
    }

    /// Outer frames first, then inner overwrites — snapshot for macro bodies.
    pub fn flatten(&self) -> Map<String, Value> {
        let cap: usize = self.frames.iter().map(|f| f.len()).sum();
        let mut m = Map::with_capacity(cap);
        for f in &self.frames {
            for (k, v) in f.as_ref() {
                m.insert(k.clone(), v.as_ref().clone());
            }
        }
        m
    }
}

/// One active `{% call %}`: body to render for `caller()` / `caller(args…)`, plus optional formal parameters.
#[derive(Clone)]
pub struct CallerFrame {
    pub body: Vec<Node>,
    pub params: Vec<MacroParam>,
}

/// Per-render state: optional loader, include cycle stack, macro scopes, and block inheritance for `extends`.
pub struct RenderState<'a> {
    pub loader: Option<&'a (dyn TemplateLoader + Send + Sync)>,
    pub stack: Vec<String>,
    pub macro_scopes: Vec<Arc<MacroScopeMap>>,
    /// `{% import "x" as ns %}` — macros callable as `ns.macro_name()`.
    pub macro_namespaces: HashMap<String, Arc<MacroScopeMap>>,
    /// Top-level `{% set %}` exports from each `import … as ns` namespace (`ns.name`): single- and
    /// multi-target `=` forms (same value per target) and block `{% set x %}…{% endset %}`, evaluated
    /// in source order. Also used with `macro_namespaces` for resolving `ns.*`.
    pub macro_namespace_values: HashMap<String, HashMap<String, Value>>,
    /// While running child-template setup, blocks are deferred until the root ancestor renders.
    pub(crate) inheritance_setup: bool,
    /// Per-block inheritance: innermost template first (child → parent → …) for `{{ super() }}`.
    pub block_chains: Option<HashMap<String, Vec<Vec<Node>>>>,
    /// When rendering a block layer, `Some((block_name, layer_index))` for `super()` resolution.
    pub super_context: Option<(String, usize)>,
    /// Innermost `{% call %}` frame for `caller()` / `caller(args…)` inside macro execution.
    pub caller_stack: Vec<CallerFrame>,
    /// Stateful `cycler(...)` instances (index matches handle object).
    pub cyclers: Vec<CyclerState>,
    /// Stateful `joiner(...)` instances.
    pub joiners: Vec<JoinerState>,
    /// PRNG for `| random` (seed from [`Environment::random_seed`] when set).
    pub rng: SmallRng,
    /// Cached `stack.flatten()` for [`Node::ExtensionTag`] when both stack identity and
    /// [`CtxStack::revision`] match.
    extension_context_cache: Option<(usize, u64, Value)>,
    /// Cache whether a `for` body reads `loop` (keyed by body slice address + len) so repeated
    /// renders of the same parsed template don't re-scan the subtree each call.
    loop_usage_cache: HashMap<(usize, usize), bool>,
    /// Cache top-level macro definitions by root-node slice identity.
    top_level_macro_cache: HashMap<(usize, usize), Arc<MacroScopeMap>>,
}

impl<'a> RenderState<'a> {
    pub fn new(
        loader: Option<&'a (dyn TemplateLoader + Send + Sync)>,
        rng_seed: Option<u64>,
    ) -> Self {
        let rng = match rng_seed {
            Some(s) => SmallRng::seed_from_u64(s),
            None => SmallRng::from_entropy(),
        };
        Self {
            loader,
            stack: Vec::new(),
            macro_scopes: Vec::new(),
            macro_namespaces: HashMap::new(),
            macro_namespace_values: HashMap::new(),
            inheritance_setup: false,
            block_chains: None,
            super_context: None,
            caller_stack: Vec::new(),
            cyclers: Vec::new(),
            joiners: Vec::new(),
            rng,
            extension_context_cache: None,
            loop_usage_cache: HashMap::new(),
            top_level_macro_cache: HashMap::new(),
        }
    }

    pub fn push_template(&mut self, name: &str) -> Result<()> {
        if self.stack.iter().any(|s| s == name) {
            return Err(RunjucksError::new(format!(
                "circular template reference: {name}"
            )));
        }
        self.stack.push(name.to_string());
        Ok(())
    }

    pub fn pop_template(&mut self) {
        self.stack.pop();
    }

    pub fn push_macros(&mut self, defs: Arc<MacroScopeMap>) {
        self.macro_scopes.push(defs);
    }

    pub fn pop_macros(&mut self) {
        self.macro_scopes.pop();
    }

    pub fn lookup_macro(&self, name: &str) -> Option<&Arc<MacroDef>> {
        for scope in self.macro_scopes.iter().rev() {
            if let Some(m) = scope.get(name) {
                return Some(m);
            }
        }
        None
    }

    pub fn lookup_namespaced_macro(&self, ns: &str, macro_name: &str) -> Option<&Arc<MacroDef>> {
        self.macro_namespaces
            .get(ns)
            .and_then(|m| m.get(macro_name))
    }

    pub fn lookup_namespaced_value(&self, ns: &str, name: &str) -> Option<&Value> {
        self.macro_namespace_values
            .get(ns)
            .and_then(|m| m.get(name))
    }
}

#[inline]
fn stack_identity(stack: &CtxStack) -> usize {
    stack.stack_id as usize
}

/// Renders `root` to a string using `env` and `ctx_stack`.
pub fn render(
    env: &Environment,
    loader: Option<&(dyn TemplateLoader + Send + Sync)>,
    root: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<String> {
    let mut state = RenderState::new(loader, env.random_seed);
    render_entry(env, &mut state, root, ctx_stack)
}

/// Entry: handle `{% extends %}` child templates, otherwise normal render.
pub fn render_entry(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<String> {
    if let Some((parent_expr, blocks)) = extract_layout_if_any(root)? {
        let macro_base = state.macro_scopes.len();
        let result = (|| {
            let mut parent_value = None;
            if let Node::Root(children) = root {
                for child in children {
                    if matches!(child, Node::Extends { .. }) {
                        if parent_value.is_none() {
                            parent_value = Some(crate::value::value_to_string(&eval_to_value(
                                env, state, &parent_expr, ctx_stack,
                            )?));
                        }
                    } else {
                        render_inheritance_setup_node(env, state, child, ctx_stack)?;
                    }
                }
            }
            let parent_name = parent_value.unwrap_or_default();
            render_extends(env, state, &parent_name, blocks, ctx_stack)
        })();
        state.macro_scopes.truncate(macro_base);
        result
    } else {
        render_with_state(env, state, root, ctx_stack)
    }
}

pub(crate) fn extract_layout_if_any(root: &Node) -> Result<Option<ExtendsLayout>> {
    let Node::Root(children) = root else {
        return Ok(None);
    };
    let parent = match extends_parent_expr(root) {
        Some(parent) => parent.clone(),
        None => return Ok(None),
    };
    let extends_count = children
        .iter()
        .filter(|n| matches!(n, Node::Extends { .. }))
        .count();
    if extends_count > 1 {
        return Err(RunjucksError::new(
            "invalid content in template with extends (multiple extends tags)",
        ));
    }
    Ok(Some((parent, collect_blocks_in_root(root))))
}

fn collect_blocks_into(nodes: &[Node], out: &mut HashMap<String, Vec<Node>>) {
    for n in nodes {
        match n {
            Node::Block { name, body } => {
                out.insert(name.clone(), body.clone());
                collect_blocks_into(body, out);
            }
            Node::If { branches } => {
                for br in branches {
                    collect_blocks_into(&br.body, out);
                }
            }
            Node::Switch {
                cases,
                default_body,
                ..
            } => {
                for c in cases {
                    collect_blocks_into(&c.body, out);
                }
                if let Some(body) = default_body {
                    collect_blocks_into(body, out);
                }
            }
            Node::For {
                body, else_body, ..
            } => {
                collect_blocks_into(body, out);
                if let Some(eb) = else_body {
                    collect_blocks_into(eb, out);
                }
            }
            Node::FilterBlock { body, .. } => {
                collect_blocks_into(body, out);
            }
            Node::Root(children) => {
                collect_blocks_into(children, out);
            }
            _ => {}
        }
    }
}

pub(crate) fn collect_blocks_in_root(root: &Node) -> HashMap<String, Vec<Node>> {
    let Node::Root(children) = root else {
        return HashMap::new();
    };
    let mut m = HashMap::new();
    collect_blocks_into(children, &mut m);
    m
}

pub(crate) fn extends_parent_expr(root: &Node) -> Option<&Expr> {
    let Node::Root(children) = root else {
        return None;
    };
    for n in children {
        if let Node::Extends { parent } = n {
            return Some(parent);
        }
    }
    None
}

/// Nunjucks runs child templates before their parents and discards the child output.
/// Output expressions are still evaluated for their side effects.
/// Blocks render only when the root ancestor renders.
pub(crate) fn inheritance_setup_executes(node: &Node) -> bool {
    !matches!(node, Node::Text(_) | Node::Block { .. } | Node::Extends { .. })
}

pub(crate) fn register_inheritance_macro(state: &mut RenderState<'_>, def: &MacroDef) {
    let mut scope = MacroScopeMap::new();
    scope.insert(def.name.clone(), Arc::new(def.clone()));
    state.push_macros(Arc::new(scope));
}

fn render_inheritance_setup_node(
    env: &Environment,
    state: &mut RenderState<'_>,
    node: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<()> {
    if !inheritance_setup_executes(node) {
        return Ok(());
    }
    if let Node::MacroDef(def) = node {
        register_inheritance_macro(state, def);
        return Ok(());
    }
    let prev = std::mem::replace(&mut state.inheritance_setup, true);
    let mut discarded = String::new();
    let result = render_node_into(env, state, node, ctx_stack, &mut discarded);
    state.inheritance_setup = prev;
    result
}

/// Block bodies from innermost (overriding child) to outermost for each block name.
#[allow(clippy::too_many_arguments)]
fn build_block_chains(
    parent_name: &str,
    parent_ast: Arc<Node>,
    immediate_child_overrides: &HashMap<String, Vec<Node>>,
    loader: &(dyn TemplateLoader + Send + Sync),
    visited: &mut HashSet<String>,
    env: &Environment,
    state: &mut RenderState<'_>,
    ctx_stack: &mut CtxStack,
) -> Result<(HashMap<String, Vec<Vec<Node>>>, Arc<Node>)> {
    if !visited.insert(parent_name.to_string()) {
        return Err(RunjucksError::new(format!(
            "circular `{{% extends %}}` involving `{parent_name}`"
        )));
    }

    let result = (|| {
        let local_blocks = collect_blocks_in_root(parent_ast.as_ref());
        let (inherited, root_ast): (HashMap<String, Vec<Vec<Node>>>, Arc<Node>) =
            if extends_parent_expr(parent_ast.as_ref()).is_some() {
                let mut gp_name = None;
                if let Node::Root(children) = parent_ast.as_ref() {
                    for child in children {
                        if let Node::Extends { parent } = child {
                            if gp_name.is_none() {
                                gp_name = Some(crate::value::value_to_string(&eval_to_value(
                                    env, state, parent, ctx_stack,
                                )?));
                            }
                        } else {
                            render_inheritance_setup_node(env, state, child, ctx_stack)?;
                        }
                    }
                }
                let gp_name = gp_name.unwrap_or_default();
                let gp_ast = env.load_and_parse_named(&gp_name, loader)?;
                build_block_chains(
                    &gp_name,
                    gp_ast,
                    &local_blocks,
                    loader,
                    visited,
                    env,
                    state,
                    ctx_stack,
                )?
            } else {
                (HashMap::new(), Arc::clone(&parent_ast))
            };

        let mut all_names: HashSet<String> = immediate_child_overrides.keys().cloned().collect();
        all_names.extend(local_blocks.keys().cloned());
        all_names.extend(inherited.keys().cloned());

        let mut out = HashMap::new();
        for name in all_names {
            let mut chain: Vec<Vec<Node>> = Vec::new();
            if let Some(c) = immediate_child_overrides.get(&name) {
                chain.push(c.clone());
            }
            if let Some(rest) = inherited.get(&name) {
                chain.extend(rest.iter().cloned());
            } else if let Some(l) = local_blocks.get(&name) {
                chain.push(l.clone());
            }
            if !chain.is_empty() {
                out.insert(name, chain);
            }
        }
        Ok((out, root_ast))
    })();

    visited.remove(parent_name);
    result
}

fn render_extends(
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
    state.push_template(parent_name)?;
    let mut visited = HashSet::new();
    let macro_base = state.macro_scopes.len();
    let (chains, root_ast) = match build_block_chains(
        parent_name,
        parent_ast,
        &blocks,
        loader,
        &mut visited,
        env,
        state,
        ctx_stack,
    ) {
        Ok(v) => v,
        Err(e) => {
            state.macro_scopes.truncate(macro_base);
            return Err(e);
        }
    };
    let prev_chains = state.block_chains.take();
    state.block_chains = Some(chains);
    let out = render_with_state(env, state, root_ast.as_ref(), ctx_stack);
    state.macro_scopes.truncate(macro_base);
    let out = out?;
    state.block_chains = prev_chains;
    state.pop_template();
    Ok(out)
}

fn render_with_state(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<String> {
    render_node(env, state, root, ctx_stack)
}

#[inline]
fn root_node_key(root: &Node) -> Option<(usize, usize)> {
    let Node::Root(children) = root else {
        return None;
    };
    Some((children.as_ptr() as usize, children.len()))
}

#[inline]
fn root_has_top_level_macros(children: &[Node]) -> bool {
    children.iter().any(|n| matches!(n, Node::MacroDef(_)))
}

#[inline]
fn empty_macro_scope() -> Arc<MacroScopeMap> {
    static EMPTY: OnceLock<Arc<MacroScopeMap>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(HashMap::new())))
}

#[inline]
fn can_cache_top_level_macros(state: &RenderState<'_>) -> bool {
    match state.loader {
        Some(loader) => {
            if !loader.cache_keys_are_stable() {
                return false;
            }
            match state.stack.last() {
                Some(name) => loader.cache_key_cow(name).is_some(),
                None => false,
            }
        }
        None => true,
    }
}

/// Top-level `{% macro %}` definitions only (Nunjucks `getExported` surface for macro libraries).
pub(crate) fn collect_top_level_macros(root: &Node) -> Arc<MacroScopeMap> {
    let mut m = HashMap::new();
    let Node::Root(children) = root else {
        return empty_macro_scope();
    };
    for n in children {
        if let Node::MacroDef(def) = n {
            m.insert(def.name.clone(), Arc::new(def.clone()));
        }
    }
    if m.is_empty() {
        empty_macro_scope()
    } else {
        Arc::new(m)
    }
}

pub(crate) fn collect_top_level_macros_cached(
    state: &mut RenderState<'_>,
    root: &Node,
) -> Arc<MacroScopeMap> {
    if !can_cache_top_level_macros(state) {
        return collect_top_level_macros(root);
    }
    let Some(key) = root_node_key(root) else {
        return collect_top_level_macros(root);
    };
    if let Some(defs) = state.top_level_macro_cache.get(&key) {
        return Arc::clone(defs);
    }
    let defs = collect_top_level_macros(root);
    state.top_level_macro_cache.insert(key, Arc::clone(&defs));
    defs
}

/// Top-level `{% set … %}` forms that participate in `{% import %}` / `{% from %}` exports (same
/// order as source; mirrors [`Node::Set`] rendering for multi-target and block capture).
pub(crate) enum TopLevelSetExport {
    /// `{% set a = expr %}`, `{% set a, b = expr %}` (same value cloned to every target).
    FromExpr { targets: Vec<String>, expr: Expr },
    /// `{% set name %}…{% endset %}` (parser allows only one target for block form).
    FromBlock { target: String, body: Vec<Node> },
}

pub(crate) fn collect_top_level_set_exports(root: &Node) -> Vec<TopLevelSetExport> {
    let mut out = Vec::new();
    let Node::Root(children) = root else {
        return out;
    };
    for n in children {
        match n {
            Node::Set {
                targets,
                value: Some(expr),
                body: None,
            } if !targets.is_empty() => {
                out.push(TopLevelSetExport::FromExpr {
                    targets: targets.clone(),
                    expr: expr.clone(),
                });
            }
            Node::Set {
                targets,
                value: None,
                body: Some(body),
            } if targets.len() == 1 => {
                out.push(TopLevelSetExport::FromBlock {
                    target: targets[0].clone(),
                    body: body.clone(),
                });
            }
            _ => {}
        }
    }
    out
}

/// Evaluates exported top-level assignments (`getExported`) with Nunjucks-style context:
/// `with context` → parent context; omitted or `without context` → isolated root (globals still resolve via [`Environment`].
fn eval_exported_top_level_sets(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
    with_context: Option<bool>,
) -> Result<HashMap<String, Value>> {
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
                let v = eval_to_value(env, state, &expr, &mut import_stack)?;
                for t in &targets {
                    import_stack.set(t, v.clone());
                }
                for t in &targets {
                    out.insert(t.clone(), v.clone());
                }
            }
            TopLevelSetExport::FromBlock { target, body } => {
                let s = render_children(env, state, &body, &mut import_stack)?;
                let val = Value::String(s);
                import_stack.set(&target, val.clone());
                out.insert(target, val);
            }
        }
    }
    Ok(out)
}

/// Detects `{% import "x" %}` / `{% from "x" %}` cycles using **string-literal** paths only (matches
/// typical macro libraries; dynamic names are not traced here).
/// Detects `{% extends "x" %}` cycles using **string-literal** parents only (same idea as
/// [`scan_literal_import_graph`]; dynamic `{% extends expr %}` is checked at render time).
pub(crate) fn scan_literal_extends_graph(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    loader: &(dyn TemplateLoader + Send + Sync),
) -> Result<()> {
    let Some(expr) = extends_parent_expr(root) else {
        return Ok(());
    };
    let Expr::Literal(Value::String(path)) = expr else {
        return Ok(());
    };
    state.push_template(path)?;
    let nested = env.load_and_parse_named(path, loader)?;
    let r = scan_literal_extends_graph(env, state, nested.as_ref(), loader);
    state.pop_template();
    r
}

pub(crate) fn scan_literal_import_graph(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    loader: &(dyn TemplateLoader + Send + Sync),
) -> Result<()> {
    let Node::Root(children) = root else {
        return Ok(());
    };
    for n in children {
        let template_expr = match n {
            Node::Import { template, .. } | Node::FromImport { template, .. } => template,
            _ => continue,
        };
        let Expr::Literal(Value::String(path)) = template_expr else {
            continue;
        };
        state.push_template(path)?;
        let nested = env.load_and_parse_named(path, loader)?;
        scan_literal_import_graph(env, state, nested.as_ref(), loader)?;
        state.pop_template();
    }
    Ok(())
}

fn render_node(
    env: &Environment,
    state: &mut RenderState<'_>,
    n: &Node,
    stack: &mut CtxStack,
) -> Result<String> {
    let mut out = String::new();
    match n {
        Node::Root(nodes) => out.reserve(nodes.len().saturating_mul(32)),
        Node::Output(exprs) => out.reserve(exprs.len().saturating_mul(24)),
        _ => {}
    }
    render_node_into(env, state, n, stack, &mut out)?;
    Ok(out)
}

fn render_node_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    n: &Node,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match n {
        Node::Root(nodes) => {
            let defs = root_has_top_level_macros(nodes)
                .then(|| collect_top_level_macros_cached(state, n));
            let scope_base = state.macro_scopes.len();
            if let Some(defs) = defs {
                state.push_macros(defs);
            }
            for child in nodes.iter() {
                if matches!(child, Node::MacroDef(_) | Node::Extends { .. }) {
                    continue;
                }
                render_node_into(env, state, child, stack, out)?;
            }
            while state.macro_scopes.len() > scope_base {
                state.pop_macros();
            }
            Ok(())
        }
        Node::Text(s) => {
            out.push_str(s);
            Ok(())
        }
        Node::Output(exprs) => render_output_into(env, state, exprs, stack, out),
        Node::If { branches } => {
            for br in branches {
                if let Some(cond) = &br.cond {
                    if !eval_is_truthy(env, state, cond, stack)? {
                        continue;
                    }
                }
                return render_children_into(env, state, &br.body, stack, out);
            }
            Ok(())
        }
        Node::Switch {
            expr,
            cases,
            default_body,
        } => render_switch_into(env, state, expr, cases, default_body.as_deref(), stack, out),
        Node::For {
            vars,
            iter,
            body,
            else_body,
        } => render_for_into(env, state, vars, iter, body, else_body.as_deref(), stack, out),
        Node::Set {
            targets,
            value,
            body,
        } => {
            if let Some(expr) = value {
                let v = eval_to_value(env, state, expr, stack)?;
                for t in targets {
                    stack.set(t, v.clone());
                }
            } else if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into(env, state, nodes, stack, &mut captured)?;
                if let Some(t) = targets.first() {
                    stack.set(t, Value::String(captured));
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
            let name = crate::value::value_to_string(&eval_to_value(env, state, template, stack)?);
            let included = match env.load_and_parse_named(&name, loader) {
                Ok(ast) => ast,
                Err(_) if *ignore_missing => return Ok(()),
                Err(e) => return Err(e),
            };
            state.push_template(&name)?;
            let prev_setup = std::mem::replace(&mut state.inheritance_setup, false);
            let rendered = if matches!(with_context, Some(false)) {
                let mut isolated = CtxStack::from_root(Map::new());
                render_entry(env, state, included.as_ref(), &mut isolated)
            } else {
                let mut scoped = CtxStack::from_root(stack.flatten());
                render_entry(env, state, included.as_ref(), &mut scoped)
            };
            state.inheritance_setup = prev_setup;
            let rendered = rendered?;
            state.pop_template();
            out.push_str(&rendered);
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
            let name = crate::value::value_to_string(&eval_to_value(env, state, template, stack)?);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.push_template(&name)?;
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let defs = collect_top_level_macros_cached(state, imported.as_ref());
            let exported_sets =
                eval_exported_top_level_sets(env, state, imported.as_ref(), stack, *with_context)?;
            state.pop_template();
            state.macro_namespaces.insert(alias.clone(), defs);
            state
                .macro_namespace_values
                .insert(alias.clone(), exported_sets);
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
            let name = crate::value::value_to_string(&eval_to_value(env, state, template, stack)?);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.push_template(&name)?;
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let defs = collect_top_level_macros_cached(state, imported.as_ref());
            let exported_sets =
                eval_exported_top_level_sets(env, state, imported.as_ref(), stack, *with_context)?;
            state.pop_template();
            let mut scope = HashMap::new();
            for (export_name, alias_opt) in names {
                let local = alias_opt.as_ref().unwrap_or(export_name);
                if let Some(mdef) = defs.get(export_name) {
                    scope.insert(local.clone(), mdef.clone());
                } else if let Some(v) = exported_sets.get(export_name) {
                    stack.set(local, v.clone());
                } else {
                    return Err(RunjucksError::new(format!("cannot import '{export_name}'")));
                }
            }
            state.push_macros(Arc::new(scope));
            Ok(())
        }
        Node::Extends { .. } => Err(RunjucksError::new(
            "`extends` is only valid at the top level of a loaded template",
        )),
        Node::Block { .. } if state.inheritance_setup => Ok(()),
        Node::Block { name, body } => {
            let to_render: Vec<Node> = if let Some(ref chains) = state.block_chains {
                chains
                    .get(name)
                    .and_then(|ch| ch.first().cloned())
                    .unwrap_or_else(|| body.clone())
            } else {
                body.clone()
            };
            let prev_super = state.super_context.take();
            state.super_context = Some((name.clone(), 0));
            let res = render_children_into(env, state, &to_render, stack, out);
            state.super_context = prev_super;
            res
        }
        Node::FilterBlock { name, args, body } => {
            #[cfg(feature = "async")]
            if env.async_custom_filters.contains_key(name) {
                return Err(RunjucksError::new(format!(
                    "`{name}` is an async filter and can only be used with `renderStringAsync()` or `renderTemplateAsync()`"
                )));
            }
            let mut captured = String::new();
            captured.reserve(body.len().saturating_mul(32));
            render_children_into(env, state, body, stack, &mut captured)?;
            let arg_vals: Vec<Value> = args
                .iter()
                .map(|a| eval_to_value(env, state, a, stack))
                .collect::<Result<_>>()?;
            let v = crate::filters::apply_builtin(
                env,
                &mut state.rng,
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
                    "`{% call %}` expects a macro call expression such as `wrap()` or `ns.wrap()`",
                ));
            };
            // Evaluate arguments before resolving the macro or installing its caller.
            with_evaluated_macro_args(
                env, state, args, kwargs, stack,
                |state, stack, arg_vals, kw_vals| {
                    let mdef = if let Expr::Variable(name) = macro_target.as_ref() {
                        state
                            .lookup_macro(name)
                            .cloned()
                            .ok_or_else(|| RunjucksError::new(format!("unknown macro `{name}`")))?
                    } else if let Expr::GetAttr { base, attr } = macro_target.as_ref() {
                        if let Expr::Variable(ns) = base.as_ref() {
                            state
                                .lookup_namespaced_macro(ns, attr)
                                .cloned()
                                .ok_or_else(|| RunjucksError::new(format!("unknown macro `{ns}.{attr}`")))?
                        } else {
                            return Err(RunjucksError::new(
                                "`{% call %}` only supports simple macro or `namespace.macro()` calls",
                            ));
                        }
                    } else {
                        return Err(RunjucksError::new(
                            "`{% call %}` only supports simple macro or `namespace.macro()` calls",
                        ));
                    };
                    let frame = CallerFrame {
                        body: body.clone(),
                        params: caller_params.clone(),
                    };
                    let module_closure_owned =
                        if let Expr::GetAttr { base, attr: _ } = macro_target.as_ref() {
                            if let Expr::Variable(ns) = base.as_ref() {
                                state.macro_namespace_values.get(ns).cloned()
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                    state.caller_stack.push(frame);
                    let res = render_macro_body_shared_into(
                        env,
                        state,
                        mdef.as_ref(),
                        arg_vals,
                        kw_vals,
                        stack,
                        module_closure_owned.as_ref(),
                        out,
                    );
                    state.caller_stack.pop();
                    res
                },
            )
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
            let sid = stack_identity(stack);
            let rev = stack.revision();
            let ctx_for_handler = match state.extension_context_cache.take() {
                Some((cached_sid, r, v)) if cached_sid == sid && r == rev => v,
                _ => Value::Object(stack.flatten()),
            };
            let body_s = if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into(env, state, nodes, stack, &mut captured)?;
                Some(captured)
            } else {
                None
            };
            let rendered = handler(&ctx_for_handler, args.as_str(), body_s)?;
            state.extension_context_cache = Some((sid, rev, ctx_for_handler));
            if env.autoescape {
                out.push_str(&crate::filters::escape_html(&rendered));
            } else {
                out.push_str(&rendered);
            }
            Ok(())
        }
        Node::AsyncEach { .. } => Err(RunjucksError::new(
            "`{% asyncEach %}` requires async render mode; use `renderStringAsync()` or `renderTemplateAsync()`",
        )),
        Node::AsyncAll { .. } => Err(RunjucksError::new(
            "`{% asyncAll %}` requires async render mode; use `renderStringAsync()` or `renderTemplateAsync()`",
        )),
        Node::IfAsync { .. } => Err(RunjucksError::new(
            "`{% ifAsync %}` requires async render mode; use `renderStringAsync()` or `renderTemplateAsync()`",
        )),
        Node::MacroDef(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::parse;

    struct UnstableLoader {
        templates: HashMap<String, String>,
    }

    impl TemplateLoader for UnstableLoader {
        fn load(&self, name: &str) -> Result<String> {
            self.templates
                .get(name)
                .cloned()
                .ok_or_else(|| RunjucksError::new(format!("template not found: {name}")))
        }
    }

    struct StableNoKeyLoader {
        templates: HashMap<String, String>,
    }

    impl TemplateLoader for StableNoKeyLoader {
        fn load(&self, name: &str) -> Result<String> {
            self.templates
                .get(name)
                .cloned()
                .ok_or_else(|| RunjucksError::new(format!("template not found: {name}")))
        }

        fn cache_keys_are_stable(&self) -> bool {
            true
        }
    }

    fn parse_root(src: &str) -> Node {
        let tokens = tokenize(src).expect("tokenize test template");
        parse(&tokens).expect("parse test template")
    }

    #[test]
    fn top_level_macro_cache_is_disabled_for_unstable_loaders() {
        let root = parse_root("{% macro hello() %}hi{% endmacro %}");
        let loader = UnstableLoader {
            templates: HashMap::new(),
        };
        let mut state = RenderState::new(Some(&loader), Some(0));

        let defs = collect_top_level_macros_cached(&mut state, &root);

        assert!(defs.contains_key("hello"));
        assert!(state.top_level_macro_cache.is_empty());
    }

    #[test]
    fn top_level_macro_cache_is_retained_for_stable_loaders() {
        let root = parse_root("{% macro hello() %}hi{% endmacro %}");
        let loader = HashMap::from([("macros.njk".to_string(), "unused".to_string())]);
        let mut state = RenderState::new(Some(&loader), Some(0));
        state
            .push_template("macros.njk")
            .expect("push template for cache key");

        let defs = collect_top_level_macros_cached(&mut state, &root);

        assert!(defs.contains_key("hello"));
        assert_eq!(state.top_level_macro_cache.len(), 1);
    }

    #[test]
    fn top_level_macro_cache_is_disabled_without_template_cache_key() {
        let root = parse_root("{% macro hello() %}hi{% endmacro %}");
        let loader = StableNoKeyLoader {
            templates: HashMap::from([("macros.njk".to_string(), "unused".to_string())]),
        };
        let mut state = RenderState::new(Some(&loader), Some(0));
        state
            .push_template("macros.njk")
            .expect("push template for cache key");

        let defs = collect_top_level_macros_cached(&mut state, &root);

        assert!(defs.contains_key("hello"));
        assert!(state.top_level_macro_cache.is_empty());
    }
}

fn render_switch_into(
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
            Cow::Owned(eval_to_value(env, state, disc_expr, stack)?)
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
                        Cow::Owned(eval_to_value(env, state, &c.cond, stack)?)
                    }
                }
            };
            if case_val.as_ref() == disc.as_ref() {
                start = Some(i);
                break;
            }
        }
        start
    };
    if let Some(mut idx) = start {
        loop {
            let body = &cases[idx].body;
            render_children_into(env, state, body, stack, out)?;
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
        render_children_into(env, state, db, stack, out)?;
    }
    Ok(())
}

fn inject_loop(stack: &mut CtxStack, i: usize, len: usize) {
    crate::render_common::inject_loop(&mut stack.frames, i, len);
    stack.bump_revision();
}

fn expr_uses_variable_name(expr: &Expr, needle: &str) -> bool {
    match expr {
        Expr::Variable(name) => name == needle,
        Expr::Literal(_) => false,
        Expr::Unary { expr, .. } => expr_uses_variable_name(expr, needle),
        Expr::Binary { left, right, .. } => {
            expr_uses_variable_name(left, needle) || expr_uses_variable_name(right, needle)
        }
        Expr::Compare { head, rest } => {
            expr_uses_variable_name(head, needle)
                || rest
                    .iter()
                    .any(|(_, rhs)| expr_uses_variable_name(rhs, needle))
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_uses_variable_name(cond, needle)
                || expr_uses_variable_name(then_expr, needle)
                || else_expr
                    .as_ref()
                    .is_some_and(|e| expr_uses_variable_name(e, needle))
        }
        Expr::GetAttr { base, .. } => expr_uses_variable_name(base, needle),
        Expr::GetItem { base, index } => {
            expr_uses_variable_name(base, needle) || expr_uses_variable_name(index, needle)
        }
        Expr::Slice { start, stop, step } => {
            start
                .as_ref()
                .is_some_and(|e| expr_uses_variable_name(e, needle))
                || stop
                    .as_ref()
                    .is_some_and(|e| expr_uses_variable_name(e, needle))
                || step
                    .as_ref()
                    .is_some_and(|e| expr_uses_variable_name(e, needle))
        }
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            expr_uses_variable_name(callee, needle)
                || args.iter().any(|e| expr_uses_variable_name(e, needle))
                || kwargs
                    .iter()
                    .any(|(_, e)| expr_uses_variable_name(e, needle))
        }
        Expr::Filter { input, args, .. } => {
            expr_uses_variable_name(input, needle)
                || args.iter().any(|e| expr_uses_variable_name(e, needle))
        }
        Expr::List(items) => items.iter().any(|e| expr_uses_variable_name(e, needle)),
        Expr::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_uses_variable_name(k, needle) || expr_uses_variable_name(v, needle)),
        Expr::RegexLiteral { .. } => false,
    }
}

fn nodes_use_variable_name(nodes: &[Node], needle: &str) -> bool {
    nodes.iter().any(|n| node_uses_variable_name(n, needle))
}

fn node_uses_variable_name(node: &Node, needle: &str) -> bool {
    match node {
        Node::Root(children) => nodes_use_variable_name(children, needle),
        Node::Text(_) | Node::MacroDef(_) => false,
        Node::Output(exprs) => exprs.iter().any(|e| expr_uses_variable_name(e, needle)),
        Node::If { branches } => branches.iter().any(|br| {
            br.cond
                .as_ref()
                .is_some_and(|e| expr_uses_variable_name(e, needle))
                || nodes_use_variable_name(&br.body, needle)
        }),
        Node::Switch {
            expr,
            cases,
            default_body,
        } => {
            expr_uses_variable_name(expr, needle)
                || cases.iter().any(|c| {
                    expr_uses_variable_name(&c.cond, needle)
                        || nodes_use_variable_name(&c.body, needle)
                })
                || default_body
                    .as_ref()
                    .is_some_and(|nodes| nodes_use_variable_name(nodes, needle))
        }
        Node::For {
            iter,
            body,
            else_body,
            ..
        } => {
            expr_uses_variable_name(iter, needle)
                || nodes_use_variable_name(body, needle)
                || else_body
                    .as_ref()
                    .is_some_and(|nodes| nodes_use_variable_name(nodes, needle))
        }
        Node::Set { value, body, .. } => {
            value
                .as_ref()
                .is_some_and(|e| expr_uses_variable_name(e, needle))
                || body
                    .as_ref()
                    .is_some_and(|nodes| nodes_use_variable_name(nodes, needle))
        }
        Node::Include {
            template,
            with_context,
            ..
        } => {
            expr_uses_variable_name(template, needle)
                || (needle == "loop" && !matches!(with_context, Some(false)))
        }
        Node::Import { template, .. } | Node::FromImport { template, .. } => {
            expr_uses_variable_name(template, needle)
        }
        Node::Extends { parent } => expr_uses_variable_name(parent, needle),
        Node::Block { body, .. } => nodes_use_variable_name(body, needle),
        Node::FilterBlock { args, body, .. } => {
            args.iter().any(|e| expr_uses_variable_name(e, needle))
                || nodes_use_variable_name(body, needle)
        }
        Node::CallBlock { callee, body, .. } => {
            expr_uses_variable_name(callee, needle) || nodes_use_variable_name(body, needle)
        }
        Node::ExtensionTag { body, .. } => body
            .as_ref()
            .is_some_and(|nodes| nodes_use_variable_name(nodes, needle)),
        Node::AsyncEach {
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
            expr_uses_variable_name(iter, needle)
                || nodes_use_variable_name(body, needle)
                || else_body
                    .as_ref()
                    .is_some_and(|nodes| nodes_use_variable_name(nodes, needle))
        }
        Node::IfAsync { branches } => branches.iter().any(|br| {
            br.cond
                .as_ref()
                .is_some_and(|e| expr_uses_variable_name(e, needle))
                || nodes_use_variable_name(&br.body, needle)
        }),
    }
}

fn render_for_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    vars: &ForVars,
    iter_expr: &Expr,
    body: &[Node],
    else_body: Option<&[Node]>,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let shared = eval_to_shared_value(env, state, iter_expr, stack)?;
    match Arc::try_unwrap(shared) {
        Ok(v) => {
            let it = iterable_from_value(v);
            if iterable_empty(&it) {
                return if let Some(eb) = else_body {
                    render_children_into(env, state, eb, stack, out)
                } else {
                    Ok(())
                };
            }

            stack.push_frame();

            let loop_key = (body.as_ptr() as usize, body.len());
            let needs_loop_object = if let Some(cached) = state.loop_usage_cache.get(&loop_key) {
                *cached
            } else {
                let computed = nodes_use_variable_name(body, "loop");
                state.loop_usage_cache.insert(loop_key, computed);
                computed
            };

            match (vars, it) {
                (ForVars::Single(x), Iterable::Rows(items)) => {
                    let len = items.len();
                    out.reserve(len.saturating_mul(16));
                    for (i, item) in items.into_iter().enumerate() {
                        if needs_loop_object {
                            inject_loop(stack, i, len);
                        }
                        stack.set_local(x, item);
                        render_children_into(env, state, body, stack, out)?;
                    }
                }
                (ForVars::Multi(names), Iterable::Rows(rows)) if names.len() >= 2 => {
                    let len = rows.len();
                    out.reserve(len.saturating_mul(16));
                    for (i, row) in rows.into_iter().enumerate() {
                        if needs_loop_object {
                            inject_loop(stack, i, len);
                        }
                        if let Value::Array(cols) = row {
                            for (u, name) in names.iter().enumerate() {
                                let cell = cols.get(u).cloned().unwrap_or(Value::Null);
                                stack.set_local(name, cell);
                            }
                        } else {
                            for name in names {
                                stack.set_local(name, Value::Null);
                            }
                        }
                        render_children_into(env, state, body, stack, out)?;
                    }
                }
                (ForVars::Multi(names), Iterable::Pairs(pairs)) if names.len() == 2 => {
                    let len = pairs.len();
                    out.reserve(len.saturating_mul(16));
                    for (i, (k, v)) in pairs.into_iter().enumerate() {
                        if needs_loop_object {
                            inject_loop(stack, i, len);
                        }
                        stack.set_local(&names[0], Value::String(k));
                        stack.set_local(&names[1], v);
                        render_children_into(env, state, body, stack, out)?;
                    }
                }
                (ForVars::Single(_), _) | (ForVars::Multi(_), _) => {
                    stack.pop_frame();
                    return if let Some(eb) = else_body {
                        render_children_into(env, state, eb, stack, out)
                    } else {
                        Ok(())
                    };
                }
            }

            stack.pop_frame();
            Ok(())
        }
        Err(arc_v) => {
            let empty = match arc_v.as_ref() {
                Value::Array(a) => a.is_empty(),
                Value::Object(o) => o.is_empty(),
                _ => true,
            };
            if empty {
                return if let Some(eb) = else_body {
                    render_children_into(env, state, eb, stack, out)
                } else {
                    Ok(())
                };
            }

            stack.push_frame();

            let loop_key = (body.as_ptr() as usize, body.len());
            let needs_loop_object = if let Some(cached) = state.loop_usage_cache.get(&loop_key) {
                *cached
            } else {
                let computed = nodes_use_variable_name(body, "loop");
                state.loop_usage_cache.insert(loop_key, computed);
                computed
            };

            match (vars, arc_v.as_ref()) {
                (ForVars::Single(x), Value::Array(items)) => {
                    let len = items.len();
                    out.reserve(len.saturating_mul(16));
                    for (i, item) in items.iter().enumerate() {
                        if needs_loop_object {
                            inject_loop(stack, i, len);
                        }
                        stack.set_local(x, item.clone());
                        render_children_into(env, state, body, stack, out)?;
                    }
                }
                (ForVars::Multi(names), Value::Array(rows)) if names.len() >= 2 => {
                    let len = rows.len();
                    out.reserve(len.saturating_mul(16));
                    for (i, row) in rows.iter().enumerate() {
                        if needs_loop_object {
                            inject_loop(stack, i, len);
                        }
                        if let Value::Array(cols) = row {
                            for (u, name) in names.iter().enumerate() {
                                let cell = cols.get(u).cloned().unwrap_or(Value::Null);
                                stack.set_local(name, cell);
                            }
                        } else {
                            for name in names {
                                stack.set_local(name, Value::Null);
                            }
                        }
                        render_children_into(env, state, body, stack, out)?;
                    }
                }
                (ForVars::Multi(names), Value::Object(obj)) if names.len() == 2 => {
                    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
                    keys.sort_unstable();
                    let len = keys.len();
                    out.reserve(len.saturating_mul(16));
                    for (i, k) in keys.into_iter().enumerate() {
                        if needs_loop_object {
                            inject_loop(stack, i, len);
                        }
                        let v = obj.get(k).cloned().unwrap_or(Value::Null);
                        stack.set_local(&names[0], Value::String(k.to_string()));
                        stack.set_local(&names[1], v);
                        render_children_into(env, state, body, stack, out)?;
                    }
                }
                (ForVars::Single(_), _) | (ForVars::Multi(_), _) => {
                    stack.pop_frame();
                    return if let Some(eb) = else_body {
                        render_children_into(env, state, eb, stack, out)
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

fn render_children(
    env: &Environment,
    state: &mut RenderState<'_>,
    nodes: &[Node],
    stack: &mut CtxStack,
) -> Result<String> {
    let mut out = String::new();
    out.reserve(nodes.len().saturating_mul(32));
    render_children_into(env, state, nodes, stack, &mut out)?;
    Ok(out)
}

fn render_children_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    nodes: &[Node],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    for child in nodes {
        render_node_into(env, state, child, stack, out)?;
    }
    Ok(())
}

fn render_output_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    exprs: &[Expr],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    for e in exprs {
        eval_for_output_into(env, state, e, stack, out)?;
    }
    Ok(())
}

#[cfg(feature = "async")]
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
    #[cfg(feature = "async")]
    if filter_chain_has_async_override(env, e) {
        return None;
    }
    let (chain, leaf) = peel_builtin_filter_chain_small(e, &env.custom_filters)?;
    let rev_names = chain.as_slice();
    let skip_root = |root_name: &str| {
        state.macro_namespaces.contains_key(root_name)
            || state.macro_namespace_values.contains_key(root_name)
    };
    match resolve_plain_value_or_attr_chain_ref(env, stack, leaf, skip_root) {
        Ok(Some(v)) => Some(apply_builtin_filter_chain_on_cow_value(v, rev_names)),
        Ok(None) => match leaf {
            Expr::Literal(Value::String(s)) => {
                let mut current = s.clone();
                for n in rev_names {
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
                            current = crate::filters::title_string_slice(&current);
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

fn eval_is_truthy(
    env: &Environment,
    state: &mut RenderState<'_>,
    expr: &Expr,
    stack: &mut CtxStack,
) -> Result<bool> {
    match expr {
        Expr::Literal(v) => Ok(is_truthy(v)),
        Expr::Variable(_) | Expr::GetAttr { .. } => {
            let skip_root = |root_name: &str| {
                state.macro_namespaces.contains_key(root_name)
                    || state.macro_namespace_values.contains_key(root_name)
            };
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, expr, skip_root)? {
                Ok(is_truthy(v.as_ref()))
            } else {
                Ok(is_truthy(&eval_to_value(env, state, expr, stack)?))
            }
        }
        Expr::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } => Ok(!eval_is_truthy(env, state, inner, stack)?),
        Expr::Binary {
            op: BinOp::And,
            left,
            right,
        } => {
            if !eval_is_truthy(env, state, left, stack)? {
                Ok(false)
            } else {
                eval_is_truthy(env, state, right, stack)
            }
        }
        Expr::Binary {
            op: BinOp::Or,
            left,
            right,
        } => {
            if eval_is_truthy(env, state, left, stack)? {
                Ok(true)
            } else {
                eval_is_truthy(env, state, right, stack)
            }
        }
        _ => Ok(is_truthy(&eval_to_value(env, state, expr, stack)?)),
    }
}

fn eval_for_output_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match e {
        Expr::Literal(v) => {
            push_value_for_output(out, v, false);
            Ok(())
        }
        Expr::Variable(name) => {
            let v = env.resolve_variable_ref(stack, name)?;
            push_value_for_output(out, v.as_ref(), env.autoescape);
            Ok(())
        }
        Expr::GetAttr { .. } => {
            let skip_root = |root_name: &str| {
                state.macro_namespaces.contains_key(root_name)
                    || state.macro_namespace_values.contains_key(root_name)
            };
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, e, skip_root)? {
                push_value_for_output(out, v.as_ref(), env.autoescape);
                return Ok(());
            }
            let v = eval_to_value(env, state, e, stack)?;
            push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
        Expr::GetItem { base, index } => {
            if matches!(
                index.as_ref(),
                Expr::Literal(Value::Number(_)) | Expr::Literal(Value::String(_))
            ) {
                let skip_root = |root_name: &str| {
                    state.macro_namespaces.contains_key(root_name)
                        || state.macro_namespace_values.contains_key(root_name)
                };
                if let Some(base_val) =
                    resolve_plain_value_or_attr_chain_ref(env, stack, base, skip_root)?
                {
                    if is_undefined_value(base_val.as_ref()) || base_val.as_ref().is_null() {
                        return Ok(());
                    }
                    match (base_val.as_ref(), index.as_ref()) {
                        (Value::Array(a), Expr::Literal(Value::Number(n))) => {
                            let idx = n
                                .as_u64()
                                .or_else(|| n.as_f64().map(|x| x as u64))
                                .unwrap_or(0) as usize;
                            if let Some(item) = a.get(idx) {
                                push_value_for_output(out, item, env.autoescape);
                            }
                            return Ok(());
                        }
                        (Value::Object(o), Expr::Literal(Value::String(k))) => {
                            if let Some(item) = o.get(k) {
                                push_value_for_output(out, item, env.autoescape);
                            }
                            return Ok(());
                        }
                        _ => return Ok(()),
                    }
                }
            }
            let v = eval_to_value(env, state, e, stack)?;
            push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            let mut selected = if eval_is_truthy(env, state, cond, stack)? {
                then_expr.as_ref()
            } else if let Some(els) = else_expr {
                els.as_ref()
            } else {
                return Ok(());
            };
            while let Expr::InlineIf {
                cond,
                then_expr,
                else_expr,
            } = selected
            {
                selected = if eval_is_truthy(env, state, cond, stack)? {
                    then_expr.as_ref()
                } else if let Some(els) = else_expr {
                    els.as_ref()
                } else {
                    return Ok(());
                };
            }
            if let Expr::Literal(v) = selected {
                // Only a directly rendered literal skips escaping; a conditional
                // renders the selected value with the environment's autoescape.
                push_value_for_output(out, v, env.autoescape);
                Ok(())
            } else {
                eval_for_output_into(env, state, selected, stack, out)
            }
        }
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            if let Expr::Variable(name) = callee.as_ref() {
                if let Some(mdef) = state.lookup_macro(name).cloned() {
                    return render_macro_call_shared_into(
                        env,
                        state,
                        mdef.as_ref(),
                        args,
                        kwargs,
                        stack,
                        None,
                        out,
                    );
                }
                if name == "caller" {
                    let frame = state.caller_stack.last().cloned().ok_or_else(|| {
                        RunjucksError::new(
                            "`caller()` is only valid inside a macro invoked from `{% call %}`",
                        )
                    })?;
                    return render_caller_call_shared_into(
                        env, state, &frame, args, kwargs, stack, out,
                    );
                }
                if name == "super" {
                    if !args.is_empty() || !kwargs.is_empty() {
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
                    let res = render_children_into(env, state, &body_to_render, stack, out);
                    state.super_context = prev;
                    return res;
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if let Expr::Variable(ns) = base.as_ref() {
                    if let Some(mdef) = state.lookup_namespaced_macro(ns, attr).cloned() {
                        let mc = state.macro_namespace_values.get(ns).cloned();
                        return render_macro_call_shared_into(
                            env,
                            state,
                            mdef.as_ref(),
                            args,
                            kwargs,
                            stack,
                            mc.as_ref(),
                            out,
                        );
                    }
                }
            }
            let v = eval_to_value(env, state, e, stack)?;
            push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
        Expr::Filter { name, args, .. } => {
            #[cfg(feature = "async")]
            if env.async_custom_filters.contains_key(name) {
                return Err(RunjucksError::new(format!(
                    "`{name}` is an async filter and can only be used with `renderStringAsync()` or `renderTemplateAsync()`"
                )));
            }
            if args.is_empty() {
                #[cfg(feature = "async")]
                let has_async = filter_chain_has_async_override(env, e);
                #[cfg(not(feature = "async"))]
                let has_async = false;
                if !has_async {
                    if let Some((chain, leaf)) =
                        peel_builtin_filter_chain_small(e, &env.custom_filters)
                    {
                        let rev_names = chain.as_slice();
                        let skip_root = |root_name: &str| {
                            state.macro_namespaces.contains_key(root_name)
                                || state.macro_namespace_values.contains_key(root_name)
                        };
                        if let Some(v) =
                            resolve_plain_value_or_attr_chain_ref(env, stack, leaf, skip_root)?
                        {
                            push_builtin_filter_chain_output(
                                out,
                                v.as_ref(),
                                rev_names,
                                env.autoescape,
                            );
                            return Ok(());
                        }
                        match leaf {
                            Expr::Literal(lit @ Value::String(_)) => {
                                push_builtin_filter_chain_output(
                                    out,
                                    lit,
                                    rev_names,
                                    env.autoescape,
                                );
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
            }
            let v = eval_to_value(env, state, e, stack)?;
            push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
        _ => {
            let v = eval_to_value(env, state, e, stack)?;
            push_value_for_output(out, &v, env.autoescape);
            Ok(())
        }
    }
}

fn eval_slice_bound(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: Option<&Expr>,
    stack: &mut CtxStack,
) -> Result<Option<i64>> {
    let Some(e) = e else {
        return Ok(None);
    };
    let v = eval_to_value(env, state, e, stack)?;
    if v.is_null() || crate::value::is_undefined_value(&v) {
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

fn render_macro_body_shared_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Arc<Value>],
    kwargs: &[(&str, Arc<Value>)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    let mut stack = outer.fork_isolated();
    stack.push_frame_with_capacity(module_closure.map_or(0, HashMap::len) + m.params.len());
    if kwargs.is_empty() {
        let inner = Arc::make_mut(
            stack
                .frames
                .last_mut()
                .expect("macro body requires an active local frame"),
        );
        if let Some(mc) = module_closure {
            for (k, v) in mc {
                inner.insert(k.clone(), Arc::new(v.clone()));
            }
        }
        for (i, p) in m.params.iter().enumerate() {
            let val = if let Some(v) = positional.get(i) {
                Arc::clone(v)
            } else if let Some(ref d) = p.default {
                Arc::new(eval_to_value(env, state, d, outer)?)
            } else {
                Arc::new(Value::Null)
            };
            inner.insert(p.name.clone(), val);
        }
    } else {
        let inner = Arc::make_mut(
            stack
                .frames
                .last_mut()
                .expect("macro body requires an active local frame"),
        );
        if let Some(mc) = module_closure {
            for (k, v) in mc {
                inner.insert(k.clone(), Arc::new(v.clone()));
            }
        }
        for (i, p) in m.params.iter().enumerate() {
            let val = if let Some(v) = positional.get(i) {
                Arc::clone(v)
            } else if let Some((_, v)) = kwargs.iter().rev().find(|(k, _)| *k == p.name.as_str()) {
                Arc::clone(v)
            } else if let Some(ref d) = p.default {
                Arc::new(eval_to_value(env, state, d, outer)?)
            } else {
                Arc::new(Value::Null)
            };
            inner.insert(p.name.clone(), val);
        }
    }
    render_children_into(env, state, &m.body, &mut stack, out)
}

fn render_macro_call_shared_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    mdef: &MacroDef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    with_evaluated_macro_args(
        env, state, args, kwargs, stack,
        |state, stack, arg_vals, kw_vals| {
            render_macro_body_shared_into(
                env, state, mdef, arg_vals, kw_vals, stack, module_closure, out,
            )
        },
    )
}

/// Evaluates positional and keyword arguments before invoking the macro.
/// Up to three positional arguments are stored on the stack.
fn with_evaluated_macro_args(
    env: &Environment,
    state: &mut RenderState<'_>,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    render: impl FnOnce(
        &mut RenderState<'_>,
        &mut CtxStack,
        &[Arc<Value>],
        &[(&str, Arc<Value>)],
    ) -> Result<()>,
) -> Result<()> {
    if kwargs.is_empty() {
        match args {
            [] => render(state, stack, &[], &[]),
            [a0] => {
                let arg_vals = [eval_to_shared_value(env, state, a0, stack)?];
                render(state, stack, &arg_vals, &[])
            }
            [a0, a1] => {
                let arg_vals = [
                    eval_to_shared_value(env, state, a0, stack)?,
                    eval_to_shared_value(env, state, a1, stack)?,
                ];
                render(state, stack, &arg_vals, &[])
            }
            [a0, a1, a2] => {
                let arg_vals = [
                    eval_to_shared_value(env, state, a0, stack)?,
                    eval_to_shared_value(env, state, a1, stack)?,
                    eval_to_shared_value(env, state, a2, stack)?,
                ];
                render(state, stack, &arg_vals, &[])
            }
            _ => {
                let arg_vals: Vec<Arc<Value>> = args
                    .iter()
                    .map(|a| eval_to_shared_value(env, state, a, stack))
                    .collect::<Result<_>>()?;
                render(state, stack, &arg_vals, &[])
            }
        }
    } else {
        let arg_vals: Vec<Arc<Value>> = args
            .iter()
            .map(|a| eval_to_shared_value(env, state, a, stack))
            .collect::<Result<_>>()?;
        let kw_vals: Vec<(&str, Arc<Value>)> = kwargs
            .iter()
            .map(|(k, e)| Ok((k.as_str(), eval_to_shared_value(env, state, e, stack)?)))
            .collect::<Result<_>>()?;
        render(state, stack, &arg_vals, &kw_vals)
    }
}

fn render_macro_call_shared(
    env: &Environment,
    state: &mut RenderState<'_>,
    mdef: &MacroDef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
) -> Result<String> {
    let mut out = String::with_capacity(mdef.body.len().saturating_mul(32));
    render_macro_call_shared_into(env, state, mdef, args, kwargs, stack, module_closure, &mut out)?;
    Ok(out)
}

/// Renders the `{% call %}` body for `caller()` / `caller(args…)` directly into `out`.
fn render_caller_invocation_shared_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    frame: &CallerFrame,
    positional: &[Arc<Value>],
    kwargs: &[(&str, Arc<Value>)],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    if frame.params.is_empty() {
        if !positional.is_empty() || !kwargs.is_empty() {
            return Err(RunjucksError::new("`caller()` takes no arguments"));
        }
        return render_children_into(env, state, &frame.body, stack, out);
    }
    stack.push_frame_with_capacity(frame.params.len());
    for (i, p) in frame.params.iter().enumerate() {
        let val = if let Some(v) = positional.get(i) {
            Arc::clone(v)
        } else if let Some((_, v)) = kwargs.iter().rev().find(|(k, _)| *k == p.name.as_str()) {
            Arc::clone(v)
        } else if let Some(ref d) = p.default {
            Arc::new(eval_to_value(env, state, d, stack)?)
        } else {
            Arc::new(Value::Null)
        };
        stack.insert_local_shared(&p.name, val);
    }
    let res = render_children_into(env, state, &frame.body, stack, out);
    stack.pop_frame();
    res
}

fn render_caller_call_shared_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    frame: &CallerFrame,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    if kwargs.is_empty() {
        match args {
            [] => render_caller_invocation_shared_into(env, state, frame, &[], &[], stack, out),
            [a0] => {
                let arg_vals = [eval_to_shared_value(env, state, a0, stack)?];
                render_caller_invocation_shared_into(env, state, frame, &arg_vals, &[], stack, out)
            }
            [a0, a1] => {
                let arg_vals = [
                    eval_to_shared_value(env, state, a0, stack)?,
                    eval_to_shared_value(env, state, a1, stack)?,
                ];
                render_caller_invocation_shared_into(env, state, frame, &arg_vals, &[], stack, out)
            }
            [a0, a1, a2] => {
                let arg_vals = [
                    eval_to_shared_value(env, state, a0, stack)?,
                    eval_to_shared_value(env, state, a1, stack)?,
                    eval_to_shared_value(env, state, a2, stack)?,
                ];
                render_caller_invocation_shared_into(env, state, frame, &arg_vals, &[], stack, out)
            }
            _ => {
                let arg_vals: Vec<Arc<Value>> = args
                    .iter()
                    .map(|a| eval_to_shared_value(env, state, a, stack))
                    .collect::<Result<_>>()?;
                render_caller_invocation_shared_into(env, state, frame, &arg_vals, &[], stack, out)
            }
        }
    } else {
        let arg_vals: Vec<Arc<Value>> = args
            .iter()
            .map(|a| eval_to_shared_value(env, state, a, stack))
            .collect::<Result<_>>()?;
        let kw_vals: Vec<(&str, Arc<Value>)> = kwargs
            .iter()
            .map(|(k, e)| Ok((k.as_str(), eval_to_shared_value(env, state, e, stack)?)))
            .collect::<Result<_>>()?;
        render_caller_invocation_shared_into(env, state, frame, &arg_vals, &kw_vals, stack, out)
    }
}

fn eval_to_shared_value(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Arc<Value>> {
    match e {
        Expr::Variable(name) => {
            if let Some(v) = stack.get_shared(name) {
                Ok(v)
            } else if let Some(v) = env.globals.get(name) {
                Ok(Arc::new(v.clone()))
            } else if env.throw_on_undefined {
                Err(RunjucksError::new(format!("undefined variable: `{name}`")))
            } else {
                Ok(Arc::new(undefined_value()))
            }
        }
        Expr::Literal(v) => Ok(Arc::new(v.clone())),
        _ => Ok(Arc::new(eval_to_value(env, state, e, stack)?)),
    }
}

/// Left-to-right binary operands: borrow vars/literals; if RHS needs full eval, own LHS first so
/// `stack` can be borrowed mutably without overlapping `resolve_variable_ref` borrows.
fn eval_binary_pair<F>(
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
        Expr::Literal(v) => Cow::Borrowed(v),
        Expr::Variable(_) | Expr::GetAttr { .. } => {
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, left, |root_name| {
                state.macro_namespaces.contains_key(root_name)
                    || state.macro_namespace_values.contains_key(root_name)
            })? {
                v
            } else {
                Cow::Owned(eval_to_value(env, state, left, stack)?)
            }
        }
        _ => Cow::Owned(eval_to_value(env, state, left, stack)?),
    };
    let b = match right {
        Expr::Literal(v) => Cow::Borrowed(v),
        Expr::Variable(_) | Expr::GetAttr { .. } => {
            if let Some(v) =
                resolve_plain_value_or_attr_chain_ref(env, stack, right, |root_name| {
                    state.macro_namespaces.contains_key(root_name)
                        || state.macro_namespace_values.contains_key(root_name)
                })?
            {
                v
            } else {
                let ao = a.into_owned();
                let bv = eval_to_value(env, state, right, stack)?;
                return f(&ao, &bv);
            }
        }
        _ => {
            let ao = a.into_owned();
            let bv = eval_to_value(env, state, right, stack)?;
            return f(&ao, &bv);
        }
    };
    f(a.as_ref(), b.as_ref())
}

fn eval_to_value(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Value> {
    match e {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Variable(name) => env.resolve_variable(stack, name),
        Expr::Unary { op, expr } => match op {
            UnaryOp::Not => Ok(Value::Bool(!eval_is_truthy(env, state, expr, stack)?)),
            UnaryOp::Neg => {
                if let Expr::Variable(name) = expr.as_ref() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    let n = as_number(v.as_ref())
                        .ok_or_else(|| RunjucksError::new("unary '-' expects a numeric value"))?;
                    return Ok(json_num(-n));
                }
                let v = eval_to_value(env, state, expr, stack)?;
                let n = as_number(&v)
                    .ok_or_else(|| RunjucksError::new("unary '-' expects a numeric value"))?;
                Ok(json_num(-n))
            }
            UnaryOp::Pos => {
                if let Expr::Variable(name) = expr.as_ref() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    if let Some(n) = as_number(v.as_ref()) {
                        return Ok(json_num(n));
                    }
                    return Ok(v.into_owned());
                }
                let v = eval_to_value(env, state, expr, stack)?;
                Ok(v)
            }
        },
        Expr::Binary { op, left, right } => match op {
            BinOp::Add => {
                eval_binary_pair(env, state, stack, left, right, |a, b| Ok(add_like_js(a, b)))
            }
            BinOp::Concat => {
                let mut s = String::new();
                eval_for_output_into(env, state, left, stack, &mut s)?;
                eval_for_output_into(env, state, right, stack, &mut s)?;
                Ok(Value::String(s))
            }
            BinOp::Sub => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = as_number(a).ok_or_else(|| RunjucksError::new("`-` expects numbers"))?;
                let y = as_number(b).ok_or_else(|| RunjucksError::new("`-` expects numbers"))?;
                Ok(json_num(x - y))
            }),
            BinOp::Mul => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = as_number(a).ok_or_else(|| RunjucksError::new("`*` expects numbers"))?;
                let y = as_number(b).ok_or_else(|| RunjucksError::new("`*` expects numbers"))?;
                Ok(json_num(x * y))
            }),
            BinOp::Div => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = as_number(a).ok_or_else(|| RunjucksError::new("`/` expects numbers"))?;
                let y = as_number(b).ok_or_else(|| RunjucksError::new("`/` expects numbers"))?;
                Ok(json!(x / y))
            }),
            BinOp::FloorDiv => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = as_number(a).ok_or_else(|| RunjucksError::new("`//` expects numbers"))?;
                let y = as_number(b).ok_or_else(|| RunjucksError::new("`//` expects numbers"))?;
                if y == 0.0 {
                    return Err(RunjucksError::new("division by zero"));
                }
                Ok(json_num((x / y).floor()))
            }),
            BinOp::Mod => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = as_number(a).ok_or_else(|| RunjucksError::new("`%` expects numbers"))?;
                let y = as_number(b).ok_or_else(|| RunjucksError::new("`%` expects numbers"))?;
                Ok(json_num(x % y))
            }),
            BinOp::Pow => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = as_number(a).ok_or_else(|| RunjucksError::new("`**` expects numbers"))?;
                let y = as_number(b).ok_or_else(|| RunjucksError::new("`**` expects numbers"))?;
                Ok(json!(x.powf(y)))
            }),
            BinOp::And => {
                let l = eval_to_value(env, state, left, stack)?;
                if !is_truthy(&l) {
                    return Ok(l);
                }
                eval_to_value(env, state, right, stack)
            }
            BinOp::Or => {
                let l = eval_to_value(env, state, left, stack)?;
                if is_truthy(&l) {
                    return Ok(l);
                }
                eval_to_value(env, state, right, stack)
            }
            BinOp::In => eval_binary_pair(env, state, stack, left, right, |k, c| {
                Ok(Value::Bool(eval_in(k, c)?))
            }),
            BinOp::Is => {
                let (test_name, arg_exprs) = is_test_parts(right).ok_or_else(|| {
                    RunjucksError::new("`is` test must be an identifier, call, string, or null")
                })?;
                if test_name == "defined" {
                    if let Expr::Variable(n) = &**left {
                        return Ok(Value::Bool(stack.defined(n)));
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
                    let v = match left.as_ref() {
                        Expr::Literal(lit) => Cow::Borrowed(lit),
                        Expr::Variable(_) | Expr::GetAttr { .. } => {
                            if let Some(b) = resolve_plain_value_or_attr_chain_ref(
                                env,
                                stack,
                                left,
                                |root_name| {
                                    state.macro_namespaces.contains_key(root_name)
                                        || state.macro_namespace_values.contains_key(root_name)
                                },
                            )? {
                                b
                            } else {
                                Cow::Owned(eval_to_value(env, state, left, stack)?)
                            }
                        }
                        _ => Cow::Owned(eval_to_value(env, state, left, stack)?),
                    };
                    return Ok(Value::Bool(env.apply_is_test(
                        test_name,
                        v.as_ref(),
                        &[],
                    )?));
                }
                let arg_vals: Vec<Value> = arg_exprs
                    .iter()
                    .map(|e| eval_to_value(env, state, e, stack))
                    .collect::<Result<_>>()?;
                let v = match left.as_ref() {
                    Expr::Literal(lit) => Cow::Borrowed(lit),
                    Expr::Variable(_) | Expr::GetAttr { .. } => {
                        if let Some(b) = resolve_plain_value_or_attr_chain_ref(
                            env,
                            stack,
                            left,
                            |root_name| {
                                state.macro_namespaces.contains_key(root_name)
                                    || state.macro_namespace_values.contains_key(root_name)
                            },
                        )? {
                            b
                        } else {
                            Cow::Owned(eval_to_value(env, state, left, stack)?)
                        }
                    }
                    _ => Cow::Owned(eval_to_value(env, state, left, stack)?),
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
                return eval_binary_pair(env, state, stack, head, rhs_e, |l, r| {
                    Ok(Value::Bool(compare_values(l, *op, r)))
                });
            }
            let mut acc = eval_to_value(env, state, head, stack)?;
            for (op, rhs_e) in rest.iter() {
                let r = eval_to_value(env, state, rhs_e, stack)?;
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
            if eval_is_truthy(env, state, cond, stack)? {
                eval_to_value(env, state, then_expr, stack)
            } else if let Some(els) = else_expr {
                eval_to_value(env, state, els, stack)
            } else {
                Ok(Value::Null)
            }
        }
        Expr::GetAttr { base, attr } => {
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
            let skip_root = |root_name: &str| {
                state.macro_namespaces.contains_key(root_name)
                    || state.macro_namespace_values.contains_key(root_name)
            };
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, e, skip_root)? {
                return Ok(v.into_owned());
            }
            let b = eval_to_value(env, state, base, stack)?;
            if is_undefined_value(&b) || b.is_null() {
                return Ok(undefined_value());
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
                let start_v = eval_slice_bound(env, state, s.as_deref(), stack)?;
                let stop_v = eval_slice_bound(env, state, st.as_deref(), stack)?;
                let step_v = eval_slice_bound(env, state, step_e.as_deref(), stack)?;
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
                let b = eval_to_value(env, state, base, stack)?;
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
                            match base_val.as_ref() {
                                Value::Array(a) => {
                                    return Ok(a.get(idx).cloned().unwrap_or_else(undefined_value));
                                }
                                _ => return Ok(undefined_value()),
                            }
                        }
                        Expr::Literal(Value::String(k)) => match base_val.as_ref() {
                            Value::Object(o) => {
                                return Ok(o.get(k).cloned().unwrap_or_else(undefined_value));
                            }
                            _ => return Ok(undefined_value()),
                        },
                        _ => {}
                    }
                }
                let b = eval_to_value(env, state, base, stack)?;
                if is_undefined_value(&b) || b.is_null() {
                    return Ok(undefined_value());
                }
                let i = eval_to_value(env, state, idx_e, stack)?;
                match (&b, &i) {
                    (Value::Array(a), Value::Number(n)) => {
                        let idx = n
                            .as_u64()
                            .or_else(|| n.as_f64().map(|x| x as u64))
                            .unwrap_or(0) as usize;
                        Ok(a.get(idx).cloned().unwrap_or_else(undefined_value))
                    }
                    (Value::Object(o), Value::String(k)) => {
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
            if let Expr::Variable(name) = callee.as_ref() {
                if let Some(mdef) = state.lookup_macro(name).cloned() {
                    let s = render_macro_call_shared(
                        env,
                        state,
                        mdef.as_ref(),
                        args,
                        kwargs,
                        stack,
                        None,
                    )?;
                    return Ok(mark_safe(s));
                }
                if name == "caller" {
                    let frame = state.caller_stack.last().cloned().ok_or_else(|| {
                        RunjucksError::new(
                            "`caller()` is only valid inside a macro invoked from `{% call %}`",
                        )
                    })?;
                    let mut s = String::with_capacity(frame.body.len().saturating_mul(32));
                    render_caller_call_shared_into(
                        env, state, &frame, args, kwargs, stack, &mut s,
                    )?;
                    return Ok(mark_safe(s));
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if let Expr::Variable(ns) = base.as_ref() {
                    if let Some(mdef) = state.lookup_namespaced_macro(ns, attr).cloned() {
                        let mc = state.macro_namespace_values.get(ns).cloned();
                        let s = render_macro_call_shared(
                            env,
                            state,
                            mdef.as_ref(),
                            args,
                            kwargs,
                            stack,
                            mc.as_ref(),
                        )?;
                        return Ok(mark_safe(s));
                    }
                }
            }
            let arg_vals: Vec<Value> = args
                .iter()
                .map(|a| eval_to_value(env, state, a, stack))
                .collect::<Result<_>>()?;
            let kw_vals: Vec<(String, Value)> = kwargs
                .iter()
                .map(|(k, e)| Ok((k.clone(), eval_to_value(env, state, e, stack)?)))
                .collect::<Result<_>>()?;
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if attr == "test" {
                    let base_v = eval_to_value(env, state, base, stack)?;
                    if crate::value::is_regexp_value(&base_v) {
                        if !kw_vals.is_empty() {
                            return Err(RunjucksError::new(
                                "regex `.test` does not accept keyword arguments",
                            ));
                        }
                        if arg_vals.len() != 1 {
                            return Err(RunjucksError::new(
                                "regex `.test` expects exactly one argument",
                            ));
                        }
                        let Some((pat, fl)) = crate::value::regexp_pattern_flags(&base_v) else {
                            return Err(RunjucksError::new("invalid regex value"));
                        };
                        let s = crate::value::value_to_string(&arg_vals[0]);
                        return Ok(Value::Bool(crate::js_regex::regexp_test(&pat, &fl, &s)?));
                    }
                }
            }
            if let Expr::GetAttr { base, attr } = callee.as_ref() {
                if attr == "next" && arg_vals.is_empty() && kw_vals.is_empty() {
                    let b = eval_to_value(env, state, base, stack)?;
                    if let Some(id) = parse_cycler_id(&b) {
                        if let Some(c) = state.cyclers.get_mut(id) {
                            return Ok(c.next());
                        }
                        return Ok(Value::Null);
                    }
                }
            }
            if let Expr::Variable(name) = callee.as_ref() {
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
                    let s = render_children(env, state, &body_to_render, stack)?;
                    state.super_context = prev;
                    return Ok(mark_safe(s));
                }

                if arg_vals.is_empty() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    if let Some(id) = parse_joiner_id(v.as_ref()) {
                        if let Some(j) = state.joiners.get_mut(id) {
                            return Ok(Value::String(j.invoke()));
                        }
                    }
                }
                if let Some(r) = try_dispatch_builtin(state, stack, name, &arg_vals) {
                    return r;
                }
                if let Some(f) = env.custom_globals.get(name) {
                    return f(&arg_vals, &kw_vals);
                }
                #[cfg(feature = "async")]
                if env.async_custom_globals.contains_key(name) {
                    return Err(RunjucksError::new(format!(
                        "`{name}` is an async global and can only be used with `renderStringAsync()` or `renderTemplateAsync()`"
                    )));
                }
            }

            Err(RunjucksError::new(
                "only template macros, built-in globals (`range`, `cycler`, `joiner`), registered global callables, or `super`/`caller` are supported for `()` expressions",
            ))
        }
        Expr::Filter { name, input, args } => {
            if args.is_empty() {
                if let Some(r) = try_apply_peeled_builtin_filter_chain_value(env, state, stack, e) {
                    return r;
                }
            }
            #[cfg(feature = "async")]
            let async_override = env.async_custom_filters.contains_key(name);
            #[cfg(not(feature = "async"))]
            let async_override = false;
            if args.is_empty() && !env.custom_filters.contains_key(name) && !async_override {
                if let Expr::Variable(var_name) = input.as_ref() {
                    let input_v = env.resolve_variable_ref(stack, var_name)?;
                    match name.as_str() {
                        "upper" => {
                            return Ok(Value::String(
                                crate::value::value_to_string(input_v.as_ref()).to_uppercase(),
                            ));
                        }
                        "lower" => {
                            return Ok(Value::String(
                                crate::value::value_to_string(input_v.as_ref()).to_lowercase(),
                            ));
                        }
                        "length" => {
                            return Ok(json!(crate::filters::value_length(input_v.as_ref())));
                        }
                        "capitalize" => {
                            return Ok(crate::filters::chain_capitalize_like_builtin(
                                input_v.as_ref(),
                            ));
                        }
                        "trim" => {
                            return Ok(crate::filters::chain_trim_like_builtin(input_v.as_ref()));
                        }
                        "title" => {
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
            #[cfg(feature = "async")]
            if env.async_custom_filters.contains_key(name) {
                return Err(RunjucksError::new(format!(
                    "`{name}` is an async filter and can only be used with `renderStringAsync()` or `renderTemplateAsync()`"
                )));
            }
            if args.is_empty() {
                let input_v = match input.as_ref() {
                    Expr::Literal(v) => Cow::Borrowed(v),
                    Expr::Variable(_) | Expr::GetAttr { .. } => {
                        if let Some(v) = resolve_plain_value_or_attr_chain_ref(
                            env,
                            stack,
                            input,
                            |root_name| {
                                state.macro_namespaces.contains_key(root_name)
                                    || state.macro_namespace_values.contains_key(root_name)
                            },
                        )? {
                            v
                        } else {
                            Cow::Owned(eval_to_value(env, state, input, stack)?)
                        }
                    }
                    _ => Cow::Owned(eval_to_value(env, state, input, stack)?),
                };
                return crate::filters::apply_builtin(
                    env,
                    &mut state.rng,
                    name,
                    input_v.as_ref(),
                    &[],
                );
            }
            if let Expr::Literal(lit) = input.as_ref() {
                let arg_vals: Vec<Value> = args
                    .iter()
                    .map(|a| eval_to_value(env, state, a, stack))
                    .collect::<Result<_>>()?;
                return crate::filters::apply_builtin(env, &mut state.rng, name, lit, &arg_vals);
            }
            // Literal arguments cannot mutate the input, so it can remain borrowed.
            if !env.throw_on_undefined
                && matches!(input.as_ref(), Expr::Variable(_) | Expr::GetAttr { .. })
                && args.iter().all(|a| matches!(a, Expr::Literal(_)))
            {
                let arg_vals: Vec<Value> = args
                    .iter()
                    .map(|a| eval_to_value(env, state, a, stack))
                    .collect::<Result<_>>()?;
                if let Some(input_v) = resolve_plain_value_or_attr_chain_ref(
                    env,
                    stack,
                    input,
                    |root_name| {
                        state.macro_namespaces.contains_key(root_name)
                            || state.macro_namespace_values.contains_key(root_name)
                    },
                )? {
                    return crate::filters::apply_builtin(
                        env,
                        &mut state.rng,
                        name,
                        input_v.as_ref(),
                        &arg_vals,
                    );
                }
            }

            // Snapshot the input before evaluating arguments that may mutate context.
            let mut root = input.as_ref();
            while let Expr::GetAttr { base, .. } = root {
                root = base.as_ref();
            }
            let shared_root = match root {
                Expr::Variable(root_name)
                    if matches!(input.as_ref(), Expr::Variable(_))
                        || (!state.macro_namespaces.contains_key(root_name)
                            && !state.macro_namespace_values.contains_key(root_name)) =>
                {
                    stack.get_shared(root_name)
                }
                _ => None,
            };
            let (shared_input, owned_input) = match shared_root {
                Some(shared) => (Some(shared), Value::Null),
                None => (None, eval_to_value(env, state, input, stack)?),
            };
            let arg_vals: Vec<Value> = args
                .iter()
                .map(|a| eval_to_value(env, state, a, stack))
                .collect::<Result<_>>()?;
            let missing;
            let input_v = if let Some(shared) = shared_input.as_ref() {
                fn get_path<'v>(v: &'v Value, e: &Expr) -> Option<&'v Value> {
                    match e {
                        Expr::GetAttr { base, attr } => {
                            let parent = get_path(v, base)?;
                            if is_undefined_value(parent) || parent.is_null() {
                                return None;
                            }
                            match parent {
                                Value::Object(o) => o.get(attr),
                                _ => None,
                            }
                        }
                        _ => Some(v),
                    }
                }
                match get_path(shared.as_ref(), input) {
                    Some(v) => v,
                    None => {
                        missing = undefined_value();
                        &missing
                    }
                }
            } else {
                &owned_input
            };
            crate::filters::apply_builtin(env, &mut state.rng, name, input_v, &arg_vals)
        }
        Expr::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(eval_to_value(env, state, it, stack)?);
            }
            Ok(Value::Array(out))
        }
        Expr::Dict(pairs) => {
            use serde_json::Map;
            let mut m = Map::new();
            for (k, v) in pairs {
                let key_v = eval_to_value(env, state, k, stack)?;
                let key = match key_v {
                    Value::String(s) => s,
                    _ => crate::value::value_to_string(&key_v),
                };
                m.insert(key, eval_to_value(env, state, v, stack)?);
            }
            Ok(Value::Object(m))
        }
        Expr::RegexLiteral { pattern, flags } => {
            let mut m = Map::new();
            m.insert(crate::value::RJ_REGEXP.to_string(), Value::Bool(true));
            m.insert("pattern".to_string(), Value::String(pattern.clone()));
            m.insert("flags".to_string(), Value::String(flags.clone()));
            Ok(Value::Object(m))
        }
    }
}
