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
    is_truthy, iterable_empty, iterable_from_value, js_to_number, json_num,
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


#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum EvalRecordKind {
    Identity,
    Branch,
    Index,
    Meta,
    Random,
    Groupby,
}

enum EvalRecordUndo {
    Identity(usize, Option<ObjId>),
    Branch(usize, Option<bool>),
    Index(usize, Option<String>),
    Meta(usize, Option<ResultMeta>),
    Random(usize, Option<ObjId>),
    Groupby(usize, Option<HashMap<String, Vec<usize>>>),
}

#[derive(Default)]
struct EvalRecordFrame {
    seen: ahash::AHashSet<(EvalRecordKind, usize)>,
    undo: Vec<EvalRecordUndo>,
}

thread_local! {
    static EVAL_RECORD_FRAMES: std::cell::RefCell<Vec<EvalRecordFrame>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Macro calls return rendered output; the caller retains the evaluation records
/// of expressions it evaluated before that call, even when the call is recursive.
pub(crate) struct MacroEvalRecords;

impl MacroEvalRecords {
    pub(crate) fn enter() -> Self {
        EVAL_RECORD_FRAMES.with(|f| f.borrow_mut().push(EvalRecordFrame::default()));
        Self
    }
}

fn restore_eval_record<T>(map: &std::cell::RefCell<AHashMap<usize, T>>, key: usize, value: Option<T>) {
    let mut map = map.borrow_mut();
    if let Some(value) = value {
        map.insert(key, value);
    } else {
        map.remove(&key);
    }
}

impl Drop for MacroEvalRecords {
    fn drop(&mut self) {
        let frame = EVAL_RECORD_FRAMES.try_with(|f| f.borrow_mut().pop()).ok().flatten();
        let Some(frame) = frame else { return };
        for undo in frame.undo.into_iter().rev() {
            match undo {
                EvalRecordUndo::Identity(k, v) => { let _ = EXPR_IDS.try_with(|m| restore_eval_record(m, k, v)); }
                EvalRecordUndo::Branch(k, v) => { let _ = BRANCH_TAKEN.try_with(|m| restore_eval_record(m, k, v)); }
                EvalRecordUndo::Index(k, v) => { let _ = INDEX_KEYS.try_with(|m| restore_eval_record(m, k, v)); }
                EvalRecordUndo::Meta(k, v) => { let _ = RESULT_META.try_with(|m| restore_eval_record(m, k, v)); }
                EvalRecordUndo::Random(k, v) => { let _ = RANDOM_RESULTS.try_with(|m| restore_eval_record(m, k, v)); }
                EvalRecordUndo::Groupby(k, v) => { let _ = GROUPBY_RESULTS.try_with(|m| restore_eval_record(m, k, v)); }
            }
        }
    }
}

fn save_eval_record(
    kind: EvalRecordKind,
    key: usize,
    previous: impl FnOnce() -> EvalRecordUndo,
) {
    EVAL_RECORD_FRAMES.with(|f| {
        if let Some(frame) = f.borrow_mut().last_mut() {
            if frame.seen.insert((kind, key)) {
                frame.undo.push(previous());
            }
        }
    });
}


macro_rules! write_eval_record {
    ($map:ident, $variant:ident, $key:expr, $value:expr) => {{
        let key = $key;
        let value = $value;
        $map.with(|m| {
            save_eval_record(EvalRecordKind::$variant, key, || {
                EvalRecordUndo::$variant(key, m.borrow().get(&key).cloned())
            });
            restore_eval_record(m, key, value);
        });
    }};
}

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

/// Scoping behavior of a runtime frame for `{% set %}` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameRole {
    Other,
    Loop,
    Macro,
    Block,
    Caller,
}

/// Frames removed from the stack while a caller body renders.
#[derive(Default)]
pub(crate) struct DetachedFrames {
    frames: Vec<Arc<AHashMap<String, Binding>>>,
    kinds: Vec<FrameKind>,
    owners: Vec<u32>,
    roles: Vec<FrameRole>,
    locals: Vec<Vec<String>>,
    loops: Vec<LoopFrame>,
    /// Caller shadows belonging to detached frames: (caller sync index, name, frame index).
    shadows: Vec<(usize, String, usize)>,
}

/// Compile-time locals of the call site visible to a caller body.
#[derive(Debug, Clone)]
pub(crate) struct CallerSync {
    /// Index of the caller body frame.
    caller_depth: usize,
    /// (name, frame index holding the local).
    locals: Vec<(String, usize)>,
    /// Wrapper macro/block barriers active when this caller body started.
    /// The caller body is not lexically inside the wrapper that invokes `caller()`.
    saved_barriers: usize,
    /// Macro declarations and imports inside this caller body that shadow a captured local:
    /// (name, frame index), in declaration order.
    shadows: Vec<(String, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    /// `for` loop frames and caller parameter frames: writes resolve upward.
    Normal,
    /// `{% block %}` and `{% call %}` body frames (`frame.push(true)`).
    Isolated,
    /// Macro frames (`new runtime.Frame()`), which have no parent frame.
    Macro,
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
    /// Parallel to [`Self::frames`]: how `{% set %}` writes resolve through each frame.
    frame_kinds: Vec<FrameKind>,
    /// Names bound in the Nunjucks top-level frame (assigned by a top-level `{% set %}`).
    /// Context variables that were never assigned by the template live only in the Nunjucks
    /// context, so a `{% set %}` inside a `for` loop does not overwrite them.
    root_frame_names: HashSet<String>,
    /// Parameters bound so far while evaluating macro default arguments. Visible only to the
    /// default expressions themselves: macro and `caller()` bodies invoked from a default do
    /// not see them (Nunjucks macro frames do not inherit the caller's scope).
    default_scope: Option<AHashMap<String, Binding>>,
    pub(crate) loop_stack: Vec<LoopFrame>,
    /// Parallel to `frames`: the compiled JS function whose `frame` variable owns each frame.
    frame_owners: Vec<u32>,
    /// Parallel to `frames`: what kind of scope each frame is, for `caller()` scoping.
    frame_roles: Vec<FrameRole>,
    /// Parallel to `frames`: compile-time JS locals stored in each frame (macro parameters,
    /// loop variables, `caller()` parameters).
    frame_locals: Vec<Vec<String>>,
    /// Owner id of the compiled function currently executing.
    current_owner: u32,
    next_owner: u32,
    /// Compiled-function owners saved when entering `{% block %}` bodies.
    owner_stack: Vec<u32>,
    /// Active `caller()` bodies: defining compile-time locals to keep in sync.
    caller_syncs: Vec<CallerSync>,
    /// Nested macro / block functions entered inside a `caller()` body.
    caller_fn_barriers: usize,
    stack_id: u64,
    /// Frame indices whose writes never propagate to outer frames or the root (`{% block %}` bodies).
    pub(crate) isolated_write_frames: Vec<usize>,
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
            frame_kinds: Vec::new(),
            root_frame_names: HashSet::new(),
            default_scope: None,
            loop_stack: Vec::new(),
            frame_owners: Vec::new(),
            frame_roles: Vec::new(),
            frame_locals: Vec::new(),
            current_owner: 0,
            next_owner: 1,
            owner_stack: Vec::new(),
            caller_syncs: Vec::new(),
            caller_fn_barriers: 0,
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
            frame_kinds: self.frame_kinds.clone(),
            root_frame_names: self.root_frame_names.clone(),
            default_scope: self.default_scope.clone(),
            loop_stack: self.loop_stack.clone(),
            frame_owners: self.frame_owners.clone(),
            frame_roles: self.frame_roles.clone(),
            frame_locals: self.frame_locals.clone(),
            current_owner: self.current_owner,
            next_owner: self.next_owner,
            owner_stack: self.owner_stack.clone(),
            caller_syncs: self.caller_syncs.clone(),
            caller_fn_barriers: self.caller_fn_barriers,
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
        self.push_frame_kind(capacity, FrameKind::Normal);
    }

    fn push_frame_kind(&mut self, capacity: usize, kind: FrameKind) {
        if self.frames.is_empty() {
            self.top_level_frame = false;
        }
        self.frames
            .push(Arc::new(AHashMap::with_capacity(capacity)));
        self.frame_kinds.push(kind);
        self.frame_owners.push(self.current_owner);
        self.frame_roles.push(FrameRole::Other);
        self.frame_locals.push(Vec::new());
        self.bump_revision();
    }

    /// Pushes a `{% block %}` / `caller()` frame: `{% set %}` directly inside it never writes
    /// through to outer frames (Nunjucks `frame.push(true)`).
    pub(crate) fn push_isolated_frame(&mut self) {
        self.push_frame_kind(0, FrameKind::Isolated);
    }

    /// Removes frames pushed after `depth` (wrapper macro frames) so a `caller()` body
    /// resolves runtime bindings against the `{% call %}` site. Returns the detached frames.
    pub(crate) fn detach_frames_above(
        &mut self,
        depth: usize,
    ) -> DetachedFrames {
        if depth >= self.frames.len() {
            return DetachedFrames::default();
        }
        let frames = self.frames.split_off(depth);
        let kinds = self.frame_kinds.split_off(depth);
        let owners = self.frame_owners.split_off(depth);
        let roles = self.frame_roles.split_off(depth);
        let locals = self.frame_locals.split_off(depth);
        let mut loops = Vec::new();
        let mut kept = Vec::new();
        for lf in self.loop_stack.drain(..) {
            if lf.frame_depth >= depth {
                loops.push(lf);
            } else {
                kept.push(lf);
            }
        }
        self.loop_stack = kept;
        let mut shadows = Vec::new();
        for (i, sync) in self.caller_syncs.iter_mut().enumerate() {
            sync.shadows.retain(|(name, idx)| {
                if *idx >= depth {
                    shadows.push((i, name.clone(), *idx));
                    false
                } else {
                    true
                }
            });
        }
        self.bump_revision();
        DetachedFrames {
            frames,
            kinds,
            owners,
            roles,
            locals,
            loops,
            shadows,
        }
    }

    pub(crate) fn reattach_frames(&mut self, detached: DetachedFrames) {
        self.frames.extend(detached.frames);
        self.frame_kinds.extend(detached.kinds);
        self.frame_owners.extend(detached.owners);
        self.frame_roles.extend(detached.roles);
        self.frame_locals.extend(detached.locals);
        self.loop_stack.extend(detached.loops);
        for (i, name, idx) in detached.shadows {
            if let Some(sync) = self.caller_syncs.get_mut(i) {
                sync.shadows.push((name, idx));
            }
        }
        self.bump_revision();
    }



    /// After pushing the caller body frame: expose the call site's compile-time locals in it
    /// and remember where to write assignments back.
    pub(crate) fn begin_caller_sync(&mut self, frame: &CallerFrame) {
        let caller_depth = self.frames.len() - 1;
        // Defaulted caller parameters are bound only in the runtime frame, not as JS locals.
        let names: Vec<String> = frame
            .params
            .iter()
            .filter(|p| p.default.is_none())
            .map(|p| p.name.clone())
            .collect();
        self.mark_top_frame(FrameRole::Caller, names);
        let mut locals = Vec::new();
        for (name, idx) in &frame.defining_locals {
            if *idx >= caller_depth {
                continue;
            }
            // Captured compile-time locals are not copied into the runtime caller frame:
            // included templates inherit runtime bindings, and Nunjucks includes see the
            // wrapper's runtime value. Expression lookup consults the defining frame instead.
            if self.frames[*idx].contains_key(name) {
                locals.push((name.clone(), *idx));
            }
        }
        let saved_barriers = self.caller_fn_barriers;
        self.caller_fn_barriers = 0;
        self.caller_syncs.push(CallerSync {
            caller_depth,
            locals,
            saved_barriers,
            shadows: Vec::new(),
        });
    }

    pub(crate) fn end_caller_sync(&mut self) {
        if let Some(sync) = self.caller_syncs.pop() {
            self.caller_fn_barriers = sync.saved_barriers;
        }
    }

    /// Starts a new compiled template function (a template root). Returns the previous owner.
    pub(crate) fn enter_template_owner(&mut self) -> u32 {
        let prev = self.current_owner;
        self.current_owner = self.next_owner;
        self.next_owner += 1;
        prev
    }

    pub(crate) fn leave_template_owner(&mut self, prev: u32) {
        self.current_owner = prev;
    }

    /// Enters a {% block %} body: a separate compiled function with its own frame variable.
    pub(crate) fn enter_block_owner(&mut self) {
        self.owner_stack.push(self.current_owner);
        self.current_owner = self.next_owner;
        self.next_owner += 1;
        if !self.caller_syncs.is_empty() {
            self.caller_fn_barriers += 1;
        }
    }

    pub(crate) fn leave_block_owner(&mut self) {
        if let Some(prev) = self.owner_stack.pop() {
            self.current_owner = prev;
        }
        if !self.caller_syncs.is_empty() {
            self.caller_fn_barriers = self.caller_fn_barriers.saturating_sub(1);
        }
    }

    pub(crate) fn enter_macro_function(&mut self) {
        if !self.caller_syncs.is_empty() {
            self.caller_fn_barriers += 1;
        }
    }

    pub(crate) fn leave_macro_function(&mut self) {
        if !self.caller_syncs.is_empty() {
            self.caller_fn_barriers = self.caller_fn_barriers.saturating_sub(1);
        }
    }

