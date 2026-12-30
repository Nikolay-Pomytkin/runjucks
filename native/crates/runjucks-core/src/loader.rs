//! Resolving template names to source strings for [`crate::Environment::render_template`].

use crate::errors::{Result, RunjucksError};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Loads template source by name (e.g. `"layout.html"`).
///
/// Implement for in-memory maps, filesystem reads, or embedders that fetch from a CDN.
pub trait TemplateLoader: Send + Sync {
    fn load(&self, name: &str) -> Result<String>;

    /// Borrow-friendly variant of [`Self::cache_key`].
    ///
    /// Default behavior delegates to `cache_key` and returns an owned key. Implementors with
    /// stable name-based keys can return `Cow::Borrowed(name)` to avoid per-render allocations on
    /// cache hits.
    fn cache_key_cow<'a>(&self, name: &'a str) -> Option<Cow<'a, str>> {
        self.cache_key(name).map(Cow::Owned)
    }

    /// When `Some`, parsed templates for this name may be cached in [`crate::Environment`].
    /// Return `None` for loaders whose sources are not stable by name (e.g. dynamic closures).
    fn cache_key(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }

    /// Whether sources are immutable for keys returned by [`Self::cache_key`] while this loader
    /// instance is alive. When true, [`crate::Environment`] may reuse parsed ASTs for named
    /// templates without reloading source on every render.
    fn cache_keys_are_stable(&self) -> bool {
        false
    }

    /// Filesystem path the loader resolved `name` to on its most recent successful load of
    /// `name`, when the loader can report one (e.g. a JS callback returning `{ src, path }`).
    /// Used to anchor relative `./` / `../` references to the directory of the file that was
    /// actually loaded, which matters when several search roots are configured.
    fn resolved_path(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }

    /// When true, the renderer does not resolve relative references itself; it passes the
    /// reference unchanged and records the parent template path (see
    /// take_relative_lookup_parent) so the loader can apply Nunjucks per-loader resolution.
    fn handles_relative_resolution(&self) -> bool {
        false
    }

    /// Identity used for cycle detection after the most recent load of `name`.
    /// Nunjucks loaders may resolve the same relative reference to different files
    /// depending on the parent, so the unresolved name is not a stable identity.
    fn loaded_identity(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }

    /// Path exposed as metadata on a loaded template. Does not affect relative reference resolution.
    fn template_path(&self, name: &str) -> Option<String> {
        self.resolved_path(name)
    }
}

thread_local! {
    /// Parent path recorded for the next loader lookup of a template name, used by loaders that
    /// perform Nunjucks-style relative resolution themselves (see
    /// TemplateLoader::handles_relative_resolution).
    static RELATIVE_LOOKUP_PARENT: std::cell::RefCell<Option<(String, Option<String>)>> =
        const { std::cell::RefCell::new(None) };
}

/// Records the parent template path for the next lookup of NAME.
pub fn set_relative_lookup_parent(name: &str, parent: Option<String>) {
    RELATIVE_LOOKUP_PARENT.with(|c| *c.borrow_mut() = Some((name.to_string(), parent)));
}

/// Takes the parent template path recorded for NAME, if the pending record matches NAME.
pub fn take_relative_lookup_parent(name: &str) -> Option<String> {
    RELATIVE_LOOKUP_PARENT.with(|c| {
        let mut slot = c.borrow_mut();
        match slot.as_ref() {
            Some((n, _)) if n == name => slot.take().and_then(|(_, p)| p),
            _ => None,
        }
    })
}

impl TemplateLoader for HashMap<String, String> {
    fn load(&self, name: &str) -> Result<String> {
        self.get(name)
            .cloned()
            .ok_or_else(|| RunjucksError::new(format!("template not found: {name}")))
    }

    fn cache_key(&self, name: &str) -> Option<String> {
        let _ = self;
        Some(name.to_string())
    }

    fn cache_key_cow<'a>(&self, name: &'a str) -> Option<Cow<'a, str>> {
        let _ = self;
        Some(Cow::Borrowed(name))
    }

    fn cache_keys_are_stable(&self) -> bool {
        true
    }
}

/// Wraps a closure as a [`TemplateLoader`].
pub struct FnLoader<F>(pub F);

impl<F> TemplateLoader for FnLoader<F>
where
    F: Fn(&str) -> Result<String> + Send + Sync,
{
    fn load(&self, name: &str) -> Result<String> {
        (self.0)(name)
    }
}

/// Helper to build an `Arc<dyn TemplateLoader>` from a map.
pub fn map_loader(map: HashMap<String, String>) -> Arc<dyn TemplateLoader + Send + Sync> {
    Arc::new(map)
}

/// A source returned by a custom loader, matching Nunjucks `getSource` metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateSource {
    pub src: String,
    /// Logical or filesystem path used to resolve relative references. `None` uses the requested name.
    pub path: Option<String>,
    /// Disable caching of this source's parsed template in the environment.
    pub no_cache: bool,
}

