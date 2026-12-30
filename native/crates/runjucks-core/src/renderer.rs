//! Walks [`crate::ast::Node`] trees and produces output strings using an [`crate::Environment`] and JSON context.

use crate::ast::{
    BinOp, CompareOp, Expr, ForVars, MacroDef, MacroParam, Node, SwitchCase, UnaryOp,
};
use crate::environment::Environment;
use crate::errors::{Result, RunjucksError};
use crate::globals::{parse_cycler_id, parse_joiner_id, CyclerState, JoinerState, RJ_CALLABLE};
use crate::loader::TemplateLoader;
use crate::render_common::{
    add_like_js, apply_builtin_filter_chain_on_cow_value, compare_values, eval_in, is_test_parts,
    is_truthy, iterable_empty, iterable_from_value, jinja_slice_array, js_to_number, json_num,
    peel_builtin_filter_chain_small, push_builtin_filter_chain_output,
    resolve_plain_value_or_attr_chain_ref, ExtendsLayout, Iterable,
};
use crate::value::{is_undefined_value, mark_safe, undefined_value};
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
/// A variable binding stored inside a [`CtxStack`] frame.
///
/// `ArrayElem` borrows an element of a shared `Value::Array` by index so `for` loops
/// over context arrays and macro calls passing loop items avoid deep-cloning `Value`.
static NULL_VALUE: Value = Value::Null;

#[derive(Debug, Clone)]
pub(crate) enum Binding {
    Owned(Arc<Value>),
    ArrayElem {
        array: Arc<Value>,
        index: u32,
    },
    RootKey {
        root: Arc<Map<String, Value>>,
        key: Arc<str>,
    },
    RootArrayElem {
        root: Arc<Map<String, Value>>,
        key: Arc<str>,
        index: u32,
    },
}

impl Binding {
    #[inline]
    pub(crate) fn as_value(&self) -> &Value {
        match self {
            Binding::Owned(arc) => arc.as_ref(),
            Binding::ArrayElem { array, index } => match array.as_ref() {
                Value::Array(arr) => arr.get(*index as usize).unwrap_or(&NULL_VALUE),
                _ => &NULL_VALUE,
            },
            Binding::RootKey { root, key } => root.get(key.as_ref()).unwrap_or(&NULL_VALUE),
            Binding::RootArrayElem { root, key, index } => match root.get(key.as_ref()) {
                Some(Value::Array(arr)) => arr.get(*index as usize).unwrap_or(&NULL_VALUE),
                _ => &NULL_VALUE,
            },
        }
    }

    #[inline]
    pub(crate) fn to_arc(&self) -> Arc<Value> {
        match self {
            Binding::Owned(arc) => Arc::clone(arc),
            _ => Arc::new(self.as_value().clone()),
        }
    }
}

/// Active `for` loop counter state, materialized into a 7-key `Value::Object` only on demand.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoopFrame {
    pub(crate) frame_depth: usize,
    pub(crate) index0: usize,
    pub(crate) len: usize,
}

#[derive(Debug, Clone)]
pub struct CtxStack {
    pub(crate) root: Arc<Map<String, Value>>,
    /// Copy-on-write overlay for root-level assignments made while root is shared with an
    /// isolated fork, so a write never deep-clones the whole root context.
    root_overlay: Option<Arc<AHashMap<String, Arc<Value>>>>,
    /// Shared snapshots of root bindings handed out by get_shared, so repeated snapshots of a
    /// large root container clone an Arc instead of deep-cloning the value. Entries are
    /// dropped when that root name is reassigned.
    root_shared_cache: std::cell::OnceCell<Arc<std::cell::RefCell<AHashMap<String, Arc<Value>>>>>,
    pub(crate) frames: Vec<Arc<AHashMap<String, Binding>>>,
    /// Parameters bound so far while evaluating macro default arguments. Visible only to the
    /// default expressions themselves: macro and `caller()` bodies invoked from a default do
    /// not see them (Nunjucks macro frames do not inherit the caller's scope).
    default_scope: Option<AHashMap<String, Binding>>,
    pub(crate) loop_stack: Vec<LoopFrame>,
    stack_id: u64,
    /// Incremented on any binding change (frames, `set`, `set_local`, `loop` counter).
    /// Used to reuse merged extension context snapshots when the stack is unchanged.
    revision: u64,
}

impl CtxStack {
    fn next_stack_id() -> u64 {
        static NEXT_STACK_ID: AtomicU64 = AtomicU64::new(1);
        NEXT_STACK_ID.fetch_add(1, Ordering::Relaxed)
    }

    pub fn from_root(root: Map<String, Value>) -> Self {
        Self {
            root: Arc::new(root),
            root_overlay: None,
            root_shared_cache: std::cell::OnceCell::new(),
            frames: Vec::new(),
            default_scope: None,
            loop_stack: Vec::new(),
            stack_id: Self::next_stack_id(),
            revision: 0,
        }
    }