    pub(crate) fn current_owner(&self) -> u32 {
        self.current_owner
    }

    /// Switches to the compiled function whose frame variable the executing macro or
    /// caller body uses, returning the previous owner.
    pub(crate) fn switch_owner(&mut self, owner: u32) -> u32 {
        if owner == u32::MAX {
            return self.current_owner;
        }
        std::mem::replace(&mut self.current_owner, owner)
    }

    pub(crate) fn restore_owner(&mut self, owner: u32) {
        self.current_owner = owner;
    }

    /// Marks the most recently pushed frame with its role and compile-time locals.
    pub(crate) fn mark_top_frame(&mut self, role: FrameRole, locals: Vec<String>) {
        if let Some(r) = self.frame_roles.last_mut() {
            *r = role;
        }
        if let Some(l) = self.frame_locals.last_mut() {
            *l = locals;
        }
    }

    /// Sets the compiled-function owner of the most recently pushed (macro) frame.
    pub(crate) fn set_top_frame_owner(&mut self, owner: u32) {
        if let Some(o) = self.frame_owners.last_mut() {
            *o = owner;
        }
    }

    pub(crate) fn mark_top_frame_loop(&mut self, vars: &crate::ast::ForVars) {
        let names = match vars {
            crate::ast::ForVars::Single(x) => vec![x.clone()],
            crate::ast::ForVars::Multi(xs) => xs.clone(),
        };
        self.mark_top_frame(FrameRole::Loop, names);
    }

    /// Compile-time locals visible at the current point, innermost first.
    pub(crate) fn defining_locals(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        // A {% call %} inside a caller body is compiled inside that caller body, which
        // closes over the same compile-time locals. Wrapper macros invoked from the caller
        // body sit between the caller frame and the call site, so do not stop at them.
        // A macro or block entered from the caller body is its own compiled function, so a
        // {% call %} inside it closes over that function's locals instead; barriers count
        // those intervening compiled functions.
        if self.caller_fn_barriers == 0 {
            if let Some(sync) = self.caller_syncs.last() {
                for idx in (sync.caller_depth + 1..self.frames.len()).rev() {
                    let role = self.frame_roles[idx];
                    if matches!(role, FrameRole::Loop | FrameRole::Caller) {
                        for n in &self.frame_locals[idx] {
                            if !out.iter().any(|(m, _)| m == n) {
                                out.push((n.clone(), idx));
                            }
                        }
                    }
                    if matches!(role, FrameRole::Block) {
                        return out;
                    }
                }
                if sync.caller_depth < self.frame_locals.len() {
                    for n in &self.frame_locals[sync.caller_depth] {
                        if !out.iter().any(|(m, _)| m == n) {
                            out.push((n.clone(), sync.caller_depth));
                        }
                    }
                }
                for (n, idx) in &sync.locals {
                    if !out.iter().any(|(m, _)| m == n) {
                        out.push((n.clone(), *idx));
                    }
                }
                // Nested caller bodies close over macros and imports declared in this body.
                for (n, idx) in &mut out {
                    if let Some(shadow) = Self::active_caller_shadow(sync, n) {
                        if shadow >= *idx {
                            *idx = shadow;
                        }
                    }
                }
                return out;
            }
        }
        for idx in (0..self.frames.len()).rev() {
            let role = self.frame_roles[idx];
            if matches!(role, FrameRole::Loop | FrameRole::Caller | FrameRole::Macro) {
                for n in &self.frame_locals[idx] {
                    if !out.iter().any(|(m, _)| m == n) {
                        out.push((n.clone(), idx));
                    }
                }
            }
            if matches!(role, FrameRole::Block | FrameRole::Macro) {
                break;
            }
        }
        out
    }

    /// Prepares the stack for a caller body defined in compiled function owner.
    /// Returns frames detached above the frame that function's frame variable points to.
    pub(crate) fn enter_caller_body(&mut self, owner: u32, depth: usize) -> DetachedFrames {
        let owner_keep = self
            .frame_owners
            .iter()
            .rposition(|&o| o == owner)
            .map_or(0, |i| i + 1);
        // Only wrapper frames pushed after the {% call %} site may be detached, and only
        // when they sit above the call site's compiled-function frame.
        let keep = owner_keep.max(depth).min(self.frames.len());
        self.detach_frames_above(keep)
    }

    /// Index of the innermost frame holding `name`, if any.
    pub(crate) fn binding_frame_index(&self, name: &str) -> Option<usize> {
        (0..self.frames.len())
            .rev()
            .find(|&idx| self.frames[idx].contains_key(name))
    }

    /// Pushes a macro frame. Nunjucks macros run on a fresh `Frame` with no parent, so writes
    /// never resolve to the calling template's frames.
    pub(crate) fn push_macro_frame(&mut self, frame: AHashMap<String, Binding>) {
        self.frames.push(Arc::new(frame));
        self.frame_kinds.push(FrameKind::Macro);
        self.frame_owners.push(self.current_owner);
        self.frame_roles.push(FrameRole::Macro);
        self.frame_locals.push(Vec::new());
        self.bump_revision();
    }

    /// Temporarily removes `caller` bindings inherited from an enclosing call when a macro is
    /// invoked without its own `{% call %}` (Nunjucks macros run on a fresh frame and cannot see
    /// the caller's `caller`). Returns the removed bindings for [`Self::restore_caller_bindings`].
    pub(crate) fn hide_caller_binding(&mut self) -> Vec<(usize, Binding)> {
        let mut removed = Vec::new();
        // Keep an explicitly declared `caller` parameter on the invoked macro's own frame.
        let last = self.frames.len().saturating_sub(1);
        for idx in 0..self.frames.len() {
            if idx == last {
                continue;
            }
            if let Some(b) = self.frames[idx].get("caller") {
                removed.push((idx, b.clone()));
            }
        }
        for (idx, _) in &removed {
            Arc::make_mut(&mut self.frames[*idx]).remove("caller");
        }
        removed
    }

    pub(crate) fn restore_caller_bindings(&mut self, removed: Vec<(usize, Binding)>) {
        for (idx, b) in removed {
            if let Some(frame) = self.frames.get_mut(idx) {
                Arc::make_mut(frame).insert("caller".to_string(), b);
            }
        }
    }

    /// Binds `caller` in the current (macro) frame for a macro invoked from `{% call %}`.
    pub(crate) fn bind_caller(&mut self) {
        if let Some(inner) = self.frames.last_mut() {
            // An explicitly declared caller parameter keeps its argument value.
            if inner.contains_key("caller") {
                return;
            }
            Arc::make_mut(inner).insert(
                "caller".to_string(),
                Binding::Owned(Arc::new(Value::Bool(true))),
            );
            self.bump_revision();
        }
    }

