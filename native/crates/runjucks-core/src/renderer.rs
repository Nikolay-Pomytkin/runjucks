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
    /// Frame indices whose writes never propagate to outer frames or the root (`{% block %}` bodies).
    isolated_write_frames: Vec<usize>,
    /// `true` when `frames[0]` is the implicit top-level frame created by a top-level `{% set %}`
    /// (rather than a loop, macro, or block frame).
    top_level_frame: bool,
    /// Depth of enclosing `{% for %}` / `{% call %}` compile frames that have a parent frame.
    /// Nunjucks binds `{% import %}` aliases with `frame.set` only when the compile-time frame
    /// has a parent; macro and block bodies are compiled with a fresh parentless frame.
    import_local_depth: usize,
    /// Saved `import_local_depth` values for enclosing macro and block bodies.
    import_scope_saves: Vec<usize>,
    /// Context represented by this stack; None is the root template.
    pub(crate) module_owner: Option<usize>,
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
            isolated_write_frames: Vec::new(),
            top_level_frame: false,
            revision: 0,
            import_local_depth: 0,
            import_scope_saves: Vec::new(),
            module_owner: None,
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
            isolated_write_frames: self.isolated_write_frames.clone(),
            top_level_frame: self.top_level_frame,
            revision: self.revision,
            import_local_depth: self.import_local_depth,
            import_scope_saves: self.import_scope_saves.clone(),
            module_owner: self.module_owner,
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

    /// Root-level bindings only (Nunjucks `context.getVariables()`), excluding frame locals.
    pub(crate) fn root_bindings(&self) -> Map<String, Value> {
        let mut m = (*self.root).clone();
        if let Some(overlay) = &self.root_overlay {
            for (k, v) in overlay.iter() {
                m.insert(k.clone(), v.as_ref().clone());
            }
        }
        m
    }

    /// Assigns a root-level name even when frames are active.
    pub(crate) fn set_root_binding(&mut self, name: &str, value: Value) {
        self.set_root(name, value);
        self.bump_revision();
    }

    /// Pushes a frame whose writes stay inside it (Nunjucks block frames use `isolateWrites`).
    pub(crate) fn push_isolated_frame(&mut self) {
        self.push_frame();
        self.isolated_write_frames.push(self.frames.len() - 1);
        // Block bodies are compiled with a fresh frame that has no parent.
        self.enter_parentless_import_scope();
    }

    pub(crate) fn pop_isolated_frame(&mut self) {
        self.leave_parentless_import_scope();
        self.isolated_write_frames.pop();
        self.pop_frame();
    }

    /// Enters a macro or block body, whose compile-time frame has no parent.
    pub(crate) fn enter_parentless_import_scope(&mut self) {
        self.import_scope_saves.push(self.import_local_depth);
        self.import_local_depth = 0;
    }

    pub(crate) fn leave_parentless_import_scope(&mut self) {
        if let Some(saved) = self.import_scope_saves.pop() {
            self.import_local_depth = saved;
        }
    }

    /// Enters a `{% call %}` body, whose compile-time frame has a parent.
    pub(crate) fn enter_caller_import_scope(&mut self) {
        self.import_local_depth += 1;
    }

    pub(crate) fn leave_caller_import_scope(&mut self) {
        self.import_local_depth = self.import_local_depth.saturating_sub(1);
    }

    /// `true` when an `{% import %}` here binds its alias in the current frame rather than
    /// publishing it to the template context.
    pub(crate) fn import_binds_in_frame(&self) -> bool {
        self.import_local_depth > 0
    }

    pub fn push_frame(&mut self) {
        self.push_frame_with_capacity(0);
    }

    pub(crate) fn push_frame_with_capacity(&mut self, capacity: usize) {
        if self.frames.is_empty() {
            self.top_level_frame = false;
        }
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
        self.import_local_depth += 1;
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
        self.import_local_depth = self.import_local_depth.saturating_sub(1);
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
        if let Some(&iso) = self.isolated_write_frames.last() {
            if self.loop_stack.is_empty() || name != "loop" {
                if let Some(idx) = (iso..self.frames.len())
                    .rev()
                    .find(|&idx| self.frames[idx].contains_key(name))
                {
                    Arc::make_mut(&mut self.frames[idx]).insert(name.to_string(), binding);
                } else if iso < self.frames.len() {
                    let current = self.frames.len() - 1;
                    if current == iso {
                        // A `{% set %}` written directly in the block stays in the block frame.
                        Arc::make_mut(&mut self.frames[iso]).insert(name.to_string(), binding);
                    } else if let Some(idx) = (0..iso)
                        .rev()
                        .find(|&idx| self.frames[idx].contains_key(name))
                    {
                        // A nested frame (such as a loop) can still update a binding that
                        // already exists outside the block, matching Nunjucks resolve-up.
                        Arc::make_mut(&mut self.frames[idx]).insert(name.to_string(), binding);
                    } else if self.root_contains(name) {
                        self.set_root(name, binding.as_value().clone());
                    } else {
                        // New names belong to the innermost active frame, so a loop-local
                        // assignment does not survive the loop.
                        Arc::make_mut(&mut self.frames[current]).insert(name.to_string(), binding);
                    }
                }
                self.bump_revision();
                return;
            }
        }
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
            self.top_level_frame = true;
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
    /// Scope active where the `{% call %}` block was written. `caller()` renders the body
    /// in this scope, including macro parameters of the macro that contains the call.
    pub scope: Option<SavedCallerScope>,
    /// Set while rendering the caller body after its scope has already been installed.
    pub scope_applied: bool,
}

/// A template macro referenced as a runtime value.
#[derive(Clone)]
pub(crate) struct MacroRef {
    pub def: Arc<MacroDef>,
    /// Module scope captured when the macro's template was imported, if any.
    pub module: Option<Arc<ModuleScope>>,
    /// Number of module scopes entered when a module-less macro reference was created.
    /// A local macro passed into an imported module runs in the scope where it was defined.
    pub scope_depth: usize,
    /// `true` if the reference was created while an imported module was executing.
    pub defined_in_module: bool,
}

/// Runtime scope of an imported template (Nunjucks `getExported` context).
#[derive(Default)]
pub(crate) struct ModuleScope {
    /// Context variables of the module after it executed: top-level sets, macro references,
    /// nested import namespaces, plus the importer's root context when imported `with context`.
    pub values: std::cell::RefCell<Map<String, Value>>,
}

/// Exported members of an imported module namespace.
#[derive(Default)]
pub(crate) struct ModuleNamespace {
    pub exports: Map<String, Value>,
}

/// Tracks exports while an imported template executes.
#[derive(Default)]
pub(crate) struct ModuleCapture {
    pub exports: HashSet<String>,
    /// Every top-level name the module assigned, including private (`_`-prefixed) ones that
    /// are not exported. Used to keep module state when parent-frame reads are removed.
    pub assigned: HashSet<String>,
    /// Depth of `{% include %}` rendering, whose top-level assignments belong to another context.
    pub include_depth: usize,
    /// Publication owner of the module context being initialized.
    pub context_owner: Option<usize>,
}

