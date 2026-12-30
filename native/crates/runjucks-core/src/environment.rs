//! [`Environment`] holds render options and is the entry point for [`Environment::render_string`].
//!
//! It ties together [`crate::lexer::tokenize`], [`crate::parser::parse`], and [`crate::renderer::render`].

use crate::ast::Node;
use crate::errors::{Result, RunjucksError};
use crate::extension::{
    register_extension_inner, remove_extension_inner, CustomExtensionHandler, ExtensionTagMeta,
};
use crate::globals::{default_globals_map, value_is_callable, RJ_CALLABLE};
use crate::lexer::{LexerOptions, Tags};
use crate::loader::TemplateLoader;
use crate::parser::is_reserved_tag_keyword;
use crate::value::{is_marked_safe, is_undefined_value, undefined_value};
use crate::{lexer, parser, renderer};
use ahash::{AHashMap, AHasher};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::Hasher;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParseSignature {
    trim_blocks: bool,
    lstrip_blocks: bool,
    tags: Option<Tags>,
    /// Sorted `(opening tag, owning extension, end tag)` bindings. The AST bakes in the owning
    /// extension name and whether (and with which end tag) a tag is a block, so comparing only the
    /// tag-name sets would reuse stale parses after a tag moves to another extension or changes
    /// between a simple tag and a block tag.
    extension_bindings: Vec<(String, String, Option<String>)>,
}

impl ParseSignature {
    #[inline]
    fn matches_env(&self, env: &Environment) -> bool {
        self.trim_blocks == env.trim_blocks
            && self.lstrip_blocks == env.lstrip_blocks
            && self.tags == env.tags
            && self.extension_bindings.len() == env.extension_tags.len()
            && self.extension_bindings.iter().all(|(tag, owner, end)| {
                env.extension_tags
                    .get(tag)
                    .is_some_and(|m| m.extension_name == *owner && m.end_tag == *end)
            })
    }
}

struct CachedParse {
    sig: ParseSignature,
    ast: Arc<Node>,
    /// Identity of the loader instance used for this named parse cache entry.
    /// `None` for inline parses.
    loader_id: Option<usize>,
    /// Full source at parse time (validates hash collisions for inline cache; detects loader changes for named cache).
    source: Option<String>,
    /// Prevents address reuse from making a replaced loader appear identical to a cached one.
    loader_owner: Option<std::sync::Weak<dyn TemplateLoader + Send + Sync>>,
}

impl CachedParse {
    fn loader_matches(&self, id: usize) -> bool {
        self.loader_id == Some(id)
            && self
                .loader_owner
                .as_ref()
                .is_none_or(|owner| owner.strong_count() > 0)
    }
}

fn loader_identity(loader: &(dyn TemplateLoader + Send + Sync)) -> usize {
    let ptr = loader as *const (dyn TemplateLoader + Send + Sync);
    ptr as *const () as usize
}

fn hash_source(s: &str) -> u64 {
    let mut h = AHasher::default();
    h.write(s.as_bytes());
    h.finish()
}

/// User-registered filter (Nunjucks `addFilter`). Invoked as `(input, extra_args…)`.
///
/// When a custom filter has the same name as a built-in, the custom filter wins (Nunjucks behavior).
pub type CustomFilter = Arc<dyn Fn(&Value, &[Value]) -> Result<Value> + Send + Sync>;

/// User-registered `is` test (Nunjucks `addTest`). Invoked as `(value, extra_args…) -> bool`.
pub type CustomTest = Arc<dyn Fn(&Value, &[Value]) -> Result<bool> + Send + Sync>;

/// User-registered global **function** (Nunjucks `addGlobal` with a JS function in Node).
///
/// Positional args are passed in order; keyword args are passed as a single trailing object value
/// (Nunjucks keyword-argument convention), represented as `[(String, Value)]` before marshalling.
pub type CustomGlobalFn = Arc<dyn Fn(&[Value], &[(String, Value)]) -> Result<Value> + Send + Sync>;