#[derive(Default)]
struct SourceMetadata {
    path: Option<String>,
    cacheable: bool,
}

/// Custom loader returning source metadata. `Ok(None)` means the template is missing;
/// errors are propagated to the caller.
pub struct SourceLoader<F> {
    source: F,
    metadata: std::sync::Mutex<HashMap<String, SourceMetadata>>,
}

impl<F> SourceLoader<F>
where
    F: Fn(&str) -> Result<Option<TemplateSource>> + Send + Sync,
{
    pub fn new(source: F) -> Self {
        Self {
            source,
            metadata: std::sync::Mutex::new(HashMap::new()),
        }
    }
}

impl<F> TemplateLoader for SourceLoader<F>
where
    F: Fn(&str) -> Result<Option<TemplateSource>> + Send + Sync,
{
    fn load(&self, name: &str) -> Result<String> {
        let result = (self.source)(name);
        let mut metadata = self.metadata.lock().unwrap();
        match result {
            Ok(Some(source)) => {
                metadata.insert(
                    name.to_string(),
                    SourceMetadata {
                        path: source.path.filter(|p| !p.is_empty()),
                        cacheable: !source.no_cache,
                    },
                );
                Ok(source.src)
            }
            Ok(None) => {
                metadata.remove(name);
                Err(RunjucksError::new(format!("template not found: {name}")))
            }
            Err(e) => {
                metadata.remove(name);
                Err(e)
            }
        }
    }

    fn cache_key(&self, name: &str) -> Option<String> {
        self.metadata
            .lock()
            .unwrap()
            .get(name)
            .filter(|m| m.cacheable)
            .map(|_| name.to_string())
    }

    fn resolved_path(&self, name: &str) -> Option<String> {
        self.metadata
            .lock()
            .unwrap()
            .get(name)
            .and_then(|m| m.path.clone())
    }
}

#[derive(Debug, Clone)]
struct SearchRoot {
    path: PathBuf,
    aliases: Vec<PathBuf>,
    /// A missing search path in a multi-root loader is retried when it appears.
    deferred: bool,
}

fn default_root(root: &Path) -> &Path {
    if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    }
}

fn lexical_absolute(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut out = PathBuf::new();
    for c in absolute.components() {
        match c {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
        }
    }
    Some(out)
}

fn root_error(root: &Path, e: std::io::Error) -> RunjucksError {
    RunjucksError::new(format!(
        "filesystem loader: cannot access root {}: {e}",
        root.display()
    ))
}

impl SearchRoot {
    fn new(root: &Path, allow_missing: bool) -> Result<Self> {
        let normalized = default_root(root);
        let mut aliases = Vec::new();
        let (path, deferred) = match normalized.canonicalize() {
            Ok(path) => (path, false),
            Err(e)
                if allow_missing
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
            {
                let path = std::path::absolute(normalized).map_err(|e| root_error(root, e))?;
                (path, true)
            }
            Err(e) => return Err(root_error(root, e)),
        };
        if let Some(alias) = lexical_absolute(normalized) {
            if alias != path || deferred {
                aliases.push(alias);
            }
        }
        Ok(Self {
            path,
            aliases,
            deferred,
        })
    }

    fn current(&self) -> Option<Cow<'_, SearchRoot>> {
        if !self.deferred {
            return Some(Cow::Borrowed(self));
        }
        let canonical = self.path.canonicalize().ok()?;
        Some(Cow::Owned(SearchRoot {
            path: canonical,
            aliases: self.aliases.clone(),
            deferred: false,
        }))
    }

    fn resolve(&self, name: &str) -> Result<(PathBuf, PathBuf)> {
        let path = Path::new(name);
        if name.contains('\0') {
            return Err(RunjucksError::new(format!("template not found: {name}")));
        }
        // Absolute names are accepted only when they point inside this root (Nunjucks resolves
        // relative references to absolute paths before asking the loader).
        let absolute = path.is_absolute();
        let mut out = if absolute {
            PathBuf::new()
        } else {
            self.path.clone()
        };
        let floor = if absolute {
            0
        } else {
            self.path.components().count()
        };
        for c in path.components() {
            match c {
                Component::Prefix(p) => out.push(p.as_os_str()),
                Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
                Component::Normal(s) => out.push(s),
                Component::CurDir => {}
                Component::ParentDir => {
                    // Allow ".." as long as the normalized path stays inside the root
                    // (e.g. "pages/../layout.njk"), matching Nunjucks.
                    if out.components().count() <= floor || !out.pop() {
                        return Err(RunjucksError::new(format!(
                            "invalid template path (escapes loader root): {name:?}"
                        )));
                    }
                }
            }
        }
        if absolute && !out.starts_with(&self.path) {
            let mapped = self
                .aliases
                .iter()
                .find_map(|alias| out.strip_prefix(alias).ok())
                .map(|rest| join_rest(&self.path, rest));
            match mapped {
                Some(mapped) => out = mapped,
                None => {
                    return Err(RunjucksError::new(format!(
                        "template path escapes loader root: {name}"
                    )))
                }
            }
        }
        let canon = out
            .canonicalize()
            .map_err(|_| RunjucksError::new(format!("template not found: {name}")))?;
        if !canon.starts_with(&self.path) {
            return Err(RunjucksError::new(format!(
                "template path escapes loader root: {name}"
            )));
        }
        Ok((out, canon))
    }
}