    pub fn pop_frame(&mut self) {
        if !self.frames.is_empty() {
            self.frames.pop();
            let remaining = self.frames.len();
            for sync in &mut self.caller_syncs {
                if !sync.shadows.is_empty() {
                    sync.shadows.retain(|(_, idx)| *idx < remaining);
                }
            }
            self.frame_kinds.pop();
            self.frame_owners.pop();
            self.frame_roles.pop();
            self.frame_locals.pop();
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
        if let Some(v) = self.caller_lexical_lookup(name) {
            return Some(v);
        }
        for f in self.frames.iter().rev() {
            if let Some(v) = f.get(name) {
                return Some(v.as_value());
            }
        }
        self.root_lookup(name)
    }

    fn active_caller_shadow(sync: &CallerSync, name: &str) -> Option<usize> {
        sync.shadows
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, idx)| *idx)
            .max()
    }

    /// Records a macro declaration or import in the current frame of a caller body.
    /// Nunjucks binds these in the compile-time frame, shadowing earlier loop variables
    /// and parameters until that frame exits.
    pub(crate) fn shadow_caller_local(&mut self, name: &str) {
        if self.caller_syncs.is_empty() || self.caller_fn_barriers > 0 {
            return;
        }
        let Some(idx) = self.frames.len().checked_sub(1) else {
            return;
        };
        if !self.frames[idx].contains_key(name) {
            return;
        }
        let sync = self.caller_syncs.last_mut().expect("caller sync");
        if idx < sync.caller_depth {
            return;
        }
        let captured = sync.locals.iter().any(|(n, _)| n == name)
            || self.frame_locals[sync.caller_depth..]
                .iter()
                .any(|l| l.iter().any(|n| n == name));
        if captured && !sync.shadows.iter().any(|(n, i)| n == name && *i == idx) {
            sync.shadows.push((name.to_string(), idx));
            self.bump_revision();
        }
    }

    /// Inside a `caller()` body, a compile-time local of the call site (loop variable, macro
    /// parameter, outer caller parameter) is a JS local, so expressions read the defining
    /// frame even when a wrapper macro frame in between holds a runtime binding of that name.
    fn caller_lexical_lookup(&self, name: &str) -> Option<&Value> {
        if self.caller_syncs.is_empty() || self.caller_fn_barriers > 0 {
            return None;
        }
        let sync = self.caller_syncs.last()?;
        let &(_, target) = sync.locals.iter().find(|(n, _)| n == name)?;
        let (target, start) = match Self::active_caller_shadow(sync, name) {
            Some(shadow) => (shadow, shadow + 1),
            None => (target, sync.caller_depth),
        };
        // A loop or nested caller inside this body declaring the same name shadows it.
        for idx in start..self.frames.len() {
            if self.frame_locals.get(idx).is_some_and(|l| l.iter().any(|n| n == name)) {
                return None;
            }
        }
        self.frames.get(target)?.get(name).map(|b| b.as_value())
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
        self.set_binding_inner(name, binding.clone());
        if self.caller_syncs.is_empty() || self.caller_fn_barriers > 0 {
            return;
        }
        // Nunjucks compiles the caller body inside the call site's function, so a set of a
        // compile-time local of that function (macro parameter, loop variable, outer caller
        // parameter) assigns the JS local itself.
        let sync = self.caller_syncs.last().expect("caller sync");
        let caller_depth = sync.caller_depth;
        let Some(&(_, target)) = sync.locals.iter().find(|(n, _)| n == name) else {
            return;
        };
        if let Some(shadow) = Self::active_caller_shadow(sync, name) {
            // A macro or import replaced the compile-time binding; assign that binding
            // without changing the outer loop variable or parameter.
            for idx in shadow + 1..self.frames.len() {
                if self.frame_locals[idx].iter().any(|n| n == name) {
                    return;
                }
            }
            Arc::make_mut(&mut self.frames[shadow]).insert(name.to_string(), binding);
            self.bump_revision();
            return;
        }
        // A loop or nested caller inside this body declaring the same name shadows it.
        for idx in caller_depth..self.frames.len() {
            if self.frame_locals[idx].iter().any(|n| n == name) {
                return;
            }
        }
        if let Some(frame) = self.frames.get_mut(target) {
            Arc::make_mut(frame).insert(name.to_string(), binding.clone());
        }
        if let Some(frame) = self.frames.get_mut(caller_depth) {
            Arc::make_mut(frame).insert(name.to_string(), binding);
        }
        self.bump_revision();
    }

    fn set_binding_inner(&mut self, name: &str, binding: Binding) {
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
        // Mirror Nunjucks `frame.set(name, val, true)`:
        //   resolve(name, forWrite) looks at this frame, then the parent unless this frame
        //   isolates writes; the parent lookup does not carry `forWrite`, so writes from a
        //   nested non-isolating frame (e.g. a `for` loop) pass through isolating frames.
        //   If no frame holds the name, the value is stored in the current frame. Only the
        //   top-level frame also writes through to the context.
        let len = self.frames.len();
        let current_kind = self.frame_kinds.last().copied();
        let current_has = len > 0 && self.frames[len - 1].contains_key(name);
        let blocked = matches!(current_kind, Some(FrameKind::Isolated)) && !current_has;
        if !blocked {
            let mut idx = len;
            while idx > 0 {
                idx -= 1;
                if self.frames[idx].contains_key(name) {
                    Arc::make_mut(&mut self.frames[idx])
                        .insert(name.to_string(), binding.clone());
                    self.bump_revision();
                    return;
                }
                if self.frame_kinds[idx] == FrameKind::Macro {
                    break;
                }
                if idx == 0 && self.root_frame_names.contains(name) {
                    self.set_root(name, binding.as_value().clone());
                    self.bump_revision();
                    return;
                }
            }
        }
        if len == 0 {
            // Keep the binding itself (not a cloned value) so assignments like
            // `{% set y = x %}` preserve JS reference identity, as on main.
            self.root_frame_names.insert(name.to_string());
            self.top_level_frame = true;
            let mut frame = AHashMap::with_capacity(4);
            frame.insert(name.to_string(), binding);
            self.frames.push(Arc::new(frame));
            self.frame_kinds.push(FrameKind::Normal);
            self.frame_owners.push(self.current_owner);
            self.frame_roles.push(FrameRole::Other);
            self.frame_locals.push(Vec::new());
            self.bump_revision();
            return;
        }
        Arc::make_mut(&mut self.frames[len - 1])
            .insert(name.to_string(), binding.clone());
        self.bump_revision();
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

#[derive(Clone, Debug)]
pub(crate) struct CapturedTemplatePath {
    owner: String,
    path: String,
}

/// One active `{% call %}`: body to render for `caller()` / `caller(args…)`, plus optional formal parameters.
#[derive(Clone)]
pub struct CallerFrame {
    pub body: Arc<[Node]>,
    pub params: Arc<[MacroParam]>,
    /// Defining-template override in effect where the `{% call %}` block was written, restored
    /// while `caller()` renders the body.
    pub defining: Option<String>,
    /// Resolved path of the template where the caller body was written.
    pub(crate) defining_path: Option<CapturedTemplatePath>,
    /// `super()` visibility at the `{% call %}` site, restored while the body renders.
    pub super_visible: Option<i8>,
    /// Lexical macro scopes at the `{% call %}` site. The caller body closes over that
    /// scope, not over macros declared inside the wrapper macro.
    pub lex_macros: Vec<LexMacroFrame>,
    /// Runtime frame depth at the `{% call %}` site, before the wrapper macro frame.
    /// Compiled-function owner of the {% call %} site.
    pub frame_owner: u32,
    /// Runtime frame depth at the {% call %} site, before the wrapper macro runs.
    pub frame_depth: usize,
    /// Compile-time locals visible at the {% call %} site: (name, frame index).
    pub defining_locals: Vec<(String, usize)>,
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
    /// Entries of macro_scopes that are eagerly registered top-level macro caches. They make
    /// macros callable, but a macro is only defined once its declaration has executed.
    pub(crate) cached_macro_scopes: Vec<Arc<MacroScopeMap>>,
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
    /// Resolved defining paths, keyed like macro_owners (which keeps the definitions alive).
    macro_paths: HashMap<usize, CapturedTemplatePath>,
    /// Captured path for the macro or caller body currently executing.
    pub(crate) defining_path: Option<CapturedTemplatePath>,
    /// Compiled-function owner (the JS function whose frame variable the macro assigns) for
    /// each macro definition executed or registered in this render.
    pub(crate) macro_frame_owners: HashMap<usize, u32>,
    /// Absolute filesystem path each loaded template name resolved to, when the loader reports
    /// it. Relative references resolve against this path so they stay in the search root that
    /// supplied the referring template.
    pub resolved_paths: HashMap<String, String>,
    /// Cycle-detection identities parallel to `stack`, captured when each frame is pushed.
    /// `Some(id)` for root / `include` / `import` / `from` frames; `None` for `extends`
    /// ancestor frames (whose inheritance cycles are tracked per-extends-chain via `visited`).
    cycle_ids: Vec<Option<String>>,
    /// Identity of the root template, when the loader reports one.
    root_identity: Option<String>,
    /// Loader path captured for each pushed frame, so nested loads of the same
    /// unresolved name do not overwrite an outer template's path.
    frame_paths: Vec<Option<String>>,
    root_path: Option<String>,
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
    /// Depth of block bodies currently executing. Block bodies are separate JS functions in
    /// Nunjucks, so `{% extends %}` inside a block cannot reach the root `parentTemplate`.
    pub(crate) block_function_depth: usize,
    /// Set while invoking the macro of a `{% call %}` so its frame binds `caller`.
    pub(crate) next_macro_has_caller: bool,
    /// Compile-time macro bindings per JS function scope (Nunjucks `frame.set(name, macro)` at
    /// compile time). A macro name declared in the current function resolves to that declaration
    /// rather than to the runtime context value.
    pub(crate) lex_macros: Vec<LexMacroFrame>,
    /// Runtime macro values stored on the Nunjucks context (`context.setVariable`).
    pub(crate) context_macros: HashMap<String, Arc<MacroDef>>,
    /// Parallel to [`Self::block_chains`]: whether each block layer is nested inside another
    /// `{% block %}` in the template that defines it.
    pub(crate) block_chain_nested: Option<HashMap<String, Vec<bool>>>,
    /// Nesting flags for the blocks of the child template currently extending its parent.
    pub(crate) pending_child_nested: HashMap<String, bool>,
    /// Nesting flags accumulated while building block chains (internal to chain building).
    pub(crate) built_nested: HashMap<String, Vec<bool>>,
    /// Whether `super()` at the current point can see the lifted super result.
    pub(crate) super_visible: Vec<i8>,
    /// Lifted `super()` output for each executing block function.
    pub(crate) lifted_super: Vec<Option<String>>,
    /// Track `{% extends %}` executed while rendering a template root.
    pub(crate) track_extends: bool,
    /// Innermost block overrides from all descendants of the parent currently being
    /// processed by chain building, with the template and nesting flag of each override.
    pub(crate) descendant_overrides: HashMap<String, Vec<(Vec<Node>, String, bool)>>,
    /// Parent chosen by the last executed `{% extends %}` outside blocks.
    pub(crate) dynamic_parent: Option<String>,
    /// Macro definitions declared while a `{% block %}` function was executing.
    pub(crate) block_defined_macros: std::collections::HashSet<usize>,
}

/// One compile-time scope for macro declarations.
#[derive(Debug, Clone, Default)]
pub(crate) struct LexMacroFrame {
    pub(crate) names: HashMap<String, Arc<MacroDef>>,
    /// Whether this scope is nested in another function scope (`for` loops, caller bodies).
    pub(crate) has_parent: bool,
    /// Context macro bindings overwritten or introduced by imports in this nested scope.
    pub(crate) context_restores: Vec<(String, Option<Arc<MacroDef>>)>,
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
            cached_macro_scopes: Vec::new(),
            macro_namespaces: HashMap::new(),
            macro_namespace_values: HashMap::new(),
            inheritance_setup: false,
            block_chains: None,
            block_chain_owners: None,
            defining_template: None,
            macro_owners: HashMap::new(),
            macro_paths: HashMap::new(),
            defining_path: None,
            macro_frame_owners: HashMap::new(),
            resolved_paths: HashMap::new(),
            cycle_ids: Vec::new(),
            root_identity: None,
            frame_paths: Vec::new(),
            root_path: None,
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
            block_function_depth: 0,
            next_macro_has_caller: false,
            lex_macros: Vec::new(),
            context_macros: HashMap::new(),
            block_chain_nested: None,
            pending_child_nested: HashMap::new(),
            built_nested: HashMap::new(),
            super_visible: Vec::new(),
            lifted_super: Vec::new(),
            track_extends: false,
            descendant_overrides: HashMap::new(),
            dynamic_parent: None,
            block_defined_macros: std::collections::HashSet::new(),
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

    pub(crate) fn cycle_identity(&self, name: &str) -> String {
        if self
            .loader
            .is_some_and(|loader| loader.handles_relative_resolution())
        {
            if let Some(id) = self.loader.and_then(|loader| loader.loaded_identity(name)) {
                return id;
            }
        }
        name.to_string()
    }

    /// Cycle identity of the currently executing template (top of `stack`, or `root_template`).
    pub(crate) fn current_template_cycle_id(&self) -> Option<String> {
        if let Some(last_name) = self.stack.last() {
            if let Some(Some(id)) = self.cycle_ids.last() {
                return Some(id.clone());
            }
            return Some(self.cycle_identity(last_name));
        }
        if !self.inline_root {
            if let Some(root_id) = self.root_identity.as_ref() {
                return Some(root_id.clone());
            }
            return self.root_template.map(|name| self.cycle_identity(name));
        }
        None
    }

    fn is_cycle(&self, name: &str) -> bool {
        let id = self.cycle_identity(name);
        let root_hit = if !self.inline_root {
            if let Some(root_id) = self.root_identity.as_deref() {
                root_id == id
            } else {
                self.root_template == Some(name)
            }
        } else {
            false
        };
        root_hit || self.cycle_ids.iter().flatten().any(|s| s == &id)
    }

    pub fn push_template(&mut self, name: &str) -> Result<()> {
        if self.is_cycle(name) {
            return Err(RunjucksError::new(format!(
                "circular template reference: {name}"
            )));
        }
        let id = self.cycle_identity(name);
        let frame_path = self.loader.and_then(|loader| loader.resolved_path(name));
        self.stack.push(name.to_string());
        self.cycle_ids.push(Some(id));
        self.frame_paths.push(frame_path);
        Ok(())
    }

    pub fn pop_template(&mut self) {
        self.stack.pop();
        self.cycle_ids.pop();
        self.frame_paths.pop();
    }

    /// Pushes an `extends` ancestor frame onto `stack` and `frame_paths` without adding it to
    /// `cycle_ids` (inheritance cycles are tracked per-extends-chain via `visited`, so an
    /// imported or included template may independently extend or include the same parent).
    pub fn push_extends_template(&mut self, name: &str) {
        let frame_path = self.loader.and_then(|loader| loader.resolved_path(name));
        self.stack.push(name.to_string());
        self.cycle_ids.push(None);
        self.frame_paths.push(frame_path);
    }

    /// Records the loader-reported path for `name`, if any.
    pub fn note_loaded_template(&mut self, name: &str) {
        if let Some(loader) = self.loader {
            if let Some(path) = loader.resolved_path(name) {
                self.resolved_paths.insert(name.to_string(), path);
            }
            if self.root_template == Some(name) && self.root_identity.is_none() {
                if let Some(id) = loader.loaded_identity(name) {
                    self.root_identity = Some(id);
                }
            }
            if self.root_template == Some(name) && self.root_path.is_none() {
                self.root_path = loader.resolved_path(name);
            }
        }
    }

    /// Template whose source is currently executing (defining override or stack top).
    pub fn current_template_name(&self) -> Option<String> {
        self.defining_template
            .clone()
            .or_else(|| self.current_template().map(str::to_string))
    }

    /// Captures the resolved path of the currently executing template source.
    pub(crate) fn capture_template_path(&self) -> Option<CapturedTemplatePath> {
        if self.resolved_paths.is_empty() {
            return None;
        }
        let owner = self.current_template_name()?;
        if let Some(path) = self.captured_defining_path(&owner) {
            let path = path.to_string();
            return Some(CapturedTemplatePath { owner, path });
        }
        let frame = if let Some(defining) = self.defining_template.as_deref() {
            self.stack
                .iter()
                .rposition(|s| s == defining)
                .and_then(|idx| self.frame_paths.get(idx))
                .and_then(|p| p.as_ref())
        } else if !self.stack.is_empty() {
            self.frame_paths.last().and_then(|p| p.as_ref())
        } else {
            self.root_path.as_ref()
        };
        let path = frame.or_else(|| self.resolved_paths.get(&owner))?.clone();
        Some(CapturedTemplatePath { owner, path })
    }

    fn captured_defining_path(&self, parent: &str) -> Option<&str> {
        if self.defining_template.as_deref() != Some(parent) {
            return None;
        }
        self.defining_path
            .as_ref()
            .filter(|captured| captured.owner == parent)
            .map(|captured| captured.path.as_str())
    }

    /// Sets the defining context for a macro invocation, returning the previous state.
    pub(crate) fn enter_macro_owner(
        &mut self,
        m: &MacroDef,
    ) -> Option<(Option<String>, Option<CapturedTemplatePath>)> {
        let owner = self.macro_owner(m)?;
        let path = self
            .macro_paths
            .get(&(m as *const MacroDef as usize))
            .cloned();
        Some((
            std::mem::replace(&mut self.defining_template, Some(owner)),
            std::mem::replace(&mut self.defining_path, path),
        ))
    }

    pub(crate) fn restore_defining_context(
        &mut self,
        previous: Option<(Option<String>, Option<CapturedTemplatePath>)>,
    ) {
        if let Some((owner, path)) = previous {
            self.defining_template = owner;
            self.defining_path = path;
        }
    }

    /// Records the defining template for each macro in a freshly collected scope.
    pub fn remember_macro_owners(&mut self, defs: &MacroScopeMap) {
        let Some(owner) = self.current_template_name() else {
            return;
        };
        let captured = if defs
            .values()
            .any(|def| !self.macro_owners.contains_key(&(Arc::as_ptr(def) as usize)))
        {
            self.capture_template_path()
        } else {
            None
        };
        for def in defs.values() {
            let key = Arc::as_ptr(def) as usize;
            if let std::collections::hash_map::Entry::Vacant(entry) = self.macro_owners.entry(key) {
                entry.insert((Arc::clone(def), owner.clone()));
                if let Some(path) = &captured {
                    self.macro_paths.insert(key, path.clone());
                }
            }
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
        if self
            .loader
            .is_some_and(|loader| loader.handles_relative_resolution())
        {
            // Hand the reference to the JS loader layer unchanged, together with the parent
            // template path, so each Nunjucks loader applies its own isRelative / resolve.
            let parent = self
                .defining_template
                .as_deref()
                .or_else(|| self.current_template());
            let parent_path = parent.and_then(|parent| {
                if let Some(p) = self.captured_defining_path(parent) {
                    return Some(p.to_string());
                }
                if let Some(defining) = self.defining_template.as_deref() {
                    if let Some(idx) = self.stack.iter().rposition(|s| s == defining) {
                        if let Some(Some(p)) = self.frame_paths.get(idx) {
                            return Some(p.clone());
                        }
                    }
                } else if !self.stack.is_empty() {
                    if let Some(Some(p)) = self.frame_paths.last() {
                        return Some(p.clone());
                    }
                } else if let Some(p) = self.root_path.as_ref() {
                    return Some(p.clone());
                }
                if let Some(p) = self.resolved_paths.get(parent) {
                    Some(p.clone())
                } else if self.inline_root
                    && self.defining_template.is_none()
                    && self.stack.is_empty()
                {
                    Some(parent.to_string())
                } else {
                    None
                }
            });
            crate::loader::set_relative_lookup_parent(name, parent_path);
            return name.to_string();
        }
        if crate::loader::is_relative_template_ref(name) {
            let parent = self
                .defining_template
                .as_deref()
                .or_else(|| self.current_template());
            if let Some(parent) = parent {
                let captured = self.captured_defining_path(parent);
                let parent = captured
                    .or_else(|| self.resolved_paths.get(parent).map(String::as_str))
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

    pub(crate) fn block_layer_nested(&self, name: &str, layer: usize, depth_before: usize) -> bool {
        if let Some(map) = self.block_chain_nested.as_ref() {
            if let Some(flags) = map.get(name) {
                if let Some(flag) = flags.get(layer) {
                    return *flag;
                }
            }
        }
        depth_before > 0
    }

    pub fn lookup_macro(&self, name: &str) -> Option<&Arc<MacroDef>> {
        for frame in self.lex_macros.iter().rev() {
            if let Some(m) = frame.names.get(name) {
                return Some(m);
            }
            if !frame.has_parent {
                break;
            }
        }
        if let Some(m) = self.context_macros.get(name) {
            return Some(m);
        }
        for scope in self.macro_scopes.iter().rev() {
            if let Some(m) = scope.get(name) {
                return Some(m);
            }
        }
        None
    }

    /// Like lookup_macro, but ignores eagerly registered top-level macro caches, so a
    /// macro declared later in the template is not defined before its declaration executes.
    pub fn lookup_defined_macro(&self, name: &str) -> bool {
        for frame in self.lex_macros.iter().rev() {
            if frame.names.contains_key(name) {
                return true;
            }
            if !frame.has_parent {
                break;
            }
        }
        if self.context_macros.contains_key(name) {
            return true;
        }
        for scope in self.macro_scopes.iter().rev() {
            if scope.contains_key(name)
                && !self
                    .cached_macro_scopes
                    .iter()
                    .any(|cached| Arc::ptr_eq(cached, scope))
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn push_lex_macros(&mut self, has_parent: bool) {
        self.lex_macros.push(LexMacroFrame {
            names: HashMap::new(),
            has_parent,
            context_restores: Vec::new(),
        });
    }

    pub(crate) fn pop_lex_macros(&mut self) {
        if let Some(frame) = self.lex_macros.pop() {
            for (name, prev) in frame.context_restores.into_iter().rev() {
                match prev {
                    Some(m) => {
                        self.context_macros.insert(name, m);
                    }
                    None => {
                        self.context_macros.remove(&name);
                    }
                }
            }
        }
    }

    /// Registers a `{% macro %}` executed at render time.
    /// Owner to tag a macro's runtime frame with; imported macros compiled in another
    /// template get a foreign owner that never matches a call site.
    pub(crate) fn macro_frame_owner(&self, m: &MacroDef) -> u32 {
        self.macro_frame_owners
            .get(&(m as *const MacroDef as usize))
            .copied()
            .unwrap_or(u32::MAX)
    }

    pub(crate) fn declare_macro(&mut self, def: &MacroDef, frame_owner: u32) {
        let arc = Arc::new(def.clone());
        let mut scope = MacroScopeMap::new();
        scope.insert(def.name.clone(), Arc::clone(&arc));
        self.remember_macro_owners(&scope);
        self.macro_frame_owners
            .insert(Arc::as_ptr(&arc) as usize, frame_owner);
        if self.lex_macros.is_empty() {
            self.push_lex_macros(false);
        }
        let frame = self.lex_macros.last_mut().expect("lexical macro frame");
        let context_level = !frame.has_parent;
        frame.names.insert(def.name.clone(), Arc::clone(&arc));
        if self.block_function_depth > 0 {
            self.block_defined_macros.insert(Arc::as_ptr(&arc) as usize);
        }
        if context_level {
            self.context_macros.insert(def.name.clone(), arc);
        }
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

#[cfg(feature = "async")]
#[derive(Default)]
struct RenderIdentityState {
    obj_id_map: AHashMap<usize, ObjId>,
    obj_id_depth: u32,
    eval_record_frames: Vec<EvalRecordFrame>,
    last_sort_order: Option<Vec<usize>>,
    last_kept: Option<Vec<usize>>,
    random_index: Option<usize>,
    random_results: AHashMap<usize, ObjId>,
    last_groupby: Option<HashMap<String, Vec<usize>>>,
    groupby_results: AHashMap<usize, HashMap<String, Vec<usize>>>,
    branch_taken: AHashMap<usize, bool>,
    index_keys: AHashMap<usize, String>,
    heap_ids: AHashMap<usize, ObjId>,
    pending_cycler_id: Option<ObjId>,
    expr_ids: AHashMap<usize, ObjId>,
    result_meta: AHashMap<usize, ResultMeta>,
    logical_members: AHashMap<(ObjId, String), ObjId>,
}

#[cfg(feature = "async")]
impl RenderIdentityState {
    fn swap(&mut self) {
        let _ = OBJ_ID_MAP.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.obj_id_map));
        let _ = EVAL_RECORD_FRAMES.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.eval_record_frames));
        let _ = OBJ_ID_DEPTH.try_with(|v| { let old = v.replace(self.obj_id_depth); self.obj_id_depth = old; });
        let _ = LAST_SORT_ORDER.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.last_sort_order));
        let _ = LAST_KEPT.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.last_kept));
        let _ = RANDOM_INDEX.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.random_index));
        let _ = RANDOM_RESULTS.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.random_results));
        let _ = LAST_GROUPBY.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.last_groupby));
        let _ = GROUPBY_RESULTS.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.groupby_results));
        let _ = BRANCH_TAKEN.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.branch_taken));
        let _ = INDEX_KEYS.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.index_keys));
        let _ = HEAP_IDS.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.heap_ids));
        let _ = PENDING_CYCLER_ID.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.pending_cycler_id));
        let _ = EXPR_IDS.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.expr_ids));
        let _ = RESULT_META.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.result_meta));
        let _ = LOGICAL_MEMBERS.try_with(|v| std::mem::swap(&mut *v.borrow_mut(), &mut self.logical_members));
    }
}