    /// Isolated fork that reuses existing root and frame maps until a write occurs.
    pub(crate) fn fork_isolated(&self) -> Self {
        Self {
            root: Arc::clone(&self.root),
            root_overlay: self.root_overlay.clone(),
            root_shared_cache: self.root_shared_cache.clone(),
            frames: self.frames.clone(),
            default_scope: self.default_scope.clone(),
            loop_stack: self.loop_stack.clone(),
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
        if !self.frames.is_empty() {
            self.frames.pop();
            let new_len = self.frames.len();
            while self
                .loop_stack
                .last()
                .is_some_and(|lf| lf.frame_depth >= new_len)
            {
                self.loop_stack.pop();
            }
            self.bump_revision();
        }
    }

    /// Hides macro default-argument bindings while a macro or `caller()` body runs.
    pub(crate) fn take_default_scope(&mut self) -> Option<AHashMap<String, Binding>> {
        self.default_scope.take()
    }

    pub(crate) fn restore_default_scope(&mut self, scope: Option<AHashMap<String, Binding>>) {
        self.default_scope = scope;
    }

    pub(crate) fn default_scope_mut(&mut self) -> Option<&mut AHashMap<String, Binding>> {
        self.default_scope.as_mut()
    }

    #[inline]
    pub(crate) fn push_loop_frame(&mut self, len: usize) {
        let frame_depth = self.frames.len().saturating_sub(1);
        self.loop_stack.push(LoopFrame {
            frame_depth,
            index0: 0,
            len,
        });
        self.bump_revision();
    }

    #[inline]
    pub(crate) fn set_loop_index(&mut self, index0: usize) {
        let Some(lf) = self.loop_stack.last_mut() else {
            return;
        };
        lf.index0 = index0;
        let (depth, len) = (lf.frame_depth, lf.len);
        self.bump_revision();
        // A loop body may have assigned to loop in the previous iteration. Like the old
        // per-iteration inject_loop, refresh that explicit binding's metadata at the start
        // of each iteration (updating objects in place, replacing non-objects).
        let Some(frame) = self.frames.get_mut(depth) else {
            return;
        };
        if !frame.contains_key("loop") {
            return;
        }
        let frame = Arc::make_mut(frame);
        match frame.get_mut("loop") {
            Some(Binding::Owned(arc)) => match Arc::make_mut(arc) {
                Value::Object(m) => crate::render_common::fill_loop_object(m, index0, len),
                other => {
                    let mut m = Map::with_capacity(7);
                    crate::render_common::fill_loop_object(&mut m, index0, len);
                    *other = Value::Object(m);
                }
            },
            Some(binding) => {
                let mut m = Map::with_capacity(7);
                crate::render_common::fill_loop_object(&mut m, index0, len);
                if let Value::Object(src) = binding.as_value() {
                    for (k, v) in src {
                        m.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
                *binding = Binding::Owned(Arc::new(Value::Object(m)));
            }
            None => {}
        }
    }

    #[inline]
    pub(crate) fn pop_loop_frame(&mut self) {
        self.loop_stack.pop();
        self.bump_revision();
    }

    /// Returns the active `(index0, len)` for `loop` if a `for` loop is active and not
    /// shadowed by an explicit `loop` binding in the loop's own frame or any inner frame.
    #[inline]
    pub(crate) fn active_loop(&self) -> Option<(usize, usize)> {
        let lf = self.loop_stack.last()?;
        for f in &self.frames[lf.frame_depth..] {
            if f.contains_key("loop") {
                return None;
            }
        }
        Some((lf.index0, lf.len))
    }

    #[inline]
    pub(crate) fn resolve_loop_attr(&self, attr: &str) -> Option<Value> {
        let (i, len) = self.active_loop()?;
        let v = match attr {
            "index" => Value::Number(((i + 1) as u64).into()),
            "index0" => Value::Number((i as u64).into()),
            "first" => Value::Bool(i == 0),
            "last" => Value::Bool(len > 0 && i + 1 == len),
            "length" => Value::Number((len as u64).into()),
            "revindex" => Value::Number((len.saturating_sub(i) as u64).into()),
            "revindex0" => Value::Number((len.saturating_sub(1).saturating_sub(i) as u64).into()),
            _ => undefined_value(),
        };
        Some(v)
    }

    pub(crate) fn materialize_active_loop(&self) -> Option<Value> {
        let (i, len) = self.active_loop()?;
        let mut m = Map::with_capacity(7);
        crate::render_common::fill_loop_object(&mut m, i, len);
        Some(Value::Object(m))
    }

    /// Borrows the innermost binding for `name` across frames (template context shadows outer).
    #[inline]
    pub fn get_ref(&self, name: &str) -> Option<&Value> {
        if let Some(scope) = &self.default_scope {
            if let Some(v) = scope.get(name) {
                return Some(v.as_value());
            }
        }
        for f in self.frames.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(v.as_value());
            }
        }
        self.root_lookup(name)
    }

    /// Root-level lookup: overlay (newer assignments) first, then the shared root context.
    #[inline]
    fn root_lookup(&self, name: &str) -> Option<&Value> {
        if let Some(overlay) = &self.root_overlay {
            if let Some(v) = overlay.get(name) {
                return Some(v.as_ref());
            }
        }
        self.root.get(name)
    }

    #[inline]
    fn root_contains(&self, name: &str) -> bool {
        self.root_overlay
            .as_ref()
            .is_some_and(|o| o.contains_key(name))
            || self.root.contains_key(name)
    }

    /// Assigns a root-level name without deep-cloning a shared root context.
    fn set_root(&mut self, name: &str, value: Value) {
        if self.root_overlay.is_none() {
            if let Some(root) = Arc::get_mut(&mut self.root) {
                // Only an in-place change of the shared root invalidates cached snapshots;
                // overlay writes in an isolated fork leave the caller's root untouched.
                if let Some(cache) = self.root_shared_cache.get() {
                    if !cache.borrow().is_empty() {
                        cache.borrow_mut().remove(name);
                    }
                }
                root.insert(name.to_string(), value);
                return;
            }
        }
        let overlay = self
            .root_overlay
            .get_or_insert_with(|| Arc::new(AHashMap::new()));
        Arc::make_mut(overlay).insert(name.to_string(), Arc::new(value));
    }

    /// Clones the lightweight [`Binding`] for the innermost binding of `name`.
    #[inline]
    pub(crate) fn get_binding(&self, name: &str) -> Option<Binding> {
        if let Some(scope) = &self.default_scope {
            if let Some(v) = scope.get(name) {
                return Some(v.clone());
            }
        }
        for f in self.frames.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(v.clone());
            }
        }
        if let Some(overlay) = &self.root_overlay {
            if let Some(v) = overlay.get(name) {
                return Some(Binding::Owned(Arc::clone(v)));
            }
        }
        if self.root.contains_key(name) {
            Some(Binding::RootKey {
                root: Arc::clone(&self.root),
                key: Arc::from(name),
            })
        } else {
            None
        }
    }

    /// Clones the shared handle for the innermost binding of `name`.
    pub fn get_shared(&self, name: &str) -> Option<Arc<Value>> {
        if let Some(scope) = &self.default_scope {
            if let Some(v) = scope.get(name) {
                return Some(v.to_arc());
            }
        }
        for f in self.frames.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(v.to_arc());
            }
        }
        if let Some(overlay) = &self.root_overlay {
            if let Some(v) = overlay.get(name) {
                return Some(Arc::clone(v));
            }
        }
        let value = self.root.get(name)?;
        let cache_cell = self
            .root_shared_cache
            .get_or_init(|| Arc::new(std::cell::RefCell::new(AHashMap::new())));
        let mut cache = cache_cell.borrow_mut();
        if let Some(shared) = cache.get(name) {
            return Some(Arc::clone(shared));
        }
        let shared = Arc::new(value.clone());
        cache.insert(name.to_string(), Arc::clone(&shared));
        Some(shared)
    }

    pub fn get(&self, name: &str) -> Value {
        if !self.loop_stack.is_empty() && name == "loop" {
            if let Some(v) = self.materialize_active_loop() {
                return v;
            }
        }
        self.get_ref(name).cloned().unwrap_or(Value::Null)
    }

    pub fn defined(&self, name: &str) -> bool {
        if !self.loop_stack.is_empty() && name == "loop" {
            return true;
        }
        self.default_scope
            .as_ref()
            .is_some_and(|scope| scope.contains_key(name))
            || self.frames.iter().rev().any(|f| f.contains_key(name))
            || self.root_contains(name)
    }

    pub fn set(&mut self, name: &str, value: Value) {
        self.set_binding(name, Binding::Owned(Arc::new(value)));
    }

    pub(crate) fn set_binding(&mut self, name: &str, binding: Binding) {
        if !self.loop_stack.is_empty() && name == "loop" {
            if let Some(&lf) = self.loop_stack.last() {
                if let Some(idx) = (lf.frame_depth..self.frames.len())
                    .rev()
                    .find(|&idx| self.frames[idx].contains_key(name))
                {
                    Arc::make_mut(&mut self.frames[idx]).insert(name.to_string(), binding);
                } else {
                    Arc::make_mut(&mut self.frames[lf.frame_depth])
                        .insert(name.to_string(), binding);
                }
                self.bump_revision();
                return;
            }
        }
        if let Some(idx) = (0..self.frames.len())
            .rev()
            .find(|&idx| self.frames[idx].contains_key(name))
        {
            Arc::make_mut(&mut self.frames[idx]).insert(name.to_string(), binding);
            self.bump_revision();
            return;
        }
        if self.frames.is_empty() {
            self.frames.push(Arc::new(AHashMap::with_capacity(4)));
            Arc::make_mut(&mut self.frames[0]).insert(name.to_string(), binding);
            self.bump_revision();
            return;
        }
        if self.root_contains(name) {
            self.set_root(name, binding.as_value().clone());
            self.bump_revision();
            return;
        }
        if let Some(inner) = self.frames.last_mut() {
            Arc::make_mut(inner).insert(name.to_string(), binding);
            self.bump_revision();
        }
    }

    /// Assign in the innermost frame only (for `for` / `loop.*` bindings so inner loops can shadow).
    pub fn set_local(&mut self, name: &str, value: Value) {
        if let Some(inner) = self.frames.last_mut() {
            Arc::make_mut(inner).insert(name.to_string(), Binding::Owned(Arc::new(value)));
        } else {
            self.set_root(name, value);
        }
        self.bump_revision();
    }

    pub(crate) fn insert_local_shared(&mut self, name: &str, value: Arc<Value>) {
        self.insert_local_binding(name, Binding::Owned(value));
    }

    #[inline]
    pub(crate) fn insert_local_binding(&mut self, name: &str, value: Binding) {
        if let Some(inner) = self.frames.last_mut() {
            Arc::make_mut(inner).insert(name.to_string(), value);
        } else {
            self.set_root(name, value.as_value().clone());
        }
    }

    #[inline]
    pub(crate) fn set_local_root_array_elem(
        &mut self,
        name: &str,
        root: &Arc<Map<String, Value>>,
        key: &Arc<str>,
        index: usize,
    ) {
        if let Some(inner) = self.frames.last_mut() {
            let map = Arc::make_mut(inner);
            if let Ok(idx32) = u32::try_from(index) {
                if let Some(slot) = map.get_mut(name) {
                    match slot {
                        Binding::RootArrayElem {
                            root: existing_root,
                            key: existing_key,
                            index: idx,
                        } if Arc::ptr_eq(existing_root, root) && Arc::ptr_eq(existing_key, key) => {
                            *idx = idx32;
                        }
                        _ => {
                            *slot = Binding::RootArrayElem {
                                root: Arc::clone(root),
                                key: Arc::clone(key),
                                index: idx32,
                            };
                        }
                    }
                } else {
                    map.insert(
                        name.to_string(),
                        Binding::RootArrayElem {
                            root: Arc::clone(root),
                            key: Arc::clone(key),
                            index: idx32,
                        },
                    );
                }
            } else if let Some(Value::Array(arr)) = root.get(key.as_ref()) {
                map.insert(
                    name.to_string(),
                    Binding::Owned(Arc::new(arr[index].clone())),
                );
            }
            self.bump_revision();
        }
    }

    /// Updates or inserts a local `ArrayElem` binding in place without allocating a new key `String`
    /// or cloning the underlying `Value`.
    #[inline]
    pub(crate) fn set_local_array_elem(&mut self, name: &str, array: &Arc<Value>, index: usize) {
        if let Some(inner) = self.frames.last_mut() {
            let map = Arc::make_mut(inner);
            if let Ok(idx32) = u32::try_from(index) {
                if let Some(slot) = map.get_mut(name) {
                    match slot {
                        Binding::ArrayElem {
                            array: existing,
                            index: idx,
                        } if Arc::ptr_eq(existing, array) => {
                            *idx = idx32;
                        }
                        _ => {
                            *slot = Binding::ArrayElem {
                                array: Arc::clone(array),
                                index: idx32,
                            };
                        }
                    }
                } else {
                    map.insert(
                        name.to_string(),
                        Binding::ArrayElem {
                            array: Arc::clone(array),
                            index: idx32,
                        },
                    );
                }
            } else if let Value::Array(arr) = array.as_ref() {
                map.insert(
                    name.to_string(),
                    Binding::Owned(Arc::new(arr[index].clone())),
                );
            }
            self.bump_revision();
        }
    }

    /// Outer frames first, then inner overwrites — snapshot for extensions and includes.
    pub fn flatten(&self) -> Map<String, Value> {
        let mut m = (*self.root).clone();
        if let Some(overlay) = &self.root_overlay {
            for (k, v) in overlay.iter() {
                m.insert(k.clone(), v.as_ref().clone());
            }
        }
        for (depth, f) in self.frames.iter().enumerate() {
            if let Some(lf) = self
                .loop_stack
                .iter()
                .rev()
                .find(|lf| lf.frame_depth == depth)
            {
                let mut lm = Map::with_capacity(7);
                crate::render_common::fill_loop_object(&mut lm, lf.index0, lf.len);
                m.insert("loop".to_string(), Value::Object(lm));
            }
            for (k, v) in f.as_ref() {
                m.insert(k.clone(), v.as_value().clone());
            }
        }
        m
    }
}

/// One active `{% call %}`: body to render for `caller()` / `caller(args…)`, plus optional formal parameters.
#[derive(Clone)]
pub struct CallerFrame {
    pub body: Arc<[Node]>,
    pub params: Arc<[MacroParam]>,
    /// Defining-template override in effect where the `{% call %}` block was written, restored
    /// while `caller()` renders the body.
    pub defining: Option<String>,
}

/// Per-render state: optional loader, include cycle stack, macro scopes, and block inheritance for `extends`.
pub struct RenderState<'a> {
    pub loader: Option<&'a (dyn TemplateLoader + Send + Sync)>,
    pub root_template: Option<&'a str>,
    pub(crate) inline_root: bool,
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
    /// Parallel to [`Self::block_chains`]: the template each block layer was defined in, so
    /// relative `{% include %}` / `{% extends %}` references inside a block resolve against the
    /// template that defines the block (Nunjucks compiles each block with its own template name).
    pub block_chain_owners: Option<HashMap<String, Vec<String>>>,
    /// Template whose source is currently executing, when it differs from the include/extends
    /// stack top (block bodies inherited from child templates).
    pub defining_template: Option<String>,
    /// Template each collected macro was defined in, keyed by the `Arc<MacroDef>` pointer.
    /// The stored `Arc` keeps the definition alive for the whole render, so a later allocation
    /// cannot reuse the address and inherit a stale owner.
    pub macro_owners: HashMap<usize, (Arc<MacroDef>, String)>,
    /// Absolute filesystem path each loaded template name resolved to, when the loader reports
    /// it. Relative references resolve against this path so they stay in the search root that
    /// supplied the referring template.
    pub resolved_paths: HashMap<String, String>,
    /// When rendering a block layer, `Some((block_name, layer_index))` for `super()` resolution.
    pub super_context: Option<(String, usize)>,
    /// Innermost `{% call %}` frame for `caller()` / `caller(args…)` inside macro execution.
    pub caller_stack: Vec<CallerFrame>,
    /// Stateful `cycler(...)` instances (index matches handle object).
    pub cyclers: Vec<CyclerState>,
    /// Stateful `joiner(...)` instances.
    pub joiners: Vec<JoinerState>,
    /// UTF-16 lastIndex of global and sticky regular expressions.
    pub(crate) regex_last_indices: Vec<usize>,
    /// PRNG for `| random` (lazily initialized using `rng_seed` or entropy on first use).
    rng: Option<SmallRng>,
    rng_seed: Option<u64>,
    /// Cached `stack.flatten()` for [`Node::ExtensionTag`] when both stack identity and
    /// [`CtxStack::revision`] match.
    extension_context_cache: Option<(usize, u64, Value)>,
    /// Cache whether a macro body may mutate outer scope bindings (keyed by body slice address + len).
    macro_mutates_outer_cache: HashMap<(usize, usize), bool>,
    /// Cache top-level macro definitions by root-node slice identity.
    top_level_macro_cache: HashMap<(usize, usize), Arc<MacroScopeMap>>,
}

impl<'a> RenderState<'a> {
    pub fn new(
        loader: Option<&'a (dyn TemplateLoader + Send + Sync)>,
        rng_seed: Option<u64>,
    ) -> Self {
        Self {
            loader,
            root_template: None,
            inline_root: false,
            stack: Vec::new(),
            macro_scopes: Vec::new(),
            macro_namespaces: HashMap::new(),
            macro_namespace_values: HashMap::new(),
            inheritance_setup: false,
            block_chains: None,
            block_chain_owners: None,
            defining_template: None,
            macro_owners: HashMap::new(),
            resolved_paths: HashMap::new(),
            super_context: None,
            caller_stack: Vec::new(),
            cyclers: Vec::new(),
            joiners: Vec::new(),
            regex_last_indices: Vec::new(),
            rng: None,
            rng_seed,
            extension_context_cache: None,
            macro_mutates_outer_cache: HashMap::new(),
            top_level_macro_cache: HashMap::new(),
        }
    }