/// Async variant of [`CustomFilter`]. Returns a boxed future.
#[cfg(feature = "async")]
pub type AsyncCustomFilter = Arc<
    dyn Fn(
            &Value,
            &[Value],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>
        + Send
        + Sync,
>;

/// Async variant of [`CustomGlobalFn`]. Returns a boxed future.
#[cfg(feature = "async")]
pub type AsyncCustomGlobalFn = Arc<
    dyn Fn(
            &[Value],
            &[(String, Value)],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>
        + Send
        + Sync,
>;

/// Introspection-only descriptor for a registered extension (Nunjucks `getExtension` analog).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDescriptor {
    pub name: String,
    pub tags: Vec<String>,
    pub blocks: HashMap<String, String>,
    /// Per-extension autoescape flag (Nunjucks `ext.autoescape`). Defaults to `true`; when `false`,
    /// output of this extension's tags is never HTML-escaped, even if [`Environment::autoescape`] is on.
    pub autoescape: bool,
}

/// Configuration and entry point for rendering templates.
///
/// # Fields
///
/// - **`autoescape`**: When `true` (the default), HTML-escapes string output from variable tags via
///   [`crate::filters::escape_html`].
/// - **`dev`**: Reserved for developer-mode behavior (e.g. richer errors); currently unused in the renderer.
/// - **`throw_on_undefined`**: When `true`, unbound variables are errors instead of the internal undefined sentinel.
/// - **`loader`**: Optional [`TemplateLoader`] for [`Environment::render_template`], `{% include %}`, `{% import %}`, `{% from %}`, and `{% extends %}`.
///
/// # Default
///
/// [`Environment::default`] sets `autoescape = true`, `dev = false`, and `loader = None`.
///
/// # Examples
///
/// ```
/// use runjucks_core::Environment;
/// use serde_json::json;
///
/// let mut env = Environment::default();
/// env.autoescape = false;
/// let out = env.render_string("<{{ x }}>".into(), json!({ "x": "b" })).unwrap();
/// assert_eq!(out, "<b>");
/// ```
#[derive(Clone)]
pub struct Environment {
    /// When true, variable output is passed through [`crate::filters::escape_html`].
    pub autoescape: bool,
    /// Developer mode flag (reserved).
    pub dev: bool,
    /// Resolves template names for [`Environment::render_template`], `include`, and `extends`.
    pub loader: Option<Arc<dyn TemplateLoader + Send + Sync>>,
    /// Nunjucks-style globals: used when a name is not bound in the template context (context wins if the key exists, including `null`).
    pub globals: HashMap<String, Value>,
    /// When true, an unbound variable name (not in context or globals) is a render error instead of [`crate::value::undefined_value`].
    pub throw_on_undefined: bool,
    /// When set, [`crate::filters::apply_builtin`] `random` uses this seed for reproducible output (conformance / tests).
    pub random_seed: Option<u64>,
    /// When true, the first newline after a block tag (`{% … %}`) is automatically removed (Nunjucks `trimBlocks`).
    pub trim_blocks: bool,
    /// When true, leading whitespace/tabs on a line before a block tag or comment are stripped (Nunjucks `lstripBlocks`).
    pub lstrip_blocks: bool,
    /// Custom delimiter strings (Nunjucks `tags` key in `configure`). `None` uses default delimiters.
    pub tags: Option<Tags>,
    pub(crate) custom_filters: HashMap<String, CustomFilter>,
    pub(crate) preserve_callback_utf16: bool,
    pub(crate) custom_tests: HashMap<String, CustomTest>,
    /// Nunjucks `addGlobal` with a callable (Node: JS function; tests: [`Environment::add_global_callable`]).
    pub(crate) custom_globals: HashMap<String, CustomGlobalFn>,
    /// Custom tag names → extension metadata (see [`Environment::register_extension`]).
    pub(crate) extension_tags: HashMap<String, ExtensionTagMeta>,
    pub(crate) extension_closing_tag_names: HashSet<String>,
    pub(crate) custom_extensions: HashMap<String, CustomExtensionHandler>,
    /// Extension name → per-extension autoescape flag. Missing entries mean `true` (Nunjucks default).
    pub(crate) extension_autoescape: HashMap<String, bool>,
    inline_parse_cache: Arc<Mutex<AHashMap<u64, CachedParse>>>,
    named_parse_cache: Arc<Mutex<AHashMap<String, CachedParse>>>,
    #[cfg(feature = "async")]
    pub(crate) async_custom_filters: HashMap<String, AsyncCustomFilter>,
    #[cfg(feature = "async")]
    pub(crate) async_custom_globals: HashMap<String, AsyncCustomGlobalFn>,
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Environment")
            .field("autoescape", &self.autoescape)
            .field("dev", &self.dev)
            .field("loader", &self.loader.is_some())
            .field("globals_len", &self.globals.len())
            .field("custom_filters_len", &self.custom_filters.len())
            .field("custom_tests_len", &self.custom_tests.len())
            .field("custom_globals_len", &self.custom_globals.len())
            .field("extension_tags_len", &self.extension_tags.len())
            .field("throw_on_undefined", &self.throw_on_undefined)
            .field("random_seed", &self.random_seed)
            .finish()
    }
}

fn is_truthy_value(v: &Value) -> bool {
    if is_undefined_value(v) {
        return false;
    }
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) => true,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) => true,
        Value::Object(_) => match crate::value::nonfinite_kind(v) {
            Some(crate::value::NonFinite::Nan) => false,
            _ => true,
        },
    }
}

fn relational_ordering(value: &Value, other: &Value) -> Option<std::cmp::Ordering> {
    use crate::ast::CompareOp;
    if crate::render_common::compare_values(value, CompareOp::Lt, other) {
        Some(std::cmp::Ordering::Less)
    } else if crate::render_common::compare_values(value, CompareOp::Gt, other) {
        Some(std::cmp::Ordering::Greater)
    } else if crate::render_common::compare_values(value, CompareOp::Le, other) {
        Some(std::cmp::Ordering::Equal)
    } else {
        None
    }
}

fn is_test_gt(value: &Value, arg_vals: &[Value]) -> bool {
    let Some(other) = arg_vals.first() else {
        return false;
    };
    relational_ordering(value, other)
        .map(|o| o == std::cmp::Ordering::Greater)
        .unwrap_or(false)
}

fn is_test_ge(value: &Value, arg_vals: &[Value]) -> bool {
    let Some(other) = arg_vals.first() else {
        return false;
    };
    relational_ordering(value, other)
        .map(|o| o == std::cmp::Ordering::Greater || o == std::cmp::Ordering::Equal)
        .unwrap_or(false)
}

fn is_test_lt(value: &Value, arg_vals: &[Value]) -> bool {
    let Some(other) = arg_vals.first() else {
        return false;
    };
    relational_ordering(value, other)
        .map(|o| o == std::cmp::Ordering::Less)
        .unwrap_or(false)
}

fn is_test_le(value: &Value, arg_vals: &[Value]) -> bool {
    let Some(other) = arg_vals.first() else {
        return false;
    };
    relational_ordering(value, other)
        .map(|o| o == std::cmp::Ordering::Less || o == std::cmp::Ordering::Equal)
        .unwrap_or(false)
}