fn join_rest(root: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rest)
    }
}

/// Loads template files from one or more directories. Names are **relative** paths under a root
/// (POSIX-style separators work on all platforms). `..` segments are normalized and rejected when
/// they escape the root; absolute paths are accepted only when they resolve inside a root. Resolved
/// paths are canonicalized so symbolic links cannot escape the root.
#[derive(Debug)]
pub struct FileSystemLoader {
    roots: Vec<SearchRoot>,
    multi: bool,
    no_cache: bool,
    resolved: std::sync::Mutex<HashMap<String, String>>,
}

impl FileSystemLoader {
    /// Creates a loader rooted at `root` (must exist; canonicalized for containment checks).
    /// An empty root refers to the current working directory, as in Nunjucks.
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::from_roots(
            vec![SearchRoot::new(root.as_ref(), false)?],
            false,
        ))
    }

    /// Creates a loader that searches directories in order. Missing search directories are
    /// skipped and become available if they are created later. Duplicate roots are searched once.
    pub fn with_roots<I, P>(roots: I) -> Result<Self>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut result: Vec<SearchRoot> = Vec::new();
        for root in roots {
            let next = SearchRoot::new(root.as_ref(), true)?;
            if let Some(existing) = result
                .iter_mut()
                .find(|r| r.path == next.path && r.deferred == next.deferred)
            {
                for alias in next.aliases {
                    if !existing.aliases.contains(&alias) {
                        existing.aliases.push(alias);
                    }
                }
            } else {
                result.push(next);
            }
        }
        Ok(Self::from_roots(result, true))
    }

    fn from_roots(roots: Vec<SearchRoot>, multi: bool) -> Self {
        Self {
            roots,
            multi,
            no_cache: false,
            resolved: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Disables environment caching of parsed templates loaded by this filesystem loader.
    /// Files are re-read on every load regardless of this setting.
    pub fn with_no_cache(mut self, no_cache: bool) -> Self {
        self.no_cache = no_cache;
        self
    }

    fn resolve_safe(&self, name: &str) -> Result<(PathBuf, PathBuf)> {
        let mut escape = None;
        let mut attempted = false;
        let mut all_escaped = true;
        for root in &self.roots {
            let current = root.current();
            let Some(current) = current else {
                all_escaped = false;
                continue;
            };
            attempted = true;
            match current.resolve(name) {
                Ok(found) => {
                    if self.multi && found.1.is_dir() {
                        all_escaped = false;
                        continue;
                    }
                    return Ok(found);
                }
                Err(e) => {
                    if !self.multi {
                        return Err(e);
                    }
                    if e.to_string().contains("escapes loader root") {
                        if escape.is_none() {
                            escape = Some(e);
                        }
                    } else {
                        all_escaped = false;
                    }
                }
            }
        }
        if attempted && all_escaped {
            if let Some(e) = escape {
                return Err(e);
            }
        }
        Err(RunjucksError::new(format!("template not found: {name}")))
    }
}

fn read_contained(path: &Path) -> Result<String> {
    std::fs::read_to_string(path)
        .map_err(|e| RunjucksError::new(format!("failed to read template {}: {e}", path.display())))
}

impl TemplateLoader for FileSystemLoader {
    fn load(&self, name: &str) -> Result<String> {
        let found = self.resolve_safe(name);
        let (logical, path) = match found {
            Ok(found) => found,
            Err(e) => {
                if self.multi {
                    self.resolved.lock().unwrap().remove(name);
                }
                return Err(e);
            }
        };
        let src = read_contained(&path);
        if self.multi {
            let mut resolved = self.resolved.lock().unwrap();
            if src.is_ok() {
                resolved.insert(name.to_string(), logical.to_string_lossy().into_owned());
            } else {
                resolved.remove(name);
            }
        }
        src
    }

    fn cache_key(&self, name: &str) -> Option<String> {
        if self.no_cache {
            return None;
        }
        self.resolve_safe(name)
            .ok()
            .map(|(_, p)| p.to_string_lossy().into_owned())
    }

    fn resolved_path(&self, name: &str) -> Option<String> {
        if self.multi {
            self.resolved.lock().unwrap().get(name).cloned()
        } else {
            None
        }
    }

    fn template_path(&self, name: &str) -> Option<String> {
        if self.multi {
            return self.resolved_path(name);
        }
        let (logical, _) = self.resolve_safe(name).ok()?;
        // Keep the configured location of a symlinked root, like Nunjucks.
        for root in &self.roots {
            if let Some(current) = root.current() {
                if let Some(alias) = current.aliases.first() {
                    if let Ok(rest) = logical.strip_prefix(&current.path) {
                        return Some(join_rest(alias, rest).to_string_lossy().into_owned());
                    }
                }
            }
        }
        Some(logical.to_string_lossy().into_owned())
    }
}

/// Builds an `Arc` dyn loader for [`crate::Environment::loader`] from a filesystem root.
/// Default loader for templates compiled without an environment. The directory may be created later.
#[doc(hidden)]
pub fn deferred_file_system_loader(root: &Path) -> Option<Arc<dyn TemplateLoader + Send + Sync>> {
    SearchRoot::new(root, true).ok().map(|root| {
        Arc::new(FileSystemLoader::from_roots(vec![root], false))
            as Arc<dyn TemplateLoader + Send + Sync>
    })
}

pub fn file_system_loader(root: impl AsRef<Path>) -> Result<Arc<dyn TemplateLoader + Send + Sync>> {
    Ok(Arc::new(FileSystemLoader::new(root)?))
}

/// Nunjucks treats a template reference as relative only when it starts with `./` or `../`
/// (`Loader.isRelative`).
pub fn is_relative_template_ref(name: &str) -> bool {
    name.starts_with("./") || name.starts_with("../")
}

/// Resolves a relative reference (`./x`, `../x`) against the directory of `parent`, using
/// `/`-separated logical template names. References that climb above a relative parent stay
/// prefixed with `..`, so the loader rejects them (or reports them as not found).
pub fn resolve_relative_template_name(parent: &str, name: &str) -> String {
    resolve_relative_impl(parent, name, cfg!(windows))
}

fn resolve_relative_impl(parent: &str, name: &str, windows: bool) -> String {
    let parent = parent.replace('\\', "/");
    let name = name.replace('\\', "/");
    let mut absolute_parent = parent.starts_with('/');
    let mut protected = 0;
    let mut double_slash = false;
    if windows {
        let segments: Vec<&str> = parent.split('/').collect();
        if parent.starts_with("//?/UNC/") {
            protected = 4;
            double_slash = true;
        } else if parent.starts_with("//?/") {
            protected = 2;
            double_slash = true;
        } else if parent.starts_with("//")
            && segments.get(2).is_some_and(|s| !s.is_empty())
            && segments.get(3).is_some_and(|s| !s.is_empty())
        {
            protected = 2;
            double_slash = true;
        } else {
            let bytes = parent.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && bytes[2] == b'/'
            {
                protected = 1;
                absolute_parent = true;
            }
        }
    }

    fn push_segment<'a>(parts: &mut Vec<&'a str>, seg: &'a str, absolute: bool, protected: usize) {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.len() > protected && parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }

    let mut parts: Vec<&str> = Vec::new();
    if let Some(i) = parent.rfind('/') {
        for seg in parent[..i].split('/') {
            push_segment(&mut parts, seg, absolute_parent, protected);
        }
    }
    for seg in name.split('/') {
        push_segment(&mut parts, seg, absolute_parent, protected);
    }
    let joined = parts.join("/");
    if double_slash {
        format!("//{joined}")
    } else if absolute_parent && !windows_drive_absolute(&parent, windows) {
        format!("/{joined}")
    } else {
        joined
    }
}

fn windows_drive_absolute(parent: &str, windows: bool) -> bool {
    windows && !parent.starts_with('/')
}

#[cfg(test)]
mod windows_resolution_tests {
    use super::resolve_relative_impl;

    #[test]
    fn preserves_windows_drive_and_unc_roots() {
        for (parent, name, expected) in [
            (r"C:\views\sub\page.njk", "./x.njk", "C:/views/sub/x.njk"),
            (r"C:\page.njk", "../../../x.njk", "C:/x.njk"),
            (r"\\?\C:\views\page.njk", "./x.njk", "//?/C:/views/x.njk"),
            (r"\\?\C:\page.njk", "../x.njk", "//?/C:/x.njk"),
            (
                r"\\server\share\page.njk",
                "../x.njk",
                "//server/share/x.njk",
            ),
            (
                r"\\?\UNC\server\share\dir\page.njk",
                "../../x.njk",
                "//?/UNC/server/share/x.njk",
            ),
        ] {
            assert_eq!(
                resolve_relative_impl(parent, name, true),
                expected,
                "{parent}"
            );
        }
    }
}