#[cfg(feature = "async")]
struct IdentityPollGuard<'a> {
    state: &'a mut RenderIdentityState,
}

#[cfg(feature = "async")]
impl Drop for IdentityPollGuard<'_> {
    fn drop(&mut self) {
        self.state.swap();
    }
}

#[cfg(feature = "async")]
#[derive(PartialEq, Eq)]
enum IdentityFutureMode {
    New,
    Isolated,
    Shared,
}

#[cfg(feature = "async")]
struct IsolatedIdentityFuture<F> {
    inner: Option<std::pin::Pin<Box<F>>>,
    state: RenderIdentityState,
    mode: IdentityFutureMode,
}

#[cfg(feature = "async")]
impl<F: std::future::Future> std::future::Future for IsolatedIdentityFuture<F> {
    type Output = F::Output;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let this = &mut *self;
        if this.mode == IdentityFutureMode::New {
            this.mode = if OBJ_ID_DEPTH.with(|d| d.get() == 0) {
                IdentityFutureMode::Isolated
            } else {
                IdentityFutureMode::Shared
            };
        }
        let inner = this.inner.as_mut().expect("render future must exist").as_mut();
        if this.mode == IdentityFutureMode::Shared {
            return inner.poll(cx);
        }
        this.state.swap();
        let _guard = IdentityPollGuard { state: &mut this.state };
        inner.poll(cx)
    }
}

#[cfg(feature = "async")]
impl<F> Drop for IsolatedIdentityFuture<F> {
    fn drop(&mut self) {
        if self.mode == IdentityFutureMode::Isolated {
            self.state.swap();
            let _guard = IdentityPollGuard { state: &mut self.state };
            drop(self.inner.take());
        } else {
            drop(self.inner.take());
        }
    }
}

#[cfg(feature = "async")]
pub(crate) fn isolate_async_identities<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    IsolatedIdentityFuture {
        inner: Some(Box::pin(future)),
        state: RenderIdentityState::default(),
        mode: IdentityFutureMode::New,
    }
}

/// Entry: handle `{% extends %}` child templates, otherwise normal render.
pub fn render_entry(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    ctx_stack: &mut CtxStack,
) -> Result<String> {
    let _obj_ids = ObjIdScope::enter();
    let has_extends = matches!(root, Node::Root(children) if nodes_contain_extends(children));
    if !has_extends {
        return render_with_state(env, state, root, ctx_stack);
    }
    let macro_base = state.macro_scopes.len();
    let prev_track = std::mem::replace(&mut state.track_extends, true);
    let prev_parent = state.dynamic_parent.take();
    let result = (|| {
        let rendered = render_with_state(env, state, root, ctx_stack)?;
        let Some(parent_value) = state.dynamic_parent.take() else {
            return Ok(rendered);
        };
        let parent_name = state.resolve_template_ref(&parent_value);
        state.pending_child_nested = collect_block_nesting_in_root(root);
        render_extends(
            env,
            state,
            &parent_name,
            collect_blocks_in_root(root),
            ctx_stack,
        )
    })();
    state.track_extends = prev_track;
    state.dynamic_parent = prev_parent;
    state.macro_scopes.truncate(macro_base);
    result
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

fn collect_blocks_into(
    nodes: &[Node],
    out: &mut HashMap<String, Vec<Node>>,
    nested_out: &mut HashMap<String, bool>,
    nested: bool,
) {
    crate::stack_guard::grow(|| collect_blocks_into_deep(nodes, out, nested_out, nested))
}

fn collect_blocks_into_deep(
    nodes: &[Node],
    out: &mut HashMap<String, Vec<Node>>,
    nested_out: &mut HashMap<String, bool>,
    nested: bool,
) {
    for n in nodes {
        match n {
            Node::Block { name, body } => {
                out.insert(name.clone(), body.clone());
                nested_out.insert(name.clone(), nested);
                collect_blocks_into(body, out, nested_out, true);
            }
            Node::If { branches } => {
                for br in branches {
                    collect_blocks_into(&br.body, out, nested_out, nested);
                }
            }
            Node::Switch {
                cases,
                default_body,
                ..
            } => {
                for c in cases {
                    collect_blocks_into(&c.body, out, nested_out, nested);
                }
                if let Some(body) = default_body {
                    collect_blocks_into(body, out, nested_out, nested);
                }
            }
            Node::For {
                body, else_body, ..
            } => {
                collect_blocks_into(body, out, nested_out, nested);
                if let Some(eb) = else_body {
                    collect_blocks_into(eb, out, nested_out, nested);
                }
            }
            Node::FilterBlock { body, .. } => {
                collect_blocks_into(body, out, nested_out, nested);
            }
            Node::Root(children) => {
                collect_blocks_into(children, out, nested_out, nested);
            }
            _ => {}
        }
    }
}

fn expr_contains_super(expr: &Expr) -> bool {
    crate::stack_guard::grow(|| expr_contains_super_deep(expr))
}

fn expr_contains_super_deep(expr: &Expr) -> bool {
    match expr {
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            matches!(callee.as_ref(), Expr::Variable(n) if n == "super")
                || expr_contains_super(callee)
                || args.iter().any(expr_contains_super)
                || kwargs.iter().any(|(_, e)| expr_contains_super(e))
        }
        Expr::GetAttr { base, .. } => expr_contains_super(base),
        Expr::GetItem { base, index } => expr_contains_super(base) || expr_contains_super(index),
        Expr::Slice { start, stop, step } => {
            start.as_deref().is_some_and(expr_contains_super)
                || stop.as_deref().is_some_and(expr_contains_super)
                || step.as_deref().is_some_and(expr_contains_super)
        }
        Expr::Filter {
            input,
            args,
            kwargs,
            ..
        } => {
            expr_contains_super(input)
                || args.iter().any(expr_contains_super)
                || kwargs.iter().any(|(_, e)| expr_contains_super(e))
        }
        Expr::List(items) => items.iter().any(expr_contains_super),
        Expr::Dict(items) => items
            .iter()
            .any(|(k, v)| expr_contains_super(k) || expr_contains_super(v)),
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_contains_super(cond)
                || expr_contains_super(then_expr)
                || else_expr.as_deref().is_some_and(expr_contains_super)
        }
        Expr::Unary { expr, .. } => expr_contains_super(expr),
        Expr::Binary { left, right, .. } => expr_contains_super(left) || expr_contains_super(right),
        Expr::Compare { head, rest } => {
            expr_contains_super(head) || rest.iter().any(|(_, e)| expr_contains_super(e))
        }
        _ => false,
    }
}

/// Whether Nunjucks' `liftSuper` walk would find a `super()` call in these nodes.
pub(crate) fn nodes_contain_super(nodes: &[Node]) -> bool {
    crate::stack_guard::grow(|| nodes_contain_super_deep(nodes))
}

pub(crate) fn nodes_contain_super_deep(nodes: &[Node]) -> bool {
    nodes.iter().any(node_contains_super)
}

fn node_contains_super(node: &Node) -> bool {
    crate::stack_guard::grow(|| node_contains_super_deep(node))
}