/// Strings and SafeStrings expose `toLowerCase` / `toUpperCase`; other values throw in Nunjucks.
fn string_for_case_test(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn is_test_iterable(v: &Value) -> bool {
    match v {
        Value::String(_) | Value::Array(_) => true,
        Value::Object(_) if is_marked_safe(v) => true,
        _ => false,
    }
}

fn is_test_mapping(v: &Value) -> bool {
    if is_undefined_value(v) || crate::value::nonfinite_kind(v).is_some() {
        return false;
    }
    // Built-in global functions ('range', 'cycler', 'joiner'), registered callable globals and
    // joiner instances are JavaScript functions, and 'typeof fn === "object"' is false.
    if crate::globals::value_is_callable(v) {
        return false;
    }
    matches!(v, Value::Object(_))
}

/// Nunjucks `equalto` / `sameas` (`===`): same template variable binding is always true; two object
/// or array **values** from distinct bindings are never equal (reference semantics); primitives use
/// JSON equality. Used from templates and from `select` / `reject` (always `same_binding: false`).
pub(crate) fn equalto_sameas_pair(
    left: &Value,
    right: &Value,
    same_template_variable: bool,
) -> bool {
    if same_template_variable {
        return true;
    }
    match (left, right) {
        (Value::Object(_), Value::Object(_)) | (Value::Array(_), Value::Array(_)) => false,
        _ => left == right,
    }
}

impl Default for Environment {
    /// Returns an environment with `autoescape = true` and `dev = false`.
    fn default() -> Self {
        Self {
            autoescape: true,
            dev: false,
            loader: None,
            globals: default_globals_map(),
            throw_on_undefined: false,
            random_seed: None,
            trim_blocks: false,
            lstrip_blocks: false,
            tags: None,
            custom_filters: HashMap::new(),
            preserve_callback_utf16: false,
            custom_tests: HashMap::new(),
            custom_globals: HashMap::new(),
            extension_tags: HashMap::new(),
            extension_closing_tag_names: HashSet::new(),
            custom_extensions: HashMap::new(),
            extension_autoescape: HashMap::new(),
            inline_parse_cache: Arc::new(Mutex::new(AHashMap::new())),
            named_parse_cache: Arc::new(Mutex::new(AHashMap::new())),
            #[cfg(feature = "async")]
            async_custom_filters: HashMap::new(),
            #[cfg(feature = "async")]
            async_custom_globals: HashMap::new(),
        }
    }
}

impl Environment {
    /// Retain unpaired UTF-16 units for host bindings that support JavaScript strings.
    #[doc(hidden)]
    pub fn enable_utf16_callbacks(&mut self) {
        self.preserve_callback_utf16 = true;
    }

    pub(crate) fn callback_value(&self, v: Value) -> Value {
        if self.preserve_callback_utf16 {
            crate::value::preserve_custom_filter_value(v)
        } else {
            crate::value::decode_callback_preserving_safe(v)
        }
    }

    pub(crate) fn callback_extension_context(&self, ctx: Map<String, Value>) -> Value {
        if !self.preserve_callback_utf16 {
            return crate::value::decode_extension_context(ctx);
        }
        fn retain(original: &Value, decoded: &mut Value) {
            if crate::value::has_unpaired_surrogates(original) {
                *decoded = original.clone();
                return;
            }
            match (original, decoded) {
                (Value::Array(a), Value::Array(b)) => {
                    for (x, y) in a.iter().zip(b.iter_mut()) {
                        retain(x, y);
                    }
                }
                (Value::Object(a), Value::Object(b)) => {
                    for (k, x) in a {
                        if let Some(y) = b.get_mut(k) {
                            retain(x, y);
                        }
                    }
                }
                _ => {}
            }
        }
        let affected = ctx.values().any(crate::value::contains_internal_encoding);
        if !affected {
            return crate::value::decode_extension_context(ctx);
        }
        let original = Value::Object(ctx.clone());
        let mut decoded = crate::value::decode_extension_context(ctx);
        retain(&original, &mut decoded);
        decoded
    }

    pub(crate) fn callback_global_args(
        &self,
        args: Vec<Value>,
        kwargs: Vec<(String, Value)>,
    ) -> (Vec<Value>, Vec<(String, Value)>) {
        (
            args.into_iter().map(|v| self.callback_value(v)).collect(),
            kwargs
                .into_iter()
                .map(|(k, v)| (k, self.callback_value(v)))
                .collect(),
        )
    }

    fn current_parse_signature(&self) -> ParseSignature {
        let mut bindings: Vec<_> = self
            .extension_tags
            .iter()
            .map(|(tag, meta)| {
                (
                    tag.clone(),
                    meta.extension_name.clone(),
                    meta.end_tag.clone(),
                )
            })
            .collect();
        bindings.sort();
        ParseSignature {
            trim_blocks: self.trim_blocks,
            lstrip_blocks: self.lstrip_blocks,
            tags: self.tags.clone(),
            extension_bindings: bindings,
        }
    }

    fn parse_source_to_ast(&self, src: &str) -> Result<Node> {
        let tokens = lexer::tokenize_with_options(src, self.lexer_options())?;
        parser::parse_with_env(
            &tokens,
            &self.extension_tags,
            &self.extension_closing_tag_names,
        )
        .map_err(|e| locate_in_source(e, src, &tokens, self.lexer_options()))
    }

    /// If `ast` is a pure static template (empty or a single `Node::Text`), returns its literal text.
    #[inline]
    pub fn static_template_text(ast: &Node) -> Option<&str> {
        match ast {
            Node::Root(nodes) if nodes.is_empty() => Some(""),
            Node::Root(nodes) if nodes.len() == 1 => match &nodes[0] {
                Node::Text(s) => Some(s.as_ref()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Parses template source using the inline parse cache (hash of source + parse signature).
    pub fn parse_or_cached_inline(&self, src: &str) -> Result<Arc<Node>> {
        let key = hash_source(src);
        {
            let cache = self.inline_parse_cache.lock().unwrap();
            if let Some(c) = cache.get(&key) {
                if c.sig.matches_env(self) && c.source.as_deref() == Some(src) {
                    return Ok(Arc::clone(&c.ast));
                }
            }
        }
        let sig = self.current_parse_signature();
        let node = self.parse_source_to_ast(src)?;
        let arc = Arc::new(node);
        let mut cache = self.inline_parse_cache.lock().unwrap();
        cache.insert(
            key,
            CachedParse {
                sig,
                ast: Arc::clone(&arc),
                loader_id: None,
                source: Some(src.to_string()),
                loader_owner: None,
            },
        );
        Ok(arc)
    }

    /// Loads and parses a named template using the configured loader and named parse cache.
    pub fn load_named_ast(&self, name: &str) -> Result<Arc<Node>> {
        let loader = self
            .loader
            .as_ref()
            .ok_or_else(|| RunjucksError::new("no template loader configured"))?;
        self.load_and_parse_named(name, loader.as_ref())
    }

    /// Loads a template by name and returns a parsed AST, using the named parse cache when the loader supplies a [`TemplateLoader::cache_key`].
    pub(crate) fn load_and_parse_named(
        &self,
        name: &str,
        loader: &(dyn TemplateLoader + Send + Sync),
    ) -> Result<Arc<Node>> {
        self.load_and_parse_named_inner(name, loader)
            .map_err(|e| with_template_name(name, e))
    }

    fn load_and_parse_named_inner(
        &self,
        name: &str,
        loader: &(dyn TemplateLoader + Send + Sync),
    ) -> Result<Arc<Node>> {
        if loader.cache_keys_are_stable() {
            let loader_id = loader_identity(loader);
            if let Some(key) = loader.cache_key_cow(name) {
                let cache = self.named_parse_cache.lock().unwrap();
                if let Some(c) = cache.get(key.as_ref()) {
                    if c.loader_matches(loader_id) && c.sig.matches_env(self) {
                        return Ok(Arc::clone(&c.ast));
                    }
                }
                drop(cache);
                let src = loader.load(name)?;
                let sig = self.current_parse_signature();
                let key_after_load = loader.cache_key_cow(name).map(Cow::into_owned);
                return self.parse_with_named_cache_precomputed(
                    key_after_load,
                    sig,
                    loader_id,
                    &src,
                );
            }
        }
        let src = loader.load(name)?;
        self.parse_with_named_cache(name, loader, &src)
    }

    fn parse_with_named_cache(
        &self,
        name: &str,
        loader: &(dyn TemplateLoader + Send + Sync),
        src: &str,
    ) -> Result<Arc<Node>> {
        let sig = self.current_parse_signature();
        let loader_id = loader_identity(loader);
        let key = loader.cache_key_cow(name).map(Cow::into_owned);
        self.parse_with_named_cache_precomputed(key, sig, loader_id, src)
    }

    fn parse_with_named_cache_precomputed(
        &self,
        key: Option<String>,
        sig: ParseSignature,
        loader_id: usize,
        src: &str,
    ) -> Result<Arc<Node>> {
        if let Some(key) = key {
            {
                let cache = self.named_parse_cache.lock().unwrap();
                if let Some(c) = cache.get(key.as_str()) {
                    if c.sig == sig
                        && c.loader_matches(loader_id)
                        && c.source.as_deref() == Some(src)
                    {
                        return Ok(Arc::clone(&c.ast));
                    }
                }
            }
            let node = self.parse_source_to_ast(src)?;
            let arc = Arc::new(node);
            let mut cache = self.named_parse_cache.lock().unwrap();
            cache.insert(
                key,
                CachedParse {
                    sig,
                    ast: Arc::clone(&arc),
                    loader_id: Some(loader_id),
                    source: Some(src.to_string()),
                    loader_owner: self
                        .loader
                        .as_ref()
                        .filter(|l| loader_identity(l.as_ref()) == loader_id)
                        .map(Arc::downgrade),
                },
            );
            return Ok(arc);
        }
        let node = self.parse_source_to_ast(src)?;
        Ok(Arc::new(node))
    }

    /// Clears the named-template parse cache (e.g. after replacing the template loader).
    pub fn clear_named_parse_cache(&self) {
        self.named_parse_cache.lock().unwrap().clear();
    }

    /// Clears **all** parse caches: named templates ([`load_and_parse_named`]) and inline
    /// [`parse_or_cached_inline`] entries (Nunjucks `Environment#invalidateCache` analog).
    pub fn invalidate_cache(&self) {
        self.named_parse_cache.lock().unwrap().clear();
        self.inline_parse_cache.lock().unwrap().clear();
    }

    /// Renders a parsed AST without lexing/parsing (caller must use the same environment configuration as when the AST was produced).
    pub fn render_parsed(&self, ast: &Node, context: Value) -> Result<String> {
        if let Some(text) = Self::static_template_text(ast) {
            return Ok(text.to_owned());
        }
        let root = match context {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let mut stack = renderer::CtxStack::from_root(root);
        let loader = self.loader.as_ref().map(|arc| arc.as_ref());
        renderer::render(self, loader, ast, &mut stack)
    }

    /// Renders a parsed inline template whose explicit path anchors relative references and errors.
    pub fn render_parsed_with_path(
        &self,
        ast: &Node,
        context: Value,
        path: Option<&str>,
    ) -> Result<String> {
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            return self.render_parsed(ast, context);
        };
        if let Some(text) = Self::static_template_text(ast) {
            return Ok(text.to_owned());
        }
        let root = match context {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let mut stack = renderer::CtxStack::from_root(root);
        let loader = self.loader.as_ref().map(|arc| arc.as_ref());
        let mut state = renderer::RenderState::new(loader, self.random_seed);
        state.set_root_template(path);
        // An inline template is separate from any loaded file at the same path.
        state.inline_root = true;
        let scanned = match loader {
            Some(loader) => renderer::scan_literal_extends_graph(self, &mut state, ast, loader),
            None => Ok(()),
        };
        let out = scanned
            .and_then(|()| renderer::render_entry(self, &mut state, ast, &mut stack))
            .map_err(|e| with_render_template_name(&state.stack, path, e));
        state.clear_root_template();
        out.map(crate::value::decode_surrogate_markers)
    }

    /// Asynchronously renders a parsed template, optionally anchored to an explicit path.
    #[cfg(feature = "async")]
    pub async fn render_parsed_async(
        &self,
        ast: &Node,
        context: Value,
        path: Option<&str>,
    ) -> Result<String> {
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            return crate::async_renderer::render_async(self, ast, context).await;
        };
        let root = match context {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let mut stack = renderer::CtxStack::from_root(root);
        let loader = self.loader.as_ref().map(|arc| arc.as_ref());
        let mut state = renderer::RenderState::new(loader, self.random_seed);
        state.set_root_template(path);
        state.inline_root = true;
        async {
            if let Some(loader) = loader {
                renderer::scan_literal_extends_graph(self, &mut state, ast, loader)?;
            }
            crate::async_renderer::entry::render_entry_async(self, &mut state, ast, &mut stack)
                .await
        }
        .await
        .map_err(|e| with_render_template_name(&state.stack, path, e))
        .map(crate::value::decode_surrogate_markers)
    }

    /// Registers or replaces a global value (Nunjucks `addGlobal`). Names still lose to template context keys with the same name.
    ///
    /// Replacing a global with a JSON value clears any registered [`Environment::add_global_callable`] for that name.
    pub fn add_global(&mut self, name: impl Into<String>, value: Value) -> &mut Self {
        let name = name.into();
        self.custom_globals.remove(&name);
        self.globals.insert(name, value);
        self
    }

    /// Registers a global **function** implemented in Rust (tests / embedders). Node callers use NAPI `addGlobal` with a JS function.
    ///
    /// The template sees a [`crate::globals::RJ_CALLABLE`] marker for `is callable` / variable resolution; invocation uses `f`.
    pub fn add_global_callable(&mut self, name: impl Into<String>, f: CustomGlobalFn) -> &mut Self {
        let name = name.into();
        let mut m = Map::new();
        m.insert(RJ_CALLABLE.to_string(), Value::Bool(true));
        self.globals.insert(name.clone(), Value::Object(m));
        self.custom_globals.insert(name, f);
        self
    }

    /// Registers or replaces a custom filter (Nunjucks `addFilter`). Overrides a built-in with the same name.
    pub fn add_filter(&mut self, name: impl Into<String>, filter: CustomFilter) -> &mut Self {
        self.custom_filters.insert(name.into(), filter);
        self
    }

    /// Registers or replaces a custom `is` test (Nunjucks `addTest`). Used by `x is name` and by `select` / `reject`.
    pub fn add_test(&mut self, name: impl Into<String>, test: CustomTest) -> &mut Self {
        self.custom_tests.insert(name.into(), test);
        self
    }

    /// Registers a custom tag extension (Nunjucks `addExtension`): `tag_specs` lists `(opening_tag, optional_end_tag)`.
    ///
    /// The extension's output is HTML-escaped whenever [`Environment::autoescape`] is on (Nunjucks
    /// default `ext.autoescape = true`). Use [`Environment::register_extension_with_autoescape`] to opt out.
    /// Re-registering an existing name resets its per-extension flag to `true`.
    pub fn register_extension(
        &mut self,
        extension_name: impl Into<String>,
        tag_specs: Vec<(String, Option<String>)>,
        handler: CustomExtensionHandler,
    ) -> Result<()> {
        self.register_extension_with_autoescape(extension_name, tag_specs, handler, true)
    }

    /// Like [`Environment::register_extension`], with an explicit per-extension autoescape flag
    /// (Nunjucks `ext.autoescape`). When `autoescape` is `false`, output produced by this extension's
    /// tags is emitted verbatim regardless of [`Environment::autoescape`] — matching Nunjucks'
    /// `suppressValue(result, ext.autoescape && env.opts.autoescape)`.
    pub fn register_extension_with_autoescape(
        &mut self,
        extension_name: impl Into<String>,
        tag_specs: Vec<(String, Option<String>)>,
        handler: CustomExtensionHandler,
        autoescape: bool,
    ) -> Result<()> {
        let extension_name = extension_name.into();
        let key = extension_name.clone();
        register_extension_inner(
            &mut self.extension_tags,
            &mut self.extension_closing_tag_names,
            &mut self.custom_extensions,
            extension_name,
            tag_specs,
            handler,
            is_reserved_tag_keyword,
        )?;
        self.extension_autoescape.insert(key, autoescape);
        Ok(())
    }

    /// Returns the per-extension autoescape flag for a registered extension (Nunjucks `ext.autoescape`),
    /// or `None` if no extension with this name is registered.
    pub fn extension_autoescape(&self, name: &str) -> Option<bool> {
        if !self.custom_extensions.contains_key(name) {
            return None;
        }
        Some(self.extension_autoescape.get(name).copied().unwrap_or(true))
    }

    /// Whether output of the extension named `name` should be HTML-escaped:
    /// `self.autoescape && ext.autoescape` (Nunjucks `compileCallExtension`).
    #[inline]
    pub(crate) fn should_escape_extension_output(&self, name: &str) -> bool {
        self.autoescape && self.extension_autoescape.get(name).copied().unwrap_or(true)
    }

    /// Returns whether a custom extension with this name is registered (Nunjucks `hasExtension`).
    pub fn has_extension(&self, name: &str) -> bool {
        self.custom_extensions.contains_key(name)
    }

    /// Returns metadata for a registered extension name without exposing the internal handler.
    pub fn get_extension_descriptor(&self, name: &str) -> Option<ExtensionDescriptor> {
        if !self.custom_extensions.contains_key(name) {
            return None;
        }
        let mut tags = Vec::new();
        let mut blocks = HashMap::new();
        for (tag, meta) in &self.extension_tags {
            if meta.extension_name == name {
                tags.push(tag.clone());
                if let Some(end) = &meta.end_tag {
                    blocks.insert(tag.clone(), end.clone());
                }
            }
        }
        tags.sort();
        Some(ExtensionDescriptor {
            name: name.to_string(),
            tags,
            blocks,
            autoescape: self.extension_autoescape.get(name).copied().unwrap_or(true),
        })
    }

    /// Unregisters a custom extension by name (Nunjucks `removeExtension`). Returns `true` if it existed.
    pub fn remove_extension(&mut self, name: &str) -> bool {
        self.extension_autoescape.remove(name);
        remove_extension_inner(
            &mut self.extension_tags,
            &mut self.extension_closing_tag_names,
            &mut self.custom_extensions,
            name,
        )
    }

    /// Lexes and parses `src` with this environment’s extension tags (for eager-compile validation).
    pub fn validate_lex_parse(&self, src: &str) -> Result<()> {
        let tokens = lexer::tokenize_with_options(src, self.lexer_options())
            .map_err(|e| locate_in_source(e, src, &[], self.lexer_options()))?;
        let _ = parser::parse_with_env(
            &tokens,
            &self.extension_tags,
            &self.extension_closing_tag_names,
        )
        .map_err(|e| locate_in_source(e, src, &tokens, self.lexer_options()))?;
        Ok(())
    }

    pub(crate) fn eval_user_is_test(
        &self,
        name: &str,
        value: &Value,
        args: &[Value],
    ) -> Result<bool> {
        match self.custom_tests.get(name) {
            Some(t) => t(value, args),
            None => Err(RunjucksError::new(format!("unknown test: `{name}`"))),
        }
    }

    /// Built-in and user-registered `is` tests (`x is name`, `select` / `reject`). Argument values are already evaluated.
    pub(crate) fn apply_is_test(
        &self,
        test_name: &str,
        value: &Value,
        arg_vals: &[Value],
    ) -> Result<bool> {
        use serde_json::Value;
        fn internal(v: &Value) -> bool {
            crate::value::encoded_output_of(v).is_some()
                || crate::value::surrogate_unit_of(v).is_some()
        }
        fn normalize(v: &Value) -> Value {
            if internal(v) {
                let decoded = crate::value::decoded_surrogate_string(v).unwrap_or_default();
                if is_marked_safe(v) {
                    crate::value::mark_safe(decoded)
                } else {
                    Value::String(decoded)
                }
            } else {
                v.clone()
            }
        }
        let is_primitive = |v: &Value| {
            v.is_string()
                || crate::value::surrogate_unit_of(v).is_some()
                || (crate::value::encoded_output_of(v).is_some() && !is_marked_safe(v))
        };
        if self.custom_tests.contains_key(test_name)
            && !matches!(
                test_name,
                "null" | "none" | "undefined" | "escaped" | "falsy" | "truthy" | "number"
                    | "string" | "lower" | "upper" | "callable" | "defined" | "odd" | "even"
                    | "divisibleby" | "greaterthan" | "gt" | "lessthan" | "lt" | "ge" | "le"
                    | "iterable" | "mapping"
            )
            && (crate::value::contains_internal_encoding(value)
                || arg_vals
                    .iter()
                    .any(crate::value::contains_internal_encoding))
        {
            let decoded = self.callback_value(value.clone());
            let args: Vec<Value> = arg_vals
                .iter()
                .cloned()
                .map(|v| self.callback_value(v))
                .collect();
            return self.eval_user_is_test(test_name, &decoded, &args);
        }
        let affected = internal(value) || arg_vals.iter().any(internal);
        if !affected {
            return self.apply_is_test_normalized(test_name, value, arg_vals);
        }
        match test_name {
            "equalto" | "eq" | "sameas" => {
                return Ok(match arg_vals.first() {
                    Some(a) if is_primitive(value) || (is_primitive(a) && internal(a)) => {
                        is_primitive(value)
                            && is_primitive(a)
                            && crate::value::filter_utf16(value) == crate::value::filter_utf16(a)
                    }
                    Some(a) => equalto_sameas_pair(&normalize(value), &normalize(a), false),
                    None => false,
                });
            }
            "ne" => {
                return Ok(match arg_vals.first() {
                    Some(a)
                        if crate::value::has_unpaired_surrogates(value)
                            || crate::value::has_unpaired_surrogates(a) =>
                    {
                        !(is_primitive(value)
                            && is_primitive(a)
                            && crate::value::filter_utf16(value) == crate::value::filter_utf16(a))
                    }
                    Some(a) => !crate::render_common::js_strict_eq(&normalize(value), &normalize(a)),
                    None => !is_undefined_value(value),
                });
            }
            _ => {}
        }
        if self.custom_tests.contains_key(test_name)
            && !matches!(
                test_name,
                "null" | "none" | "undefined" | "escaped" | "falsy" | "truthy" | "number"
                    | "string" | "lower" | "upper" | "callable" | "defined" | "odd" | "even"
                    | "divisibleby" | "greaterthan" | "gt" | "lessthan" | "lt" | "ge" | "le"
                    | "iterable" | "mapping"
            )
        {
            let decoded = self.callback_value(value.clone());
            let args: Vec<Value> = arg_vals
                .iter()
                .cloned()
                .map(|v| self.callback_value(v))
                .collect();
            return self.eval_user_is_test(test_name, &decoded, &args);
        }
        if matches!(
            test_name,
            "greaterthan" | "gt" | "lessthan" | "lt" | "ge" | "le"
        ) && (crate::value::has_unpaired_surrogates(value)
            || arg_vals
                .iter()
                .any(|a| crate::value::has_unpaired_surrogates(a)
                    || (a.is_array() && crate::value::contains_internal_encoding(a))))
        {
            let preserve = |v: &Value| {
                if crate::value::has_unpaired_surrogates(v)
                    || (v.is_array() && crate::value::contains_internal_encoding(v))
                {
                    v.clone()
                } else {
                    normalize(v)
                }
            };
            let args: Vec<Value> = arg_vals.iter().map(preserve).collect();
            return self.apply_is_test_normalized(test_name, &preserve(value), &args);
        }
        let value = normalize(value);
        let args: Vec<Value> = arg_vals.iter().map(normalize).collect();
        self.apply_is_test_normalized(test_name, &value, &args)
    }

    fn apply_is_test_normalized(
        &self,
        test_name: &str,
        value: &serde_json::Value,
        arg_vals: &[serde_json::Value],
    ) -> Result<bool> {
        match test_name {
            "equalto" | "eq" | "sameas" => Ok(match arg_vals.first() {
                Some(a) => equalto_sameas_pair(value, a, false),
                // Missing argument is 'undefined' in JavaScript.
                None => crate::value::is_undefined_value(value),
            }),
            "null" | "none" => Ok(value.is_null()),
            "undefined" => Ok(is_undefined_value(value)),
            "escaped" => Ok(is_marked_safe(value)),
            "falsy" => Ok(!is_truthy_value(value)),
            "truthy" => Ok(is_truthy_value(value)),
            "number" => Ok(value.is_number() || crate::value::nonfinite_kind(value).is_some()),
            "string" => Ok(value.is_string()),
            "lower" => {
                if is_marked_safe(value) {
                    return Ok(false);
                }
                let Some(s) = string_for_case_test(value) else {
                    return Err(RunjucksError::new("`lower` test expects a string"));
                };
                Ok(s.to_lowercase() == s)
            }
            "upper" => {
                if is_marked_safe(value) {
                    return Ok(false);
                }
                let Some(s) = string_for_case_test(value) else {
                    return Err(RunjucksError::new("`upper` test expects a string"));
                };
                Ok(s.to_uppercase() == s)
            }
            "callable" => Ok(value_is_callable(value)),
            "defined" => Ok(!is_undefined_value(value)),
            "odd" => {
                let x = crate::render_common::js_to_number(value);
                Ok(x % 2.0 == 1.0)
            }
            "even" => {
                let x = crate::render_common::js_to_number(value);
                Ok(x % 2.0 == 0.0)
            }
            "divisibleby" => {
                let denom = arg_vals
                    .first()
                    .map(crate::render_common::js_to_number)
                    .unwrap_or(f64::NAN);
                let n = crate::render_common::js_to_number(value);
                Ok(n % denom == 0.0)
            }
            "greaterthan" | "gt" => Ok(is_test_gt(value, arg_vals)),
            "lessthan" | "lt" => Ok(is_test_lt(value, arg_vals)),
            "ge" => Ok(is_test_ge(value, arg_vals)),
            "le" => Ok(is_test_le(value, arg_vals)),
            "ne" => Ok(match arg_vals.first() {
                Some(a) => !crate::render_common::js_strict_eq(value, a),
                None => !is_undefined_value(value),
            }),
            "iterable" => {
                // Nunjucks: 'Symbol.iterator in Object(value)'. Only null / undefined throw;
                // numbers (including NaN / Infinity), booleans and functions are not iterable.
                if crate::value::nonfinite_kind(value).is_some()
                    || crate::globals::value_is_callable(value)
                {
                    return Ok(false);
                }
                if value.is_null() || crate::value::is_undefined_value(value) {
                    // Nunjucks: `Symbol.iterator in null` throws.
                    return Err(crate::errors::RunjucksError::new(
                        "`iterable` test: cannot convert value to object",
                    ));
                }
                Ok(is_test_iterable(value))
            }
            "mapping" => Ok(is_test_mapping(value)),
            _ => self.eval_user_is_test(test_name, value, arg_vals),
        }
    }

    /// Resolves a name: template context first (any frame), then [`Environment::globals`].
    ///
    /// Unbound names yield [`crate::value::undefined_value`] unless [`Environment::throw_on_undefined`] is set.
    ///
    /// Borrows context/globals when possible to avoid cloning on hot paths (see [`Self::resolve_variable`]).
    pub fn resolve_variable_ref<'a>(
        &'a self,
        stack: &'a renderer::CtxStack,
        name: &str,
    ) -> Result<Cow<'a, Value>> {
        if !stack.loop_stack.is_empty() && name == "loop" {
            if let Some(v) = stack.materialize_active_loop() {
                return Ok(Cow::Owned(v));
            }
        }
        if let Some(v) = stack.get_ref(name) {
            Ok(Cow::Borrowed(v))
        } else if let Some(v) = self.globals.get(name) {
            Ok(Cow::Borrowed(v))
        } else if let Some(v) = crate::globals::jinja_compat_value(name) {
            Ok(Cow::Borrowed(v))
        } else {
            Ok(Cow::Owned(undefined_value()))
        }
    }

    /// Unbound names yield [`crate::value::undefined_value`] unless [`Environment::throw_on_undefined`] is set.
    pub fn resolve_variable(&self, stack: &renderer::CtxStack, name: &str) -> Result<Value> {
        self.resolve_variable_ref(stack, name)
            .map(|c| c.into_owned())
    }

    /// Returns the [`LexerOptions`] derived from this environment's configuration.
    pub fn lexer_options(&self) -> LexerOptions {
        LexerOptions {
            trim_blocks: self.trim_blocks,
            lstrip_blocks: self.lstrip_blocks,
            tags: self.tags.clone(),
        }
    }

    /// Lexes `template`, parses it to an AST, and renders it with `context`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::errors::RunjucksError`] when:
    ///
    /// - The [`crate::lexer`] finds malformed delimiters (e.g. unclosed `{{`).
    /// - The [`crate::parser`] hits unsupported tag syntax.
    /// - Rendering fails (currently rare; lookup errors use Nunjucks-style defaults).
    ///
    /// # Examples
    ///
    /// ```
    /// use runjucks_core::Environment;
    /// use serde_json::json;
    ///
    /// let env = Environment::default();
    /// let html = env
    ///     .render_string("{{ msg }}".into(), json!({ "msg": "<ok>" }))
    ///     .unwrap();
    /// assert_eq!(html, "&lt;ok&gt;");
    /// ```
    pub fn render_string(&self, template: String, context: Value) -> Result<String> {
        let ast = self.parse_or_cached_inline(&template)?;
        self.render_parsed(ast.as_ref(), context)
    }

    /// Renders a named template using the configured [`TemplateLoader`].
    ///
    /// Supports `{% extends %}`, `{% include %}`, `{% import %}`, `{% from %}`, and `{% macro %}` across files.
    /// Renders a pre-loaded named template AST using the configured [`TemplateLoader`].
    pub fn render_loaded_template(&self, name: &str, ast: &Node, context: Value) -> Result<String> {
        if let Some(text) = Self::static_template_text(ast) {
            return Ok(text.to_owned());
        }
        let loader = self
            .loader
            .as_ref()
            .ok_or_else(|| RunjucksError::new("no template loader configured"))?;
        let root = match context {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let mut stack = renderer::CtxStack::from_root(root);
        let mut state = renderer::RenderState::new(Some(loader.as_ref()), self.random_seed);
        state.set_root_template(name);
        state.note_loaded_template(name);
        let out = renderer::scan_literal_extends_graph(self, &mut state, ast, loader.as_ref())
            .and_then(|()| renderer::render_entry(self, &mut state, ast, &mut stack))
            .map_err(|e| with_render_template_name(&state.stack, name, e));
        state.clear_root_template();
        out.map(crate::value::decode_surrogate_markers)
    }

    pub fn render_template(&self, name: &str, context: Value) -> Result<String> {
        let ast = self.load_named_ast(name)?;
        self.render_loaded_template(name, ast.as_ref(), context)
    }

    /// Registers an async filter. Called as `(input, args…) → Promise<Value>`.
    #[cfg(feature = "async")]
    pub fn add_async_filter(&mut self, name: String, filter: AsyncCustomFilter) -> &mut Self {
        self.async_custom_filters.insert(name, filter);
        self
    }

    /// Registers an async global function. Called as `(positional_args…, kwargs) → Promise<Value>`.
    #[cfg(feature = "async")]
    pub fn add_async_global_callable(&mut self, name: String, f: AsyncCustomGlobalFn) -> &mut Self {
        let mut m = serde_json::Map::new();
        m.insert(RJ_CALLABLE.to_string(), Value::Bool(true));
        self.globals.insert(name.clone(), Value::Object(m));
        self.async_custom_globals.insert(name, f);
        self
    }

    /// Async render of an inline template string. Returns a `Future` that produces the rendered output.
    #[cfg(feature = "async")]
    pub async fn render_string_async(&self, template: String, context: Value) -> Result<String> {
        let ast = self.parse_or_cached_inline(&template)?;
        crate::async_renderer::render_async(self, ast.as_ref(), context).await
    }

    /// Async render of a named template. Returns a `Future` that produces the rendered output.
    #[cfg(feature = "async")]
    pub async fn render_template_async(&self, name: &str, context: Value) -> Result<String> {
        let loader = self
            .loader
            .as_ref()
            .ok_or_else(|| RunjucksError::new("no template loader configured"))?;
        let ast = self.load_and_parse_named(name, loader.as_ref())?;
        self.render_loaded_template_async(name, ast.as_ref(), context)
            .await
    }

    /// Asynchronously renders a previously loaded named template AST.
    #[cfg(feature = "async")]
    pub async fn render_loaded_template_async(
        &self,
        name: &str,
        ast: &Node,
        context: Value,
    ) -> Result<String> {
        let loader = self
            .loader
            .as_ref()
            .ok_or_else(|| RunjucksError::new("no template loader configured"))?;
        let root = match context {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let mut stack = renderer::CtxStack::from_root(root);
        let loader_ref = self.loader.as_ref().map(|l| l.as_ref());
        let mut state = renderer::RenderState::new(loader_ref, self.random_seed);
        state.push_template(name)?;
        state.note_loaded_template(name);
        let out = async {
            renderer::scan_literal_extends_graph(self, &mut state, ast, loader.as_ref())?;
            crate::async_renderer::entry::render_entry_async(self, &mut state, ast, &mut stack)
                .await
        }
        .await
        .map_err(|e| with_render_template_name(&state.stack, name, e));
        state.pop_template();
        out.map(crate::value::decode_surrogate_markers)
    }
}

/// Attaches the template name to a load/parse error (displayed as `(name) …`) unless the message
/// already mentions that name (e.g. `template not found: name`) or the error already carries a
/// template name / prefix from a nested include/extends.
fn with_template_name(name: &str, err: RunjucksError) -> RunjucksError {
    let msg = err.raw_message();
    if name.is_empty()
        || msg.contains(name)
        || msg.starts_with('(')
        || err.template_name().is_some()
    {
        return err;
    }
    err.with_template_name(name)
}

/// Resolves the line/column of a lex or parse error raised for `src`.
///
/// Error path only: lexer errors carry a byte offset; parser errors carry a token index, which is
/// mapped to a byte offset by re-tokenizing `src` with token start positions recorded.
#[cold]
#[inline(never)]
fn locate_in_source(
    err: RunjucksError,
    src: &str,
    tokens: &[lexer::Token],
    opts: lexer::LexerOptions,
) -> RunjucksError {
    if err.line().is_some() {
        return err;
    }
    if let Some(offset) = err.offset() {
        let (line, column) = crate::errors::line_col_at(src, offset);
        return err.with_location(line, column);
    }
    if err.token_index().is_some() {
        if let Ok((located_tokens, starts)) = lexer::tokenize_with_starts(src, opts) {
            let tokens = if tokens.is_empty() {
                located_tokens.as_slice()
            } else {
                tokens
            };
            return parser::locate_parse_error(err, src, tokens, &starts);
        }
    }
    err
}

/// Prefixes a runtime render error with the template it occurred in (the innermost template on
/// the include/extends stack), unless the message already names a template.
fn with_render_template_name(stack: &[String], entry: &str, err: RunjucksError) -> RunjucksError {
    let name = stack.last().map(String::as_str).unwrap_or(entry);
    with_template_name(name, err)
}