/// Caller scope saved while an imported macro body runs in its module scope.
#[derive(Clone)]
pub(crate) struct SavedCallerScope {
    pub stack: CtxStack,
    pub macro_scopes: Vec<Arc<MacroScopeMap>>,
    pub macro_namespaces: HashMap<String, Arc<MacroScopeMap>>,
    pub macro_namespace_values: HashMap<String, HashMap<String, Value>>,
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
    /// Macro references handed out as values.
    pub(crate) macro_refs: Vec<MacroRef>,
    /// Imported module namespaces handed out as values.
    pub(crate) module_namespaces: Vec<ModuleNamespace>,
    /// Active export capture while an imported template executes.
    pub(crate) module_capture: Option<ModuleCapture>,
    /// Number of `{% block %}` bodies currently executing.
    pub(crate) block_depth: usize,
    /// Caller scopes saved while imported macro bodies execute.
    pub(crate) caller_saved: Vec<SavedCallerScope>,
    /// Import aliases published to the template context, in order. Macro bodies that may
    /// mutate outer scope run on an isolated stack copy, so context writes made there are
    /// replayed onto the caller's stack when the macro returns.
    /// `(name, value, owning module pointer or None for the template context)`.
    pub(crate) context_publications: Vec<(String, Value, Option<usize>)>,
    /// Modules whose macros are currently executing, innermost last. Context publications
    /// made by an imported macro belong to that module's stored context.
    pub(crate) active_modules: Vec<Arc<ModuleScope>>,
    /// Saved `active_modules` while a separate module initializes.
    pub(crate) suspended_modules: Vec<Vec<Arc<ModuleScope>>>,
    /// Counter for distinct context ids of included templates and initializing modules.
    pub(crate) template_context_counter: usize,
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
            macro_refs: Vec::new(),
            module_namespaces: Vec::new(),
            module_capture: None,
            block_depth: 0,
            caller_saved: Vec::new(),
            context_publications: Vec::new(),
            active_modules: Vec::new(),
            suspended_modules: Vec::new(),
            template_context_counter: 0,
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

pub(crate) fn register_inheritance_macro(
    state: &mut RenderState<'_>,
    def: &MacroDef,
    stack: &mut CtxStack,
) {
    bind_macro_definition(state, stack, def);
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
        register_inheritance_macro(state, def, ctx_stack);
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
                if matches!(child, Node::Extends { .. }) {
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
            state.note_set_export(stack, targets);
            if let Some(expr) = value {
                let shared_binding = if let Expr::Variable(src) = unwrap_group(expr) {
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
                let alias_src = match unwrap_group(expr) {
                    Expr::Variable(src) if shared_binding.is_some() => Some(src.clone()),
                    _ => None,
                };
                let binding = match shared_binding {
                    Some(b) => b,
                    None => Binding::Owned(Arc::new(eval_to_value(env, state, expr, stack)?)),
                };
                let pending = if copied {
                    let v = binding_value_for_identity(&binding);
                    Some(prepare_set_identity(env, state, stack, expr, v))
                } else {
                    None
                };
                for t in targets {
                    stack.set_binding(t, binding.clone());
                    if let Some(pending) = pending.as_ref() {
                        apply_set_identity(stack, t, pending);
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
            if let Some(capture) = state.module_capture.as_mut() {
                capture.include_depth += 1;
            }
            let include_publications_mark = state.context_publications.len();
            let rendered = if matches!(with_context, Some(false)) {
                let mut isolated = CtxStack::from_root(Map::new());
                isolated.module_owner = Some(state.next_template_context());
                render_entry(env, state, included.as_ref(), &mut isolated)
            } else {
                let mut scoped = CtxStack::from_root(stack.flatten());
                transfer_snapshot_identities(stack, &scoped);
                scoped.module_owner = Some(state.next_template_context());
                render_entry(env, state, included.as_ref(), &mut scoped)
            };
            if state.context_publications.len() > include_publications_mark {
                replay_context_publications(state, stack, include_publications_mark);
            }
            state.inheritance_setup = prev_setup;
            if let Some(capture) = state.module_capture.as_mut() {
                capture.include_depth = capture.include_depth.saturating_sub(1);
            }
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
            let import_publications_mark = state.context_publications.len();
            let executed = execute_imported_module(env, state, imported.as_ref(), stack, *with_context);
            state.defining_template = saved_defining;
            state.pop_template();
            if state.context_publications.len() > import_publications_mark {
                replay_context_publications(state, stack, import_publications_mark);
            }
            let (module, mut exports) = executed?;
            attach_module_scope(state, &module, &mut exports);
            let ns = namespace_value(state, exports);
            bind_import_alias(state, stack, alias, ns);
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
            let import_publications_mark = state.context_publications.len();
            let executed = execute_imported_module(env, state, imported.as_ref(), stack, *with_context);
            state.defining_template = saved_defining;
            state.pop_template();
            if state.context_publications.len() > import_publications_mark {
                replay_context_publications(state, stack, import_publications_mark);
            }
            let (module, mut exports) = executed?;
            attach_module_scope(state, &module, &mut exports);
            for (export_name, alias_opt) in names {
                let local = alias_opt.as_ref().unwrap_or(export_name);
                let Some(v) = exports.get(export_name).cloned() else {
                    return Err(RunjucksError::new(format!("cannot import '{export_name}'")));
                };
                bind_import_alias(state, stack, local, v.clone());
                // Loop-local imports must not leave a name-based registration behind.
                if let Some(r) = state.macro_ref(&v).filter(|_| stack.loop_stack.is_empty()) {
                    let mut scope = MacroScopeMap::new();
                    scope.insert(local.clone(), r.def);
                    state.push_macros(Arc::new(scope));
                }
            }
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
            // Nunjucks renders block bodies in a frame with `isolateWrites`, so `{% set %}` inside a
            // block stays local to the block.
            stack.push_isolated_frame();
            state.block_depth += 1;
            let res = render_children_into(env, state, &to_render, stack, out);
            state.block_depth -= 1;
            stack.pop_isolated_frame();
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
            // JavaScript evaluates the call target before its arguments.
            let target_val = eval_to_value(env, state, macro_target, stack)?;
            let call_publications_mark = state.context_publications.len();
            with_evaluated_macro_args(
                env, state, args, kwargs, stack,
                |state, stack, arg_vals, kw_vals| {
                    let mref = if let Some(mref) = state.macro_ref(&target_val) {
                        mref
                    } else if let Expr::Variable(name) = macro_target.as_ref() {
                        let mdef = state
                            .lookup_macro(name)
                            .cloned()
                            .ok_or_else(|| RunjucksError::new(format!("unknown macro `{name}`")))?;
                        MacroRef { def: mdef, module: None, scope_depth: state.caller_saved.len(), defined_in_module: state.module_capture.is_some() }
                    } else if let Expr::GetAttr { base, attr } = macro_target.as_ref() {
                        if let Expr::Variable(ns) = base.as_ref() {
                            let mdef = state
                                .lookup_namespaced_macro(ns, attr)
                                .cloned()
                                .ok_or_else(|| RunjucksError::new(format!("unknown macro `{ns}.{attr}`")))?;
                            MacroRef { def: mdef, module: None, scope_depth: state.caller_saved.len(), defined_in_module: state.module_capture.is_some() }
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
                    let mdef = Arc::clone(&mref.def);
                    let frame = CallerFrame {
                        defining: state.current_template_name(),
                        body: Arc::clone(body),
                        params: Arc::clone(caller_params),
                        scope_applied: false,
                        scope: if state.caller_saved.is_empty() {
                            None
                        } else {
                            Some(SavedCallerScope {
                                stack: stack.clone(),
                                macro_scopes: state.macro_scopes.clone(),
                                macro_namespaces: state.macro_namespaces.clone(),
                                macro_namespace_values: state.macro_namespace_values.clone(),
                            })
                        },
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
                    let res = if let Some(module) = mref.module.clone() {
                        let mut module_stack = enter_module_scope(state, stack, &module);
                        let res = render_macro_body_shared_into(
                            env,
                            state,
                            mdef.as_ref(),
                            arg_vals,
                            kw_vals,
                            &mut module_stack,
                            None,
                            out,
                        );
                        leave_module_scope(state);
                        res
                    } else if let Some(defining) = local_macro_defining_scope(state, &mref) {
                        let previous = enter_defining_scope(state, &defining);
                        let mut body_stack = defining.stack.clone();
                        let res = render_macro_body_shared_into(
                            env,
                            state,
                            mdef.as_ref(),
                            arg_vals,
                            kw_vals,
                            &mut body_stack,
                            None,
                            out,
                        );
                        leave_defining_scope(state, previous);
                        res
                    } else {
                        render_macro_body_shared_into(
                            env,
                            state,
                            mdef.as_ref(),
                            arg_vals,
                            kw_vals,
                            stack,
                            module_closure_owned.as_ref(),
                            out,
                        )
                    };
                    state.caller_stack.pop();
                    crate::renderer::replay_context_publications(
                        state,
                        stack,
                        call_publications_mark,
                    );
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
        Node::MacroDef(def) => {
            bind_macro_definition(state, stack, def);
            Ok(())
        }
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
                                if let Some(source) = cols.get(u) {
                                     register_loop_cell_binding(
                                        env, state, stack, name, iter_expr, i, u, source,
                                    );
                                }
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
                                if let Some(source) = cols.get(u) {
                                     register_loop_cell_binding(
                                        env, state, stack, name, iter_expr, i, u, source,
                                    );
                                }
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
                        "length" => return Some(Ok(json!(crate::filters::str_utf16_len(&current)))),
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
            let base_is_namespace = if let Expr::Variable(name) = base.as_ref() {
                stack
                    .get_ref(name)
                    .is_some_and(|v| crate::value::module_ns_index(v).is_some())
            } else {
                false
            };
            if !base_is_namespace {
                if let Some(v) = resolve_plain_value_or_attr_chain_ref(env, stack, e, skip_root)? {
                    crate::render_common::push_output_value(env, out, v.as_ref(), env.autoescape)?;
                    return Ok(());
                }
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
                if let Some(mref) = bound_macro_ref(env, state, stack, name) {
                    return call_macro_ref_into(env, state, mref, args, kwargs, stack, out);
                }
                if let Some(mdef) = state
                    .lookup_macro(name)
                    .cloned()
                    .filter(|_| !bound_to_non_macro(state, stack, name))
                {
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
                let binding = Binding::Owned(Arc::new(eval_to_value(env, state, d, outer)?));
                register_default_identity(env, state, outer, &binding, d);
                binding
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
    let publications_mark = state.context_publications.len();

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
        outer.enter_parentless_import_scope();
        let res = render_macro_body_with_owner(env, state, m, outer, out);
        outer.leave_parentless_import_scope();
        outer.pop_frame();
        replay_context_publications(state, outer, publications_mark);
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
    stack.enter_parentless_import_scope();
    let res = render_macro_body_with_owner(env, state, m, &mut stack, out);
    // The isolated copy drops root writes; context publications (imports in macro bodies)
    // still belong to the caller's template context.
    replay_context_publications(state, outer, publications_mark);
    res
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
    let publications_mark = state.context_publications.len();
    let res =
            render_caller_invocation_scoped_into(env, state, frame, positional, kwargs, stack, out);
    // `{% call %}` bodies may run on a copy of the defining stack; context publications
    // (imports in macro bodies declared there) still reach the template context.
    replay_context_publications(state, stack, publications_mark);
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
    if !frame.scope_applied {
        if let Some(saved) = frame.scope.as_ref().or_else(|| state.caller_saved.last()) {
            // `caller()` bodies run in the scope where the `{% call %}` block was written.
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
            let res = render_caller_invocation_shared_into(
                env,
                state,
                &body_frame,
                positional,
                kwargs,
                &mut caller_stack,
                out,
            );
            state.macro_scopes = module_scopes;
            state.macro_namespaces = module_ns;
            state.macro_namespace_values = module_nsv;
            return res;
        }
    }
    stack.enter_caller_import_scope();
    if frame.params.is_empty() {
        if !positional.is_empty() || !kwargs.is_empty() {
            return Err(RunjucksError::new("`caller()` takes no arguments"));
        }
        let prev_defining = std::mem::replace(&mut state.defining_template, frame.defining.clone());
        let res = render_children_into(env, state, &frame.body, stack, out);
        state.defining_template = prev_defining;
        stack.leave_caller_import_scope();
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
    stack.leave_caller_import_scope();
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
    if let Expr::Unary {
        op: UnaryOp::Group,
        expr,
    } = e
    {
        return eval_to_binding_inner(env, state, expr, stack);
    }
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
    let v = eval_to_value_inner(env, state, e, stack)?;
    propagate_filter_member_identities(env, state, stack, e, &v);
    note_result_identity(env, state, stack, e, &v);
    Ok(v)
}

fn eval_to_value_inner(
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
                let truthy = is_truthy(&l);
                record_branch(left, truthy);
                if !truthy {
                    return Ok(l);
                }
                eval_to_value(env, state, right, stack)
            }
            BinOp::Or => {
                let l = eval_to_value(env, state, left, stack)?;
                let truthy = is_truthy(&l);
                record_branch(left, truthy);
                if truthy {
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
                            if matches!(left.as_ref(), Expr::GetAttr { .. }) {
                                Cow::Owned(eval_to_value(env, state, left, stack)?)
                            } else if let Expr::Variable(n) = &**left {
                                if stack.get_ref(n.as_str()).is_none()
                                    && state.lookup_macro(n.as_str()).is_some()
                                {
                                    Cow::Owned(macro_function_marker())
                                } else if let Some(b) = resolve_plain_value_or_attr_chain_ref(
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
                            } else if let Some(b) = resolve_plain_value_or_attr_chain_ref(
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
                        if matches!(left.as_ref(), Expr::GetAttr { .. }) {
                            Cow::Owned(eval_to_value(env, state, left, stack)?)
                        } else if let Expr::Variable(n) = &**left {
                            if stack.get_ref(n.as_str()).is_none()
                                && state.lookup_macro(n.as_str()).is_some()
                            {
                                Cow::Owned(macro_function_marker())
                            } else if let Some(b) = resolve_plain_value_or_attr_chain_ref(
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
                        } else if let Some(b) = resolve_plain_value_or_attr_chain_ref(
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
            let taken = eval_is_truthy(env, state, cond, stack)?;
            record_branch(cond, taken);
            if taken {
                eval_to_value(env, state, then_expr, stack)
            } else if let Some(els) = else_expr {
                eval_to_value(env, state, els, stack)
            } else {
                Ok(Value::String(String::new()))
            }
        }
        Expr::GetAttr { base, attr } => {
            if let Expr::Variable(name) = base.as_ref() {
                if let Some(base_val) = stack.get_ref(name) {
                    if let Some(member) = namespace_member(state, base_val, attr) {
                        return Ok(member);
                    }
                }
            }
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
            let b = eval_to_value(env, state, base, stack)?;
            if let Some(member) = namespace_member(state, &b, attr) {
                return Ok(member);
            }
            if is_undefined_value(&b) || b.is_null() {
                return Ok(undefined_value());
            }
            if let Some(v) = crate::globals::dynamic_property(state, &b, attr) {
                return Ok(v);
            }
            match &b {
                Value::Object(o) => {
                    let out = o.get(attr).cloned().unwrap_or_else(undefined_value);
                    copy_attr_identity(&b, attr, &out);
                    Ok(out)
                }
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
                            return Ok(lookup_member_with_identity(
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
                record_index_key(idx_e, &i);
                Ok(lookup_member_with_identity(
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
                if let Some(mref) = bound_macro_ref(env, state, stack, name) {
                    let mut rendered = String::new();
                    call_macro_ref_into(env, state, mref, args, kwargs, stack, &mut rendered)?;
                    return Ok(mark_safe(rendered));
                }
                if let Some(mdef) = state
                    .lookup_macro(name)
                    .cloned()
                    .filter(|_| !bound_to_non_macro(state, stack, name))
                {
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
            // JavaScript (and Nunjucks) evaluate the callee before the arguments.
            let pre_evaluated_callee: Option<Value> = if matches!(callee.as_ref(), Expr::Variable(_))
                || matches!(callee.as_ref(), Expr::GetAttr { attr, .. }
                    if attr == "test"
                        || (matches!(attr.as_str(), "next" | "reset") && kwargs.is_empty()))
            {
                None
            } else {
                Some(eval_to_value(env, state, callee, stack)?)
            };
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
                        let result = crate::globals::call_cycler(state, id, attr);
                        record_cycler_result(state, id, &result);
                        return Ok(result);
                    }
                    if let Some(result) = crate::globals::call_joiner_property(state, &b, attr) {
                        return Ok(result);
                    }
                }
            }
            if crate::globals::is_direct_joiner_call(callee) {
                let v = match pre_evaluated_callee.clone() {
                    Some(v) => v,
                    None => eval_to_value(env, state, callee, stack)?,
                };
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
                    if name == "cycler" {
                        if let Ok(handle) = &r {
                            register_cycler_args(env, state, stack, handle, args, &arg_vals);
                        }
                    }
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

            let mut joiner_checked_callee: Option<Value> = None;
            if !state.joiners.is_empty() && !matches!(callee.as_ref(), Expr::Variable(_)) {
                // Method calls above may already have evaluated their base. Only evaluate
                // indirect callees that have not been evaluated by those branches.
                let repeated = matches!(callee.as_ref(), Expr::GetAttr { attr, .. }
                    if attr == "test"
                        || (matches!(attr.as_str(), "next" | "reset") && kw_vals.is_empty()));
                if !repeated {
                    let v = match pre_evaluated_callee.clone() {
                        Some(v) => v,
                        None => eval_to_value(env, state, callee, stack)?,
                    };
                    if let Some(result) = crate::globals::call_joiner(state, &v) {
                        return Ok(result);
                    }
                    // Reuse this value below so a stateful callee is not evaluated twice.
                    joiner_checked_callee = Some(v);
                }
            }
            if !matches!(callee.as_ref(), Expr::Variable(_)) {
                let callee_val = match joiner_checked_callee.or(pre_evaluated_callee) {
                    Some(v) => v,
                    None => eval_to_value(env, state, callee, stack)?,
                };
                if let Some(mref) = state.macro_ref(&callee_val) {
                    // Arguments were already evaluated above; do not evaluate them again.
                    let mut rendered = String::new();
                    call_macro_ref_values_into(
                        env,
                        state,
                        mref,
                        &arg_vals,
                        &kw_vals,
                        stack,
                        &mut rendered,
                    )?;
                    return Ok(mark_safe(rendered));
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
                        "length" => return Ok(json!(crate::filters::str_utf16_len(s))),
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
            register_literal_members(env, state, stack, items, &out);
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
            let out = Value::Object(m);
            register_dict_members(env, state, stack, pairs, &out);
            Ok(out)
        }
        Expr::RegexLiteral { pattern, flags } => {
            crate::js_regex::literal_value(state, pattern, flags)
        }
    }
}

/// JavaScript object identity for `==` / `===` between arrays, plain objects, SafeStrings,
/// and regexes. Nunjucks compares those by reference, which the JSON value model does not
/// track, so identity is recovered from the expression that produced the value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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

/// Identity of `cycler.current`, which is the item most recently returned by `next()`.
fn cycler_current_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &CtxStack,
    base: &Expr,
) -> Option<ObjId> {
    let handle = stored_expr_ref(env, stack, base)?;
    let id = crate::globals::parse_cycler_id(handle)?;
    let stored = crate::globals::cycler_current_ref(state, id)?;
    if !is_ref_object(stored) {
        return None;
    }
    Some(mapped_ptr_id(stored).unwrap_or_else(|| ptr_obj_id(stored)))
}

/// Identity of a literal member expression. A member produced by a call (such as
/// `cycler.next()`) carries the identity recorded while it was evaluated, which
/// expression-based recovery cannot reconstruct without evaluating again.
fn literal_member_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    e: &Expr,
    stack: &mut CtxStack,
) -> Result<ObjId> {
    if let Some(id) = recorded_expr_id(e) {
        return Ok(id);
    }
    object_identity(env, state, e, stack)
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
            let Some(taken) = branch_outcome(env, state, cond, stack)? else {
                return Ok(fresh_obj_id());
            };
            if taken {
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
            let Some(truthy) = branch_outcome(env, state, left, stack)? else {
                return Ok(fresh_obj_id());
            };
            if truthy {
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
            let Some(truthy) = branch_outcome(env, state, left, stack)? else {
                return Ok(fresh_obj_id());
            };
            if truthy {
                object_identity(env, state, left, stack)
            } else {
                object_identity(env, state, right, stack)
            }
        }
        Expr::GetAttr { base, attr } => {
            if attr == "current" {
                if let Some(id) = cycler_current_identity(env, state, stack, base) {
                    return Ok(id);
                }
            }
            if let Some(v) = literal_container_member(base, attr) {
                return literal_member_identity(env, state, v, stack);
            }
            if dict_literal_of(base).is_some() || list_literal_of(base).is_some() {
                return Ok(fresh_obj_id());
            }
            if let Some(id) = mapped_member_identity(env, state, stack, base, attr) {
                return Ok(id);
            }
            if let Some(base_id) = recorded_expr_id(base) {
                if let Some(id) = logical_member_id(&base_id, attr) {
                    return Ok(id);
                }
                if matches!(unwrap_group(base), Expr::Call { .. }) {
                    return Ok(ObjId::Slot(Box::new(base_id), attr.clone()));
                }
            }
            let base_id = object_identity(env, state, base, stack)?;
            if let Some(id) = logical_member_id(&base_id, attr) {
                return Ok(id);
            }
            Ok(ObjId::Slot(Box::new(base_id), attr.clone()))
        }
        Expr::GetItem { base, index } => {
            if matches!(index.as_ref(), Expr::Slice { .. }) {
                return Ok(fresh_obj_id());
            }
            let idx_v = match index_key_without_eval(env, stack, index) {
                Some(k) => k,
                None => return Ok(fresh_obj_id()),
            };
            if let Some(i) = literal_index(&idx_v) {
                if let Some(el) = literal_container_member(base, &i.to_string()) {
                    return literal_member_identity(env, state, el, stack);
                }
            }
            if list_literal_of(base).is_some() {
                return Ok(fresh_obj_id());
            }
            if let Some(dict) = dict_literal_of(base) {
                let key = crate::value::js_to_string(&idx_v);
                for (k, v) in dict.iter().rev() {
                    if dict_key_name(k).as_deref() == Some(key.as_str()) {
                        return literal_member_identity(env, state, v, stack);
                    }
                }
                return Ok(fresh_obj_id());
            }
            if let Expr::Filter { name, input, .. } = unwrap_group(base) {
                if name == "reverse" {
                    if let Some(len) = array_len_without_eval(env, state, stack, input)? {
                        if let Some(i) = literal_index(&idx_v) {
                            if i < len {
                                let orig = len - 1 - i;
                                return member_identity_or_slot(env, state, stack, input, &orig.to_string());
                            }
                        }
                    }
                }
            }
            let key = crate::value::js_to_string(&idx_v);
            member_identity_or_slot(env, state, stack, base, &key)
        }
        Expr::Filter {
            name, input, args, ..
        } => match name.as_str() {
            "default" | "d" => {
                // `default(x, true)` substitutes the fallback for any falsy input.
                let boolean_default = match args.get(1) {
                    None => false,
                    Some(flag) => match truthy_without_eval(env, state, stack, flag)? {
                        Some(t) => t,
                        None => return Ok(fresh_obj_id()),
                    },
                };
                let missing = if boolean_default {
                    match truthy_without_eval(env, state, stack, input)? {
                        Some(t) => !t,
                        None => return Ok(fresh_obj_id()),
                    }
                } else {
                    let Some(missing) = undefined_without_eval(env, state, stack, input)? else {
                        return Ok(fresh_obj_id());
                    };
                    missing
                };
                if missing {
                    if let Some(a) = args.first() {
                        return object_identity(env, state, a, stack);
                    }
                    return Ok(fresh_obj_id());
                }
                object_identity(env, state, input, stack)
            }
            "list" => {
                let Some(is_array) = array_kind_without_eval(env, state, stack, input)? else {
                    return Ok(fresh_obj_id());
                };
                if is_array {
                    if let Some(id) = recorded_expr_id(input) {
                        Ok(id)
                    } else {
                        object_identity(env, state, input, stack)
                    }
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

/// Registers each literal element's identity on the evaluated element, so member
/// lookups still see aliases after the literal passes through filters such as `list`.
pub(crate) fn register_literal_members(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    items: &[Expr],
    out: &[Value],
) {
    for (item, value) in items.iter().zip(out.iter()) {
        if !is_ref_object(value) || mapped_ptr_id(value).is_some() {
            continue;
        }
        let id = recorded_expr_id(item).or_else(|| object_identity(env, state, item, stack).ok());
        if let Some(id) = id {
            remember_obj_id(value, id);
        }
    }
}

pub(crate) fn register_dict_members(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    pairs: &[(Expr, Expr)],
    out: &Value,
) {
    let Value::Object(map) = out else {
        return;
    };
    for (k, vexpr) in pairs {
        let Some(name) = dict_key_name(k) else { continue };
        let Some(value) = map.get(&name) else { continue };
        if !is_ref_object(value) || mapped_ptr_id(value).is_some() {
            continue;
        }
        let id = recorded_expr_id(vexpr).or_else(|| object_identity(env, state, vexpr, stack).ok());
        if let Some(id) = id {
            remember_obj_id(value, id);
        }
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
    let Some(len) = array_len_without_eval(env, state, stack, input)? else {
        return Ok(fresh_obj_id());
    };
    if len == 0 {
        return Ok(fresh_obj_id());
    }
    let i = if last { len - 1 } else { 0 };
    if let Some(items) = list_literal_of(input) {
        if let Some(el) = items.get(i) {
            return literal_member_identity(env, state, el, stack);
        }
    }
    member_identity_or_slot(env, state, stack, input, &i.to_string())
}

/// Identity of `container[key]`: the recorded member identity when known (by stored
/// address or by the container's logical identity), otherwise a slot identity.
fn member_identity_or_slot(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    container: &Expr,
    key: &str,
) -> Result<ObjId> {
    if let Some(id) = mapped_member_identity(env, state, stack, container, key) {
        return Ok(id);
    }
    // Calls such as `cycler.next()` are not stored expressions; use the identity
    // recorded when the call was evaluated.
    if let Some(base_id) = recorded_expr_id(container) {
        if let Some(id) = logical_member_id(&base_id, key) {
            return Ok(id);
        }
        if matches!(unwrap_group(container), Expr::Call { .. }) {
            return Ok(ObjId::Slot(Box::new(base_id), key.to_string()));
        }
    }
    let base_id = object_identity(env, state, container, stack)?;
    if let Some(id) = logical_member_id(&base_id, key) {
        return Ok(id);
    }
    Ok(ObjId::Slot(Box::new(base_id), key.to_string()))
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
        let left_id = result_identity(env, state, stack, left_e, left)?;
        let right_id = result_identity(env, state, stack, right_e, right)?;
        let eq = left_id == right_id;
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
                clear_eval_records();
                HEAP_IDS.with(|m| m.borrow_mut().clear());
                EXPR_IDS.with(|m| m.borrow_mut().clear());
                RESULT_META.with(|m| m.borrow_mut().clear());
                LOGICAL_MEMBERS.with(|m| m.borrow_mut().clear());
                PENDING_CYCLER_ID.with(|p| *p.borrow_mut() = None);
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

pub(crate) fn unwrap_group_expr(e: &Expr) -> &Expr {
    unwrap_group(e)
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

/// Records the JavaScript identity of one destructured cell (`a` in
/// `{% for a, b in rows %}`) after it has been bound as a clone of `source`.
pub(crate) fn register_loop_cell_binding(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    name: &str,
    iter_expr: &Expr,
    row_index: usize,
    cell_index: usize,
    source: &Value,
) {
    if !is_ref_object(source) {
        return;
    }
    // Prefer the identity recorded on the stored cell; otherwise derive it from the
    // iterable expression (`rows[row][cell]`).
    let id = mapped_ptr_id(source).or_else(|| {
        loop_cell_identity(env, state, stack, iter_expr, row_index, cell_index).ok()
    });
    let Some(bound) = stack.get_ref(name) else {
        return;
    };
    if let Some(id) = id {
        remember_obj_id(bound, id);
    }
    // The bound clone must also carry the cell's own member aliases.
    let bound_ptr = bound as *const Value;
    unsafe {
        copy_member_ids(source, &*bound_ptr);
    }
}

fn loop_cell_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    iter_expr: &Expr,
    row_index: usize,
    cell_index: usize,
) -> Result<ObjId> {
    let iter_expr = selected_value_expr(env, state, stack, iter_expr);
    let cell_key = cell_index.to_string();
    if let Expr::List(rows) = iter_expr {
        if let Some(row_expr) = rows.get(row_index) {
            if let Some(cell) = literal_container_member(row_expr, &cell_key) {
                return literal_member_identity(env, state, cell, stack);
            }
            return member_identity_or_slot(env, state, stack, row_expr, &cell_key);
        }
    }
    if let Expr::Filter { name, input, .. } = iter_expr {
        if name == "reverse" {
            if let Some(len) = array_len_without_eval(env, state, stack, input)? {
                if row_index < len {
                    return loop_cell_identity(
                        env,
                        state,
                        stack,
                        input,
                        len - 1 - row_index,
                        cell_index,
                    );
                }
            }
        }
    }
    // Identity of the row, then of the cell inside that row.
    let row_id = loop_element_identity(env, state, stack, iter_expr, row_index, None)?;
    if let Some(id) = logical_member_id(&row_id, &cell_key) {
        return Ok(id);
    }
    if let Some(rows) = stored_expr_ref(env, stack, iter_expr) {
        if let Some(row) = stored_member(rows, &row_index.to_string()) {
            if let Some(cell) = stored_member(row, &cell_key) {
                if let Some(id) = mapped_ptr_id(cell) {
                    return Ok(id);
                }
            }
        }
    }
    Ok(ObjId::Slot(Box::new(row_id), cell_key))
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
        if let Some(v) = literal_container_member(iter_expr, k) {
            return literal_member_identity(env, state, v, stack);
        }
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
            return literal_member_identity(env, state, el, stack);
        }
    }
    if let Expr::Filter { name, input, .. } = iter_expr {
        if name == "reverse" {
            if let Some(len) = array_len_without_eval(env, state, stack, input)? {
                if index < len {
                    let orig = len - 1 - index;
                    return loop_element_identity(env, state, stack, input, orig, None);
                }
            }
        }
    }
    if let Some(id) = mapped_member_identity(env, state, stack, iter_expr, &index.to_string()) {
        return Ok(id);
    }
    member_identity_or_slot(env, state, stack, iter_expr, &index.to_string())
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
                    if let Ok(id) = literal_member_identity(env, state, e, stack) {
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
                    if let Ok(id) = literal_member_identity(env, state, e, stack) {
                        out.push((v as *const Value as usize, id));
                    }
                }
                collect_literal_children(env, state, stack, v, e, out);
            }
        }
        _ => {}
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
/// A macro default is always stored as an owned clone, even when it is a plain
/// variable, so (unlike explicit arguments) it must record the source identity.
pub(crate) fn register_default_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    binding: &Binding,
    expr: &Expr,
) {
    let v = binding.as_value();
    if is_ref_object(v) && mapped_ptr_id(v).is_none() {
        if let Ok(id) = literal_member_identity(env, state, expr, stack) {
            remember_obj_id(binding.as_value(), id);
        }
    }
    register_binding_identity(env, state, stack, binding, expr);
}

pub(crate) fn register_binding_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    binding: &Binding,
    expr: &Expr,
) {
    let v = binding.as_value();
    if is_ref_object(v) && !matches!(unwrap_group(expr), Expr::Variable(_)) {
        if let Ok(id) = literal_member_identity(env, state, expr, stack) {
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

thread_local! {
    /// Source indices of the elements returned by the most recent `sort`, in result order.
    static LAST_SORT_ORDER: std::cell::RefCell<Option<Vec<usize>>> = const { std::cell::RefCell::new(None) };
}

/// Remembers which input index each `sort` result element came from.
pub(crate) fn record_sort_order(order: Vec<usize>) {
    LAST_SORT_ORDER.with(|o| *o.borrow_mut() = Some(order));
}

fn take_sort_order() -> Option<Vec<usize>> {
    LAST_SORT_ORDER.with(|o| o.borrow_mut().take())
}

thread_local! {
    /// Input indices kept by the most recent `select`/`reject`, in result order.
    static LAST_KEPT: std::cell::RefCell<Option<Vec<usize>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn record_kept_indices(kept: Vec<usize>) {
    LAST_KEPT.with(|o| *o.borrow_mut() = Some(kept));
}

fn take_kept_indices() -> Option<Vec<usize>> {
    LAST_KEPT.with(|o| o.borrow_mut().take())
}

/// Identity that a lookup of `input[key]` yields, used for elements that filters copy.
fn filter_input_member_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
    key: &str,
) -> Option<ObjId> {
    if let Some(v) = literal_container_member(input, key) {
        return literal_member_identity(env, state, v, stack).ok();
    }
    // `reverse` keeps its elements; map the index back to the reversed input.
    if let Expr::Filter { name, input: inner, .. } = unwrap_group(input) {
        if name == "reverse" {
            if let Some(len) = array_len_without_eval(env, state, stack, inner).ok().flatten() {
                if let Ok(i) = key.parse::<usize>() {
                    if i < len {
                        return filter_input_member_identity(
                            env,
                            state,
                            stack,
                            inner,
                            &(len - 1 - i).to_string(),
                        );
                    }
                }
            }
        }
    }
    member_identity_or_slot(env, state, stack, input, key).ok()
}

fn attach_identity(dst: &Value, id: ObjId, src: Option<&Value>) {
    if is_ref_object(dst) {
        remember_obj_id(dst, id);
    }
    if let Some(src) = src {
        copy_member_ids(src, dst);
    }
}

/// After a container-producing filter runs, give copied elements the identity of the
/// input element they came from, so `(items | sort)[0] == items[0]` holds.
pub(crate) fn propagate_filter_member_identities(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
    result: &Value,
) {
    let Expr::Filter { name, input, args, .. } = unwrap_group(e) else {
        take_sort_order();
        return;
    };
    let input = input.as_ref();
    match name.as_str() {
        "sort" => {
            let Some(order) = take_sort_order() else {
                return;
            };
            let Value::Array(out) = result else {
                return;
            };
            for (y, &i) in out.iter().zip(order.iter()) {
                if !is_ref_object(y) {
                    continue;
                }
                let idd = filter_input_member_identity(env, state, stack, input, &i.to_string());
                if let Some(id) = idd {
                    let src_el = stored_expr_ref(env, stack, input)
                        .and_then(|c| stored_member(c, &i.to_string()));
                    attach_identity(y, id, src_el);
                }
            }
        }
        "list" => {
            let Value::Array(out) = result else {
                return;
            };
            if matches!(stored_expr_ref(env, stack, input), Some(Value::Array(_))) {
                for (i, y) in out.iter().enumerate() {
                    if !is_ref_object(y) {
                        continue;
                    }
                    if let Some(id) = filter_input_member_identity(env, state, stack, input, &i.to_string()) {
                        let x = stored_expr_ref(env, stack, input)
                            .and_then(|c| stored_member(c, &i.to_string()));
                        attach_identity(y, id, x);
                    }
                }
            } else if list_literal_of(input).is_some() {
                for (i, y) in out.iter().enumerate() {
                    if !is_ref_object(y) {
                        continue;
                    }
                    if let Some(id) = filter_input_member_identity(env, state, stack, input, &i.to_string()) {
                        attach_identity(y, id, None);
                    }
                }
            }
        }
        "select" | "reject" => {
            let Some(kept) = take_kept_indices() else {
                return;
            };
            let Value::Array(out) = result else {
                return;
            };
            for (y, &i) in out.iter().zip(kept.iter()) {
                if !is_ref_object(y) {
                    continue;
                }
                if let Some(id) = filter_input_member_identity(env, state, stack, input, &i.to_string()) {
                    let x = stored_expr_ref(env, stack, input)
                        .and_then(|c| stored_member(c, &i.to_string()));
                    attach_identity(y, id, x);
                }
            }
        }
        "slice" => {
            let _ = args;
            propagate_slice_filter(env, state, stack, input, args, result);
        }
        "batch" | "selectattr" | "rejectattr" => {
            // Handled below through positional correspondence where it is unambiguous.
            let _ = args;
            propagate_positional_filter(env, state, stack, name, input, result);
        }
        _ => {
            take_sort_order();
        }
    }
}

/// `batch` and `slice` lay input elements out in order across their chunks; `select`
/// and `reject` keep a subsequence. Match result elements back to input indices by
/// position, using the evaluated input only to count elements.
fn propagate_positional_filter(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    name: &str,
    input: &Expr,
    result: &Value,
) {
    let Value::Array(out) = result else {
        return;
    };
    let Some(src_len) = stored_expr_ref(env, stack, input).and_then(|v| match v {
        Value::Array(a) => Some(a.len()),
        _ => None,
    }) else {
        return;
    };
    match name {
        "batch" | "slice" => {
            let mut next = 0usize;
            for chunk in out.iter() {
                let Value::Array(items) = chunk else {
                    continue;
                };
                for y in items.iter() {
                    if next >= src_len {
                        break;
                    }
                    if is_ref_object(y) {
                        if let Some(id) = filter_input_member_identity(env, state, stack, input, &next.to_string()) {
                            let x = stored_expr_ref(env, stack, input)
                                .and_then(|c| stored_member(c, &next.to_string()));
                            attach_identity(y, id, x);
                        }
                    }
                    next += 1;
                }
            }
        }
        _ => {}
    }
}

/// `slice` distributes input elements across chunks in order, but chunks that do not
/// receive an extra element are padded with the fill argument. Padding carries the
/// fill's identity, and the source index only advances for real elements.
fn propagate_slice_filter(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
    args: &[Expr],
    result: &Value,
) {
    let Value::Array(out) = result else {
        return;
    };
    let Some(src_len) = stored_expr_ref(env, stack, input).and_then(|v| match v {
        Value::Array(a) => Some(a.len()),
        _ => None,
    }) else {
        return;
    };
    let fill = args.get(1).filter(|f| {
        stored_expr_ref(env, stack, f)
            .map(crate::render_common::is_truthy)
            .unwrap_or(true)
    });
    // Mirror `filter_slice_`: the first `extra` chunks hold one more source element,
    // and every other chunk is padded with the fill when a truthy fill is given.
    let slices_count = out.len();
    let slice_length = src_len / slices_count.max(1);
    let extra = src_len % slices_count.max(1);
    let mut next = 0usize;
    for (ci, chunk) in out.iter().enumerate() {
        let Value::Array(items) = chunk else {
            continue;
        };
        let real = (slice_length + usize::from(ci < extra)).min(items.len());
        for (k, y) in items.iter().enumerate() {
            if k >= real {
                if let Some(f) = fill {
                    if is_ref_object(y) {
                        if let Ok(id) = literal_member_identity(env, state, f, stack) {
                            let src = stored_expr_ref(env, stack, f);
                            attach_identity(y, id, src);
                        }
                    }
                }
                continue;
            }
            if !is_ref_object(y) {
                next += 1;
                continue;
            }
            if next < src_len {
                if let Some(id) =
                    filter_input_member_identity(env, state, stack, input, &next.to_string())
                {
                    let x = stored_expr_ref(env, stack, input)
                        .and_then(|c| stored_member(c, &next.to_string()));
                    attach_identity(y, id, x);
                }
                next += 1;
            }
        }
    }
}

/// An included template runs on a snapshot (`stack.flatten()`), which clones every
/// context value. Carry each binding's JavaScript identity and member identities onto
/// the snapshot so aliases compare equal inside the included template.
pub(crate) fn transfer_snapshot_identities(source: &CtxStack, snapshot: &CtxStack) {
    let names: Vec<String> = snapshot.root.keys().cloned().collect();
    for name in names {
        let (Some(src), Some(dst)) = (source.get_ref(&name), snapshot.root.get(&name)) else {
            continue;
        };
        if is_ref_object(src) {
            inherit_identity(src, dst);
            record_logical_members(dst, &ptr_obj_id(dst));
        }
    }
}

/// Copies the identity recorded on `src` (if any) and its members' identities onto
/// `dst`, a clone of `src` in its final location.
pub(crate) fn copy_known_identity(src: &Value, dst: &Value) {
    if let Some(id) = mapped_ptr_id(src) {
        if is_ref_object(dst) {
            remember_obj_id(dst, id);
        }
    }
    copy_member_ids(src, dst);
}

/// Member lookup that keeps the stored member's recorded identity on the returned clone.
pub(crate) fn lookup_member_with_identity(
    state: &RenderState<'_>,
    base: &Value,
    key: &Value,
) -> Value {
    let out = crate::render_common::js_member_lookup_in_state(state, base, key);
    let k = crate::value::js_to_string(key);
    if let Some(src) = stored_member(base, &k) {
        copy_known_identity(src, &out);
    }
    out
}

/// Attribute lookup clone that keeps the stored member's recorded identity.
pub(crate) fn copy_attr_identity(base: &Value, attr: &str, out: &Value) {
    if let Some(src) = stored_member(base, attr) {
        copy_known_identity(src, out);
    }
}

/// Records `src`'s JavaScript identity (and its members' identities) on `dst`, a clone
/// of `src` that sits in its final location. Filters such as `sort` or `batch` return
/// clones of their input's elements, which must compare equal to the originals.
pub(crate) fn inherit_identity(src: &Value, dst: &Value) {
    if is_ref_object(src) && is_ref_object(dst) {
        remember_obj_id(dst, ptr_obj_id(src));
    }
    copy_member_ids(src, dst);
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

// ---------------------------------------------------------------------------
// Macro references and imported module scopes (Nunjucks parity).
// ---------------------------------------------------------------------------

impl<'a> RenderState<'a> {
    /// Creates a macro reference value.
    pub(crate) fn new_macro_ref(
        &mut self,
        def: Arc<MacroDef>,
        module: Option<Arc<ModuleScope>>,
    ) -> Value {
        let scope_depth = self.caller_saved.len();
        let defined_in_module = self.module_capture.is_some();
        self.macro_refs.push(MacroRef {
            def,
            module,
            scope_depth,
            defined_in_module,
        });
        crate::value::macro_ref_value(self.macro_refs.len() - 1)
    }

    pub(crate) fn macro_ref(&self, v: &Value) -> Option<MacroRef> {
        let idx = crate::value::macro_ref_index(v)?;
        self.macro_refs.get(idx).cloned()
    }

    pub(crate) fn module_namespace(&self, v: &Value) -> Option<&ModuleNamespace> {
        let idx = crate::value::module_ns_index(v)?;
        self.module_namespaces.get(idx)
    }

    /// Export position checks while an imported template executes.
    /// `{% set %}` exports only at true top level (not in `{% block %}`, loops, or macros).
    /// `{% macro %}` definitions export unless inside a loop or macro body (block macros are
    /// context variables in Nunjucks).
    fn export_position_is_top_level(&self, stack: &CtxStack, for_set: bool) -> bool {
        let Some(capture) = self.module_capture.as_ref() else {
            return false;
        };
        if capture.include_depth > 0 {
            return false;
        }
        let top_level_frames = stack.frames.is_empty()
            || (stack.frames.len() == 1
                && stack.top_level_frame
                && stack.isolated_write_frames.is_empty()
                && stack.loop_stack.is_empty());
        if for_set {
            top_level_frames && self.block_depth == 0
        } else {
            top_level_frames || stack.frames.len() <= stack.isolated_frame_count()
        }
    }

    pub(crate) fn note_set_export(&mut self, stack: &CtxStack, targets: &[String]) {
        if self.module_capture.is_none() || !self.export_position_is_top_level(stack, true) {
            return;
        }
        if let Some(capture) = self.module_capture.as_mut() {
            for t in targets {
                capture.assigned.insert(t.clone());
                if !t.starts_with('_') {
                    capture.exports.insert(t.clone());
                }
            }
        }
    }
}

impl CtxStack {
    pub(crate) fn isolated_frame_count(&self) -> usize {
        self.isolated_write_frames.len()
    }

    /// `true` when a loop or macro frame (not just the implicit top-level frame or a block
    /// frame) is active.
    pub(crate) fn has_local_scope_frame(&self) -> bool {
        let base = usize::from(self.top_level_frame) + self.isolated_write_frames.len();
        self.frames.len() > base
    }
}

/// Binds a macro definition as a value in the current scope, recording it as a module export
/// when an imported template is executing at top level.
#[allow(dead_code)]
pub(crate) fn bind_macro_definition(
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    def: &MacroDef,
) {
    let export = state.export_position_is_top_level(stack, false) && !def.name.starts_with('_');
    let in_block_only = state.block_depth > 0 && stack.frames.len() <= stack.isolated_frame_count();
    let arc = Arc::new(def.clone());
    // Owner lookup is keyed by the macro allocation, so record this copy too. Otherwise a
    // hoisted macro of the same name makes the value-bound copy lose its defining template,
    // and relative includes inside the macro resolve against the caller.
    let mut owner_scope = MacroScopeMap::new();
    owner_scope.insert(def.name.clone(), Arc::clone(&arc));
    state.remember_macro_owners(&owner_scope);
    let value = state.new_macro_ref(arc, None);
    if in_block_only {
        // Block macros become context variables in Nunjucks (compile-time block frames have no parent).
        stack.set_root_binding(&def.name, value);
    } else if !stack.loop_stack.is_empty() || stack.has_local_scope_frame() {
        // Macros defined inside a loop or another macro body belong to that frame, so a
        // nested definition shadows rather than replaces an outer binding of the same name.
        stack.set_local(&def.name, value);
    } else {
        stack.set(&def.name, value);
    }
    if export {
        if let Some(capture) = state.module_capture.as_mut() {
            capture.exports.insert(def.name.clone());
        }
    }
    if state.export_position_is_top_level(stack, false) {
        if let Some(capture) = state.module_capture.as_mut() {
            capture.assigned.insert(def.name.clone());
        }
    }
    // Keep name-based lookup working for definitions that are not hoisted (inside `if`, blocks).
    // Loop-local macros are skipped: the registration would outlive the loop frame.
    if state.lookup_macro(&def.name).is_none() && stack.loop_stack.is_empty() {
        let mut scope = MacroScopeMap::new();
        scope.insert(def.name.clone(), Arc::new(def.clone()));
        state.remember_macro_owners(&scope);
        state.push_macros(Arc::new(scope));
    }
}

/// State saved while an imported template executes as a module.
pub(crate) struct SavedModuleExec {
    scopes: Vec<Arc<MacroScopeMap>>,
    namespaces: HashMap<String, Arc<MacroScopeMap>>,
    namespace_values: HashMap<String, HashMap<String, Value>>,
    capture: Option<ModuleCapture>,
    block_depth: usize,
    block_chains: Option<HashMap<String, Vec<Vec<Node>>>>,
    block_chain_owners: Option<HashMap<String, Vec<String>>>,
    /// Length of `context_publications` before the module started.
    publications_len: usize,
    /// Parent-frame names copied into a `with context` module for initialization reads, with
    /// the root value each one shadowed (`None` if it had none).
    parent_frame_reads: HashMap<String, Option<Value>>,
}

pub(crate) fn begin_module_execution(
    state: &mut RenderState<'_>,
    stack: &CtxStack,
    with_context: Option<bool>,
) -> (SavedModuleExec, CtxStack) {
    let saved = SavedModuleExec {
        scopes: std::mem::take(&mut state.macro_scopes),
        namespaces: std::mem::take(&mut state.macro_namespaces),
        namespace_values: std::mem::take(&mut state.macro_namespace_values),
        capture: state.module_capture.replace(ModuleCapture::default()),
        block_depth: std::mem::replace(&mut state.block_depth, 0),
        // An imported module is its own template: it does not inherit the importer's block
        // overrides, even when the import runs inside an inherited block.
        block_chains: state.block_chains.take(),
        block_chain_owners: state.block_chain_owners.take(),
        publications_len: state.context_publications.len(),
        parent_frame_reads: HashMap::new(),
    };
    let mut saved = saved;
    // A newly imported template initializes its own context: imports it executes at top level
    // belong to it, not to a module whose macro triggered the import.
    state
        .suspended_modules
        .push(std::mem::take(&mut state.active_modules));
    let root = if matches!(with_context, Some(true)) {
        let mut root = context_snapshot_for_import(stack);
        // Module initialization can also read the importer's current loop, macro, and block
        // frames (Nunjucks passes the parent frame to `getExported`). These reads are removed
        // again before the module scope is captured for its macros.
        let start = usize::from(stack.top_level_frame);
        for frame in stack.frames.iter().skip(start) {
            for (k, v) in frame.as_ref() {
                if k == "loop" {
                    continue;
                }
                saved
                    .parent_frame_reads
                    .entry(k.clone())
                    .or_insert_with(|| root.get(k).cloned());
                root.insert(k.clone(), v.as_value().clone());
            }
        }
        root
    } else {
        Map::new()
    };
    let mut module_stack = CtxStack::from_root(root);
    module_stack.module_owner = Some(state.next_template_context());
    if let Some(capture) = state.module_capture.as_mut() {
        capture.context_owner = module_stack.module_owner;
    }
    (saved, module_stack)
}

/// Finishes module execution and returns `(module scope, exported members)`.
pub(crate) fn finish_module_execution(
    state: &mut RenderState<'_>,
    saved: SavedModuleExec,
    module_stack: &CtxStack,
) -> (Arc<ModuleScope>, Map<String, Value>) {
    // Top-level assignments may live in the first frame, so snapshot every visible binding.
    let values = module_stack.flatten();
    let capture = state.module_capture.take().unwrap_or_default();
    let exports_set = capture.exports;
    let assigned_set = capture.assigned;
    state.module_capture = saved.capture;
    state.macro_scopes = saved.scopes;
    state.macro_namespaces = saved.namespaces;
    state.macro_namespace_values = saved.namespace_values;
    state.block_depth = saved.block_depth;
    state.block_chains = saved.block_chains;
    state.block_chain_owners = saved.block_chain_owners;
    // Publications inside the module belong to the module's own context. Callbacks from
    // enclosing contexts may still publish to those contexts during initialization.
    let mut index = 0;
    state.context_publications.retain(|(_, _, owner)| {
        let keep = index < saved.publications_len || *owner != module_stack.module_owner;
        index += 1;
        keep
    });
    if let Some(active) = state.suspended_modules.pop() {
        state.active_modules = active;
    }
    let mut exports = Map::new();
    for name in exports_set.iter() {
        if let Some(v) = values.get(name) {
            exports.insert(name.clone(), v.clone());
        }
    }
    // Drop parent-frame reads the module did not assign, restoring any root value they shadowed.
    let mut values = values;
    for (name, previous) in saved.parent_frame_reads {
        if exports_set.contains(&name) || assigned_set.contains(&name) {
            continue;
        }
        match previous {
            Some(v) => {
                values.insert(name, v);
            }
            None => {
                values.remove(&name);
            }
        }
    }
    (
        Arc::new(ModuleScope {
            values: std::cell::RefCell::new(values),
        }),
        exports,
    )
}

/// Root-level snapshot used for `with context` imports (Nunjucks copies `context.getVariables()`).
pub(crate) fn context_snapshot_for_import(stack: &CtxStack) -> Map<String, Value> {
    // Top-level assignments may live in the implicit first frame; loop, macro, and block
    // frames are not part of the context Nunjucks copies for `with context`.
    let mut m = stack.root_bindings();
    if stack.top_level_frame {
        if let Some(frame) = stack.frames.first() {
            for (k, v) in frame.as_ref() {
                m.insert(k.clone(), v.as_value().clone());
            }
        }
    }
    m
}

/// Executes an imported template as a module (sync).
pub(crate) fn execute_imported_module(
    env: &Environment,
    state: &mut RenderState<'_>,
    imported: &Node,
    stack: &CtxStack,
    with_context: Option<bool>,
) -> Result<(Arc<ModuleScope>, Map<String, Value>)> {
    let (saved, mut module_stack) = begin_module_execution(state, stack, with_context);
    let rendered = render_entry(env, state, imported, &mut module_stack);
    let result = finish_module_execution(state, saved, &module_stack);
    rendered?;
    Ok(result)
}

/// Attaches a module scope to every macro reference defined in that module, including macro
/// references stored inside arrays or objects.
pub(crate) fn attach_module_scope(
    state: &mut RenderState<'_>,
    module: &Arc<ModuleScope>,
    exports: &mut Map<String, Value>,
) {
    let mut values = module.values.borrow().clone();
    for v in values.values_mut() {
        attach_module_scope_in_value(state, module, v);
    }
    *module.values.borrow_mut() = values;
    for v in exports.values_mut() {
        attach_module_scope_in_value(state, module, v);
    }
}

fn attach_module_scope_in_value(
    state: &mut RenderState<'_>,
    module: &Arc<ModuleScope>,
    v: &mut Value,
) {
    if let Some(r) = state.macro_ref(v) {
        // Macros copied in from the importer (`with context`) keep their own defining scope.
        if r.module.is_none() && r.defined_in_module {
            *v = state.new_macro_ref(r.def, Some(Arc::clone(module)));
        }
        return;
    }
    if crate::value::module_ns_index(v).is_some() {
        return;
    }
    match v {
        Value::Array(items) => {
            for item in items.iter_mut() {
                attach_module_scope_in_value(state, module, item);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                attach_module_scope_in_value(state, module, item);
            }
        }
        _ => {}
    }
}

/// Builds the namespace value stored for `{% import ... as alias %}`.
pub(crate) fn namespace_value(state: &mut RenderState<'_>, exports: Map<String, Value>) -> Value {
    state.module_namespaces.push(ModuleNamespace { exports });
    crate::value::module_ns_value(state.module_namespaces.len() - 1)
}

/// Binds an imported name.
pub(crate) fn bind_import_alias(
    _state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    alias: &str,
    value: Value,
) {
    // Nunjucks compiles `{% import %}` / `{% from %}` as `frame.set(alias, ...)` when the
    // compile-time frame has a parent (inside `{% for %}` or a `{% call %}` body), and as
    // `context.setVariable(alias, ...)` otherwise. Macro and block bodies are compiled with a
    // fresh parentless frame, so imports there publish to the template context and stay
    // available after the macro or block ends.
    if stack.import_binds_in_frame() {
        stack.set_local(alias, value);
    } else {
        publish_context_binding(_state, stack, alias, value);
    }
}

impl<'a> RenderState<'a> {
    /// Distinct publication owner for a separate template context (includes and module initialization).
    pub(crate) fn next_template_context(&mut self) -> usize {
        self.template_context_counter += 1;
        usize::MAX - self.template_context_counter
    }
}

/// Writes a template-context binding (Nunjucks `context.setVariable`) and records it so it
/// survives isolated macro execution.
pub(crate) fn publish_context_binding(
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    name: &str,
    value: Value,
) {
    if let Some(capture) = state.module_capture.as_mut() {
        if capture.context_owner == stack.module_owner {
            capture.assigned.insert(name.to_string());
        }
    }
    stack.set_root_binding(name, value.clone());
    // An imported macro runs on a temporary copy of its module context, so also store the
    // publication in the module itself for later calls into the same module.
    if let Some(owner) = stack.module_owner {
        let module = state
            .active_modules
            .iter()
            .rev()
            .chain(
                state
                    .suspended_modules
                    .iter()
                    .rev()
                    .flat_map(|m| m.iter().rev()),
            )
            .find(|module| Arc::as_ptr(module) as usize == owner);
        if let Some(module) = module {
            module
                .values
                .borrow_mut()
                .insert(name.to_string(), value.clone());
        }
    }
    // Nunjucks also binds the alias in the compile-time frame, so later references in the
    // same scope resolve to the import even when an existing frame binding (a macro
    // parameter, a previous `{% set %}`) would otherwise shadow the context.
    if !stack.frames.is_empty() {
        stack.set_local(name, value.clone());
    }
    let owner = stack.module_owner;
    // Later callbacks and caller bodies restore saved scopes; keep those scopes in sync
    // with context bindings of the same template.
    for saved in &mut state.caller_saved {
        if saved.stack.module_owner == owner {
            saved.stack.set_root_binding(name, value.clone());
        }
    }
    for caller in &mut state.caller_stack {
        if let Some(saved) = caller.scope.as_mut() {
            if saved.stack.module_owner == owner {
                saved.stack.set_root_binding(name, value.clone());
            }
        }
    }
    state
        .context_publications
        .push((name.to_string(), value, owner));
}

/// Replays context publications made since `mark` onto `stack`.
pub(crate) fn replay_context_publications(
    state: &RenderState<'_>,
    stack: &mut CtxStack,
    mark: usize,
) {
    for (name, value, owner) in &state.context_publications[mark..] {
        // Only replay publications that belong to the context this stack represents, so a
        // module's imports are not copied into an enclosing template macro's context.
        if *owner == stack.module_owner {
            stack.set_root_binding(name, value.clone());
        }
    }
}

/// Enters an imported macro's module scope.
pub(crate) fn enter_module_scope(
    state: &mut RenderState<'_>,
    caller: &CtxStack,
    module: &Arc<ModuleScope>,
) -> CtxStack {
    state.caller_saved.push(SavedCallerScope {
        stack: caller.clone(),
        macro_scopes: std::mem::take(&mut state.macro_scopes),
        macro_namespaces: std::mem::take(&mut state.macro_namespaces),
        macro_namespace_values: std::mem::take(&mut state.macro_namespace_values),
    });
    state.active_modules.push(Arc::clone(module));
    let mut stack = CtxStack::from_root(module.values.borrow().clone());
    stack.module_owner = Some(Arc::as_ptr(module) as usize);
    stack
}

pub(crate) fn leave_module_scope(state: &mut RenderState<'_>) {
    state.active_modules.pop();
    if let Some(saved) = state.caller_saved.pop() {
        state.macro_scopes = saved.macro_scopes;
        state.macro_namespaces = saved.macro_namespaces;
        state.macro_namespace_values = saved.macro_namespace_values;
    }
}

/// Saved scope a module-less macro reference should run in, when it is invoked from inside
/// an imported module that it was not defined in.
pub(crate) fn local_macro_defining_scope(
    state: &RenderState<'_>,
    mref: &MacroRef,
) -> Option<SavedCallerScope> {
    if mref.module.is_some() || mref.scope_depth >= state.caller_saved.len() {
        return None;
    }
    state.caller_saved.get(mref.scope_depth).cloned()
}

/// Installs a saved defining scope, returning the module state to restore afterwards.
pub(crate) fn enter_defining_scope(
    state: &mut RenderState<'_>,
    saved: &SavedCallerScope,
) -> SavedCallerScope {
    SavedCallerScope {
        stack: saved.stack.clone(),
        macro_scopes: std::mem::replace(&mut state.macro_scopes, saved.macro_scopes.clone()),
        macro_namespaces: std::mem::replace(
            &mut state.macro_namespaces,
            saved.macro_namespaces.clone(),
        ),
        macro_namespace_values: std::mem::replace(
            &mut state.macro_namespace_values,
            saved.macro_namespace_values.clone(),
        ),
    }
}

/// Restores the module state saved by [`enter_defining_scope`].
pub(crate) fn leave_defining_scope(state: &mut RenderState<'_>, previous: SavedCallerScope) {
    state.macro_scopes = previous.macro_scopes;
    state.macro_namespaces = previous.macro_namespaces;
    state.macro_namespace_values = previous.macro_namespace_values;
}

/// Calls a macro reference value with arguments that have already been evaluated in the
/// caller's scope.
fn call_macro_ref_values_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: MacroRef,
    arg_vals: &[Value],
    kw_vals: &[(String, Value)],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let mark = state.context_publications.len();
    let res = call_macro_ref_values_into_inner(env, state, mref, arg_vals, kw_vals, stack, out);
    if state.context_publications.len() > mark {
        replay_context_publications(state, stack, mark);
    }
    res
}

fn call_macro_ref_values_into_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: MacroRef,
    arg_vals: &[Value],
    kw_vals: &[(String, Value)],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let positional: Vec<Binding> = arg_vals
        .iter()
        .cloned()
        .map(|v| Binding::Owned(Arc::new(v)))
        .collect();
    let kw_owned: Vec<(&str, Binding)> = kw_vals
        .iter()
        .map(|(k, v)| (k.as_str(), Binding::Owned(Arc::new(v.clone()))))
        .collect();
    if let Some(module) = mref.module.clone() {
        let mut module_stack = enter_module_scope(state, stack, &module);
        let res = render_macro_body_shared_into(
            env,
            state,
            mref.def.as_ref(),
            &positional,
            &kw_owned,
            &mut module_stack,
            None,
            out,
        );
        leave_module_scope(state);
        res
    } else if let Some(defining) = local_macro_defining_scope(state, &mref) {
        // A local macro passed into an imported module runs in its defining scope.
        let previous = enter_defining_scope(state, &defining);
        let mut body_stack = defining.stack.clone();
        let res = render_macro_body_shared_into(
            env,
            state,
            mref.def.as_ref(),
            &positional,
            &kw_owned,
            &mut body_stack,
            None,
            out,
        );
        leave_defining_scope(state, previous);
        res
    } else {
        render_macro_body_shared_into(
            env,
            state,
            mref.def.as_ref(),
            &positional,
            &kw_owned,
            stack,
            None,
            out,
        )
    }
}

/// Calls a macro reference value.
fn call_macro_ref_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: MacroRef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let mark = state.context_publications.len();
    let res = call_macro_ref_into_inner(env, state, mref, args, kwargs, stack, out);
    if state.context_publications.len() > mark {
        replay_context_publications(state, stack, mark);
    }
    res
}

fn call_macro_ref_into_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    mref: MacroRef,
    args: &[Expr],
    kwargs: &[(String, Expr)],
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    if let Some(module) = mref.module.clone() {
        // Arguments are evaluated in the caller's scope; the body runs in the module scope.
        with_evaluated_macro_args(
            env,
            state,
            args,
            kwargs,
            stack,
            |state, stack, arg_vals, kw_vals| {
                let mut module_stack = enter_module_scope(state, stack, &module);
                let res = render_macro_body_shared_into(
                    env,
                    state,
                    mref.def.as_ref(),
                    arg_vals,
                    kw_vals,
                    &mut module_stack,
                    None,
                    out,
                );
                leave_module_scope(state);
                res
            },
        )
    } else if let Some(defining) = local_macro_defining_scope(state, &mref) {
        // Arguments are evaluated where the call happens; the body runs in the defining scope.
        with_evaluated_macro_args(
            env,
            state,
            args,
            kwargs,
            stack,
            |state, _stack, arg_vals, kw_vals| {
                let previous = enter_defining_scope(state, &defining);
                let mut body_stack = defining.stack.clone();
                let res = render_macro_body_shared_into(
                    env,
                    state,
                    mref.def.as_ref(),
                    arg_vals,
                    kw_vals,
                    &mut body_stack,
                    None,
                    out,
                );
                leave_defining_scope(state, previous);
                res
            },
        )
    } else {
        render_macro_call_shared_into(
            env,
            state,
            mref.def.as_ref(),
            args,
            kwargs,
            stack,
            None,
            out,
        )
    }
}

/// Resolves `name` to a macro reference if the current binding is one.
fn bound_macro_ref(
    _env: &Environment,
    state: &RenderState<'_>,
    stack: &CtxStack,
    name: &str,
) -> Option<MacroRef> {
    stack.get_ref(name).and_then(|v| state.macro_ref(v))
}

/// `true` if `name` is bound to a value that is not a macro reference.
fn bound_to_non_macro(state: &RenderState<'_>, stack: &CtxStack, name: &str) -> bool {
    match stack.get_ref(name) {
        Some(v) => state.macro_ref(v).is_none(),
        None => false,
    }
}

/// Looks up a namespace member on a namespace marker.
pub(crate) fn namespace_member(state: &RenderState<'_>, base: &Value, attr: &str) -> Option<Value> {
    let ns = state.module_namespace(base)?;
    Some(
        ns.exports
            .get(attr)
            .cloned()
            .unwrap_or_else(undefined_value),
    )
}

/// Identities of a `{% set %}` right-hand side, computed before the assignment
/// overwrites any binding the expression reads.
pub(crate) struct PendingSetIdentity {
    id: Option<ObjId>,
    children: Vec<(Vec<String>, ObjId)>,
}

fn literal_child_paths(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    stored: &Value,
    expr: &Expr,
    path: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, ObjId)>,
) {
    let expr = unwrap_group(expr);
    match (stored, expr) {
        (Value::Array(vals), Expr::List(items)) => {
            for (i, (v, e)) in vals.iter().zip(items.iter()).enumerate() {
                path.push(i.to_string());
                if is_ref_object(v) {
                    if let Ok(id) = literal_member_identity(env, state, e, stack) {
                        out.push((path.clone(), id));
                    }
                }
                literal_child_paths(env, state, stack, v, e, path, out);
                path.pop();
            }
        }
        (Value::Object(map), Expr::Dict(pairs)) => {
            for (k, e) in pairs {
                let Some(name) = dict_key_name(k) else { continue };
                let Some(v) = map.get(&name) else { continue };
                path.push(name);
                if is_ref_object(v) {
                    if let Ok(id) = literal_member_identity(env, state, e, stack) {
                        out.push((path.clone(), id));
                    }
                }
                literal_child_paths(env, state, stack, v, e, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn reverse_child_paths(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    stored: &Value,
    expr: &Expr,
    out: &mut Vec<(Vec<String>, ObjId)>,
) {
    let Expr::Filter { name, input, .. } = unwrap_group(expr) else {
        return;
    };
    if name != "reverse" {
        return;
    }
    let Value::Array(vals) = stored else {
        return;
    };
    let len = vals.len();
    for (i, v) in vals.iter().enumerate() {
        if !is_ref_object(v) {
            continue;
        }
        let orig = len - 1 - i;
        if let Ok(id) = loop_element_identity(env, state, stack, input, orig, None) {
            out.push((vec![i.to_string()], id));
        }
    }
}

/// Expression that produced the value of `expr`, following groups, comma
/// expressions, inline `if`, and `and`/`or` through recorded branch outcomes.
fn selected_value_expr<'a>(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    expr: &'a Expr,
) -> &'a Expr {
    let mut cur = expr;
    for _ in 0..64 {
        let next = match cur {
            Expr::Unary {
                op: UnaryOp::Group,
                expr,
            } => expr.as_ref(),
            Expr::Comma(items) => match items.last() {
                Some(last) => last,
                None => return cur,
            },
            Expr::InlineIf {
                cond,
                then_expr,
                else_expr,
            } => match branch_outcome(env, state, cond, stack) {
                Ok(Some(true)) => then_expr.as_ref(),
                Ok(Some(false)) => match else_expr {
                    Some(e) => e.as_ref(),
                    None => return cur,
                },
                _ => return cur,
            },
            Expr::Binary {
                op: BinOp::And,
                left,
                right,
            } => match branch_outcome(env, state, left, stack) {
                Ok(Some(true)) => right.as_ref(),
                Ok(Some(false)) => left.as_ref(),
                _ => return cur,
            },
            Expr::Binary {
                op: BinOp::Or,
                left,
                right,
            } => match branch_outcome(env, state, left, stack) {
                Ok(Some(true)) => left.as_ref(),
                Ok(Some(false)) => right.as_ref(),
                _ => return cur,
            },
            _ => return cur,
        };
        cur = next;
    }
    cur
}

/// Computes set identities against the pre-assignment scope. `value` is the evaluated RHS.
pub(crate) fn prepare_set_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    expr: &Expr,
    value: &Value,
) -> PendingSetIdentity {
    // Follow the branch, `and`/`or` operand, or comma element that actually produced
    // `value`, using the recorded branch outcome instead of evaluating again.
    let expr = selected_value_expr(env, state, stack, expr);
    let mut children = Vec::new();
    if matches!(unwrap_group(expr), Expr::List(_) | Expr::Dict(_)) {
        literal_child_paths(env, state, stack, value, expr, &mut Vec::new(), &mut children);
    }
    reverse_child_paths(env, state, stack, value, expr, &mut children);
    let id = if is_ref_object(value) {
        if let Some(id) = recorded_expr_id(expr) {
            Some(id)
        } else if matches!(unwrap_group(expr), Expr::Variable(_)) {
            // A copied variable (e.g. a macro default) still aliases its source.
            object_identity(env, state, expr, stack).ok()
        } else {
            object_identity(env, state, expr, stack).ok()
        }
    } else {
        None
    };
    PendingSetIdentity { id, children }
}

fn value_at_path<'a>(root: &'a Value, path: &[String]) -> Option<&'a Value> {
    let mut cur = root;
    for key in path {
        cur = stored_member(cur, key)?;
    }
    Some(cur)
}

/// Attaches identities computed by [`prepare_set_identity`] to the stored binding.
pub(crate) fn apply_set_identity(stack: &CtxStack, target: &str, pending: &PendingSetIdentity) {
    let Some(bound) = stack.get_ref(target) else {
        return;
    };
    if let Some(id) = &pending.id {
        if is_ref_object(bound) {
            remember_obj_id(bound, id.clone());
        }
    }
    for (path, id) in &pending.children {
        if let Some(member) = value_at_path(bound, path) {
            remember_obj_id(member, id.clone());
        }
        if let Some((key, parent_path)) = path.split_last() {
            let parent_id = if parent_path.is_empty() {
                Some(ptr_obj_id(bound))
            } else {
                value_at_path(bound, parent_path).map(ptr_obj_id)
            };
            if let Some(parent_id) = parent_id {
                record_logical_member(parent_id, key, id.clone());
            }
        }
    }
    record_logical_members(bound, &ptr_obj_id(bound));
}

pub(crate) fn binding_value_for_identity(binding: &Binding) -> &Value {
    binding.as_value()
}

thread_local! {
    static BRANCH_TAKEN: std::cell::RefCell<AHashMap<usize, bool>> =
        std::cell::RefCell::new(AHashMap::new());
    static INDEX_KEYS: std::cell::RefCell<AHashMap<usize, String>> =
        std::cell::RefCell::new(AHashMap::new());
}

fn expr_key(e: &Expr) -> usize {
    e as *const Expr as usize
}

/// Remembers which branch an inline `if`, `and`, or `or` selected so identity
/// recovery does not evaluate a stateful condition a second time.
pub(crate) fn record_branch(key_expr: &Expr, taken: bool) {
    BRANCH_TAKEN.with(|m| {
        m.borrow_mut().insert(expr_key(key_expr), taken);
    });
}

fn recorded_branch(key_expr: &Expr) -> Option<bool> {
    BRANCH_TAKEN.with(|m| m.borrow().get(&expr_key(key_expr)).copied())
}

/// Remembers the key an index expression produced during evaluation.
pub(crate) fn record_index_key(index: &Expr, value: &Value) {
    if matches!(unwrap_group(index), Expr::Literal(_)) {
        return;
    }
    let key = crate::value::js_to_string(value);
    INDEX_KEYS.with(|m| {
        m.borrow_mut().insert(expr_key(index), key);
    });
}

fn recorded_index_key(index: &Expr) -> Option<String> {
    INDEX_KEYS.with(|m| m.borrow().get(&expr_key(index)).cloned())
}

fn clear_eval_records() {
    BRANCH_TAKEN.with(|m| m.borrow_mut().clear());
    INDEX_KEYS.with(|m| m.borrow_mut().clear());
}

thread_local! {
    static HEAP_IDS: std::cell::RefCell<AHashMap<usize, ObjId>> =
        std::cell::RefCell::new(AHashMap::new());
}

fn heap_key(v: &Value) -> Option<usize> {
    match v {
        Value::Array(a) if !a.is_empty() => Some(a.as_ptr() as usize),
        Value::Object(m) if !m.is_empty() => Some(m.keys().next().map(|k| k.as_ptr() as usize).unwrap_or(0)).filter(|k| *k != 0),
        _ => None,
    }
}

fn heap_obj_id(v: &Value) -> Option<ObjId> {
    let k = heap_key(v)?;
    HEAP_IDS.with(|m| m.borrow().get(&k).cloned())
}

fn remember_heap_id(v: &Value, id: ObjId) {
    if let Some(k) = heap_key(v) {
        HEAP_IDS.with(|m| {
            m.borrow_mut().insert(k, id);
        });
    }
}

/// Records the identity of a value returned by `cycler.next()`, which clones the stored item.
pub(crate) fn record_cycler_result(state: &RenderState<'_>, id: usize, result: &Value) {
    if !is_ref_object(result) {
        return;
    }
    let Some(stored) = crate::globals::cycler_current_ref(state, id) else {
        return;
    };
    let ident = mapped_ptr_id(stored).unwrap_or_else(|| ptr_obj_id(stored));
    // Address mapping also covers empty arrays and objects, which have no heap key.
    remember_obj_id(result, ident.clone());
    copy_member_ids(stored, result);
    remember_heap_id(result, ident.clone());
    PENDING_CYCLER_ID.with(|p| *p.borrow_mut() = Some(ident));
}

thread_local! {
    /// Identity of the most recent `cycler.next()` result. The returned `Value` is moved
    /// before `note_result_identity` sees it, so its address mapping does not survive;
    /// empty arrays and objects also have no heap key.
    static PENDING_CYCLER_ID: std::cell::RefCell<Option<ObjId>> = const { std::cell::RefCell::new(None) };
}

fn take_pending_cycler_id() -> Option<ObjId> {
    PENDING_CYCLER_ID.with(|p| p.borrow_mut().take())
}

/// `cycler(...)` stores clones of its arguments. Give each stored item the identity
/// (and member identities) of the argument that produced it, so `next()` returns
/// the same reference JavaScript would.
pub(crate) fn register_cycler_args(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    handle: &Value,
    args: &[Expr],
    arg_vals: &[Value],
) {
    let Some(id) = crate::globals::parse_cycler_id(handle) else {
        return;
    };
    let mut ids = Vec::with_capacity(args.len());
    for (arg, val) in args.iter().zip(arg_vals.iter()) {
        if !is_ref_object(val) {
            ids.push(None);
            continue;
        }
        let ident = recorded_expr_id(arg)
            .or_else(|| mapped_ptr_id(val))
            .or_else(|| object_identity(env, state, arg, stack).ok());
        ids.push(ident);
    }
    let Some(cycler) = state.cyclers.get(id) else {
        return;
    };
    for ((stored, val), ident) in cycler.items.iter().zip(arg_vals.iter()).zip(ids) {
        if let Some(ident) = ident {
            if is_ref_object(stored) {
                remember_obj_id(stored, ident.clone());
                record_logical_members(stored, &ident);
            }
        }
        copy_member_ids(val, stored);
        record_logical_members(val, &ptr_obj_id(val));
        copy_member_ids(val, stored);
    }
}

thread_local! {
    static EXPR_IDS: std::cell::RefCell<AHashMap<usize, ObjId>> =
        std::cell::RefCell::new(AHashMap::new());
}

fn recorded_expr_id(e: &Expr) -> Option<ObjId> {
    EXPR_IDS.with(|m| m.borrow().get(&expr_key(unwrap_group(e))).cloned())
}

fn remember_expr_id(e: &Expr, id: ObjId) {
    EXPR_IDS.with(|m| {
        m.borrow_mut().insert(expr_key(unwrap_group(e)), id);
    });
}

/// Records identities produced while evaluating, without evaluating anything again.
pub(crate) fn note_result_identity(
    env: &Environment,
    _state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
    v: &Value,
) {
    record_result_meta(e, v);
    if !is_ref_object(v) {
        return;
    }
    let e = unwrap_group(e);
    let id = match e {
        Expr::Variable(name) => {
            let bound = stack.get_ref(name).or_else(|| env.globals.get(name));
            if let Some(bound) = bound {
                // Carry member identities of the binding onto this clone.
                if !std::ptr::eq(bound, v) {
                    copy_member_ids(bound, v);
                }
                record_logical_members(bound, &ptr_obj_id(bound));
            }
            bound.map(ptr_obj_id)
        }
        Expr::Call { .. } => take_pending_cycler_id()
            .or_else(|| mapped_ptr_id(v))
            .or_else(|| heap_obj_id(v)),
        Expr::Literal(_) => None,
        _ => object_identity(env, _state, e, stack).ok(),
    };
    if let Some(id) = id {
        remember_expr_id(e, id.clone());
        remember_heap_id(v, id.clone());
        record_logical_members(v, &id);
    }
}

// ---------------------------------------------------------------------------
// Evaluation records used by identity recovery.
//
// Identity recovery must never evaluate an expression again: doing so repeats
// side effects (e.g. `cycler.next()`), and the repeated evaluation can observe a
// different state than the one that produced the compared value. Instead, the
// evaluators record what they observed, and identity recovery reads those records.
// ---------------------------------------------------------------------------

thread_local! {
    static RESULT_META: std::cell::RefCell<AHashMap<usize, ResultMeta>> =
        std::cell::RefCell::new(AHashMap::new());
    /// Member identities keyed by the logical identity of the container, so clones of a
    /// container (lookups, loop variables, literal elements) still find alias members.
    static LOGICAL_MEMBERS: std::cell::RefCell<AHashMap<(ObjId, String), ObjId>> =
        std::cell::RefCell::new(AHashMap::new());
}

#[derive(Clone, Copy, Default)]
struct ResultMeta {
    is_undefined: bool,
    is_array: bool,
    array_len: usize,
}

fn record_result_meta(e: &Expr, v: &Value) {
    let meta = ResultMeta {
        is_undefined: crate::value::is_undefined_value(v),
        is_array: matches!(v, Value::Array(_)),
        array_len: match v {
            Value::Array(a) => a.len(),
            _ => 0,
        },
    };
    RESULT_META.with(|m| {
        m.borrow_mut().insert(expr_key(unwrap_group(e)), meta);
    });
}

fn recorded_meta(e: &Expr) -> Option<ResultMeta> {
    RESULT_META.with(|m| m.borrow().get(&expr_key(unwrap_group(e))).copied())
}

fn logical_member_id(container: &ObjId, key: &str) -> Option<ObjId> {
    LOGICAL_MEMBERS.with(|m| m.borrow().get(&(container.clone(), key.to_string())).cloned())
}

fn record_logical_member(container: ObjId, key: &str, id: ObjId) {
    LOGICAL_MEMBERS.with(|m| {
        m.borrow_mut().insert((container, key.to_string()), id);
    });
}

/// Records `(container identity, key) -> member identity` for every member of `container`
/// whose identity is known, including nested containers.
fn record_logical_members(container: &Value, container_id: &ObjId) {
    let mut entries: Vec<(String, ObjId, &Value)> = Vec::new();
    match container {
        Value::Array(a) => {
            for (i, m) in a.iter().enumerate() {
                if let Some(id) = mapped_ptr_id(m) {
                    entries.push((i.to_string(), id, m));
                } else if is_ref_object(m) {
                    entries.push((i.to_string(), ptr_obj_id(m), m));
                }
            }
        }
        Value::Object(map) => {
            for (k, m) in map.iter() {
                if let Some(id) = mapped_ptr_id(m) {
                    entries.push((k.clone(), id, m));
                } else if is_ref_object(m) {
                    entries.push((k.clone(), ptr_obj_id(m), m));
                }
            }
        }
        _ => return,
    }
    for (key, id, member) in entries {
        if mapped_ptr_id(member).is_some() {
            record_logical_member(container_id.clone(), &key, id.clone());
        }
        if is_ref_object(member) && matches!(member, Value::Array(_) | Value::Object(_)) {
            record_logical_members(member, &id);
        }
    }
}

/// Whether evaluating `e` can change render state (calls such as `cycler.next()`), so
/// identity recovery must not evaluate it again.
fn expr_may_have_side_effects(e: &Expr) -> bool {
    match e {
        Expr::Literal(_) | Expr::Variable(_) | Expr::RegexLiteral { .. } => false,
        Expr::Call { .. } => true,
        Expr::Filter {
            input,
            args,
            kwargs,
            ..
        } => {
            expr_may_have_side_effects(input)
                || args.iter().any(expr_may_have_side_effects)
                || kwargs.iter().any(|(_, v)| expr_may_have_side_effects(v))
        }
        Expr::GetAttr { base, .. } => expr_may_have_side_effects(base),
        Expr::GetItem { base, index } => {
            expr_may_have_side_effects(base) || expr_may_have_side_effects(index)
        }
        Expr::Slice { start, stop, step } => [start, stop, step]
            .iter()
            .any(|b| b.as_deref().is_some_and(expr_may_have_side_effects)),
        Expr::List(items) => items.iter().any(expr_may_have_side_effects),
        Expr::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_may_have_side_effects(k) || expr_may_have_side_effects(v)),
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_may_have_side_effects(cond)
                || expr_may_have_side_effects(then_expr)
                || else_expr.as_deref().is_some_and(expr_may_have_side_effects)
        }
        Expr::Unary { expr, .. } => expr_may_have_side_effects(expr),
        Expr::Binary { left, right, .. } => {
            expr_may_have_side_effects(left) || expr_may_have_side_effects(right)
        }
        Expr::Compare { head, rest } => {
            expr_may_have_side_effects(head)
                || rest.iter().any(|(_, e)| expr_may_have_side_effects(e))
        }
        Expr::Comma(items) => items.iter().any(expr_may_have_side_effects),
    }
}

/// Truthiness observed when `cond` was evaluated. Falls back to evaluating only when
/// that cannot repeat a side effect.
fn branch_outcome(
    env: &Environment,
    state: &mut RenderState<'_>,
    cond: &Expr,
    stack: &mut CtxStack,
) -> Result<Option<bool>> {
    if let Some(t) = recorded_branch(cond) {
        return Ok(Some(t));
    }
    if expr_may_have_side_effects(cond) {
        return Ok(None);
    }
    Ok(Some(eval_is_truthy(env, state, cond, stack)?))
}

/// Index value observed during evaluation, without evaluating the index again.
fn index_key_without_eval(env: &Environment, stack: &CtxStack, index: &Expr) -> Option<Value> {
    if let Expr::Literal(v) = unwrap_group(index) {
        return Some(v.clone());
    }
    if let Some(k) = recorded_index_key(index) {
        return Some(Value::String(k));
    }
    if let Expr::Variable(n) = unwrap_group(index) {
        if let Some(v) = stack.get_ref(n).or_else(|| env.globals.get(n)) {
            return Some(v.clone());
        }
    }
    None
}

/// Stored or recorded value of an expression, without evaluating it.
fn observed_value<'a>(
    env: &'a Environment,
    stack: &'a CtxStack,
    e: &Expr,
) -> Option<std::borrow::Cow<'a, Value>> {
    if let Some(v) = stored_expr_ref(env, stack, e) {
        return Some(std::borrow::Cow::Borrowed(v));
    }
    None
}

fn array_len_without_eval(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
) -> Result<Option<usize>> {
    if let Some(items) = list_literal_of(input) {
        return Ok(Some(items.len()));
    }
    if let Some(v) = observed_value(env, stack, input) {
        return Ok(match v.as_ref() {
            Value::Array(a) => Some(a.len()),
            _ => None,
        });
    }
    if let Some(meta) = recorded_meta(input) {
        return Ok(if meta.is_array { Some(meta.array_len) } else { None });
    }
    if expr_may_have_side_effects(input) {
        return Ok(None);
    }
    let v = eval_to_value(env, state, input, stack)?;
    Ok(match v {
        Value::Array(a) => Some(a.len()),
        _ => None,
    })
}

fn array_kind_without_eval(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
) -> Result<Option<bool>> {
    if list_literal_of(input).is_some() {
        return Ok(Some(true));
    }
    if let Some(v) = observed_value(env, stack, input) {
        return Ok(Some(matches!(v.as_ref(), Value::Array(_))));
    }
    if let Some(meta) = recorded_meta(input) {
        return Ok(Some(meta.is_array));
    }
    if expr_may_have_side_effects(input) {
        return Ok(None);
    }
    let v = eval_to_value(env, state, input, stack)?;
    Ok(Some(matches!(v, Value::Array(_))))
}

fn truthy_without_eval(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
) -> Result<Option<bool>> {
    if let Expr::Literal(v) = unwrap_group(e) {
        return Ok(Some(crate::render_common::is_truthy(v)));
    }
    if let Some(v) = observed_value(env, stack, e) {
        return Ok(Some(crate::render_common::is_truthy(v.as_ref())));
    }
    if let Some(t) = recorded_branch(e) {
        return Ok(Some(t));
    }
    if expr_may_have_side_effects(e) {
        return Ok(None);
    }
    Ok(Some(eval_is_truthy(env, state, e, stack)?))
}

fn undefined_without_eval(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
) -> Result<Option<bool>> {
    if let Expr::Literal(v) = unwrap_group(input) {
        return Ok(Some(crate::value::is_undefined_value(v)));
    }
    if let Some(v) = observed_value(env, stack, input) {
        return Ok(Some(crate::value::is_undefined_value(v.as_ref())));
    }
    if let Some(meta) = recorded_meta(input) {
        return Ok(Some(meta.is_undefined));
    }
    if expr_may_have_side_effects(input) {
        return Ok(None);
    }
    let v = eval_to_value(env, state, input, stack)?;
    Ok(Some(crate::value::is_undefined_value(&v)))
}

/// Identity of an already evaluated comparison operand.
fn result_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
    _v: &Value,
) -> Result<ObjId> {
    if let Some(id) = recorded_expr_id(e) {
        return Ok(id);
    }
    object_identity(env, state, e, stack)
}
