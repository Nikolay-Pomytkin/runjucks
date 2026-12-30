//! Custom tag extensions (Nunjucks-style [`Environment::register_extension`] / JS `addExtension`).

use crate::errors::{Result, RunjucksError};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Metadata for a registered extension opening tag (`{% tagname … %}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionTagMeta {
    /// Key passed to [`Environment::register_extension`](crate::environment::Environment::register_extension).
    pub extension_name: String,
    /// Closing tag for block extensions (e.g. `Some("endwrap")` for `{% wrap %}…{% endwrap %}`).
    pub end_tag: Option<String>,
}

/// Sync callback: merged JSON context, raw args string after the tag name, optional rendered body.
pub type CustomExtensionHandler =
    Arc<dyn Fn(&Value, &str, Option<String>) -> Result<String> + Send + Sync>;

/// Safe-output flag for extension results (Nunjucks `runtime.suppressValue` skips escaping when
/// the extension returned a `SafeString`).
///
/// The handler signature returns a plain `String`, so a host bridge (the N-API layer) records
/// here whether the extension callback returned a value marked safe; the renderer consumes the
/// flag immediately after the handler returns. Handlers run synchronously on the rendering thread
/// and the block body is rendered before the handler is called, so nested extension calls cannot
/// interleave with this flag.
mod safe_output {
    use std::cell::Cell;
    thread_local! {
        static LAST_OUTPUT_SAFE: Cell<bool> = const { Cell::new(false) };
    }

    /// Records whether the extension output that is about to be returned is safe (never escaped).
    pub fn set_last_extension_output_safe(safe: bool) {
        LAST_OUTPUT_SAFE.with(|c| c.set(safe));
    }

    /// Returns and clears the safe flag recorded for the most recent extension output.
    pub fn take_last_extension_output_safe() -> bool {
        LAST_OUTPUT_SAFE.with(|c| c.replace(false))
    }
}
pub use safe_output::{set_last_extension_output_safe, take_last_extension_output_safe};

/// Rebuilds the set of closing-only tag names (for orphan detection).
pub(crate) fn rebuild_extension_closing_tags(
    extension_tags: &HashMap<String, ExtensionTagMeta>,
    out: &mut HashSet<String>,
) {
    out.clear();
    for m in extension_tags.values() {
        if let Some(e) = &m.end_tag {
            out.insert(e.clone());
        }
    }
}

/// Rejects tag names that can never match a `{% … %}` tag keyword: empty names, names containing
/// whitespace.
fn validate_extension_tag_name(name: &str, what: &str) -> Result<()> {
    if name.is_empty() {
        return Err(RunjucksError::new(format!("extension {what} name must not be empty")));
    }
    if name.chars().any(char::is_whitespace) {
        return Err(RunjucksError::new(format!(
            "extension {what} `{name}` must not contain whitespace"
        )));
    }
    Ok(())
}

/// Validates and applies a full extension registration (replaces any prior tags for this extension name).
pub(crate) fn register_extension_inner(
    extension_tags: &mut HashMap<String, ExtensionTagMeta>,
    extension_closing: &mut HashSet<String>,
    custom_extensions: &mut HashMap<String, CustomExtensionHandler>,
    extension_name: String,
    tag_specs: Vec<(String, Option<String>)>,
    handler: CustomExtensionHandler,
    is_reserved: impl Fn(&str) -> bool,
) -> Result<()> {
    if tag_specs.is_empty() {
        return Err(RunjucksError::new(
            "extension must declare at least one tag in `tags`",
        ));
    }
    let mut seen_tags = HashSet::new();
    for (tag, _) in &tag_specs {
        if !seen_tags.insert(tag.clone()) {
            return Err(RunjucksError::new(format!(
                "duplicate extension tag `{tag}` in registration"
            )));
        }
    }
    for (tag, end) in &tag_specs {
        validate_extension_tag_name(tag, "tag")?;
        if let Some(e) = end {
            validate_extension_tag_name(e, "end tag")?;
        }
    }
    // An end tag that is also an opening tag can never close its block: the parser resolves the
    // name as the end tag first, so the opening tag would be unreachable (and vice versa).
    for (tag, end) in &tag_specs {
        if let Some(e) = end {
            if tag_specs.iter().any(|(t, _)| t == e) {
                return Err(RunjucksError::new(format!(
                    "extension end tag `{e}` is also declared as an opening tag"
                )));
            }
        }
        if tag_specs
            .iter()
            .any(|(_, other_end)| other_end.as_deref() == Some(tag.as_str()))
        {
            return Err(RunjucksError::new(format!(
                "extension tag `{tag}` is also declared as an end tag"
            )));
        }
    }
    for (tag, end) in &tag_specs {
        if is_reserved(tag) {
            return Err(RunjucksError::new(format!(
                "extension tag `{tag}` conflicts with a built-in tag"
            )));
        }
        if let Some(e) = end {
            if is_reserved(e) {
                return Err(RunjucksError::new(format!(
                    "extension end tag `{e}` conflicts with a built-in tag"
                )));
            }
        }
    }
    for (tag, _) in &tag_specs {
        if let Some(existing) = extension_tags.get(tag) {
            if existing.extension_name != extension_name {
                return Err(RunjucksError::new(format!(
                    "extension tag `{tag}` is already registered by extension `{}`",
                    existing.extension_name
                )));
            }
        }
    }
    // Cross-extension conflicts with end tags (checked against the registry without this
    // extension's previous tags, which are replaced below).
    for (tag, end) in &tag_specs {
        for (other_tag, meta) in extension_tags.iter() {
            if meta.extension_name == extension_name {
                continue;
            }
            if meta.end_tag.as_deref() == Some(tag.as_str()) {
                return Err(RunjucksError::new(format!(
                    "extension tag `{tag}` is already the end tag of `{other_tag}` (extension `{}`)",
                    meta.extension_name
                )));
            }
            if let Some(e) = end {
                if other_tag == e {
                    return Err(RunjucksError::new(format!(
                        "extension end tag `{e}` is already registered as a tag by extension `{}`",
                        meta.extension_name
                    )));
                }
            }
        }
    }
    extension_tags.retain(|_, v| v.extension_name != extension_name);
    custom_extensions.remove(&extension_name);
    for (tag, end) in tag_specs {
        extension_tags.insert(
            tag,
            ExtensionTagMeta {
                extension_name: extension_name.clone(),
                end_tag: end,
            },
        );
    }
    custom_extensions.insert(extension_name, handler);
    rebuild_extension_closing_tags(extension_tags, extension_closing);
    Ok(())
}

/// Removes a registered extension by name. Returns `true` if an extension handler was removed.
pub fn remove_extension_inner(
    extension_tags: &mut HashMap<String, ExtensionTagMeta>,
    extension_closing: &mut HashSet<String>,
    custom_extensions: &mut HashMap<String, CustomExtensionHandler>,
    extension_name: &str,
) -> bool {
    let removed = custom_extensions.remove(extension_name).is_some();
    extension_tags.retain(|_, v| v.extension_name != extension_name);
    rebuild_extension_closing_tags(extension_tags, extension_closing);
    removed
}
