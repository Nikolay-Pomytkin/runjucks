//! User-facing render and parse failures as a simple string message.
//!
//! Functions in this crate that can fail return [`Result`]`<T, `[`RunjucksError`]`>`.

use std::fmt;

/// Error returned when lexing, parsing, or rendering cannot complete.
///
/// Carries a human-readable message suitable for logs or passing to JavaScript via the NAPI layer.
///
/// Lexing and parsing errors additionally carry the 1-based `line` and `column` where the problem
/// was found, and errors raised while loading or rendering a named template carry the
/// `template_name`. When any of that metadata is present, [`Display`](fmt::Display) formats the
/// error in Nunjucks style, e.g. `(page.njk) [Line 3, Column 5]\n  unexpected token`. Without
/// metadata the formatted error is exactly the message, as before.
///
/// # Examples
///
/// ```
/// use runjucks_core::RunjucksError;
///
/// let e = RunjucksError::new("unclosed tag");
/// assert_eq!(e.to_string(), "unclosed tag");
///
/// let e = RunjucksError::new("unclosed tag")
///     .with_location(2, 5)
///     .with_template_name("page.njk");
/// assert_eq!(e.to_string(), "(page.njk) [Line 2, Column 5]\n  unclosed tag");
/// assert_eq!(e.raw_message(), "unclosed tag");
/// ```
#[derive(Debug)]
pub struct RunjucksError {
    /// Boxed so `RunjucksError` stays pointer-sized and `Result<T, RunjucksError>` keeps the
    /// same size as before diagnostics were added (lex/parse hot paths return such results).
    inner: Box<ErrorInner>,
}

#[derive(Debug)]
struct ErrorInner {
    message: String,
    template_name: Option<String>,
    line: Option<usize>,
    column: Option<usize>,
    /// Byte offset in the template source (internal; resolved to line/column lazily).
    offset: Option<usize>,
    /// Index of the token where a parse error occurred (internal; resolved lazily).
    token_index: Option<usize>,
}

impl RunjucksError {
    /// Creates an error with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            inner: Box::new(ErrorInner {
                message: message.into(),
                template_name: None,
                line: None,
                column: None,
                offset: None,
                token_index: None,
            }),
        }
    }

    /// Returns the error with a 1-based source `line` and `column` attached.
    pub fn with_location(mut self, line: usize, column: usize) -> Self {
        self.inner.line = Some(line);
        self.inner.column = Some(column);
        self
    }

    /// Returns the error with `name` attached as the template it originated from.
    ///
    /// An already attached template name is kept (the innermost template wins).
    pub fn with_template_name(mut self, name: impl Into<String>) -> Self {
        if self.inner.template_name.is_none() {
            let name = name.into();
            if !name.is_empty() {
                self.inner.template_name = Some(name);
            }
        }
        self
    }

    /// Template name the error originated from, if known.
    pub fn template_name(&self) -> Option<&str> {
        self.inner.template_name.as_deref()
    }

    /// 1-based line of the error in the template source, if known.
    pub fn line(&self) -> Option<usize> {
        self.inner.line
    }

    /// 1-based column (counted in Unicode scalar values) of the error in the template source, if known.
    pub fn column(&self) -> Option<usize> {
        self.inner.column
    }

    /// The error message without any template-name or line/column prefix.
    pub fn raw_message(&self) -> &str {
        &self.inner.message
    }

    /// Records the byte offset in the source where the error occurred (lexer errors).
    pub(crate) fn with_offset(mut self, offset: usize) -> Self {
        self.inner.offset = Some(offset);
        self
    }

    /// Records the token index where the error occurred (parser errors).
    pub(crate) fn with_token_index(mut self, index: usize) -> Self {
        if self.inner.token_index.is_none() && self.inner.line.is_none() {
            self.inner.token_index = Some(index);
        }
        self
    }

    pub(crate) fn offset(&self) -> Option<usize> {
        self.inner.offset
    }

    pub(crate) fn token_index(&self) -> Option<usize> {
        self.inner.token_index
    }
}

/// Converts a byte `offset` in `source` into a 1-based `(line, column)` pair.
///
/// Columns count Unicode scalar values (so multi-byte UTF-8 characters count as one column), and
/// lines are separated by `\n` (a preceding `\r` stays part of the previous line).
pub(crate) fn line_col_at(source: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(source.len());
    while offset > 0 && !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let prefix = &source[..offset];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let column = prefix[line_start..].chars().count() + 1;
    (line, column)
}

impl fmt::Display for RunjucksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let location = match (self.inner.line, self.inner.column) {
            (Some(line), Some(column)) => Some((line, column)),
            _ => None,
        };
        match (self.inner.template_name.as_deref(), location) {
            (None, None) => f.write_str(&self.inner.message),
            (Some(name), None) => write!(f, "({name})\n  {}", self.inner.message),
            (None, Some((line, column))) => {
                write!(
                    f,
                    "[Line {line}, Column {column}]\n  {}",
                    self.inner.message
                )
            }
            (Some(name), Some((line, column))) => write!(
                f,
                "({name}) [Line {line}, Column {column}]\n  {}",
                self.inner.message
            ),
        }
    }
}

impl std::error::Error for RunjucksError {}

/// Convenient alias for `std::result::Result` with [`RunjucksError`] as the error type.
pub type Result<T> = std::result::Result<T, RunjucksError>;