    #[inline]
    pub fn rng(&mut self) -> &mut SmallRng {
        let seed = self.rng_seed;
        self.rng.get_or_insert_with(|| match seed {
            Some(s) => SmallRng::seed_from_u64(s),
            None => SmallRng::from_entropy(),
        })
    }

    #[inline]
    pub fn set_root_template(&mut self, name: &'a str) {
        self.root_template = Some(name);
    }

    #[inline]
    pub fn clear_root_template(&mut self) {
        self.root_template = None;
    }

    #[inline]
    pub fn current_template(&self) -> Option<&str> {
        self.stack.last().map(|s| s.as_str()).or(self.root_template)
    }

    pub fn push_template(&mut self, name: &str) -> Result<()> {
        if (!self.inline_root && self.root_template == Some(name))
            || self.stack.iter().any(|s| s == name)
        {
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

    /// Pushes `name` unless it is already on the stack (inheritance cycles are reported by the
    /// extends visitor). Returns whether a frame was pushed.
    pub fn push_template_lenient(&mut self, name: &str) -> bool {
        if (!self.inline_root && self.root_template == Some(name))
            || self.stack.iter().any(|s| s == name)
        {
            return false;
        }
        self.stack.push(name.to_string());
        true
    }

    /// Records the loader-reported path for `name`, if any.
    pub fn note_loaded_template(&mut self, name: &str) {
        if let Some(loader) = self.loader {
            if let Some(path) = loader.resolved_path(name) {
                self.resolved_paths.insert(name.to_string(), path);
            }
        }
    }

    /// Template whose source is currently executing (defining override or stack top).
    pub fn current_template_name(&self) -> Option<String> {
        self.defining_template
            .clone()
            .or_else(|| self.current_template().map(str::to_string))
    }

    /// Records the defining template for each macro in a freshly collected scope.
    pub fn remember_macro_owners(&mut self, defs: &MacroScopeMap) {
        let Some(owner) = self.current_template_name() else {
            return;
        };
        for def in defs.values() {
            self.macro_owners
                .entry(Arc::as_ptr(def) as usize)
                .or_insert_with(|| (Arc::clone(def), owner.clone()));
        }
    }

    /// Template that defined `mdef`, if recorded.
    pub fn macro_owner(&self, mdef: &MacroDef) -> Option<String> {
        self.macro_owners
            .get(&(mdef as *const MacroDef as usize))
            .map(|(_, owner)| owner.clone())
    }

    /// Template that defined block `name` at inheritance `layer`, if tracked.
    pub fn block_owner(&self, name: &str, layer: usize) -> Option<String> {
        self.block_chain_owners
            .as_ref()
            .and_then(|m| m.get(name))
            .and_then(|owners| owners.get(layer))
            .cloned()
    }

    /// Root ancestor of the current inheritance chain (defines blocks no child/parent overrode).
    pub fn block_root_owner(&self) -> Option<String> {
        self.block_chain_owners
            .as_ref()
            .and_then(|m| m.get(BLOCK_ROOT_OWNER_KEY))
            .and_then(|owners| owners.first())
            .cloned()
    }

    /// Resolves a template reference used by `{% include %}`, `{% extends %}`, `{% import %}` and
    /// `{% from %}` against the template that contains it, like Nunjucks `resolveTemplate`:
    /// names starting with `./` or `../` are relative to the current template's directory; all
    /// other names are returned unchanged (loader-root relative).
    pub fn resolve_template_ref(&self, name: &str) -> String {
        if crate::loader::is_relative_template_ref(name) {
            let parent = self
                .defining_template
                .as_deref()
                .or_else(|| self.current_template());
            if let Some(parent) = parent {
                let parent = self
                    .resolved_paths
                    .get(parent)
                    .map(String::as_str)
                    .unwrap_or(parent);
                return crate::loader::resolve_relative_template_name(parent, name);
            }
        }
        name.to_string()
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
    let _obj_ids = ObjIdScope::enter();
    if let Some((parent_expr, blocks)) = extract_layout_if_any(root)? {
        let macro_base = state.macro_scopes.len();
        let result = (|| {
            let mut parent_value = None;
            if let Node::Root(children) = root {
                for child in children {
                    if matches!(child, Node::Extends { .. }) {
                        if parent_value.is_none() {
                            parent_value = Some(crate::value::value_to_string(&eval_to_value(
                                env,
                                state,
                                &parent_expr,
                                ctx_stack,
                            )?));
                        }
                    } else {
                        render_inheritance_setup_node(env, state, child, ctx_stack)?;
                    }
                }
            }
            let parent_name = state.resolve_template_ref(&parent_value.unwrap_or_default());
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
    !matches!(
        node,
        Node::Text(_) | Node::Block { .. } | Node::Extends { .. }
    )
}

pub(crate) fn register_inheritance_macro(state: &mut RenderState<'_>, def: &MacroDef) {
    let mut scope = MacroScopeMap::new();
    scope.insert(def.name.clone(), Arc::new(def.clone()));
    // Macros declared by a template in an inheritance chain belong to that template,
    // even when a parent later calls them.
    state.remember_macro_owners(&scope);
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
/// Block bodies per block name plus, in parallel, the template each body was defined in.
pub(crate) type BlockChains = (
    HashMap<String, Vec<Vec<Node>>>,
    HashMap<String, Vec<String>>,
    Arc<Node>,
);

/// Key under which [`BlockChains`] owners record the root ancestor template name.
pub(crate) const BLOCK_ROOT_OWNER_KEY: &str = "\0root";

fn build_block_chains(
    parent_name: &str,
    child_name: &str,
    parent_ast: Arc<Node>,
    immediate_child_overrides: &HashMap<String, Vec<Node>>,
    loader: &(dyn TemplateLoader + Send + Sync),
    visited: &mut HashSet<String>,
    env: &Environment,
    state: &mut RenderState<'_>,
    ctx_stack: &mut CtxStack,
) -> Result<BlockChains> {
    if !visited.insert(parent_name.to_string()) {
        return Err(RunjucksError::new(format!(
            "circular `{{% extends %}}` involving `{parent_name}`"
        )));
    }

    let pushed = state.push_template_lenient(parent_name);
    let result = (|| {
        let local_blocks = collect_blocks_in_root(parent_ast.as_ref());
        let (inherited, inherited_owners, root_ast): BlockChains =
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
                let gp_name = state.resolve_template_ref(&gp_name.unwrap_or_default());
                let gp_ast = env.load_and_parse_named(&gp_name, loader)?;
                state.note_loaded_template(&gp_name);
                build_block_chains(
                    &gp_name,
                    parent_name,
                    gp_ast,
                    &local_blocks,
                    loader,
                    visited,
                    env,
                    state,
                    ctx_stack,
                )?
            } else {
                (HashMap::new(), HashMap::new(), Arc::clone(&parent_ast))
            };

        let mut all_names: HashSet<String> = immediate_child_overrides.keys().cloned().collect();
        all_names.extend(local_blocks.keys().cloned());
        all_names.extend(
            inherited
                .keys()
                .filter(|k| k.as_str() != BLOCK_ROOT_OWNER_KEY)
                .cloned(),
        );

        let mut out = HashMap::new();
        let mut owners_out: HashMap<String, Vec<String>> = HashMap::new();
        for name in all_names {
            let mut chain: Vec<Vec<Node>> = Vec::new();
            let mut owners: Vec<String> = Vec::new();
            if let Some(c) = immediate_child_overrides.get(&name) {
                chain.push(c.clone());
                owners.push(child_name.to_string());
            }
            if let Some(rest) = inherited.get(&name) {
                chain.extend(rest.iter().cloned());
                if let Some(rest_owners) = inherited_owners.get(&name) {
                    owners.extend(rest_owners.iter().cloned());
                }
            } else if let Some(l) = local_blocks.get(&name) {
                chain.push(l.clone());
                owners.push(parent_name.to_string());
            }
            if !chain.is_empty() {
                owners_out.insert(name.clone(), owners);
                out.insert(name, chain);
            }
        }
        let root_owner = inherited_owners
            .get(BLOCK_ROOT_OWNER_KEY)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_else(|| parent_name.to_string());
        owners_out.insert(BLOCK_ROOT_OWNER_KEY.to_string(), vec![root_owner]);
        Ok((out, owners_out, root_ast))
    })();

    if pushed {
        state.pop_template();
    }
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
    state.note_loaded_template(parent_name);
    state.push_template(parent_name)?;
    let mut visited = HashSet::new();
    let macro_base = state.macro_scopes.len();
    // The root named template is stored separately; when the first stack entry is its
    // parent, the child overriding these blocks is that root template.
    let child_name = match state.stack.len() {
        1 => state.root_template.map(str::to_string),
        len if len >= 2 => Some(state.stack[len - 2].clone()),
        _ => None,
    }
    .unwrap_or_default();
    let (chains, owners, root_ast) = match build_block_chains(
        parent_name,
        &child_name,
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
    let prev_owners = state.block_chain_owners.take();
    state.block_chains = Some(chains);
    state.block_chain_owners = Some(owners);
    // References outside blocks in the root ancestor resolve against that ancestor.
    let root_owner = state.block_root_owner();
    let prev_defining = std::mem::replace(&mut state.defining_template, root_owner);
    let out = render_with_state(env, state, root_ast.as_ref(), ctx_stack);
    state.defining_template = prev_defining;
    state.macro_scopes.truncate(macro_base);
    let out = out?;
    state.block_chains = prev_chains;
    state.block_chain_owners = prev_owners;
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
            match state.current_template() {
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
    let defs = collect_top_level_macros_cached_inner(state, root);
    state.remember_macro_owners(&defs);
    defs
}

fn collect_top_level_macros_cached_inner(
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
    let resolved = state.resolve_template_ref(path);
    let path = &resolved;
    state.push_template(path)?;
    let nested = env.load_and_parse_named(path, loader)?;
    state.note_loaded_template(path);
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
        let resolved = state.resolve_template_ref(path);
        let path = &resolved;
        state.push_template(path)?;
        let nested = env.load_and_parse_named(path, loader)?;
        state.note_loaded_template(path);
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
                let shared_binding = if let Expr::Variable(src) = expr {
                    if !state.macro_namespaces.contains_key(src)
                        && !state.macro_namespace_values.contains_key(src)
                        && !(src == "loop" && !stack.loop_stack.is_empty() && stack.active_loop().is_some())
                    {
                        stack.get_binding(src)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let copied = shared_binding.is_none();
                let alias_src = match expr {
                    Expr::Variable(src) if shared_binding.is_some() => Some(src.clone()),
                    _ => None,
                };
                let binding = match shared_binding {
                    Some(b) => b,
                    None => Binding::Owned(Arc::new(eval_to_value(env, state, expr, stack)?)),
                };
                for t in targets {
                    stack.set_binding(t, binding.clone());
                    if copied {
                        register_set_binding(env, state, stack, t, expr);
                        register_set_literal_children(env, state, stack, t, expr);
                        register_set_reverse_children(env, state, stack, t, expr);
                    }
                    if let Some(src) = alias_src.as_deref() {
                        register_alias_clone(stack, t, src);
                    }
                }
            } else if let Some(nodes) = body {
                let mut captured = String::new();
                captured.reserve(nodes.len().saturating_mul(32));
                render_children_into(env, state, nodes, stack, &mut captured)?;
                let binding = Binding::Owned(Arc::new(Value::String(captured)));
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
            let name_val = eval_to_value(env, state, template, stack)?;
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
                Err(e)
                    if *ignore_missing
                        && e.raw_message().starts_with("template not found") =>
                {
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
            let rendered = if matches!(with_context, Some(false)) {
                let mut isolated = CtxStack::from_root(Map::new());
                render_entry(env, state, included.as_ref(), &mut isolated)
            } else {
                let mut scoped = CtxStack::from_root(stack.flatten());
                render_entry(env, state, included.as_ref(), &mut scoped)
            };
            state.inheritance_setup = prev_setup;
            let rendered = rendered?;
            state.defining_template = saved_defining;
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
            let name = state.resolve_template_ref(&name);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let defs = collect_top_level_macros_cached(state, imported.as_ref());
            let exported_sets =
                eval_exported_top_level_sets(env, state, imported.as_ref(), stack, *with_context)?;
            state.defining_template = saved_defining;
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
            let name = state.resolve_template_ref(&name);
            let imported = env.load_and_parse_named(&name, loader)?;
            state.note_loaded_template(&name);
            state.push_template(&name)?;
            // The included/imported template executes its own source: drop any inherited-block
            // defining-template override until it returns.
            let saved_defining = state.defining_template.take();
            scan_literal_import_graph(env, state, imported.as_ref(), loader)?;
            let defs = collect_top_level_macros_cached(state, imported.as_ref());
            let exported_sets =
                eval_exported_top_level_sets(env, state, imported.as_ref(), stack, *with_context)?;
            state.defining_template = saved_defining;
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
            let (to_render, owner): (Vec<Node>, Option<String>) =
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
            let res = render_children_into(env, state, &to_render, stack, out);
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
            #[cfg(feature = "async")]
            if env.async_custom_filters.contains_key(name) {
                return Err(RunjucksError::new(format!(
                    "`{name}` is an async filter and can only be used with `renderStringAsync()` or `renderTemplateAsync()`"
                )));
            }
            let mut captured = String::new();
            captured.reserve(body.len().saturating_mul(32));
            render_children_into(env, state, body, stack, &mut captured)?;
            let mut arg_vals: Vec<Value> = args
                .iter()
                .map(|a| eval_to_value(env, state, a, stack))
                .collect::<Result<_>>()?;
            if !kwargs.is_empty() {
                let kw_vals: Vec<(String, Value)> = kwargs
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), eval_to_value(env, state, v, stack)?)))
                    .collect::<Result<_>>()?;
                crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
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
                        defining: state.current_template_name(),
                        body: Arc::clone(body),
                        params: Arc::clone(caller_params),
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
            // Drop any stale flag left by a host callback that failed after marking its output.
            let _ = crate::extension::take_last_extension_output_safe();
            let rendered = handler(&ctx_for_handler, args.as_str(), body_s)?;
            let output_marked_safe = crate::extension::take_last_extension_output_safe();
            state.extension_context_cache = Some((sid, rev, ctx_for_handler));
            if !output_marked_safe && env.should_escape_extension_output(extension_name) {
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

fn expr_calls_caller(expr: &Expr) -> bool {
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

fn nodes_may_mutate_outer(nodes: &[Node]) -> bool {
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

#[inline]
fn macro_may_mutate_outer(state: &mut RenderState<'_>, body: &[Node]) -> bool {
    let key = (body.as_ptr() as usize, body.len());
    if let Some(&cached) = state.macro_mutates_outer_cache.get(&key) {
        // The cached result only reflects the body itself; helper defaults can appear later
        // in the render (imports), so re-check them when the body was otherwise read-only.
        return cached || (nodes_contain_call(body) && any_macro_default_contains_call(state));
    }
    let mut computed = nodes_may_mutate_outer(body);
    // A call in the body may target a macro whose default argument runs caller() and
    // assigns outer variables, so treat such bodies as potentially mutating.
    if !computed && nodes_contain_call(body) && any_macro_default_contains_call(state) {
        computed = true;
    }
    state.macro_mutates_outer_cache.insert(key, computed);
    computed
}

fn any_macro_default_contains_call(state: &RenderState<'_>) -> bool {
    let defaults_call = |defs: &MacroScopeMap| {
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

fn nodes_contain_call(nodes: &[Node]) -> bool {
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
                        render_children_into(env, state, eb, stack, out)
                    } else {
                        Ok(())
                    };
                }
                stack.push_frame_with_capacity(1);
                out.reserve(len.saturating_mul(16));
                stack.push_loop_frame(len);
                for i in 0..len {
                    stack.set_loop_index(i);
                    stack.set_local_root_array_elem(x, &root, &key, i);
                    register_loop_binding(env, state, stack, x, iter_expr, i, None);
                    render_children_into(env, state, body, stack, out)?;
                }
                stack.pop_loop_frame();
                stack.pop_frame();
                return Ok(());
            }
        }
    }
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

            match (vars, it) {
                (ForVars::Single(x), Iterable::Rows(items)) => {
                    let len = items.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    for (i, item) in items.into_iter().enumerate() {
                        stack.set_loop_index(i);
                        stack.set_local(x, item);
                        register_loop_binding(env, state, stack, x, iter_expr, i, None);
                        render_children_into(env, state, body, stack, out)?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Iterable::Rows(rows)) if names.len() >= 2 => {
                    let len = rows.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    for (i, row) in rows.into_iter().enumerate() {
                        stack.set_loop_index(i);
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
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Iterable::Pairs(pairs)) if names.len() == 2 => {
                    let len = pairs.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    for (i, (k, v)) in pairs.into_iter().enumerate() {
                        stack.set_loop_index(i);
                        stack.set_local(&names[0], Value::String(k));
                        let pair_key = match stack.get_ref(&names[0]) {
                            Some(Value::String(pk)) => pk.clone(),
                            _ => String::new(),
                        };
                        stack.set_local(&names[1], v);
                        register_loop_binding(
                            env,
                            state,
                            stack,
                            &names[1],
                            iter_expr,
                            i,
                            Some(&pair_key),
                        );
                        render_children_into(env, state, body, stack, out)?;
                    }
                    stack.pop_loop_frame();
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

            match (vars, arc_v.as_ref()) {
                (ForVars::Single(x), Value::Array(items)) => {
                    let len = items.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    for i in 0..len {
                        stack.set_loop_index(i);
                        stack.set_local_array_elem(x, &arc_v, i);
                        register_loop_binding(env, state, stack, x, iter_expr, i, None);
                        render_children_into(env, state, body, stack, out)?;
                    }
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Value::Array(rows)) if names.len() >= 2 => {
                    let len = rows.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    for (i, row) in rows.iter().enumerate() {
                        stack.set_loop_index(i);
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
                    stack.pop_loop_frame();
                }
                (ForVars::Multi(names), Value::Object(obj)) if names.len() == 2 => {
                    let len = obj.len();
                    out.reserve(len.saturating_mul(16));
                    stack.push_loop_frame(len);
                    if !crate::render_common::object_has_js_array_index_key(obj) {
                        for (i, (k, v)) in obj.iter().enumerate() {
                            stack.set_loop_index(i);
                            stack.set_local(&names[0], Value::String(k.clone()));
                            stack.set_local(&names[1], v.clone());
                            register_loop_binding(
                                env,
                                state,
                                stack,
                                &names[1],
                                iter_expr,
                                i,
                                Some(k),
                            );
                            render_children_into(env, state, body, stack, out)?;
                        }
                    } else {
                        let keys = crate::render_common::js_ordered_object_keys(obj);
                        for (i, k) in keys.into_iter().enumerate() {
                            stack.set_loop_index(i);
                            let v = obj.get(k).cloned().unwrap_or(Value::Null);
                            stack.set_local(&names[0], Value::String(k.to_string()));
                            stack.set_local(&names[1], v);
                            register_loop_binding(
                                env,
                                state,
                                stack,
                                &names[1],
                                iter_expr,
                                i,
                                Some(k),
                            );
                            render_children_into(env, state, body, stack, out)?;
                        }
                    }
                    stack.pop_loop_frame();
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
            crate::render_common::push_output_value(env, out, v, env.autoescape)?;
            Ok(())
        }
        Expr::Variable(name) => {
            let v = env.resolve_variable_ref(stack, name)?;
            crate::render_common::push_output_value(env, out, v.as_ref(), env.autoescape)?;
            Ok(())
        }
        Expr::GetAttr { base, attr } => {
            if !stack.loop_stack.is_empty() {
                if let Expr::Variable(root) = base.as_ref() {
                    if root == "loop"
                        && !state.macro_namespaces.contains_key("loop")
                        && !state.macro_namespace_values.contains_key("loop")
                    {
                        if let Some((i, len)) = stack.active_loop() {
                            use std::fmt::Write as _;
                            match attr.as_str() {
                                "index" => {
                                    let _ = write!(out, "{}", i + 1);
                                }
                                "index0" => {
                                    let _ = write!(out, "{i}");
                                }
                                "first" => out.push_str(if i == 0 { "true" } else { "false" }),
                                "last" => out.push_str(if len > 0 && i + 1 == len {
                                    "true"
                                } else {
                                    "false"
                                }),
                                "length" => {
                                    let _ = write!(out, "{len}");
                                }
                                "revindex" => {
                                    let _ = write!(out, "{}", len.saturating_sub(i));
                                }
                                "revindex0" => {
                                    let _ =
                                        write!(out, "{}", len.saturating_sub(1).saturating_sub(i));
                                }
                                // Unknown `loop` attributes are `undefined` in Nunjucks.
                                _ => crate::render_common::check_output_defined(
                                    env,
                                    &undefined_value(),
                                )?,
                            }
                            return Ok(());
                        }
                    }
                }
            }
            let skip_root = |root_name: &str| {
                state.macro_namespaces.contains_key(root_name)
                    || state.macro_namespace_values.contains_key(root_name)
            };
            if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, e, skip_root)? {
                crate::render_common::push_output_value(env, out, v.as_ref(), env.autoescape)?;
                return Ok(());
            }
            let v = eval_to_value(env, state, e, stack)?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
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
                        crate::render_common::check_output_defined(env, base_val.as_ref())?;
                        return Ok(());
                    }
                    if let Expr::Literal(k @ (Value::Number(_) | Value::String(_))) = index.as_ref()
                    {
                        let item = crate::render_common::js_member_lookup_in_state(
                            state,
                            base_val.as_ref(),
                            k,
                        );
                        crate::render_common::push_output_value(env, out, &item, env.autoescape)?;
                    }
                    return Ok(());
                }
            }
            let v = eval_to_value(env, state, e, stack)?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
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
                crate::render_common::push_output_value(env, out, v, env.autoescape)?;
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
                    let owner = state.block_owner(&block_name, next);
                    let prev_defining = std::mem::replace(&mut state.defining_template, owner);
                    let res = render_children_into(env, state, &body_to_render, stack, out);
                    state.defining_template = prev_defining;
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
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
            Ok(())
        }
        Expr::Filter {
            name, args, kwargs, ..
        } => {
            #[cfg(feature = "async")]
            if env.async_custom_filters.contains_key(name) {
                return Err(RunjucksError::new(format!(
                    "`{name}` is an async filter and can only be used with `renderStringAsync()` or `renderTemplateAsync()`"
                )));
            }
            if args.is_empty() && kwargs.is_empty() {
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
                            )?;
                            return Ok(());
                        }
                        match leaf {
                            Expr::Literal(lit @ Value::String(_)) => {
                                push_builtin_filter_chain_output(
                                    out,
                                    lit,
                                    rev_names,
                                    env.autoescape,
                                )?;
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
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
            Ok(())
        }
        _ => {
            let v = eval_to_value(env, state, e, stack)?;
            crate::render_common::push_output_value(env, out, &v, env.autoescape)?;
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

fn populate_macro_frame(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    frame: &mut AHashMap<String, Binding>,
) -> Result<()> {
    if let Some(mc) = module_closure {
        for (k, v) in mc {
            frame.insert(k.clone(), Binding::Owned(Arc::new(v.clone())));
        }
    }
    // Nunjucks binds arguments left to right, so a default expression sees earlier
    // parameters (and `undefined` for an omitted one without a value). Defaults are still
    // evaluated against the caller's scope for every other name.
    let needs_param_scope = m.params.iter().any(|p| p.default.is_some());
    let saved_default_scope = if needs_param_scope {
        let saved = outer.default_scope.take();
        outer.default_scope = Some(frame.clone());
        Some(saved)
    } else {
        None
    };
    let res = (|| -> Result<()> {
        for (i, p) in m.params.iter().enumerate() {
            let val = if let Some(v) = positional.get(i) {
                v.clone()
            } else if let Some((_, v)) = kwargs.iter().rev().find(|(k, _)| *k == p.name.as_str()) {
                v.clone()
            } else if let Some(ref d) = p.default {
                Binding::Owned(Arc::new(eval_to_value(env, state, d, outer)?))
            } else {
                Binding::Owned(Arc::new(undefined_value()))
            };
            if needs_param_scope {
                if let Some(scope) = outer.default_scope.as_mut() {
                    scope.insert(p.name.clone(), val.clone());
                }
            }
            frame.insert(p.name.clone(), val);
        }
        Ok(())
    })();
    if let Some(saved) = saved_default_scope {
        outer.default_scope = saved;
    }
    res
}

fn render_macro_body_shared_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    // A macro invoked from another macro's default argument does not see that macro's
    // parameters (Nunjucks macro frames do not inherit the caller's scope).
    let hidden_default_scope = outer.take_default_scope();
    let res = render_macro_body_shared_scoped_into(
        env,
        state,
        m,
        positional,
        kwargs,
        outer,
        module_closure,
        out,
    );
    outer.restore_default_scope(hidden_default_scope);
    res
}

#[allow(clippy::too_many_arguments)]
fn render_macro_body_shared_scoped_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    positional: &[Binding],
    kwargs: &[(&str, Binding)],
    outer: &mut CtxStack,
    module_closure: Option<&HashMap<String, Value>>,
    out: &mut String,
) -> Result<()> {
    let cap = module_closure.map_or(0, HashMap::len) + m.params.len();

    // Defaults are evaluated against the caller's context and may run caller() (or another
    // macro that does), which can assign outer variables. The isolated snapshot must be taken
    // before that happens so the macro body does not observe those assignments.
    let defaults_may_mutate = m
        .params
        .iter()
        .any(|p| p.default.as_ref().is_some_and(expr_contains_call));

    if !defaults_may_mutate && !macro_may_mutate_outer(state, &m.body) {
        let mut frame = AHashMap::with_capacity(cap);
        populate_macro_frame(
            env,
            state,
            m,
            positional,
            kwargs,
            outer,
            module_closure,
            &mut frame,
        )?;
        outer.frames.push(Arc::new(frame));
        outer.bump_revision();
        let res = render_macro_body_with_owner(env, state, m, outer, out);
        outer.pop_frame();
        return res;
    }

    let mut stack = outer.fork_isolated();
    let mut frame = AHashMap::with_capacity(cap);
    populate_macro_frame(
        env,
        state,
        m,
        positional,
        kwargs,
        outer,
        module_closure,
        &mut frame,
    )?;
    stack.frames.push(Arc::new(frame));
    stack.bump_revision();
    render_macro_body_with_owner(env, state, m, &mut stack, out)
}

/// Renders a macro body with relative references anchored to the template that defined the macro.
fn render_macro_body_with_owner(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let owner = state.macro_owner(m);
    let prev_defining = if owner.is_some() {
        Some(std::mem::replace(&mut state.defining_template, owner))
    } else {
        None
    };
    let res = render_children_into(env, state, &m.body, stack, out);
    if let Some(prev) = prev_defining {
        state.defining_template = prev;
    }
    res
}

/// Returns true if the expression contains any call, which may run caller() indirectly.
fn expr_contains_call(expr: &Expr) -> bool {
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
        env,
        state,
        args,
        kwargs,
        stack,
        |state, stack, arg_vals, kw_vals| {
            render_macro_body_shared_into(
                env,
                state,
                mdef,
                arg_vals,
                kw_vals,
                stack,
                module_closure,
                out,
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
        &[Binding],
        &[(&str, Binding)],
    ) -> Result<()>,
) -> Result<()> {
    if kwargs.is_empty() {
        match args {
            [] => render(state, stack, &[], &[]),
            [a0] => {
                let arg_vals = [eval_to_binding(env, state, a0, stack)?];
                render(state, stack, &arg_vals, &[])
            }
            [a0, a1] => {
                let arg_vals = [
                    eval_to_binding(env, state, a0, stack)?,
                    eval_to_binding(env, state, a1, stack)?,
                ];
                render(state, stack, &arg_vals, &[])
            }
            [a0, a1, a2] => {
                let arg_vals = [
                    eval_to_binding(env, state, a0, stack)?,
                    eval_to_binding(env, state, a1, stack)?,
                    eval_to_binding(env, state, a2, stack)?,
                ];
                render(state, stack, &arg_vals, &[])
            }
            _ => {
                let arg_vals: Vec<Binding> = args
                    .iter()
                    .map(|a| eval_to_binding(env, state, a, stack))
                    .collect::<Result<_>>()?;
                render(state, stack, &arg_vals, &[])
            }
        }
    } else {
        let arg_vals: Vec<Binding> = args
            .iter()
            .map(|a| eval_to_binding(env, state, a, stack))
            .collect::<Result<_>>()?;
        let kw_vals: Vec<(&str, Binding)> = kwargs
            .iter()
            .map(|(k, e)| Ok((k.as_str(), eval_to_binding(env, state, e, stack)?)))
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
    render_macro_call_shared_into(
        env,
        state,
        mdef,
        args,
        kwargs,
        stack,
        module_closure,
        &mut out,
    )?;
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
    // `caller()` runs in the scope of the `{% call %}` block, so parameters bound by a
    // default argument that invokes it are not visible.
    let hidden_default_scope = stack.take_default_scope();
    let res =
        render_caller_invocation_scoped_into(env, state, frame, positional, kwargs, stack, out);
    stack.restore_default_scope(hidden_default_scope);
    res
}

fn render_caller_invocation_scoped_into(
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
        let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
        let res = render_children_into(env, state, &frame.body, stack, out);
        state.defining_template = prev_defining;
        return res;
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
    let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
    let res = render_children_into(env, state, &frame.body, stack, out);
    state.defining_template = prev_defining;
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

fn eval_to_binding(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Binding> {
    let binding = eval_to_binding_inner(env, state, e, stack)?;
    register_binding_identity(env, state, stack, &binding, e);
    Ok(binding)
}

fn eval_to_binding_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<Binding> {
    match e {
        Expr::Variable(name) => {
            if name == "loop" {
                if let Some(v) = stack.materialize_active_loop() {
                    return Ok(Binding::Owned(Arc::new(v)));
                }
            }
            if let Some(b) = stack.get_binding(name) {
                Ok(b)
            } else if let Some(v) = env.globals.get(name) {
                Ok(Binding::Owned(Arc::new(v.clone())))
            } else if let Some(v) = crate::globals::jinja_compat_value(name) {
                Ok(Binding::Owned(Arc::new(v.clone())))
            } else {
                Ok(Binding::Owned(Arc::new(undefined_value())))
            }
        }
        Expr::Literal(v) => Ok(Binding::Owned(Arc::new(v.clone()))),
        _ => Ok(Binding::Owned(Arc::new(eval_to_value(
            env, state, e, stack,
        )?))),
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
            if name == "loop" {
                if let Some(v) = stack.materialize_active_loop() {
                    return Ok(Arc::new(v));
                }
            }
            if let Some(v) = stack.get_shared(name) {
                Ok(v)
            } else if let Some(v) = env.globals.get(name) {
                Ok(Arc::new(v.clone()))
            } else if let Some(v) = crate::globals::jinja_compat_value(name) {
                Ok(Arc::new(v.clone()))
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
        Expr::Variable(_) | Expr::GetAttr { .. } | Expr::GetItem { .. } => {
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
        Expr::Variable(_) | Expr::GetAttr { .. } | Expr::GetItem { .. } => {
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

/// Marker standing in for a template macro used as a value (a JavaScript function in Nunjucks).
pub(crate) fn macro_function_marker() -> Value {
    let mut m = serde_json::Map::new();
    m.insert(crate::globals::RJ_CALLABLE.to_string(), Value::Bool(true));
    Value::Object(m)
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
                    let n = js_to_number(v.as_ref());
                    return Ok(json_num(-n));
                }
                let v = eval_to_value(env, state, expr, stack)?;
                let n = js_to_number(&v);
                Ok(json_num(-n))
            }
            UnaryOp::Pos => {
                if let Expr::Variable(name) = expr.as_ref() {
                    let v = env.resolve_variable_ref(stack, name)?;
                    return Ok(json_num(js_to_number(v.as_ref())));
                }
                let v = eval_to_value(env, state, expr, stack)?;
                Ok(json_num(js_to_number(&v)))
            }
            UnaryOp::Group => eval_to_value(env, state, expr, stack),
        },
        Expr::Binary { op, left, right } => match op {
            BinOp::Add => {
                eval_binary_pair(env, state, stack, left, right, |a, b| Ok(add_like_js(a, b)))
            }
            BinOp::Concat => {
                if let Some(steps) = crate::render_common::concat_rhs_additive_chain(right) {
                    let mut acc = Value::String(crate::value::js_to_string(&eval_to_value(
                        env, state, left, stack,
                    )?));
                    for step in steps {
                        match step {
                            crate::render_common::ConcatChainStep::First(e) => {
                                let v = eval_to_value(env, state, e, stack)?;
                                acc = crate::render_common::concat_chain_add(acc, &v);
                            }
                            crate::render_common::ConcatChainStep::Add(e) => {
                                let v = eval_to_value(env, state, e, stack)?;
                                acc = crate::render_common::concat_chain_add(acc, &v);
                            }
                            crate::render_common::ConcatChainStep::Sub(e) => {
                                let v = eval_to_value(env, state, e, stack)?;
                                acc = crate::render_common::concat_chain_sub(&acc, &v);
                            }
                        }
                    }
                    Ok(acc)
                } else {
                    eval_binary_pair(env, state, stack, left, right, |a, b| {
                        let mut s = crate::value::js_to_string(a);
                        s.push_str(&crate::value::js_to_string(b));
                        Ok(Value::String(s))
                    })
                }
            }
            BinOp::Sub => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = js_to_number(a);
                let y = js_to_number(b);
                Ok(json_num(x - y))
            }),
            BinOp::Mul => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = js_to_number(a);
                let y = js_to_number(b);
                Ok(json_num(x * y))
            }),
            BinOp::Div => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = js_to_number(a);
                let y = js_to_number(b);
                Ok(json_num(x / y))
            }),
            BinOp::FloorDiv => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = js_to_number(a);
                let y = js_to_number(b);
                Ok(json_num((x / y).floor()))
            }),
            BinOp::Mod => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = js_to_number(a);
                let y = js_to_number(b);
                Ok(json_num(x % y))
            }),
            BinOp::Pow => eval_binary_pair(env, state, stack, left, right, |a, b| {
                let x = js_to_number(a);
                let y = js_to_number(b);
                Ok(json_num(x.powf(y)))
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
                        None => Some(eval_to_value(env, state, left, stack)?),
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
                            let ev = eval_to_value(env, state, elem_expr, stack)?;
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
                eval_binary_pair(env, state, stack, left, right, |k, c| {
                    Ok(Value::Bool(eval_in(k, c)?))
                })
            }
            BinOp::Is => {
                let (test_name, arg_exprs) = is_test_parts(right).ok_or_else(|| {
                    RunjucksError::new("`is` test must be an identifier, call, string, or null")
                })?;
                if test_name == "defined" {
                    if let Expr::Variable(n) = &**left {
                        let defined = stack.defined(n)
                            || env.globals.contains_key(n)
                            || crate::globals::jinja_compat_value(n).is_some()
                            || state.lookup_macro(n).is_some();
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
                    let v = match left.as_ref() {
                        Expr::Literal(lit) => Cow::Borrowed(lit),
                        Expr::Variable(_) | Expr::GetAttr { .. } => {
                            if let Expr::Variable(n) = &**left {
                                if stack.get_ref(n.as_str()).is_none()
                                    && state.lookup_macro(n.as_str()).is_some()
                                {
                                    Cow::Owned(macro_function_marker())
                                } else {
                                    {
                                        if let Some(b) = resolve_plain_value_or_attr_chain_ref(
                                            env,
                                            stack,
                                            left,
                                            |root_name| {
                                                state.macro_namespaces.contains_key(root_name)
                                                    || state
                                                        .macro_namespace_values
                                                        .contains_key(root_name)
                                            },
                                        )? {
                                            b
                                        } else {
                                            Cow::Owned(eval_to_value(env, state, left, stack)?)
                                        }
                                    }
                                }
                            } else {
                                {
                                    if let Some(b) = resolve_plain_value_or_attr_chain_ref(
                                        env,
                                        stack,
                                        left,
                                        |root_name| {
                                            state.macro_namespaces.contains_key(root_name)
                                                || state
                                                    .macro_namespace_values
                                                    .contains_key(root_name)
                                        },
                                    )? {
                                        b
                                    } else {
                                        Cow::Owned(eval_to_value(env, state, left, stack)?)
                                    }
                                }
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
                        if let Expr::Variable(n) = &**left {
                            if stack.get_ref(n.as_str()).is_none()
                                && state.lookup_macro(n.as_str()).is_some()
                            {
                                Cow::Owned(macro_function_marker())
                            } else {
                                {
                                    if let Some(b) = resolve_plain_value_or_attr_chain_ref(
                                        env,
                                        stack,
                                        left,
                                        |root_name| {
                                            state.macro_namespaces.contains_key(root_name)
                                                || state
                                                    .macro_namespace_values
                                                    .contains_key(root_name)
                                        },
                                    )? {
                                        b
                                    } else {
                                        Cow::Owned(eval_to_value(env, state, left, stack)?)
                                    }
                                }
                            }
                        } else {
                            {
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
                let l = eval_to_value(env, state, head, stack)?;
                let r = eval_to_value(env, state, rhs_e, stack)?;
                return Ok(Value::Bool(compare_exprs(
                    env, state, stack, head, *op, rhs_e, &l, &r,
                )?));
            }
            let mut acc = eval_to_value(env, state, head, stack)?;
            let mut acc_e: &Expr = head;
            for (op, rhs_e) in rest.iter() {
                let r = eval_to_value(env, state, rhs_e, stack)?;
                let ok = compare_exprs(env, state, stack, acc_e, *op, rhs_e, &acc, &r)?;
                acc_e = rhs_e;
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
                Ok(Value::String(String::new()))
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
            if let Some(v) = crate::globals::dynamic_property(state, &b, attr) {
                return Ok(v);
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
                let b = eval_to_value(env, state, base, stack)?;
                if is_undefined_value(&b) || b.is_null() {
                    return Ok(undefined_value());
                }
                let i = eval_to_value(env, state, idx_e, stack)?;
                Ok(crate::render_common::js_member_lookup_in_state(
                    state, &b, &i,
                ))
            }
        },
        Expr::Comma(items) => {
            let mut last = Value::Null;
            for it in items {
                last = eval_to_value(env, state, it, stack)?;
            }
            Ok(last)
        }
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
                    let b = eval_to_value(env, state, base, stack)?;
                    if let Some(id) = parse_cycler_id(&b) {
                        return Ok(crate::globals::call_cycler(state, id, attr));
                    }
                    if let Some(result) = crate::globals::call_joiner_property(state, &b, attr) {
                        return Ok(result);
                    }
                }
            }
            if crate::globals::is_direct_joiner_call(callee) {
                let v = eval_to_value(env, state, callee, stack)?;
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
                    let s = render_children(env, state, &body_to_render, stack);
                    state.defining_template = prev_defining;
                    let s = s?;
                    state.super_context = prev;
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

            if !state.joiners.is_empty() && !matches!(callee.as_ref(), Expr::Variable(_)) {
                // Method calls above may already have evaluated their base. Only evaluate
                // indirect callees that have not been evaluated by those branches.
                let repeated = matches!(callee.as_ref(), Expr::GetAttr { attr, .. }
                    if attr == "test"
                        || (matches!(attr.as_str(), "next" | "reset") && kw_vals.is_empty()));
                if !repeated {
                    let v = eval_to_value(env, state, callee, stack)?;
                    if let Some(result) = crate::globals::call_joiner(state, &v) {
                        return Ok(result);
                    }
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
            if args.is_empty() && kwargs.is_empty() {
                if let Some(r) = try_apply_peeled_builtin_filter_chain_value(env, state, stack, e) {
                    return r;
                }
            }
            #[cfg(feature = "async")]
            let async_override = env.async_custom_filters.contains_key(name);
            #[cfg(not(feature = "async"))]
            let async_override = false;
            if args.is_empty()
                && kwargs.is_empty()
                && !env.custom_filters.contains_key(name)
                && !async_override
            {
                if let Expr::Variable(var_name) = input.as_ref() {
                    let input_v = env.resolve_variable_ref(stack, var_name)?;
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
                                    Some(n) => json!(n),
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
            if args.is_empty() && kwargs.is_empty() {
                let input_v = match input.as_ref() {
                    Expr::Literal(v) => Cow::Borrowed(v),
                    Expr::Variable(_) | Expr::GetAttr { .. } => {
                        if let Some(v) =
                            resolve_plain_value_or_attr_chain_ref(env, stack, input, |root_name| {
                                state.macro_namespaces.contains_key(root_name)
                                    || state.macro_namespace_values.contains_key(root_name)
                            })?
                        {
                            v
                        } else {
                            Cow::Owned(eval_to_value(env, state, input, stack)?)
                        }
                    }
                    _ => Cow::Owned(eval_to_value(env, state, input, stack)?),
                };
                return crate::filters::apply_builtin(
                    env,
                    state.rng(),
                    name,
                    input_v.as_ref(),
                    &[],
                );
            }
            if let Expr::Literal(lit) = input.as_ref() {
                let mut arg_vals: Vec<Value> = args
                    .iter()
                    .map(|a| eval_to_value(env, state, a, stack))
                    .collect::<Result<_>>()?;
                if !kwargs.is_empty() {
                    let kw_vals: Vec<(String, Value)> = kwargs
                        .iter()
                        .map(|(k, v)| Ok((k.clone(), eval_to_value(env, state, v, stack)?)))
                        .collect::<Result<_>>()?;
                    crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
                }
                if let Some(result) =
                    crate::js_regex::try_stateful_replace(env, state, name, lit, &arg_vals)
                {
                    return result;
                }
                return crate::filters::apply_builtin(env, state.rng(), name, lit, &arg_vals);
            }
            // Literal arguments cannot mutate the input, so it can remain borrowed.
            if !env.throw_on_undefined
                && matches!(input.as_ref(), Expr::Variable(_) | Expr::GetAttr { .. })
                && args.iter().all(|a| matches!(a, Expr::Literal(_)))
                && kwargs.iter().all(|(_, a)| matches!(a, Expr::Literal(_)))
            {
                let mut arg_vals: Vec<Value> = args
                    .iter()
                    .map(|a| eval_to_value(env, state, a, stack))
                    .collect::<Result<_>>()?;
                if !kwargs.is_empty() {
                    let kw_vals: Vec<(String, Value)> = kwargs
                        .iter()
                        .map(|(k, v)| Ok((k.clone(), eval_to_value(env, state, v, stack)?)))
                        .collect::<Result<_>>()?;
                    crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
                }
                if let Some(input_v) =
                    resolve_plain_value_or_attr_chain_ref(env, stack, input, |root_name| {
                        state.macro_namespaces.contains_key(root_name)
                            || state.macro_namespace_values.contains_key(root_name)
                    })?
                {
                    if name == "replace"
                        && arg_vals.first().is_some_and(crate::value::is_regexp_value)
                    {
                        let owned = input_v.into_owned();
                        return crate::js_regex::try_stateful_replace(
                            env, state, name, &owned, &arg_vals,
                        )
                        .unwrap_or_else(|| {
                            crate::filters::apply_builtin(env, state.rng(), name, &owned, &arg_vals)
                        });
                    }
                    return crate::filters::apply_builtin(
                        env,
                        state.rng(),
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
                    // Inside a for loop, a bare or dotted loop reference resolves to the
                    // lazy loop metadata, which shadows any outer binding named loop.
                    if root_name == "loop" && !stack.loop_stack.is_empty() {
                        stack
                            .materialize_active_loop()
                            .map(Arc::new)
                            .or_else(|| stack.get_shared(root_name))
                    } else {
                        stack.get_shared(root_name)
                    }
                }
                _ => None,
            };
            let (shared_input, owned_input) = match shared_root {
                Some(shared) => (Some(shared), Value::Null),
                None => (None, eval_to_value(env, state, input, stack)?),
            };
            // Filter arguments can advance a cycler or regex, so capture dynamic input first.
            let dynamic = shared_input
                .as_ref()
                .and_then(|shared| crate::globals::dynamic_path(state, shared.as_ref(), input));
            let mut arg_vals: Vec<Value> = args
                .iter()
                .map(|a| eval_to_value(env, state, a, stack))
                .collect::<Result<_>>()?;
            if !kwargs.is_empty() {
                let kw_vals: Vec<(String, Value)> = kwargs
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), eval_to_value(env, state, v, stack)?)))
                    .collect::<Result<_>>()?;
                crate::render_common::append_filter_kwargs(&mut arg_vals, kw_vals);
            }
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

                match if dynamic.is_some() {
                    None
                } else {
                    get_path(shared.as_ref(), input)
                } {
                    Some(v) => v,
                    None if dynamic.is_some() => {
                        missing = dynamic.unwrap();
                        &missing
                    }
                    None => {
                        missing = undefined_value();
                        &missing
                    }
                }
            } else {
                &owned_input
            };
            if name == "replace" && arg_vals.first().is_some_and(crate::value::is_regexp_value) {
                let owned = input_v.clone();
                if let Some(result) =
                    crate::js_regex::try_stateful_replace(env, state, name, &owned, &arg_vals)
                {
                    return result;
                }
                return crate::filters::apply_builtin(env, state.rng(), name, &owned, &arg_vals);
            }
            crate::filters::apply_builtin(env, state.rng(), name, input_v, &arg_vals)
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
                let key = match k {
                    Expr::Variable(name) => name.clone(),
                    _ => match eval_to_value(env, state, k, stack)? {
                        Value::String(s) => s,
                        other => crate::value::value_to_string(&other),
                    },
                };
                m.insert(key, eval_to_value(env, state, v, stack)?);
            }
            Ok(Value::Object(m))
        }
        Expr::RegexLiteral { pattern, flags } => {
            crate::js_regex::literal_value(state, pattern, flags)
        }
    }
}

/// JavaScript object identity for `==` / `===` between arrays, plain objects, SafeStrings,
/// and regexes. Nunjucks compares those by reference, which the JSON value model does not
/// track, so identity is recovered from the expression that produced the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ObjId {
    Ptr(usize),
    Fresh(u64),
    Slot(Box<ObjId>, String),
}

thread_local! {
    static OBJ_ID_MAP: std::cell::RefCell<AHashMap<usize, ObjId>> =
        std::cell::RefCell::new(AHashMap::new());
    static OBJ_ID_NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn fresh_obj_id() -> ObjId {
    ObjId::Fresh(OBJ_ID_NEXT.with(|c| {
        let n = c.get();
        c.set(n + 1);
        n
    }))
}

fn ptr_obj_id(v: &Value) -> ObjId {
    let p = v as *const Value as usize;
    OBJ_ID_MAP
        .with(|m| m.borrow().get(&p).cloned())
        .unwrap_or(ObjId::Ptr(p))
}

fn remember_obj_id(v: &Value, id: ObjId) {
    let p = v as *const Value as usize;
    OBJ_ID_MAP.with(|m| {
        m.borrow_mut().insert(p, id);
    });
}

fn is_ref_object(v: &Value) -> bool {
    match v {
        Value::Array(_) => true,
        Value::Object(_) => {
            !crate::value::is_undefined_value(v) && crate::value::nonfinite_kind(v).is_none()
        }
        _ => false,
    }
}

fn dict_key_name(k: &Expr) -> Option<String> {
    match k {
        Expr::Variable(n) => Some(n.clone()),
        Expr::Literal(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn literal_index(v: &Value) -> Option<usize> {
    let f = js_to_number(v);
    if f >= 0.0 && f.fract() == 0.0 && f < usize::MAX as f64 {
        Some(f as usize)
    } else {
        None
    }
}

pub(crate) fn object_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    expr: &Expr,
    stack: &mut CtxStack,
) -> Result<ObjId> {
    match expr {
        Expr::Variable(name) => {
            if let Some(v) = stack.get_ref(name) {
                return Ok(ptr_obj_id(v));
            }
            if let Some(v) = env.globals.get(name) {
                return Ok(ptr_obj_id(v));
            }
            Ok(fresh_obj_id())
        }
        Expr::Unary {
            op: UnaryOp::Group,
            expr,
        } => {
            if let Expr::Comma(items) = expr.as_ref() {
                if let Some(last) = items.last() {
                    return object_identity(env, state, last, stack);
                }
            }
            object_identity(env, state, expr, stack)
        }
        Expr::Comma(items) => match items.last() {
            Some(last) => object_identity(env, state, last, stack),
            None => Ok(fresh_obj_id()),
        },
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            if eval_is_truthy(env, state, cond, stack)? {
                object_identity(env, state, then_expr, stack)
            } else if let Some(e) = else_expr {
                object_identity(env, state, e, stack)
            } else {
                Ok(fresh_obj_id())
            }
        }
        Expr::Binary {
            op: BinOp::And,
            left,
            right,
        } => {
            if eval_is_truthy(env, state, left, stack)? {
                object_identity(env, state, right, stack)
            } else {
                object_identity(env, state, left, stack)
            }
        }
        Expr::Binary {
            op: BinOp::Or,
            left,
            right,
        } => {
            if eval_is_truthy(env, state, left, stack)? {
                object_identity(env, state, left, stack)
            } else {
                object_identity(env, state, right, stack)
            }
        }
        Expr::GetAttr { base, attr } => {
            if let Some(v) = literal_container_member(base, attr) {
                return object_identity(env, state, v, stack);
            }
            if dict_literal_of(base).is_some() || list_literal_of(base).is_some() {
                return Ok(fresh_obj_id());
            }
            if let Some(id) = mapped_member_identity(env, state, stack, base, attr) {
                return Ok(id);
            }
            Ok(ObjId::Slot(
                Box::new(object_identity(env, state, base, stack)?),
                attr.clone(),
            ))
        }
        Expr::GetItem { base, index } => {
            if matches!(index.as_ref(), Expr::Slice { .. }) {
                return Ok(fresh_obj_id());
            }
            let idx_v = eval_to_value(env, state, index, stack)?;
            if let Some(i) = literal_index(&idx_v) {
                if let Some(el) = literal_container_member(base, &i.to_string()) {
                    return object_identity(env, state, el, stack);
                }
            }
            if list_literal_of(base).is_some() {
                return Ok(fresh_obj_id());
            }
            if let Some(dict) = dict_literal_of(base) {
                let key = crate::value::js_to_string(&idx_v);
                for (k, v) in dict.iter().rev() {
                    if dict_key_name(k).as_deref() == Some(key.as_str()) {
                        return object_identity(env, state, v, stack);
                    }
                }
                return Ok(fresh_obj_id());
            }
            if let Expr::Filter { name, input, .. } = unwrap_group(base) {
                if name == "reverse" {
                    let base_v = eval_to_value(env, state, input, stack)?;
                    if let Value::Array(a) = &base_v {
                        if let Some(i) = literal_index(&idx_v) {
                            if i < a.len() {
                                let orig = a.len() - 1 - i;
                                return Ok(ObjId::Slot(
                                    Box::new(object_identity(env, state, input, stack)?),
                                    orig.to_string(),
                                ));
                            }
                        }
                    }
                }
            }
            let key = crate::value::js_to_string(&idx_v);
            if let Some(id) = mapped_member_identity(env, state, stack, base, &key) {
                return Ok(id);
            }
            Ok(ObjId::Slot(
                Box::new(object_identity(env, state, base, stack)?),
                key,
            ))
        }
        Expr::Filter {
            name, input, args, ..
        } => match name.as_str() {
            "default" | "d" => {
                let v = eval_to_value(env, state, input, stack)?;
                let missing = crate::value::is_undefined_value(&v);
                if missing {
                    if let Some(a) = args.first() {
                        return object_identity(env, state, a, stack);
                    }
                    return Ok(fresh_obj_id());
                }
                object_identity(env, state, input, stack)
            }
            "list" => {
                let v = eval_to_value(env, state, input, stack)?;
                if matches!(v, Value::Array(_)) {
                    object_identity(env, state, input, stack)
                } else {
                    Ok(fresh_obj_id())
                }
            }
            "first" => element_identity(env, state, input, stack, false),
            "last" => element_identity(env, state, input, stack, true),
            _ => Ok(fresh_obj_id()),
        },
        Expr::List(_) | Expr::Dict(_) | Expr::RegexLiteral { .. } => Ok(fresh_obj_id()),
        _ => Ok(fresh_obj_id()),
    }
}

fn list_literal_of(e: &Expr) -> Option<&Vec<Expr>> {
    match e {
        Expr::List(items) => Some(items),
        Expr::Unary {
            op: UnaryOp::Group,
            expr,
        } => list_literal_of(expr),
        _ => None,
    }
}

fn dict_literal_of(e: &Expr) -> Option<&Vec<(Expr, Expr)>> {
    match e {
        Expr::Dict(p) => Some(p),
        Expr::Unary {
            op: UnaryOp::Group,
            expr,
        } => dict_literal_of(expr),
        _ => None,
    }
}

fn element_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    input: &Expr,
    stack: &mut CtxStack,
    last: bool,
) -> Result<ObjId> {
    let v = eval_to_value(env, state, input, stack)?;
    let Value::Array(a) = &v else {
        return Ok(fresh_obj_id());
    };
    if a.is_empty() {
        return Ok(fresh_obj_id());
    }
    let i = if last { a.len() - 1 } else { 0 };
    if let Some(items) = list_literal_of(input) {
        if let Some(el) = items.get(i) {
            return object_identity(env, state, el, stack);
        }
    }
    Ok(ObjId::Slot(
        Box::new(object_identity(env, state, input, stack)?),
        i.to_string(),
    ))
}

/// Equality / inequality with JavaScript reference semantics for objects and arrays.
pub(crate) fn compare_exprs(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    left_e: &Expr,
    op: CompareOp,
    right_e: &Expr,
    left: &Value,
    right: &Value,
) -> Result<bool> {
    if matches!(
        op,
        CompareOp::Eq | CompareOp::Ne | CompareOp::StrictEq | CompareOp::StrictNe
    ) && is_ref_object(left)
        && is_ref_object(right)
    {
        // SafeString vs plain object is not reference equality in the same way; keep value rules
        // unless both are reference types. SafeString is an object, and Nunjucks compares it by
        // reference too, so identity applies.
        let eq = object_identity(env, state, left_e, stack)?
            == object_identity(env, state, right_e, stack)?;
        return Ok(if matches!(op, CompareOp::Eq | CompareOp::StrictEq) {
            eq
        } else {
            !eq
        });
    }
    Ok(compare_values(left, op, right))
}

thread_local! {
    static OBJ_ID_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Clears recorded object identities at the start of a top-level render so pointers
/// freed by an earlier render cannot be mistaken for identities in this one.
pub(crate) struct ObjIdScope;

impl ObjIdScope {
    pub(crate) fn enter() -> Self {
        OBJ_ID_DEPTH.with(|d| {
            if d.get() == 0 {
                OBJ_ID_MAP.with(|m| m.borrow_mut().clear());
            }
            d.set(d.get() + 1);
        });
        ObjIdScope
    }
}

impl Drop for ObjIdScope {
    fn drop(&mut self) {
        OBJ_ID_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

fn unwrap_group(e: &Expr) -> &Expr {
    match e {
        Expr::Unary {
            op: UnaryOp::Group,
            expr,
        } => unwrap_group(expr),
        _ => e,
    }
}

/// Records the JavaScript identity of a loop variable after it has been bound.
pub(crate) fn register_loop_binding(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    name: &str,
    iter_expr: &Expr,
    index: usize,
    key: Option<&str>,
) {
    let Some(bound) = stack.get_ref(name) else {
        return;
    };
    if !is_ref_object(bound) {
        return;
    }
    // Do not trust an address recorded earlier: a cloned loop element can reuse the
    // address of a temporary freed earlier in this render.
    let id = loop_element_identity(env, state, stack, iter_expr, index, key);
    if let (Some(bound), Ok(id)) = (stack.get_ref(name), id) {
        remember_obj_id(bound, id);
    }
    if key.is_none() {
        if let Expr::List(items) = unwrap_group(iter_expr) {
            if let Some(el) = items.get(index) {
                if let Some(b) = stack.get_binding(name) {
                    register_binding_identity(env, state, stack, &b, el);
                }
            }
        }
    }
}

fn loop_element_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    iter_expr: &Expr,
    index: usize,
    key: Option<&str>,
) -> Result<ObjId> {
    let iter_expr = unwrap_group(iter_expr);
    if let Some(k) = key {
        if let Some(id) = mapped_member_identity(env, state, stack, iter_expr, k) {
            return Ok(id);
        }
        return Ok(ObjId::Slot(
            Box::new(object_identity(env, state, iter_expr, stack)?),
            k.to_string(),
        ));
    }
    if let Expr::List(items) = iter_expr {
        if let Some(el) = items.get(index) {
            return object_identity(env, state, el, stack);
        }
    }
    if let Expr::Filter { name, input, .. } = iter_expr {
        if name == "reverse" {
            let v = eval_to_value(env, state, input, stack)?;
            if let Value::Array(a) = &v {
                if index < a.len() {
                    let orig = a.len() - 1 - index;
                    return loop_element_identity(env, state, stack, input, orig, None);
                }
            }
        }
    }
    if let Some(id) = mapped_member_identity(env, state, stack, iter_expr, &index.to_string()) {
        return Ok(id);
    }
    Ok(ObjId::Slot(
        Box::new(object_identity(env, state, iter_expr, stack)?),
        index.to_string(),
    ))
}

/// Records the identity of `{% set target = expr %}` when the assignment stored a copy.
pub(crate) fn register_set_binding(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    target: &str,
    expr: &Expr,
) {
    if matches!(unwrap_group(expr), Expr::Variable(_)) {
        return;
    }
    let Some(bound) = stack.get_ref(target) else {
        return;
    };
    if !is_ref_object(bound) {
        return;
    }
    let id = object_identity(env, state, expr, stack);
    if let (Some(bound), Ok(id)) = (stack.get_ref(target), id) {
        remember_obj_id(bound, id);
    }
}

/// Maps the stored elements of a container literal assigned by `{% set %}` to the
/// identities of the expressions that produced them, so `a[0] == arr` after
/// `{% set a = [arr] %}` compares the same reference.
fn collect_literal_children(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    stored: &Value,
    expr: &Expr,
    out: &mut Vec<(usize, ObjId)>,
) {
    let expr = unwrap_group(expr);
    match (stored, expr) {
        (Value::Array(vals), Expr::List(items)) => {
            for (v, e) in vals.iter().zip(items.iter()) {
                if is_ref_object(v) {
                    if let Ok(id) = object_identity(env, state, e, stack) {
                        out.push((v as *const Value as usize, id));
                    }
                }
                collect_literal_children(env, state, stack, v, e, out);
            }
        }
        (Value::Object(map), Expr::Dict(pairs)) => {
            for (k, e) in pairs {
                let Some(name) = dict_key_name(k) else {
                    continue;
                };
                let Some(v) = map.get(&name) else { continue };
                if is_ref_object(v) {
                    if let Ok(id) = object_identity(env, state, e, stack) {
                        out.push((v as *const Value as usize, id));
                    }
                }
                collect_literal_children(env, state, stack, v, e, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn register_set_reverse_children(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    target: &str,
    expr: &Expr,
) {
    let Some(b) = stack.get_binding(target) else {
        return;
    };
    register_reverse_children(env, state, stack, &b, expr);
}

pub(crate) fn register_set_literal_children(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    target: &str,
    expr: &Expr,
) {
    if !matches!(unwrap_group(expr), Expr::List(_) | Expr::Dict(_)) {
        return;
    }
    let Some(bound) = stack.get_ref(target) else {
        return;
    };
    if !matches!(bound, Value::Array(_) | Value::Object(_)) {
        return;
    }
    // The binding is only read while identities are computed; record them afterwards.
    let mut found = Vec::new();
    let snapshot = bound.clone();
    collect_literal_children(env, state, stack, &snapshot, expr, &mut found);
    // The snapshot has its own addresses; translate positions onto the stored value.
    let Some(bound) = stack.get_ref(target) else {
        return;
    };
    let mut mapped = Vec::new();
    remap_literal_children(bound, &snapshot, expr, &found, &mut mapped);
    found = mapped;
    for (p, id) in found {
        OBJ_ID_MAP.with(|m| {
            m.borrow_mut().insert(p, id);
        });
    }
}

fn remap_literal_children(
    stored: &Value,
    snapshot: &Value,
    expr: &Expr,
    found: &[(usize, ObjId)],
    out: &mut Vec<(usize, ObjId)>,
) {
    let expr = unwrap_group(expr);
    match (stored, snapshot, expr) {
        (Value::Array(vals), Value::Array(snaps), Expr::List(items)) => {
            for ((v, sv), e) in vals.iter().zip(snaps.iter()).zip(items.iter()) {
                let sp = sv as *const Value as usize;
                if let Some((_, id)) = found.iter().find(|(p, _)| *p == sp) {
                    out.push((v as *const Value as usize, id.clone()));
                }
                remap_literal_children(v, sv, e, found, out);
            }
        }
        (Value::Object(map), Value::Object(smap), Expr::Dict(pairs)) => {
            for (k, e) in pairs {
                let Some(name) = dict_key_name(k) else {
                    continue;
                };
                let (Some(v), Some(sv)) = (map.get(&name), smap.get(&name)) else {
                    continue;
                };
                let sp = sv as *const Value as usize;
                if let Some((_, id)) = found.iter().find(|(p, _)| *p == sp) {
                    out.push((v as *const Value as usize, id.clone()));
                }
                remap_literal_children(v, sv, e, found, out);
            }
        }
        _ => {}
    }
}

fn mapped_ptr_id(v: &Value) -> Option<ObjId> {
    let p = v as *const Value as usize;
    OBJ_ID_MAP.with(|m| m.borrow().get(&p).cloned())
}

fn stored_member<'a>(base: &'a Value, key: &str) -> Option<&'a Value> {
    match base {
        Value::Array(a) => {
            let i: usize = key.parse().ok()?;
            a.get(i)
        }
        Value::Object(m) => m.get(key),
        _ => None,
    }
}

/// Stored value of an expression, borrowed from the context when possible so that
/// recorded member identities (keyed by address) remain visible.
fn stored_expr_ref<'a>(
    env: &'a Environment,
    stack: &'a CtxStack,
    expr: &Expr,
) -> Option<&'a Value> {
    match unwrap_group(expr) {
        Expr::Variable(name) => stack.get_ref(name).or_else(|| env.globals.get(name)),
        Expr::GetAttr { base, attr } => stored_member(stored_expr_ref(env, stack, base)?, attr),
        Expr::GetItem { base, index } => {
            let key = match unwrap_group(index) {
                Expr::Literal(v) => crate::value::js_to_string(v),
                Expr::Variable(n) => {
                    let v = stack.get_ref(n).or_else(|| env.globals.get(n))?;
                    crate::value::js_to_string(v)
                }
                _ => return None,
            };
            stored_member(stored_expr_ref(env, stack, base)?, &key)
        }
        _ => None,
    }
}

/// Identity recorded for a member stored inside a container, without cloning it.
fn mapped_member_identity(
    env: &Environment,
    _state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    base: &Expr,
    key: &str,
) -> Option<ObjId> {
    let container = stored_expr_ref(env, stack, base)?;
    mapped_ptr_id(stored_member(container, key)?)
}

/// Expression that produced a member when the container is a literal, possibly
/// reached through further literal lookups (`{k: [arr]}.k`).
fn literal_container_member<'a>(container: &'a Expr, key: &str) -> Option<&'a Expr> {
    match unwrap_group(container) {
        Expr::List(items) => {
            let i: usize = key.parse().ok()?;
            items.get(i)
        }
        Expr::Dict(pairs) => pairs
            .iter()
            .rev()
            .find(|(k, _)| dict_key_name(k).as_deref() == Some(key))
            .map(|(_, v)| v),
        Expr::GetAttr { base, attr } => {
            let inner = literal_container_member(base, attr)?;
            literal_container_member(inner, key)
        }
        Expr::GetItem { base, index } => {
            let k = match unwrap_group(index) {
                Expr::Literal(v) => crate::value::js_to_string(v),
                _ => return None,
            };
            let inner = literal_container_member(base, &k)?;
            literal_container_member(inner, key)
        }
        _ => None,
    }
}

/// Records identity for a value held by `binding` as if it were produced by `expr`,
/// including members of container literals.
pub(crate) fn register_binding_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    binding: &Binding,
    expr: &Expr,
) {
    let v = binding.as_value();
    if is_ref_object(v) && !matches!(unwrap_group(expr), Expr::Variable(_)) {
        if let Ok(id) = object_identity(env, state, expr, stack) {
            remember_obj_id(binding.as_value(), id);
        }
    }
    if !matches!(unwrap_group(expr), Expr::List(_) | Expr::Dict(_)) {
        return;
    }
    let v = binding.as_value();
    if !matches!(v, Value::Array(_) | Value::Object(_)) {
        return;
    }
    let snapshot = v.clone();
    let mut found = Vec::new();
    collect_literal_children(env, state, stack, &snapshot, expr, &mut found);
    let v = binding.as_value();
    let mut mapped = Vec::new();
    remap_literal_children(v, &snapshot, expr, &found, &mut mapped);
    for (p, id) in mapped {
        OBJ_ID_MAP.with(|m| {
            m.borrow_mut().insert(p, id);
        });
    }
}

/// Records identities of elements inside a reversed array stored in `binding`.
fn register_reverse_children(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    binding: &Binding,
    expr: &Expr,
) {
    let Expr::Filter { name, input, .. } = unwrap_group(expr) else {
        return;
    };
    if name != "reverse" {
        return;
    }
    let Value::Array(vals) = binding.as_value() else {
        return;
    };
    let len = vals.len();
    let snapshot: Vec<bool> = vals.iter().map(is_ref_object).collect();
    let mut ids = Vec::new();
    for (i, is_obj) in snapshot.iter().enumerate() {
        if !is_obj {
            continue;
        }
        let orig = len - 1 - i;
        if let Ok(id) = loop_element_identity(env, state, stack, input, orig, None) {
            ids.push((i, id));
        }
    }
    let Value::Array(vals) = binding.as_value() else {
        return;
    };
    for (i, id) in ids {
        if let Some(v) = vals.get(i) {
            remember_obj_id(v, id);
        }
    }
}

/// Copies identities recorded on members of `src` onto the members of `dst`,
/// which holds a clone of the same container.
fn copy_member_ids(src: &Value, dst: &Value) {
    match (src, dst) {
        (Value::Array(a), Value::Array(b)) => {
            for (x, y) in a.iter().zip(b.iter()) {
                if let Some(id) = mapped_ptr_id(x) {
                    remember_obj_id(y, id);
                }
                copy_member_ids(x, y);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for (k, x) in a.iter() {
                let Some(y) = b.get(k) else { continue };
                if let Some(id) = mapped_ptr_id(x) {
                    remember_obj_id(y, id);
                }
                copy_member_ids(x, y);
            }
        }
        _ => {}
    }
}

/// `{% set target = source %}` normally shares the binding, but assigning over a root
/// context key stores a clone. Record the source identity (and member identities) on
/// that clone so alias comparisons still see the same reference.
pub(crate) fn register_alias_clone(stack: &mut CtxStack, target: &str, source: &str) {
    let Some(src) = stack.get_ref(source) else {
        return;
    };
    let src_ptr = src as *const Value;
    let src_id = ptr_obj_id(src);
    let Some(dst) = stack.get_ref(target) else {
        return;
    };
    let dst_ptr = dst as *const Value;
    if std::ptr::eq(src_ptr, dst_ptr) {
        return;
    }
    if is_ref_object(dst) {
        remember_obj_id(dst, src_id);
    }
    // Both pointers refer to values stored in `stack`, which is only read here.
    unsafe {
        copy_member_ids(&*src_ptr, &*dst_ptr);
    }
}