fn node_contains_super_deep(node: &Node) -> bool {
    match node {
        Node::Root(children) => nodes_contain_super(children),
        Node::Output(exprs) => exprs.iter().any(expr_contains_super),
        Node::If { branches } | Node::IfAsync { branches } => branches.iter().any(|b| {
            b.cond.as_ref().is_some_and(expr_contains_super) || nodes_contain_super(&b.body)
        }),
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
            expr_contains_super(iter)
                || nodes_contain_super(body)
                || else_body.as_deref().is_some_and(nodes_contain_super)
        }
        Node::Set { value, body, .. } => {
            value.as_ref().is_some_and(expr_contains_super)
                || body.as_deref().is_some_and(nodes_contain_super)
        }
        Node::Include { template, .. }
        | Node::Import { template, .. }
        | Node::FromImport { template, .. } => expr_contains_super(template),
        Node::Switch {
            expr,
            cases,
            default_body,
        } => {
            expr_contains_super(expr)
                || cases
                    .iter()
                    .any(|c| expr_contains_super(&c.cond) || nodes_contain_super(&c.body))
                || default_body.as_deref().is_some_and(nodes_contain_super)
        }
        Node::Extends { parent } => expr_contains_super(parent),
        Node::Block { body, .. } => nodes_contain_super(body),
        Node::MacroDef(def) => {
            nodes_contain_super(&def.body)
                || def
                    .params
                    .iter()
                    .any(|p| p.default.as_ref().is_some_and(expr_contains_super))
        }
        Node::FilterBlock {
            args, kwargs, body, ..
        } => {
            args.iter().any(expr_contains_super)
                || kwargs.iter().any(|(_, e)| expr_contains_super(e))
                || nodes_contain_super(body)
        }
        Node::CallBlock {
            callee,
            body,
            caller_params,
            ..
        } => {
            expr_contains_super(callee)
                || nodes_contain_super(body)
                || caller_params
                    .iter()
                    .any(|p| p.default.as_ref().is_some_and(expr_contains_super))
        }
        Node::ExtensionTag { body, .. } => body.as_deref().is_some_and(nodes_contain_super),
        Node::Text(_) => false,
    }
}

pub(crate) fn nodes_contain_extends(nodes: &[Node]) -> bool {
    crate::stack_guard::grow(|| nodes_contain_extends_deep(nodes))
}

pub(crate) fn nodes_contain_extends_deep(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| match n {
        Node::Extends { .. } => true,
        Node::Root(c) => nodes_contain_extends(c),
        Node::Block { body, .. } => nodes_contain_extends(body),
        Node::If { branches } | Node::IfAsync { branches } => {
            branches.iter().any(|b| nodes_contain_extends(&b.body))
        }
        Node::For {
            body, else_body, ..
        }
        | Node::AsyncEach {
            body, else_body, ..
        }
        | Node::AsyncAll {
            body, else_body, ..
        } => nodes_contain_extends(body) || else_body.as_deref().is_some_and(nodes_contain_extends),
        Node::Set { body, .. } => body.as_deref().is_some_and(nodes_contain_extends),
        Node::Switch {
            cases,
            default_body,
            ..
        } => {
            cases.iter().any(|c| nodes_contain_extends(&c.body))
                || default_body.as_deref().is_some_and(nodes_contain_extends)
        }
        Node::MacroDef(def) => nodes_contain_extends(&def.body),
        Node::FilterBlock { body, .. } => nodes_contain_extends(body),
        Node::CallBlock { body, .. } => nodes_contain_extends(body),
        Node::ExtensionTag { body, .. } => body.as_deref().is_some_and(nodes_contain_extends),
        _ => false,
    })
}

/// Block name → whether that block is nested inside another `{% block %}` in this template.
pub(crate) fn collect_block_nesting_in_root(root: &Node) -> HashMap<String, bool> {
    let mut nested = HashMap::new();
    if let Node::Root(children) = root {
        collect_blocks_into(children, &mut HashMap::new(), &mut nested, false);
    }
    nested
}

