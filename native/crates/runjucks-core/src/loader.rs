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

/// Loads template files from a directory. Names are **relative** paths under `root` (POSIX-style
/// separators work on all platforms). `..` segments are normalized and rejected only when they
/// escape `root`; absolute paths are accepted only when they resolve inside `root`. Resolved paths
/// are canonicalized so symbolic links cannot escape `root`.
#[derive(Debug)]
pub struct FileSystemLoader {
    root: PathBuf,
}

impl FileSystemLoader {
    /// Creates a loader rooted at `root` (must exist; canonicalized for containment checks).
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize().map_err(|e| {
            RunjucksError::new(format!(
                "filesystem loader: cannot access root {}: {e}",
                root.as_ref().display()
            ))
        })?;
        Ok(Self { root })
    }

    fn resolve_safe(&self, name: &str) -> Result<PathBuf> {
        let path = Path::new(name);
        // Absolute names are accepted only when they point inside this root (Nunjucks resolves
        // relative references to absolute paths before asking the loader).
        let absolute = path.is_absolute();
        let mut out = if absolute {
            PathBuf::new()
        } else {
            self.root.clone()
        };
        let floor = if absolute {
            0
        } else {
            self.root.components().count()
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
        if absolute && !out.starts_with(&self.root) {
            return Err(RunjucksError::new(format!(
                "template path escapes loader root: {name}"
            )));
        }
        let canon = out
            .canonicalize()
            .map_err(|_| RunjucksError::new(format!("template not found: {name}")))?;
        if !canon.starts_with(&self.root) {
            return Err(RunjucksError::new(format!(
                "template path escapes loader root: {name}"
            )));
        }
        Ok(canon)
    }
}

impl TemplateLoader for FileSystemLoader {
    fn load(&self, name: &str) -> Result<String> {
        let path = self.resolve_safe(name)?;
        std::fs::read_to_string(&path).map_err(|e| {
            RunjucksError::new(format!("failed to read template {}: {e}", path.display()))
        })
    }

    fn cache_key(&self, name: &str) -> Option<String> {
        self.resolve_safe(name)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }
}

/// Builds an `Arc` dyn loader for [`crate::Environment::loader`] from a filesystem root.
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
    let parent = parent.replace('\\', "/");
    let name = name.replace('\\', "/");
    let absolute_parent = parent.starts_with('/');
    let mut parts: Vec<&str> = match parent.rfind('/') {
        Some(i) => parent[..i].split('/').filter(|p| !p.is_empty()).collect(),
        None => Vec::new(),
    };
    for seg in name.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute_parent {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute_parent {
        format!("/{joined}")
    } else {
        joined
    }
}