pub(crate) fn collect_blocks_in_root(root: &Node) -> HashMap<String, Vec<Node>> {
    let Node::Root(children) = root else {
        return HashMap::new();
    };
    let mut m = HashMap::new();
    collect_blocks_into(children, &mut m, &mut HashMap::new(), false);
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
    // One allocation shared by every binding: macro_owner identifies definitions by
    // pointer, so the context and lexical bindings must reuse the registered Arc.
    let arc = Arc::new(def.clone());
    let mut scope = MacroScopeMap::new();
    scope.insert(def.name.clone(), Arc::clone(&arc));
    // Macros declared by a template in an inheritance chain belong to that template,
    // even when a parent later calls them.
    state.remember_macro_owners(&scope);
    // Later templates in the inheritance chain replace earlier context macro bindings.
    state.context_macros.insert(def.name.clone(), Arc::clone(&arc));
    if let Some(frame) = state.lex_macros.last_mut() {
        frame.names.insert(def.name.clone(), arc);
    }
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

/// BlockChains plus the root ancestor output when chain building already rendered it.
pub(crate) type BuiltChains = (
    HashMap<String, Vec<Vec<Node>>>,
    HashMap<String, Vec<String>>,
    Arc<Node>,
    Option<String>,
);

/// Block chains visible while rendering a parent that may itself extend another template:
/// the descendants' overrides followed by this parent's own blocks. Grandparent blocks are
/// only appended once this parent's extends runs, so they never precede these layers.
pub(crate) fn partial_block_chains(
    parent_name: &str,
    child_name: &str,
    local_blocks: &HashMap<String, Vec<Node>>,
    local_nested: &HashMap<String, bool>,
    descendants: &HashMap<String, Vec<(Vec<Node>, String, bool)>>,
) -> (
    HashMap<String, Vec<Vec<Node>>>,
    HashMap<String, Vec<String>>,
    HashMap<String, Vec<bool>>,
) {
    let _ = child_name;
    let mut names: HashSet<String> = descendants.keys().cloned().collect();
    names.extend(local_blocks.keys().cloned());
    let mut chains = HashMap::new();
    let mut owners = HashMap::new();
    let mut nested = HashMap::new();
    for name in names {
        let mut chain = Vec::new();
        let mut owner = Vec::new();
        let mut flags = Vec::new();
        if let Some(layers) = descendants.get(&name) {
            for (c, o, n) in layers {
                chain.push(c.clone());
                owner.push(o.clone());
                flags.push(*n);
            }
        }
        if let Some(l) = local_blocks.get(&name) {
            chain.push(l.clone());
            owner.push(parent_name.to_string());
            flags.push(local_nested.get(&name).copied().unwrap_or(false));
        }
        chains.insert(name.clone(), chain);
        owners.insert(name.clone(), owner);
        nested.insert(name, flags);
    }
    (chains, owners, nested)
}

/// Key under which [`BlockChains`] owners record the root ancestor template name.
pub(crate) const BLOCK_ROOT_OWNER_KEY: &str = "\0root";

fn build_block_chains(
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
) -> Result<BuiltChains> {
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
    let result = (|| {
        let local_blocks = collect_blocks_in_root(parent_ast.as_ref());
        let local_nested = collect_block_nesting_in_root(parent_ast.as_ref());
        let child_nested = std::mem::take(&mut state.pending_child_nested);
        let mut rendered_here: Option<String> = None;
        let gp_parent = if matches!(parent_ast.as_ref(), Node::Root(children) if nodes_contain_extends(children))
        {
            // Render this parent fully, exactly once, the way Nunjucks runs a template root:
            // top-level blocks execute until an extends selects a parent and are skipped
            // afterwards. If no parent is selected, this parent is the root ancestor and the
            // captured output is reused instead of rendering it again.
            let partial = partial_block_chains(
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
            let rendered = render_node(env, state, parent_ast.as_ref(), ctx_stack);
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
        let (inherited, inherited_owners, root_ast, inherited_rendered): BuiltChains = if let Some(gp_name) = gp_parent
        {
            let gp_name = state.resolve_template_ref(&gp_name);
            let gp_ast = env.load_and_parse_named(&gp_name, loader)?;
            state.note_loaded_template(&gp_name);
            for (name, body) in &local_blocks {
                state
                    .descendant_overrides
                    .entry(name.clone())
                    .or_default()
                    .push((
                        body.clone(),
                        parent_name.to_string(),
                        local_nested.get(name).copied().unwrap_or(false),
                    ));
            }
            state.pending_child_nested = local_nested.clone();
            build_block_chains(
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
            )?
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
                .filter(|k| k.as_str() != BLOCK_ROOT_OWNER_KEY)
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
            .get(BLOCK_ROOT_OWNER_KEY)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_else(|| parent_name.to_string());
        owners_out.insert(BLOCK_ROOT_OWNER_KEY.to_string(), vec![root_owner]);
        Ok((out, owners_out, root_ast, inherited_rendered))
    })();

    if push_frame {
        state.pop_template();
    }
    visited.remove(&visit_key);
    result
}

/// Render the parent block of `block_name` at `layer`, as Nunjucks does at the start of a
/// block function when `liftSuper` found a `super()` call.

/// `Some` when this `super()` is served by Nunjucks super lifting: the lifted parent output,
/// or an empty string when the call sits in a nested block or macro that cannot see the hole.
pub(crate) fn super_called_from_unlifted_macro(state: &RenderState<'_>) -> bool {
    state.super_visible.last() == Some(&-1)
}

pub(crate) fn lifted_super_output(state: &RenderState<'_>) -> Option<String> {
    match state.super_visible.last() {
        Some(0) => Some(String::new()),
        Some(1) => state.lifted_super.last().cloned().flatten(),
        _ => None,
    }
}

fn render_lifted_super(
    env: &Environment,
    state: &mut RenderState<'_>,
    block_name: &str,
    layer: usize,
    stack: &mut CtxStack,
) -> Result<Option<String>> {
    let mut out = String::new();
    render_parent_block_into(env, state, block_name, layer, stack, &mut out)?;
    Ok(Some(out))
}

fn render_parent_block_into(
    env: &Environment,
    state: &mut RenderState<'_>,
    block_name: &str,
    layer: usize,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    let (body_to_render, next) = {
        let chains = state.block_chains.as_ref().ok_or_else(|| {
            RunjucksError::new(format!("no super block available for \"{block_name}\""))
        })?;
        let chain = chains.get(block_name).ok_or_else(|| {
            RunjucksError::new(format!("no super block available for \"{block_name}\""))
        })?;
        let next = layer + 1;
        if next >= chain.len() {
            return Err(RunjucksError::new(format!(
                "no super block available for \"{block_name}\""
            )));
        }
        (chain[next].clone(), next)
    };
    let nested = state.block_layer_nested(block_name, next, 0);
    let prev = state.super_context.replace((block_name.to_string(), next));
    let owner = state.block_owner(block_name, next);
    let prev_defining = std::mem::replace(&mut state.defining_template, owner);
    let prev_defining_path = state.defining_path.take();
    stack.enter_block_owner();
    stack.push_isolated_frame();
    stack.isolated_write_frames.push(stack.frames.len() - 1);
    stack.mark_top_frame(FrameRole::Block, Vec::new());
    state.block_function_depth += 1;
    state.push_lex_macros(false);
    state.super_visible.push(if nested { 0 } else { 1 });
    let lifted = if !nested && nodes_contain_super(&body_to_render) {
        render_lifted_super(env, state, block_name, next, stack)
    } else {
        Ok(None)
    };
    let res = match lifted {
        Ok(lifted) => {
            state.lifted_super.push(lifted);
            let res = render_children_into(env, state, &body_to_render, stack, out);
            state.lifted_super.pop();
            res
        }
        Err(e) => Err(e),
    };
    state.super_visible.pop();
    state.pop_lex_macros();
    state.block_function_depth -= 1;
    stack.isolated_write_frames.pop();
    stack.pop_frame();
    stack.leave_block_owner();
    state.defining_template = prev_defining;
    state.defining_path = prev_defining_path;
    state.super_context = prev;
    res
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
    let (chains, owners, root_ast, pre_rendered) = match build_block_chains(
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
    ) {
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
        None => render_with_state(env, state, root_ast.as_ref(), ctx_stack),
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
pub(crate) fn require_template_name_string(val: &Value) -> Result<&str> {
    match val {
        Value::String(s) => Ok(s.as_str()),
        _ => Err(RunjucksError::new(format!(
            "template names must be a string: {}",
            crate::value::value_to_string(val)
        ))),
    }
}

pub(crate) fn scan_literal_extends_graph(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    loader: &(dyn TemplateLoader + Send + Sync),
) -> Result<()> {
    let mut visited = HashSet::new();
    if let Some(root_id) = state.current_template_cycle_id() {
        visited.insert(root_id);
    }
    scan_literal_extends_graph_inner(env, state, root, loader, &mut visited)
}

fn scan_literal_extends_graph_inner(
    env: &Environment,
    state: &mut RenderState<'_>,
    root: &Node,
    loader: &(dyn TemplateLoader + Send + Sync),
    visited: &mut HashSet<String>,
) -> Result<()> {
    let Some(expr) = extends_parent_expr(root) else {
        return Ok(());
    };
    let Expr::Literal(Value::String(path)) = expr else {
        return Ok(());
    };
    let resolved = state.resolve_template_ref(path);
    let path = &resolved;
    // Load before checking cycle identity so relative names resolve to this load's path.
    let nested = env.load_and_parse_named(path, loader)?;
    state.note_loaded_template(path);
    let visit_key = state.cycle_identity(path);
    if !visited.insert(visit_key.clone()) {
        return Err(RunjucksError::new(format!(
            "circular `{{% extends %}}` involving `{path}`"
        )));
    }
    state.push_extends_template(path);
    let r = scan_literal_extends_graph_inner(env, state, nested.as_ref(), loader, visited);
    state.pop_template();
    visited.remove(&visit_key);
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
        // Load before checking cycle identity: the loader reports the resolved identity of
        // the most recent load of this (possibly relative) name.
        let nested = env.load_and_parse_named(path, loader)?;
        state.note_loaded_template(path);
        state.push_template(path)?;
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
    crate::stack_guard::grow(|| render_node_into_deep(env, state, n, stack, out))
}

fn render_node_into_deep(
    env: &Environment,
    state: &mut RenderState<'_>,
    n: &Node,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    match n {
        Node::Root(nodes) => {
            let prev_owner = stack.enter_template_owner();
            let defs = root_has_top_level_macros(nodes)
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
                    bind_macro_definition(state, stack, def);
                    continue;
                }
                if matches!(child, Node::Extends { .. }) {
                    if state.track_extends {
                        render_node_into(env, state, child, stack, out)?;
                    }
                    continue;
                }
                render_node_into(env, state, child, stack, out)?;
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
        } => {
            state.push_lex_macros(true);
            let scope_base = state.macro_scopes.len();
            let res = render_for_into(env, state, vars, iter, body, else_body.as_deref(), stack, out);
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
            let saved_defining_path = state.defining_path.take();
            let prev_setup = std::mem::replace(&mut state.inheritance_setup, false);
            // Macros declared by an included template do not leak into the includer.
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
                render_entry(env, state, included.as_ref(), &mut isolated)
            } else {
                let mut scoped = CtxStack::from_root(stack.flatten());
                transfer_snapshot_identities(stack, &scoped);
                scoped.module_owner = Some(state.next_template_context());
                render_entry(env, state, included.as_ref(), &mut scoped)
            };
            state.context_macros = saved_context_macros;
            state.macro_scopes = saved_macro_scopes;
            state.block_function_depth = saved_block_depth;
            state.dynamic_parent = saved_dynamic_parent;
            state.block_chains = saved_chains;
            state.block_chain_owners = saved_chain_owners;
            state.block_chain_nested = saved_chain_nested;
            if state.context_publications.len() > include_publications_mark {
                replay_context_publications(state, stack, include_publications_mark);
            }
            state.inheritance_setup = prev_setup;
            if let Some(capture) = state.module_capture.as_mut() {
                capture.include_depth = capture.include_depth.saturating_sub(1);
            }
            let rendered = rendered?;
            state.defining_template = saved_defining;
            state.defining_path = saved_defining_path;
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
            let name_val = eval_to_value(env, state, template, stack)?;
            let name = require_template_name_string(&name_val)?;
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
            let executed = execute_imported_module(env, state, imported.as_ref(), stack, *with_context);
            state.defining_template = saved_defining;
            state.defining_path = saved_defining_path;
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
            let name_val = eval_to_value(env, state, template, stack)?;
            let name = require_template_name_string(&name_val)?;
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
            let executed = execute_imported_module(env, state, imported.as_ref(), stack, *with_context);
            state.defining_template = saved_defining;
            state.defining_path = saved_defining_path;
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
                    let parent_val = eval_to_value(env, state, parent, stack)?;
                    let parent_name = require_template_name_string(&parent_val)?.to_owned();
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
            if state.dynamic_parent.is_some() && state.block_function_depth == 0 {
                // Top-level blocks are skipped once `{% extends %}` has selected a parent.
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
            // Nunjucks compiles every block as its own function whose frame is `frame.push(true)`.
            stack.enter_block_owner();
            stack.push_isolated_frame();
            stack.isolated_write_frames.push(stack.frames.len() - 1);
            stack.enter_parentless_import_scope();
            state.block_depth += 1;
            stack.mark_top_frame(FrameRole::Block, Vec::new());
            state.block_function_depth += 1;
            state.push_lex_macros(false);
            state.super_visible.push(if nested { 0 } else { 1 });
            let lifted = if !nested && nodes_contain_super(&to_render) {
                render_lifted_super(env, state, name, 0, stack)
            } else {
                Ok(None)
            };
            let res = match lifted {
                Ok(lifted) => {
                    state.lifted_super.push(lifted);
                    let res = render_children_into(env, state, &to_render, stack, out);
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
                        defining_path: state.capture_template_path(),
                        body: Arc::clone(body),
                        params: Arc::clone(caller_params),
                        super_visible: state.super_visible.last().copied(),
                        lex_macros: state.lex_macros.clone(),
                        frame_owner: stack.current_owner(),
                        frame_depth: stack.frames.len(),
                        defining_locals: stack.defining_locals(),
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
                    state.next_macro_has_caller = true;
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
            state.declare_macro(def, stack.current_owner());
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
                        // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                        stack.push_frame();
                        let res = render_children_into(env, state, eb, stack, out);
                        stack.pop_frame();
                        res
                    } else {
                        Ok(())
                    };
                }
                stack.push_frame_with_capacity(1);
                out.reserve(len.saturating_mul(16));
                stack.push_loop_frame(len);
                stack.mark_top_frame_loop(vars);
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
                    // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                    stack.push_frame();
                    let res = render_children_into(env, state, eb, stack, out);
                    stack.pop_frame();
                    res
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
                    stack.mark_top_frame_loop(vars);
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
                    stack.mark_top_frame_loop(vars);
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
                    stack.mark_top_frame_loop(vars);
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
                        // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                        stack.push_frame();
                        let res = render_children_into(env, state, eb, stack, out);
                        stack.pop_frame();
                        res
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
                    // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                    stack.push_frame();
                    let res = render_children_into(env, state, eb, stack, out);
                    stack.pop_frame();
                    res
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
                    stack.mark_top_frame_loop(vars);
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
                    stack.mark_top_frame_loop(vars);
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
                    stack.mark_top_frame_loop(vars);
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
                        // Nunjucks renders the else body inside the loop's `frame.push()` frame.
                        stack.push_frame();
                        let res = render_children_into(env, state, eb, stack, out);
                        stack.pop_frame();
                        res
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
    crate::stack_guard::grow(|| eval_is_truthy_deep(env, state, expr, stack))
}

fn eval_is_truthy_deep(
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
    crate::stack_guard::grow(|| eval_for_output_into_deep(env, state, e, stack, out))
}

fn eval_for_output_into_deep(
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
                    if super_called_from_unlifted_macro(state) {
                        return Err(RunjucksError::new(
                            "Unable to call `super`, which is undefined or falsey",
                        ));
                    }
                    if let Some(lifted) = lifted_super_output(state) {
                        out.push_str(&lifted);
                        return Ok(());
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
                    let prev_defining_path = state.defining_path.take();
                    // The parent block is its own block function: `frame.push(true)`.
                    stack.enter_block_owner();
                    stack.push_isolated_frame();
                    stack.mark_top_frame(FrameRole::Block, Vec::new());
                    state.block_function_depth += 1;
                    state.push_lex_macros(false);
                    let res = render_children_into(env, state, &body_to_render, stack, out);
                    state.pop_lex_macros();
                    state.block_function_depth -= 1;
                    stack.pop_frame();
                    stack.leave_block_owner();
                    state.defining_template = prev_defining;
                    state.defining_path = prev_defining_path;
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
    let _eval_records = MacroEvalRecords::enter();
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
    // Claim the pending caller before evaluating default arguments: a macro invoked from a
    // default must not inherit the wrapper's caller, and the wrapper must keep its own.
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
        outer.push_macro_frame(frame);
        outer.set_top_frame_owner(state.macro_frame_owner(m));
        outer.mark_top_frame(FrameRole::Macro, m.params.iter().filter(|p| p.default.is_none()).map(|p| p.name.clone()).collect());
        outer.enter_parentless_import_scope();
        let hidden = prepare_macro_caller_binding(state, outer, has_caller);
        let res = render_macro_body_with_owner(env, state, m, outer, out);
        outer.restore_caller_bindings(hidden);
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
    stack.push_macro_frame(frame);
    stack.set_top_frame_owner(state.macro_frame_owner(m));
    stack.mark_top_frame(FrameRole::Macro, m.params.iter().filter(|p| p.default.is_none()).map(|p| p.name.clone()).collect());
    stack.enter_parentless_import_scope();
    prepare_macro_caller_binding(state, &mut stack, has_caller);
    let res = render_macro_body_with_owner(env, state, m, &mut stack, out);
    stack.leave_parentless_import_scope();
    // The isolated copy drops root writes; context publications (imports in macro bodies)
    // still belong to the caller's template context.
    replay_context_publications(state, outer, publications_mark);
    res
}

/// Applies Nunjucks `caller` visibility for a macro whose frame was just pushed.
fn prepare_macro_caller_binding(
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    has_caller: bool,
) -> Vec<(usize, Binding)> {
    let _ = state;
    if has_caller {
        stack.bind_caller();
        Vec::new()
    } else {
        stack.hide_caller_binding()
    }
}

/// Renders a macro body with relative references anchored to the template that defined the macro.
fn render_macro_body_with_owner(
    env: &Environment,
    state: &mut RenderState<'_>,
    m: &MacroDef,
    stack: &mut CtxStack,
    out: &mut String,
) -> Result<()> {
    state.push_lex_macros(false);
    let prev_defining = state.enter_macro_owner(m);
    // Macros compile to functions with a fresh frame, so a lifted `super()` hole is not visible.
    let hides_super = state
        .block_defined_macros
        .contains(&(m as *const MacroDef as usize));
    state.super_visible.push(if hides_super { 0 } else { -1 });
    let prev_frame_owner = stack.switch_owner(state.macro_frame_owner(m));
    stack.enter_macro_function();
    let res = render_children_into(env, state, &m.body, stack, out);
    stack.leave_macro_function();
    stack.restore_owner(prev_frame_owner);
    state.super_visible.pop();
    state.pop_lex_macros();
    state.restore_defining_context(prev_defining);
    res
}

/// Returns true if the expression contains any call, which may run caller() indirectly.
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
    let scope_base = state.macro_scopes.len();
    let detached = stack.enter_caller_body(frame.frame_owner, frame.frame_depth);
    let prev_frame_owner = stack.switch_owner(frame.frame_owner);
    let res = render_caller_invocation_scoped_into(
        env, state, frame, positional, kwargs, stack, out,
    );
    stack.current_owner = prev_frame_owner;
    stack.reattach_frames(detached);
    state.macro_scopes.truncate(scope_base);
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
        let res = render_children_into(env, state, &frame.body, stack, out);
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
    for (i, p) in frame.params.iter().enumerate() {
        let val = if let Some(v) = positional.get(i) {
            Arc::clone(v)
        } else if let Some((_, v)) = kwargs.iter().rev().find(|(k, _)| *k == p.name.as_str()) {
            Arc::clone(v)
        } else if let Some(ref d) = p.default {
            match eval_to_value(env, state, d, stack) {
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
    let res = render_children_into(env, state, &frame.body, stack, out);
    state.pop_lex_macros();
            state.lex_macros = saved_lex_macros;
    state.defining_template = prev_defining;
    state.defining_path = prev_defining_path;
    stack.end_caller_sync();
            stack.pop_frame();
    state.super_visible.pop();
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
    if matches!(e, Expr::Unary { op: UnaryOp::Group, .. }) {
        let inner = unwrap_group(e);
        if matches!(inner, Expr::Variable(_)) {
            return eval_to_shared_value(env, state, inner, stack);
        }
    }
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
                let cloned = Arc::new(v.clone());
                inherit_global_clone(v, &cloned);
                Ok(cloned)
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
    crate::stack_guard::grow(|| {
        let v = eval_to_value_deep(env, state, e, stack)?;
        propagate_filter_member_identities(env, state, stack, e, &v);
        note_result_identity(env, state, stack, e, &v);
        Ok(v)
    })
}

fn eval_to_value_deep(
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
                            || state.lookup_defined_macro(n)
                            || env.globals.contains_key(n)
                            || crate::globals::jinja_compat_value(n).is_some();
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
                let captured = capture_comparison_identity(env, state, stack, head, &l, *op);
                let r = eval_to_value(env, state, rhs_e, stack)?;
                return Ok(Value::Bool(compare_exprs_captured(
                    env, state, stack, head, *op, rhs_e, &l, &r, captured,
                )?));
            }
            let mut acc = eval_to_value(env, state, head, stack)?;
            let mut acc_e: &Expr = head;
            for (op, rhs_e) in rest.iter() {
                let captured = capture_comparison_identity(env, state, stack, acc_e, &acc, *op);
                let r = eval_to_value(env, state, rhs_e, stack)?;
                let ok = compare_exprs_captured(env, state, stack, acc_e, *op, rhs_e, &acc, &r, captured)?;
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
                        let (out, indices) = clone_slice_with_known_identity(a, start_v, stop_v, step_v);
                        drop(base_val);
                        complete_slice_identities(env, state, stack, base, &out, &indices);
                        return Ok(Value::Array(out));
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
                Ok(Value::Array(slice_array_with_identity(
                    env, state, stack, base, a, start_v, stop_v, step_v,
                )))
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
                    if super_called_from_unlifted_macro(state) {
                        return Err(RunjucksError::new(
                            "Unable to call `super`, which is undefined or falsey",
                        ));
                    }
                    if let Some(lifted) = lifted_super_output(state) {
                        return Ok(mark_safe(lifted));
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
                    let prev_defining_path = state.defining_path.take();
                    // The parent block is its own block function: `frame.push(true)`.
                    stack.enter_block_owner();
                    stack.push_isolated_frame();
                    stack.mark_top_frame(FrameRole::Block, Vec::new());
                    state.block_function_depth += 1;
                    state.push_lex_macros(false);
                    let s = render_children(env, state, &body_to_render, stack);
                    state.pop_lex_macros();
                    state.block_function_depth -= 1;
                    stack.pop_frame();
                    stack.leave_block_owner();
                    state.defining_template = prev_defining;
                    state.defining_path = prev_defining_path;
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
            crate::value::checked_literal(Value::Array(out))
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
            let out = crate::value::checked_literal(Value::Object(m))?;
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
                    return literal_member_identity(env, state, last, stack);
                }
            }
            object_identity(env, state, expr, stack)
        }
        Expr::Comma(items) => match items.last() {
            Some(last) => literal_member_identity(env, state, last, stack),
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
                literal_member_identity(env, state, then_expr, stack)
            } else if let Some(e) = else_expr {
                literal_member_identity(env, state, e, stack)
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
                literal_member_identity(env, state, right, stack)
            } else {
                literal_member_identity(env, state, left, stack)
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
                literal_member_identity(env, state, left, stack)
            } else {
                literal_member_identity(env, state, right, stack)
            }
        }
        Expr::GetAttr { base, attr } => {
            if attr == "current" {
                if let Some(id) = cycler_current_identity(env, state, stack, base) {
                    return Ok(id);
                }
            }
            if let Some(id) = namespace_export_identity(env, state, stack, base, attr) {
                return Ok(id);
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
                                if let Some(id) = filter_input_member_identity(env, state, stack, input, &orig.to_string()) {
                                    return Ok(id);
                                }
                                return member_identity_or_slot(env, state, stack, input, &orig.to_string());
                            }
                        }
                    }
                }
            }
            let key = crate::value::js_to_string(&idx_v);
            if let Some(id) = namespace_export_identity(env, state, stack, base, &key) {
                return Ok(id);
            }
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
                        return literal_member_identity(env, state, a, stack);
                    }
                    return Ok(fresh_obj_id());
                }
                literal_member_identity(env, state, input, stack)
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

/// A repeated dictionary key keeps the position of its first occurrence and the
/// value of its last occurrence. Identity registration must use the surviving value.
fn surviving_dict_pairs(pairs: &[(Expr, Expr)]) -> Vec<(String, &Expr)> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::with_capacity(pairs.len());
    for (k, v) in pairs.iter().rev() {
        if let Some(name) = dict_key_name(k) {
            if seen.insert(name.clone()) {
                result.push((name, v));
            }
        }
    }
    result.reverse();
    result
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
    for (name, vexpr) in surviving_dict_pairs(pairs) {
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
    if let Expr::Filter { name, .. } = unwrap_group(input) {
        if matches!(name.as_str(), "reverse" | "list") && !is_custom_filter_override(env, name) {
            if let Some(id) = filter_input_member_identity(env, state, stack, input, &i.to_string()) {
                return Ok(id);
            }
        }
    }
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

/// Capture the left operand before evaluating the right operand, which may
/// recursively evaluate the same expression and overwrite its identity record.
pub(crate) fn capture_comparison_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
    v: &Value,
    op: CompareOp,
) -> Option<ObjId> {
    if is_ref_object(v)
        && matches!(
            op,
            CompareOp::Eq | CompareOp::Ne | CompareOp::StrictEq | CompareOp::StrictNe
        )
    {
        result_identity(env, state, stack, e, v).ok()
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compare_exprs_captured(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    left_e: &Expr,
    op: CompareOp,
    right_e: &Expr,
    left: &Value,
    right: &Value,
    captured: Option<ObjId>,
) -> Result<bool> {
    if let Some(left_id) = captured {
        if is_ref_object(left) && is_ref_object(right) {
            let right_id = result_identity(env, state, stack, right_e, right)?;
            let eq = left_id == right_id;
            return Ok(if matches!(op, CompareOp::Eq | CompareOp::StrictEq) {
                eq
            } else {
                !eq
            });
        }
    }
    compare_exprs(env, state, stack, left_e, op, right_e, left, right)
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
                EVAL_RECORD_FRAMES.with(|f| f.borrow_mut().clear());
                clear_eval_records();
                HEAP_IDS.with(|m| m.borrow_mut().clear());
                EXPR_IDS.with(|m| m.borrow_mut().clear());
                RANDOM_INDEX.with(|m| *m.borrow_mut() = None);
                RANDOM_RESULTS.with(|m| m.borrow_mut().clear());
                LAST_GROUPBY.with(|m| *m.borrow_mut() = None);
                GROUPBY_RESULTS.with(|m| m.borrow_mut().clear());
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
            for (name, e) in surviving_dict_pairs(pairs) {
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
            for (name, e) in surviving_dict_pairs(pairs) {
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

/// A cloned binding must retain the identity of its source and of the source's members.
pub(crate) fn inherit_global_clone(src: &Value, dst: &Value) {
    let mut pending = vec![(src, dst, ptr_obj_id(src))];
    while let Some((src, dst, fallback)) = pending.pop() {
        if !is_ref_object(src) || !is_ref_object(dst) {
            continue;
        }
        let id = mapped_ptr_id(src).unwrap_or(fallback);
        remember_obj_id(dst, id.clone());
        remember_heap_id(dst, id.clone());
        let mut child = |key: String, x, y| {
            let child_id = logical_member_id(&id, &key)
                .unwrap_or_else(|| ObjId::Slot(Box::new(id.clone()), key));
            pending.push((x, y, child_id));
        };
        match (src, dst) {
            (Value::Array(a), Value::Array(b)) => {
                for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    if is_ref_object(x) {
                        child(i.to_string(), x, y);
                    }
                }
            }
            (Value::Object(a), Value::Object(b)) => {
                for (k, x) in a {
                    if is_ref_object(x) {
                        if let Some(y) = b.get(k) {
                            child(k.clone(), x, y);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn register_caller_variable_identity(
    env: &Environment,
    stack: &CtxStack,
    expr: &Expr,
    value: &Value,
) {
    if !is_ref_object(value) {
        return;
    }
    let src = match unwrap_group(expr) {
        Expr::Variable(name) => stack.get_ref(name).or_else(|| env.globals.get(name)),
        _ => None,
    };
    if let Some(src) = src {
        if !std::ptr::eq(src, value) {
            inherit_global_clone(src, value);
        }
    }
}

pub(crate) fn clone_shared_with_identity(src: &Value) -> Arc<Value> {
    let dst = Arc::new(src.clone());
    if is_ref_object(src) {
        let id = mapped_ptr_id(src).or_else(|| heap_obj_id(src));
        if let Some(id) = id {
            remember_obj_id(&dst, id.clone());
            remember_heap_id(&dst, id);
        }
        copy_member_ids(src, &dst);
    }
    dst
}

pub(crate) fn register_binding_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    binding: &Binding,
    expr: &Expr,
) {
    let v = binding.as_value();
    if let Expr::Variable(name) = unwrap_group(expr) {
        if is_ref_object(v) {
            if let Some(src) = stack.get_ref(name).or_else(|| env.globals.get(name)) {
                if !std::ptr::eq(src, v) && !matches!(name.as_str(), "loop") {
                    inherit_global_clone(src, v);
                }
            }
        }
    }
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
    if let Expr::Filter { name, input: inner, .. } = unwrap_group(input) {
        if name == "list"
            && !is_custom_filter_override(env, name)
            && array_kind_without_eval(env, state, stack, inner).ok().flatten() == Some(true)
        {
            return filter_input_member_identity(env, state, stack, inner, key);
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

/// A slice creates a new array, but retains the identities of its elements.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slice_array_with_identity(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    base: &Expr,
    source: &[Value],
    start: Option<i64>,
    stop: Option<i64>,
    step: Option<i64>,
) -> Vec<Value> {
    let (out, indices) = clone_slice_with_known_identity(source, start, stop, step);
    complete_slice_identities(env, state, stack, base, &out, &indices);
    out
}

pub(crate) fn clone_slice_with_known_identity(
    source: &[Value],
    start: Option<i64>,
    stop: Option<i64>,
    step: Option<i64>,
) -> (Vec<Value>, Vec<usize>) {
    let indices = crate::render_common::jinja_slice_indices(source.len(), start, stop, step);
    let out: Vec<Value> = indices.iter().map(|&i| source[i].clone()).collect();
    for (&i, y) in indices.iter().zip(out.iter()) {
        // A newly allocated element may reuse an address from a dropped value.
        OBJ_ID_MAP.with(|m| m.borrow_mut().remove(&(y as *const Value as usize)));
        copy_known_identity(&source[i], y);
    }
    (out, indices)
}

pub(crate) fn complete_slice_identities(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    base: &Expr,
    out: &[Value],
    indices: &[usize],
) {
    for (&i, y) in indices.iter().zip(out.iter()) {
        if !is_ref_object(y) || mapped_ptr_id(y).is_some() {
            continue;
        }
        let key = i.to_string();
        if let Some(id) = filter_input_member_identity(env, state, stack, base, &key) {
            let src = stored_expr_ref(env, stack, base).and_then(|c| stored_member(c, &key));
            attach_identity(y, id, src);
        }
    }
}

thread_local! {
    /// Selected source index of the most recent random filter.
    static RANDOM_INDEX: std::cell::RefCell<Option<usize>> = const { std::cell::RefCell::new(None) };
    /// Identity of a random result, keyed by the expression that produced it.
    static RANDOM_RESULTS: std::cell::RefCell<AHashMap<usize, ObjId>> =
        std::cell::RefCell::new(AHashMap::new());
}

pub(crate) fn record_random_index(index: usize) {
    RANDOM_INDEX.with(|m| *m.borrow_mut() = Some(index));
}

thread_local! {
    /// Input indices of the most recent groupby result, grouped by output key.
    static LAST_GROUPBY: std::cell::RefCell<Option<HashMap<String, Vec<usize>>>> =
        std::cell::RefCell::new(None);
    /// Group mappings retained for surrounding grouped expressions.
    static GROUPBY_RESULTS: std::cell::RefCell<AHashMap<usize, HashMap<String, Vec<usize>>>> =
        std::cell::RefCell::new(AHashMap::new());
}

pub(crate) fn record_groupby_indices(indices: HashMap<String, Vec<usize>>) {
    LAST_GROUPBY.with(|m| *m.borrow_mut() = Some(indices));
}

#[allow(clippy::too_many_arguments)]
fn attach_retained_filter_member(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
    container: &Value,
    container_key: &str,
    y: &Value,
    source_key: &str,
) {
    if !is_ref_object(y) {
        return;
    }
    OBJ_ID_MAP.with(|m| {
        m.borrow_mut().remove(&(y as *const Value as usize));
    });
    let src = stored_expr_ref(env, stack, input).and_then(|c| stored_member(c, source_key));
    let id = src
        .and_then(mapped_ptr_id)
        .or_else(|| filter_input_member_identity(env, state, stack, input, source_key));
    if let Some(id) = id {
        let src = stored_expr_ref(env, stack, input).and_then(|c| stored_member(c, source_key));
        attach_identity(y, id.clone(), src);
        record_logical_members(y, &id);
        record_logical_member(ptr_obj_id(container), container_key, id);
    }
}

fn is_custom_filter_override(env: &Environment, name: &str) -> bool {
    #[cfg(feature = "async")]
    if env.async_custom_filters.contains_key(name) {
        return true;
    }
    env.custom_filters.contains_key(name)
}

fn fresh_filter_container(container: &Value, grouped: bool) {
    // A surrounding group moves the same result; retain its nested container identities.
    if grouped {
        if let Some(id) = heap_obj_id(container) {
            remember_obj_id(container, id);
            return;
        }
    }
    let id = fresh_obj_id();
    remember_obj_id(container, id.clone());
    remember_heap_id(container, id);
}

fn propagate_dictsort_filter(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    input: &Expr,
    result: &Value,
    grouped: bool,
) {
    let Value::Array(out) = result else {
        return;
    };
    for pair in out {
        let Value::Array(items) = pair else {
            continue;
        };
        if let (Some(Value::String(key)), Some(y)) = (items.first(), items.get(1)) {
            fresh_filter_container(pair, grouped);
            attach_retained_filter_member(env, state, stack, input, pair, "1", y, key);
        }
    }
}

fn propagate_groupby_filter(
    env: &Environment,
    state: &mut RenderState<'_>,
    stack: &mut CtxStack,
    e: &Expr,
    input: &Expr,
    result: &Value,
) {
    let Value::Object(out) = result else {
        return;
    };
    let key = expr_key(unwrap_group(e));
    let grouped = matches!(e, Expr::Unary { op: UnaryOp::Group, .. });
    let groups = if grouped {
        GROUPBY_RESULTS.with(|m| m.borrow().get(&key).cloned())
    } else {
        let groups = LAST_GROUPBY.with(|m| m.borrow_mut().take());
        write_eval_record!(GROUPBY_RESULTS, Groupby, key, groups.clone());
        groups
    };
    let Some(groups) = groups else {
        return;
    };
    for (name, group) in out {
        let (Value::Array(items), Some(indices)) = (group, groups.get(name)) else {
            continue;
        };
        fresh_filter_container(group, grouped);
        for (j, (y, &i)) in items.iter().zip(indices.iter()).enumerate() {
            attach_retained_filter_member(
                env, state, stack, input, group, &j.to_string(), y, &i.to_string(),
            );
        }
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
            } else if list_literal_of(input).is_some()
                || matches!(unwrap_group(input), Expr::Filter { .. })
            {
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
        "select" | "reject" | "selectattr" | "rejectattr" => {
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
        "batch" => propagate_batch_filter(env, state, stack, input, args, result),
        "dictsort" | "groupby" if is_custom_filter_override(env, name) => {}
        "dictsort" => propagate_dictsort_filter(
            env,
            state,
            stack,
            input,
            result,
            matches!(e, Expr::Unary { op: UnaryOp::Group, .. }),
        ),
        "groupby" => propagate_groupby_filter(env, state, stack, e, input, result),
        "random" => {
            // The inner filter already recorded this result; a surrounding group
            // forwards the same result and must keep its identity.
            if matches!(e, Expr::Unary { op: UnaryOp::Group, .. }) {
                return;
            }
            let index = RANDOM_INDEX.with(|m| m.borrow_mut().take());
            let key = expr_key(unwrap_group(e));
            write_eval_record!(RANDOM_RESULTS, Random, key, None);
            if let Some(index) = index {
                if is_ref_object(result) {
                    let member = index.to_string();
                    if let Some(id) = filter_input_member_identity(env, state, stack, input, &member) {
                        let src = stored_expr_ref(env, stack, input)
                            .and_then(|c| stored_member(c, &member));
                        attach_identity(result, id.clone(), src);
                        record_logical_members(result, &id);
                        write_eval_record!(RANDOM_RESULTS, Random, key, Some(id));
                    }
                }
            }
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

/// Batch lays input elements out in order. Only the final chunk can be padded,
/// and every padded entry is a reference to the fill argument.
fn propagate_batch_filter(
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
    let src_len = match stored_expr_ref(env, stack, input) {
        Some(Value::Array(a)) => a.len(),
        Some(Value::String(s)) => s.encode_utf16().count(),
        _ => match unwrap_group(input) {
            Expr::List(items) => items.len(),
            Expr::Literal(Value::String(s)) => s.encode_utf16().count(),
            _ => match recorded_meta(input) {
                Some(meta) if meta.is_array => meta.array_len,
                _ => {
                    propagate_positional_filter(env, state, stack, "batch", input, result);
                    return;
                }
            },
        },
    };
    let mut next = 0usize;
    let mut fill_identity: Option<ObjId> = None;
    for chunk in out.iter() {
        let Value::Array(items) = chunk else {
            continue;
        };
        for y in items.iter() {
            if next < src_len {
                if is_ref_object(y) {
                    let key = next.to_string();
                    if let Some(id) = filter_input_member_identity(env, state, stack, input, &key) {
                        let x = stored_expr_ref(env, stack, input)
                            .and_then(|c| stored_member(c, &key));
                        attach_identity(y, id, x);
                    }
                }
                next += 1;
            } else if is_ref_object(y) {
                if let Some(f) = args.get(1) {
                    if fill_identity.is_none() {
                        fill_identity = literal_member_identity(env, state, f, stack).ok();
                    }
                    if let Some(id) = &fill_identity {
                        let src = stored_expr_ref(env, stack, f);
                        attach_identity(y, id.clone(), src);
                    }
                }
            }
        }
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
fn transfer_value_identity(src: &Value, dst: &Value) {
    if is_ref_object(src) && is_ref_object(dst) {
        inherit_identity(src, dst);
        record_logical_members(dst, &ptr_obj_id(dst));
    }
}

fn transfer_map_identities(src: &Map<String, Value>, dst: &Map<String, Value>) {
    for (name, d) in dst.iter() {
        if let Some(s) = src.get(name) {
            transfer_value_identity(s, d);
        }
    }
}

fn transfer_context_to_map(src: &CtxStack, dst: &Map<String, Value>) {
    for (name, d) in dst.iter() {
        if let Some(s) = src.get_ref(name) {
            transfer_value_identity(s, d);
        }
    }
}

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
    // Reuse the allocation `declare_macro` just registered for this definition so the
    // value-bound macro keeps its compile-time frame owner (caller bodies rely on it).
    let arc = Arc::new(def.clone());
    // `declare_macro` registered this definition under its own allocation. Copy that
    // compile-time frame owner onto the value-bound copy, which calls resolve through.
    let declared_owner = state
        .lookup_macro(&def.name)
        .filter(|m| m.as_ref() == def)
        .and_then(|m| {
            state
                .macro_frame_owners
                .get(&(Arc::as_ptr(m) as usize))
                .copied()
        });
    if let Some(owner) = declared_owner {
        state
            .macro_frame_owners
            .insert(Arc::as_ptr(&arc) as usize, owner);
    }
    // Likewise carry the block-defined classification, so `super()` inside a macro
    // declared in a block still resolves when the call goes through the bound value.
    let declared_in_block = state
        .lookup_macro(&def.name)
        .filter(|m| m.as_ref() == def)
        .is_some_and(|m| state.block_defined_macros.contains(&(Arc::as_ptr(m) as usize)));
    if declared_in_block {
        state
            .block_defined_macros
            .insert(Arc::as_ptr(&arc) as usize);
    }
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
        stack.shadow_caller_local(&def.name);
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
    block_function_depth: usize,
    dynamic_parent: Option<String>,
    inheritance_setup: bool,
    block_chain_nested: Option<HashMap<String, Vec<bool>>>,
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
    /// Lexical macro frames and context macro bindings of the importer. An imported
    /// template is its own compiled module, so its declarations must not leak out.
    lex_macros: Vec<LexMacroFrame>,
    context_macros: HashMap<String, Arc<MacroDef>>,
}

pub(crate) fn begin_module_execution(
    state: &mut RenderState<'_>,
    stack: &CtxStack,
    with_context: Option<bool>,
) -> (SavedModuleExec, CtxStack) {
    let saved = SavedModuleExec {
        // An imported module is its own compiled template. The importer's blocks and
        // selected parent must not suppress the module's extends or blocks.
        block_function_depth: std::mem::replace(&mut state.block_function_depth, 0),
        dynamic_parent: state.dynamic_parent.take(),
        inheritance_setup: std::mem::replace(&mut state.inheritance_setup, false),
        block_chain_nested: state.block_chain_nested.take(),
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
        lex_macros: std::mem::take(&mut state.lex_macros),
        context_macros: std::mem::take(&mut state.context_macros),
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
    if let Some(true) = with_context {
        for (name, dst) in module_stack.root.iter() {
            let mut src = stack.root_lookup(name);
            if stack.top_level_frame {
                if let Some(v) = stack.frames.first().and_then(|f| f.get(name)) {
                    src = Some(v.as_value());
                }
            }
            if let Some(previous) = saved.parent_frame_reads.get(name) {
                if let (Some(previous), Some(src)) = (previous, src) {
                    transfer_value_identity(src, previous);
                }
                src = stack.frames.iter().skip(usize::from(stack.top_level_frame))
                    .rev().find_map(|f| f.get(name)).map(Binding::as_value);
            }
            if let Some(src) = src {
                transfer_value_identity(src, dst);
            }
        }
    }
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
    transfer_context_to_map(module_stack, &values);
    let capture = state.module_capture.take().unwrap_or_default();
    let exports_set = capture.exports;
    let assigned_set = capture.assigned;
    state.module_capture = saved.capture;
    state.macro_scopes = saved.scopes;
    state.macro_namespaces = saved.namespaces;
    state.macro_namespace_values = saved.namespace_values;
    state.block_depth = saved.block_depth;
    state.block_function_depth = saved.block_function_depth;
    state.dynamic_parent = saved.dynamic_parent;
    state.inheritance_setup = saved.inheritance_setup;
    state.block_chain_nested = saved.block_chain_nested;
    state.block_chains = saved.block_chains;
    state.block_chain_owners = saved.block_chain_owners;
    state.lex_macros = saved.lex_macros;
    state.context_macros = saved.context_macros;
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
    transfer_map_identities(&values, &exports);
    // Drop parent-frame reads the module did not assign, restoring any root value they shadowed.
    let mut values = values;
    for (name, previous) in saved.parent_frame_reads {
        if exports_set.contains(&name) || assigned_set.contains(&name) {
            continue;
        }
        match previous {
            Some(v) => {
                values.insert(name.clone(), v.clone());
                if let Some(dst) = values.get(&name) {
                    transfer_value_identity(&v, dst);
                }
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
    transfer_module_clone_identities(&module.values.borrow(), &values);
    *module.values.borrow_mut() = values;
    for v in exports.values_mut() {
        attach_module_scope_in_value(state, module, v);
    }
}

/// Transfer identities through the rewrite that attaches a module to its macros.
/// Replaced macro references are new values and do not inherit the old reference.
fn transfer_module_clone_identities(src: &Map<String, Value>, dst: &Map<String, Value>) {
    fn walk(src: &Value, dst: &Value) {
        match (src, dst) {
            (Value::Array(a), Value::Array(b)) => {
                transfer_module_self(src, dst);
                for (x, y) in a.iter().zip(b.iter()) {
                    walk(x, y);
                }
            }
            (Value::Object(a), Value::Object(b)) => {
                transfer_module_self(src, dst);
                for (k, x) in a.iter() {
                    if let Some(y) = b.get(k) {
                        walk(x, y);
                    }
                }
            }
            _ => {}
        }
    }
    for (k, d) in dst.iter() {
        if let Some(s) = src.get(k) {
            walk(s, d);
            if is_ref_object(d) {
                record_logical_members(d, &ptr_obj_id(d));
            }
        }
    }
}

fn transfer_module_self(src: &Value, dst: &Value) {
    if let Some(id) = mapped_ptr_id(src) {
        remember_obj_id(dst, id);
    }
}

fn attach_module_scope_in_value(
    state: &mut RenderState<'_>,
    module: &Arc<ModuleScope>,
    v: &mut Value,
) {
    crate::stack_guard::grow(|| attach_module_scope_in_value_deep(state, module, v))
}

fn attach_module_scope_in_value_deep(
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
        stack.shadow_caller_local(alias);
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
    transfer_map_identities(&module.values.borrow(), &stack.root);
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
pub(crate) fn bound_macro_ref(
    _env: &Environment,
    state: &RenderState<'_>,
    stack: &CtxStack,
    name: &str,
) -> Option<MacroRef> {
    // A macro declared inside a wrapper macro is a frame local of that wrapper. A caller
    // body is compiled at the `{% call %}` site, so Nunjucks resolves the name there and
    // does not see the wrapper's local macro, even though the wrapper frame is on the stack.
    if !stack.caller_syncs.is_empty() && stack.caller_fn_barriers == 0 {
        if let Some(idx) = stack.binding_frame_index(name) {
            if stack.frame_kinds.get(idx) == Some(&FrameKind::Macro)
                && state.lookup_macro(name).is_some()
            {
                return None;
            }
        }
    }
    stack.get_ref(name).and_then(|v| state.macro_ref(v))
}

/// `true` if `name` is bound to a value that is not a macro reference.
pub(crate) fn bound_to_non_macro(state: &RenderState<'_>, stack: &CtxStack, name: &str) -> bool {
    match stack.get_ref(name) {
        Some(v) => state.macro_ref(v).is_none(),
        None => false,
    }
}

/// Identity of an object or array exported through an imported module namespace.
fn namespace_export_identity(
    env: &Environment,
    state: &RenderState<'_>,
    stack: &CtxStack,
    base: &Expr,
    key: &str,
) -> Option<ObjId> {
    let ns = stored_expr_ref(env, stack, base)?;
    let value = state.module_namespace(ns)?.exports.get(key)?;
    is_ref_object(value).then(|| ptr_obj_id(value))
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
            for (name, e) in surviving_dict_pairs(pairs) {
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
    if matches!(unwrap_group(expr), Expr::GetItem { index, .. } if matches!(index.as_ref(), Expr::Slice { .. })) {
        collect_known_child_paths(value, &mut Vec::new(), &mut children);
    }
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

fn collect_known_child_paths(
    value: &Value,
    path: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, ObjId)>,
) {
    let mut visit = |key: String, child: &Value, path: &mut Vec<String>| {
        path.push(key);
        if let Some(id) = mapped_ptr_id(child) {
            out.push((path.clone(), id));
        }
        collect_known_child_paths(child, path, out);
        path.pop();
    };
    match value {
        Value::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                visit(i.to_string(), child, path);
            }
        }
        Value::Object(o) => {
            for (k, child) in o.iter() {
                visit(k.clone(), child, path);
            }
        }
        _ => {}
    }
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
    write_eval_record!(BRANCH_TAKEN, Branch, expr_key(key_expr), Some(taken));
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
    write_eval_record!(INDEX_KEYS, Index, expr_key(index), Some(key));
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
    write_eval_record!(EXPR_IDS, Identity, expr_key(unwrap_group(e)), Some(id));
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
        Expr::Filter { name, .. } if name == "random" => {
            RANDOM_RESULTS.with(|m| m.borrow().get(&expr_key(e)).cloned())
                .or_else(|| object_identity(env, _state, e, stack).ok())
        }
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
    write_eval_record!(RESULT_META, Meta, expr_key(unwrap_group(e)), Some(meta));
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
