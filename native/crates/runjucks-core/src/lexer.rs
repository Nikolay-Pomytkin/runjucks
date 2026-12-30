//! Tokenization: splits template source into [`Token`]s for [`crate::parser::parse`].
//!
//! Recognized regions:
//! - `{#` … `#}` — comments (omitted from output).
//! - `{%` / `{%-` … `%}` / `-%}` — statement tags as [`Token::Tag`] (inner body is whitespace-trimmed).
//! - `{{` / `{{-` … `}}` / `-}}` — expressions as [`Token::Expression`] (inner spaces preserved unless trim markers strip them).
//!
//! **Whitespace control (Nunjucks-style):** `{%-` / `{{-` strip trailing whitespace from the preceding
//! [`Token::Text`]; `-%}` / `-}}` strip leading whitespace from the following `Text`. Tag/variable
//! bodies still trim inner whitespace when those markers are present (see variable handling below).
//!
//! Closing delimiters `%}` / `}}` are detected outside of double-quoted string literals (with `\`
//! escapes), so delimiter-like sequences inside strings do not end the region early.
//!
//! `{% raw %}…{% endraw %}` and `{% verbatim %}…{% endverbatim %}` treat the middle as literal [`Token::Text`].

use crate::errors::{Result, RunjucksError};

/// Nunjucks-style delimiter customization (the `tags` key in `configure`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tags {
    pub block_start: String,
    pub block_end: String,
    pub variable_start: String,
    pub variable_end: String,
    pub comment_start: String,
    pub comment_end: String,
}

impl Default for Tags {
    fn default() -> Self {
        Self {
            block_start: "{%".into(),
            block_end: "%}".into(),
            variable_start: "{{".into(),
            variable_end: "}}".into(),
            comment_start: "{#".into(),
            comment_end: "#}".into(),
        }
    }
}

/// Options controlling whitespace behavior and delimiters during lexing.
///
/// Mirrors the Nunjucks `trimBlocks`, `lstripBlocks`, and `tags` configuration keys.
#[derive(Clone, Debug, Default)]
pub struct LexerOptions {
    /// When `true`, the first newline after a `{% … %}` tag is stripped.
    pub trim_blocks: bool,
    /// When `true`, leading whitespace and tabs on a line are stripped up to a `{% … %}` tag or `{# … #}` comment
    /// (only when the tag/comment is the first non-whitespace on that line).
    pub lstrip_blocks: bool,
    /// Custom delimiter strings. `None` uses the Nunjucks defaults (`{%`, `%}`, `{{`, `}}`, `{#`, `#}`).
    pub tags: Option<Tags>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenKind {
    Comment { trim_open: bool },
    Tag { trim_open: bool },
    Var { trim_open: bool },
}

/// Precomputed delimiter strings (including the '-' whitespace-control variants) so the
/// hot scan does not re-format them for every text run / tag.
#[derive(Clone, Debug)]
struct Delims {
    block_start: String,
    block_start_trim: String,
    variable_start: String,
    variable_start_trim: String,
    comment_start: String,
    comment_start_trim: String,
    block_end: String,
    block_end_trim: String,
    variable_end: String,
    variable_end_trim: String,
    /// First bytes of the opener strings (used to skip plain text quickly).
    first_bytes: [u8; 3],
    first_len: usize,
    /// True when any opener string is empty (degenerate custom tags): fall back to the
    /// generic per-character scan.
    has_empty: bool,
}

impl Delims {
    fn new(tags: &Tags) -> Self {
        let openers = [&tags.comment_start, &tags.block_start, &tags.variable_start];
        let mut first_bytes = [0u8; 3];
        let mut first_len = 0usize;
        let mut has_empty = false;
        for o in openers {
            match o.as_bytes().first() {
                Some(&b) => {
                    if !first_bytes[..first_len].contains(&b) {
                        first_bytes[first_len] = b;
                        first_len += 1;
                    }
                }
                None => has_empty = true,
            }
        }
        Self {
            block_start: tags.block_start.clone(),
            block_start_trim: format!("{}-", tags.block_start),
            variable_start: tags.variable_start.clone(),
            variable_start_trim: format!("{}-", tags.variable_start),
            comment_start: tags.comment_start.clone(),
            comment_start_trim: format!("{}-", tags.comment_start),
            block_end: tags.block_end.clone(),
            block_end_trim: format!("-{}", tags.block_end),
            variable_end: tags.variable_end.clone(),
            variable_end_trim: format!("-{}", tags.variable_end),
            first_bytes,
            first_len,
            has_empty,
        }
    }

    /// Same priority as the original scan at a given position: comment-trim, comment,
    /// block-trim, block, variable-trim, variable.
    #[inline]
    fn opener_at(&self, s: &str) -> Option<OpenKind> {
        if s.starts_with(self.comment_start_trim.as_str()) {
            Some(OpenKind::Comment { trim_open: true })
        } else if s.starts_with(self.comment_start.as_str()) {
            Some(OpenKind::Comment { trim_open: false })
        } else if s.starts_with(self.block_start_trim.as_str()) {
            Some(OpenKind::Tag { trim_open: true })
        } else if s.starts_with(self.block_start.as_str()) {
            Some(OpenKind::Tag { trim_open: false })
        } else if s.starts_with(self.variable_start_trim.as_str()) {
            Some(OpenKind::Var { trim_open: true })
        } else if s.starts_with(self.variable_start.as_str()) {
            Some(OpenKind::Var { trim_open: false })
        } else {
            None
        }
    }
}

/// Finds the earliest opener in rest. Equivalent to scanning every char boundary and
/// keeping the smallest index (ties resolved by the opener priority), but stops at
/// the first match and skips bytes that cannot start an opener.
fn next_opener(rest: &str, d: &Delims) -> Option<(usize, OpenKind)> {
    if d.has_empty {
        for (i, _) in rest.char_indices() {
            if let Some(kind) = d.opener_at(&rest[i..]) {
                return Some((i, kind));
            }
        }
        return None;
    }
    let bytes = rest.as_bytes();
    let fb = &d.first_bytes[..d.first_len];
    let mut i = 0usize;
    while i < bytes.len() {
        if fb.contains(&bytes[i]) {
            if let Some(kind) = d.opener_at(&rest[i..]) {
                return Some((i, kind));
            }
        }
        i += 1;
    }
    None
}

fn parse_tag_prefix(rest: &str, d: &Delims) -> Result<(String, usize, bool)> {
    let bs = &d.block_start;
    let open_len = if rest.starts_with(d.block_start_trim.as_str()) {
        d.block_start_trim.len()
    } else if rest.starts_with(bs.as_str()) {
        bs.len()
    } else {
        return Err(RunjucksError::new(format!(
            "internal lexer error: expected `{bs}`"
        )));
    };
    let after_open = &rest[open_len..];
    let (body_end, close_len) = find_tag_close(after_open, d)?;
    let trim_close = after_open[body_end..].starts_with(d.block_end_trim.as_str());
    let body = after_open[..body_end].trim().to_string();
    let total = open_len + body_end + close_len;
    Ok((body, total, trim_close))
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum StringScan {
    Code,
    String(char),
    StringEscape(char),
    Regex,
    RegexEscape,
}

fn is_regex_literal_start(after_open: &str, i: usize) -> bool {
    let rest = &after_open[i..];
    if !rest.starts_with("r/") {
        return false;
    }
    if i == 0 {
        return true;
    }
    let prev = after_open.as_bytes()[i - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_')
}

/// Scans the body of a {{ ... }} region for its closing delimiter, honoring quoted strings
/// (both quote kinds, backslash escapes), r/.../ regex literals, and rejecting nested {{.
///
/// Byte-wise scan: every delimiter / quote / escape byte is ASCII, and UTF-8 continuation
/// bytes (>= 0x80) can never equal them, so stepping one byte at a time is equivalent to the
/// previous char-wise scan (including skipping an escaped multi-byte character).
fn find_var_close(after_open: &str, d: &Delims) -> Result<(usize, usize)> {
    let ve = &d.variable_end;
    let vs = &d.variable_start;
    let trim_close = &d.variable_end_trim;
    let bytes = after_open.as_bytes();
    let mut state = StringScan::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        match state {
            StringScan::StringEscape(q) => {
                state = StringScan::String(q);
                i += 1;
            }
            StringScan::String(q) => {
                if c == b'\\' {
                    state = StringScan::StringEscape(q);
                } else if c == q as u8 {
                    state = StringScan::Code;
                }
                i += 1;
            }
            StringScan::RegexEscape => {
                state = StringScan::Regex;
                i += 1;
            }
            StringScan::Regex => {
                if c == b'\\' {
                    state = StringScan::RegexEscape;
                } else if c == b'/' {
                    state = StringScan::Code;
                }
                i += 1;
            }
            StringScan::Code => {
                // `i` advances byte-wise, so it may sit inside a multi-byte character;
                // such a position can never start an ASCII delimiter, quote, or regex.
                let Some(rest) = after_open.get(i..) else {
                    i += 1;
                    continue;
                };
                if rest.starts_with(trim_close.as_str()) {
                    return Ok((i, trim_close.len()));
                }
                if rest.starts_with(ve.as_str()) {
                    return Ok((i, ve.len()));
                }
                if rest.starts_with(vs.as_str()) {
                    return Err(RunjucksError::new(format!(
                        "nested `{vs}` inside a variable expression is not allowed"
                    ))
                    .with_offset(i));
                }
                if is_regex_literal_start(after_open, i) {
                    state = StringScan::Regex;
                    i += 2;
                    continue;
                }
                if c == b'"' {
                    state = StringScan::String('"');
                    i += 1;
                    continue;
                }
                if c == b'\'' {
                    state = StringScan::String('\'');
                    i += 1;
                    continue;
                }
                i += 1;
            }
        }
    }
    Err(RunjucksError::new(format!(
        "unclosed variable tag: expected `{ve}` or `-{ve}` after `{vs}`"
    )))
}

/// Scans the body of a {% ... %} region for its closing delimiter (quoted strings and
/// r/.../ regex literals respected). Byte-wise, see find_var_close.
fn find_tag_close(after_open: &str, d: &Delims) -> Result<(usize, usize)> {
    let block_end = d.block_end.as_str();
    let trim_close = &d.block_end_trim;
    let bytes = after_open.as_bytes();
    let mut state = StringScan::Code;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        match state {
            StringScan::StringEscape(q) => {
                state = StringScan::String(q);
                i += 1;
            }
            StringScan::String(q) => {
                if c == b'\\' {
                    state = StringScan::StringEscape(q);
                } else if c == q as u8 {
                    state = StringScan::Code;
                }
                i += 1;
            }
            StringScan::RegexEscape => {
                state = StringScan::Regex;
                i += 1;
            }
            StringScan::Regex => {
                if c == b'\\' {
                    state = StringScan::RegexEscape;
                } else if c == b'/' {
                    state = StringScan::Code;
                }
                i += 1;
            }
            StringScan::Code => {
                // `i` advances byte-wise, so it may sit inside a multi-byte character;
                // such a position can never start an ASCII delimiter, quote, or regex.
                let Some(rest) = after_open.get(i..) else {
                    i += 1;
                    continue;
                };
                if rest.starts_with(trim_close.as_str()) {
                    return Ok((i, trim_close.len()));
                }
                if rest.starts_with(block_end) {
                    return Ok((i, block_end.len()));
                }
                // Nunjucks ends code mode at variable-end delimiters even inside a block tag,
                // but a variable end cannot close a block tag.
                if rest.starts_with(d.variable_end_trim.as_str())
                    || rest.starts_with(d.variable_end.as_str())
                {
                    return Err(RunjucksError::new(format!(
                        "expected block end {}, found {}",
                        block_end, d.variable_end
                    ))
                    .with_offset(i));
                }
                if is_regex_literal_start(after_open, i) {
                    state = StringScan::Regex;
                    i += 2;
                    continue;
                }
                if c == b'"' {
                    state = StringScan::String('"');
                    i += 1;
                    continue;
                }
                if c == b'\'' {
                    state = StringScan::String('\'');
                    i += 1;
                    continue;
                }
                i += 1;
            }
        }
    }
    Err(RunjucksError::new(format!(
        "unclosed template tag: expected `{block_end}` or `-{block_end}` after block start"
    )))
}

fn apply_var_trim(body: &str, trim_open: bool, trim_close: bool) -> String {
    let mut s = body;
    if trim_open {
        s = s.trim_start();
    }
    if trim_close {
        s = s.trim_end();
    }
    s.to_string()
}

/// `s` without leading JavaScript whitespace (`/^\s*/`, which includes U+FEFF and excludes U+0085).
fn trim_js_whitespace_start(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

/// `s` without trailing JavaScript whitespace (`/\s*$/`).
fn trim_js_whitespace_end(s: &str) -> &str {
    s.trim_end_matches(is_js_whitespace)
}

/// JavaScript `/\s/` character class (WhiteSpace + LineTerminator).
fn is_js_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' ')
        || matches!(c, '\u{000B}' | '\u{000C}' | '\u{00A0}' | '\u{1680}')
        || matches!(c, '\u{2000}'..='\u{200A}')
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}')
        || matches!(c, '\u{3000}' | '\u{FEFF}')
}

/// One lexical unit from a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    Text(String),
    Expression(String),
    Tag(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LexerMode {
    Normal,
    Raw,
    Verbatim,
}

/// Incremental lexer over a template string.
///
/// `RECORD` is only enabled on the error path (`tokenize_with_starts`); the normal lexer uses
/// `RECORD = false`, so token-start recording compiles away entirely.
#[derive(Debug, Clone)]
pub struct Lexer<'a>(LexerInner<'a, false>);

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        Self(LexerInner::with_options(input, LexerOptions::default()))
    }

    pub fn with_options(input: &'a str, opts: LexerOptions) -> Self {
        Self(LexerInner::with_options(input, opts))
    }

    pub fn next_token(&mut self) -> Result<Option<Token>> {
        self.0.next_token()
    }

    #[inline]
    pub fn rest(&self) -> &'a str {
        self.0.rest()
    }

    #[inline]
    pub fn is_eof(&self) -> bool {
        self.0.is_eof()
    }
}

#[derive(Debug, Clone)]
struct LexerInner<'a, const RECORD: bool> {
    input: &'a str,
    position: usize,
    mode: LexerMode,
    pending: Option<Token>,
    /// After `-%}` or `-}}`, strip leading whitespace from the next [`Token::Text`].
    strip_leading_next_text: bool,
    opts: LexerOptions,
    tags: Tags,
    delims: Delims,
    /// After a `{% … %}` tag when `trim_blocks` is on, strip the first newline from the next text.
    trim_block_newline: bool,
    /// `-` close marker on the `{% raw %}` / `{% verbatim %}` tag that entered raw mode.
    raw_open_trim_close: bool,
    /// Set with strip_leading_next_text when the '-' came from a raw/verbatim opening tag.
    /// Nunjucks applies that strip only to text directly after the raw end tag, so any
    /// intervening tag, variable, or comment cancels it.
    strip_only_adjacent_text: bool,
    /// Source byte offset where the `{% raw %}` / `{% verbatim %}` tag that entered the current
    /// raw/verbatim mode began (used only to locate unclosed-block errors).
    block_open_start: usize,
    /// When set, records the source start offset of every emitted token (error path only).
    record_starts: Option<Vec<usize>>,
    /// Start offset of the pending token (raw/verbatim literal followed by its end tag).
    pending_start: usize,
}

impl<'a, const RECORD: bool> LexerInner<'a, RECORD> {
    pub fn new(input: &'a str) -> Self {
        Self::with_options(input, LexerOptions::default())
    }

    pub fn with_options(input: &'a str, opts: LexerOptions) -> Self {
        let tags = opts.tags.clone().unwrap_or_default();
        let delims = Delims::new(&tags);
        Self {
            delims,
            input,
            position: 0,
            mode: LexerMode::Normal,
            pending: None,
            strip_leading_next_text: false,
            opts,
            tags,
            trim_block_newline: false,
            raw_open_trim_close: false,
            strip_only_adjacent_text: false,
            block_open_start: 0,
            record_starts: None,
            pending_start: 0,
        }
    }

    #[inline(always)]
    fn record_start(&mut self, start: usize) {
        if RECORD {
            if let Some(starts) = self.record_starts.as_mut() {
                starts.push(start);
            }
        }
    }

    #[inline]
    pub fn rest(&self) -> &'a str {
        self.input.get(self.position..).unwrap_or("")
    }

    #[inline]
    pub fn is_eof(&self) -> bool {
        self.position >= self.input.len()
    }

    fn skip_comment(&mut self) -> Result<()> {
        let start = self.position;
        let cs = &self.tags.comment_start;
        let ce = &self.tags.comment_end;
        let rest = self.rest();
        if !rest.starts_with(cs.as_str()) {
            return Err(RunjucksError::new(format!(
                "internal lexer error: expected `{cs}`"
            )));
        }
        let after_cs = &rest[cs.len()..];
        let Some(end_rel_after_cs) = after_cs.find(ce.as_str()) else {
            return Err(locate_lexer_error(
                RunjucksError::new(format!("unclosed comment: expected `{ce}` after `{cs}`")),
                self.input,
                start,
            ));
        };
        let inner = &after_cs[..end_rel_after_cs];
        // Nunjucks assigns `dropLeadingWhitespace` from the comment's own close marker, so a
        // comment without `-#}` cancels a `-` inherited from a preceding tag/variable/comment.
        self.strip_leading_next_text = inner.ends_with('-');
        self.strip_only_adjacent_text = false;
        self.position += cs.len() + end_rel_after_cs + ce.len();
        Ok(())
    }

    fn consume_variable(&mut self, trim_open: bool) -> Result<Token> {
        let start = self.position;
        let rest = self.rest();
        let open_len = if rest.starts_with(self.delims.variable_start_trim.as_str()) {
            self.delims.variable_start_trim.len()
        } else {
            self.delims.variable_start.len()
        };
        self.position += open_len;
        let after_open = self.rest();
        let (body_end, close_len) = match find_var_close(after_open, &self.delims) {
            Ok(v) => v,
            Err(e) => {
                let e = shift_relative_offset(e, open_len);
                return Err(locate_lexer_error(e, self.input, start));
            }
        };
        let trim_close = after_open[body_end..].starts_with(self.delims.variable_end_trim.as_str());
        let body = &after_open[..body_end];
        let expr = apply_var_trim(body, trim_open, trim_close);
        self.position += body_end + close_len;
        // Nunjucks assigns `dropLeadingWhitespace` from this variable's own end marker.
        self.strip_leading_next_text = trim_close;
        self.strip_only_adjacent_text = false;
        Ok(Token::Expression(expr))
    }

    /// Returns `true` for block-capture `{% set name %}` tags (as opposed to `{% set name = expr %}`).
    ///
    /// In Nunjucks 3.2.4, `parseSet` uses `skip(TOKEN_BLOCK_END)` rather than `advanceAfterBlockEnd`
    /// for block-capture `set`, so a closing `-%}` on `{% set x -%}` does not strip leading
    /// whitespace from the captured body (though `trimBlocks` still strips a single newline).
    fn is_block_set_tag(body: &str) -> bool {
        let Some(rest) = body.strip_prefix("set") else {
            return false;
        };
        if !rest.starts_with(|c: char| c.is_ascii_whitespace()) {
            return false;
        }
        !rest.contains('=')
    }

    fn consume_tag_at_position(&mut self) -> Result<(String, bool)> {
        let start = self.position;
        let rest = self.rest();
        let (body, total, trim_close) = match parse_tag_prefix(rest, &self.delims) {
            Ok(v) => v,
            Err(e) => return Err(locate_lexer_error(e, self.input, start)),
        };
        self.position += total;
        // Nunjucks clears `dropLeadingWhitespace` at every block start and sets it again only
        // from this tag's own closing `- %}`. Block-capture `{% set x -%}` uses `skip` and never
        // sets it.
        self.strip_leading_next_text = trim_close && !Self::is_block_set_tag(&body);
        self.strip_only_adjacent_text = false;
        // Nunjucks skips the newline after every block end when `trimBlocks` is on, even for `-%}`
        // (for `-%}` the later leading-whitespace strip subsumes it, except inside raw bodies).
        if self.opts.trim_blocks {
            self.trim_block_newline = true;
        }
        Ok((body, trim_close))
    }

    fn end_tag_name(mode: LexerMode) -> &'static str {
        match mode {
            LexerMode::Raw => "endraw",
            LexerMode::Verbatim => "endverbatim",
            LexerMode::Normal => "",
        }
    }

    fn open_tag_name(mode: LexerMode) -> &'static str {
        match mode {
            LexerMode::Raw => "raw",
            LexerMode::Verbatim => "verbatim",
            LexerMode::Normal => "",
        }
    }

    /// Nunjucks `parseRaw`: raw/verbatim bodies end at `{% endraw %}` / `{% endverbatim %}` using the
    /// **default** `{%` ... `%}` delimiters regardless of custom `tags`, and the closing tag may not
    /// carry `-` whitespace markers. Nested `{% raw %}` pairs are balanced. Returns
    /// `(literal_end, close_end)` byte offsets relative to `rest`, or `None` when no matching end tag
    /// exists (Nunjucks then parses the remainder as a normal template).
    fn find_nunjucks_raw_close(
        rest: &str,
        open_name: &str,
        end_name: &str,
    ) -> std::result::Result<(usize, usize), usize> {
        let bytes = rest.as_bytes();
        let mut pos = 0usize;
        // End of the last raw/endraw tag consumed while still inside the block.
        let mut consumed = 0usize;
        let mut level = 1usize;
        while pos < bytes.len() {
            let Some(rel) = rest[pos..].find("{%") else {
                return Err(consumed);
            };
            let tag_start = pos + rel;
            let mut i = tag_start + 2;
            while let Some(c) = rest[i..].chars().next() {
                if !is_js_whitespace(c) {
                    break;
                }
                i += c.len_utf8();
            }
            let name_start = i;
            let mut matched: Option<bool> = None;
            for (name, is_open) in [(open_name, true), (end_name, false)] {
                if rest[name_start..].starts_with(name) {
                    matched = Some(is_open);
                    i = name_start + name.len();
                    break;
                }
            }
            let Some(is_open) = matched else {
                pos = tag_start + 2;
                continue;
            };
            while let Some(c) = rest[i..].chars().next() {
                if !is_js_whitespace(c) {
                    break;
                }
                i += c.len_utf8();
            }
            if !rest[i..].starts_with("%}") {
                pos = tag_start + 2;
                continue;
            }
            let tag_end = i + 2;
            if is_open {
                level += 1;
                consumed = tag_end;
            } else {
                level -= 1;
                if level == 0 {
                    return Ok((tag_start, tag_end));
                }
                consumed = tag_end;
            }
            pos = tag_end;
        }
        Err(consumed)
    }

    fn next_token_block_mode(&mut self) -> Result<Option<Token>> {
        let mode = self.mode;
        let open_name = Self::open_tag_name(mode);
        let end_name = Self::end_tag_name(mode);
        let rest = self.rest();
        let literal_start = self.position;
        let found = Self::find_nunjucks_raw_close(rest, open_name, end_name);
        // `-` on the opening raw/verbatim close tag strips whitespace after the end tag, not the body.
        let open_trim_close = self.raw_open_trim_close;
        self.raw_open_trim_close = false;
        let (lit_end, close_end) = match found {
            Ok(v) => v,
            Err(consumed) => {
                // No matching end tag: Nunjucks emits the raw body collected so far (empty unless nested
                // raw tags were consumed) and parses the rest normally. Emit a synthetic end tag so the
                // parser closes the raw block, and resume normal lexing after the consumed portion.
                let mut literal = rest[..consumed].to_string();
                self.position += consumed;
                if consumed > 0 {
                    self.apply_trim_blocks_newline(&mut literal);
                } else if self.trim_block_newline {
                    // Nothing consumed: trimBlocks removes one newline only when the remainder
                    // starts with it. It must not carry across a following tag or expression.
                    let rest = self.rest();
                    if rest.starts_with('\n') {
                        self.position += 1;
                    } else if rest.starts_with("\r\n") {
                        self.position += 2;
                    }
                    self.trim_block_newline = false;
                }
                self.mode = LexerMode::Normal;
                if open_trim_close {
                    self.strip_leading_next_text = true;
                    self.strip_only_adjacent_text = true;
                }
                self.pending = Some(Token::Tag(end_name.to_string()));
                self.pending_start = literal_start;
                self.record_start(literal_start);
                return Ok(Some(Token::Text(literal)));
            }
        };
        let mut literal = rest[..lit_end].to_string();
        // `trimBlocks` after the opening `{% raw %}` / `{% verbatim %}` removes one leading newline
        // from the body.
        self.apply_trim_blocks_newline(&mut literal);
        self.position += close_end;
        // Nunjucks consumes the end tag with a regex, so `trimBlocks` never applies after it.
        self.trim_block_newline = false;
        if open_trim_close {
            self.strip_leading_next_text = true;
            self.strip_only_adjacent_text = true;
        }
        self.mode = LexerMode::Normal;
        if !literal.is_empty() {
            self.pending = Some(Token::Tag(end_name.to_string()));
            self.pending_start = literal_start + lit_end;
            self.record_start(literal_start);
            return Ok(Some(Token::Text(literal)));
        }
        self.record_start(literal_start + lit_end);
        Ok(Some(Token::Tag(end_name.to_string())))
    }

    /// Byte offset (within `text`, an emitted text token) of a stray comment end delimiter.
    ///
    /// Nunjucks scans template text for `commentEnd` outside comments and throws
    /// "unexpected end of comment". Comment bodies never become text tokens, and delimiters inside
    /// tags/variables are consumed by those regions, so only emitted text needs this check.
    fn stray_comment_end(&self, text: &str) -> Option<usize> {
        let ce = self.tags.comment_end.as_str();
        if ce.is_empty() {
            return None;
        }
        let at = text.find(ce)?;
        // Leading-strip may have removed characters before `at`; the offset is only used for
        // diagnostics, so report it relative to the emitted text.
        Some(at)
    }

    #[cold]
    #[inline(never)]
    fn unexpected_comment_end_error(&self, offset: usize) -> RunjucksError {
        locate_lexer_error(
            RunjucksError::new("unexpected end of comment"),
            self.input,
            offset,
        )
    }

    /// A raw/verbatim opening '-' strip only affects text directly after the raw end tag.
    fn cancel_nonadjacent_raw_strip(&mut self) {
        if self.strip_only_adjacent_text {
            self.strip_only_adjacent_text = false;
            self.strip_leading_next_text = false;
        }
    }

    /// Apply only the `trimBlocks` newline removal (not `-%}` leading-whitespace stripping).
    fn apply_trim_blocks_newline(&mut self, text: &mut String) {
        if self.trim_block_newline {
            if text.starts_with('\n') {
                text.remove(0);
            } else if text.starts_with("\r\n") {
                text.drain(..2);
            }
            self.trim_block_newline = false;
        }
    }

    /// Apply `trim_blocks` (strip leading `\n`) and `strip_leading_next_text` (`-%}` / `-}}`) to a text fragment.
    fn apply_leading_strip(&mut self, text: &mut String) {
        if self.strip_leading_next_text {
            let keep_from = text.len() - trim_js_whitespace_start(text).len();
            text.drain(..keep_from);
            self.strip_leading_next_text = false;
            self.strip_only_adjacent_text = false;
            self.trim_block_newline = false;
        } else if self.trim_block_newline {
            if text.starts_with('\n') {
                text.remove(0);
            } else if text.starts_with("\r\n") {
                text.drain(..2);
            }
            self.trim_block_newline = false;
        }
    }

    /// Nunjucks `lstripBlocks`: when the data token before a block start tag ends with the
    /// whitespace-only tail of the current line, drop that tail.
    ///
    /// Mirrors `Tokenizer.nextToken`: only block start tags (not comments or variables) trigger it,
    /// and only when `colno > 0 && colno <= tok.length`, where `colno` counts UTF-16 units since the
    /// last `\n` and `tok` is the data since the previous token. `\s` is JavaScript whitespace.
    fn apply_lstrip_trailing(&self, text: &mut String, kind: OpenKind, opener_pos: usize) {
        if !self.opts.lstrip_blocks || !matches!(kind, OpenKind::Tag { .. }) {
            return;
        }
        // `colno` is the number of UTF-16 units between the last `\n` and the opener. Only the
        // last `tok.length` units of the line can matter (`colno <= tok.length`), so scan backward
        // from the opener for at most that many units instead of rescanning the whole line.
        let limit: usize = text.chars().map(char::len_utf16).sum();
        if limit == 0 {
            return;
        }
        let before = &self.input[..opener_pos];
        let mut colno = 0usize;
        for c in before.chars().rev() {
            if c == '\n' {
                break;
            }
            colno += c.len_utf16();
            if colno > limit {
                break;
            }
        }
        if colno == 0 || colno > limit {
            return;
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        let tail = &units[units.len() - colno..];
        if tail
            .iter()
            .all(|&u| char::from_u32(u as u32).is_some_and(is_js_whitespace))
        {
            let kept = String::from_utf16_lossy(&units[..units.len() - colno]);
            *text = kept;
        }
    }

    fn next_token_normal(&mut self) -> Result<Option<Token>> {
        loop {
            if self.is_eof() {
                return Ok(None);
            }

            let rest = self.rest();

            match next_opener(rest, &self.delims) {
                None => {
                    let start = self.position;
                    let mut text = rest.to_owned();
                    self.apply_leading_strip(&mut text);
                    if let Some(at) = self.stray_comment_end(&text) {
                        return Err(self.unexpected_comment_end_error(start + at));
                    }
                    self.position = self.input.len();
                    self.record_start(start);
                    return Ok(Some(Token::Text(text)));
                }
                Some((0, OpenKind::Comment { .. })) => {
                    self.cancel_nonadjacent_raw_strip();
                    self.skip_comment()?;
                    continue;
                }
                Some((0, OpenKind::Tag { .. })) => {
                    self.cancel_nonadjacent_raw_strip();
                    let tag_start = self.position;
                    let (body, own_trim_close) = self.consume_tag_at_position()?;
                    self.record_start(tag_start);
                    if body == "raw" {
                        self.block_open_start = tag_start;
                        self.mode = LexerMode::Raw;
                        // Only this opener's own close marker counts; a '-' inherited from a
                        // preceding trimming tag does not strip after the raw end tag.
                        self.raw_open_trim_close = own_trim_close;
                        self.strip_leading_next_text = false;
                        self.strip_only_adjacent_text = false;
                    } else if body == "verbatim" {
                        self.mode = LexerMode::Verbatim;
                        self.block_open_start = tag_start;
                        self.raw_open_trim_close = own_trim_close;
                        self.strip_leading_next_text = false;
                        self.strip_only_adjacent_text = false;
                    }
                    return Ok(Some(Token::Tag(body)));
                }
                Some((0, OpenKind::Var { trim_open })) => {
                    self.cancel_nonadjacent_raw_strip();
                    let start = self.position;
                    let t = self.consume_variable(trim_open)?;
                    self.record_start(start);
                    return Ok(Some(t));
                }
                Some((idx, kind)) => {
                    let start = self.position;
                    let mut text = rest[..idx].to_owned();
                    let opener_pos = self.position + idx;
                    self.apply_lstrip_trailing(&mut text, kind, opener_pos);
                    self.apply_leading_strip(&mut text);
                    let trim_open = matches!(
                        kind,
                        OpenKind::Tag { trim_open: true }
                            | OpenKind::Var { trim_open: true }
                            | OpenKind::Comment { trim_open: true }
                    );
                    if trim_open {
                        let keep = trim_js_whitespace_end(&text).len();
                        text.truncate(keep);
                    }
                    // A stray comment end delimiter in template text is an error in Nunjucks.
                    if let Some(at) = self.stray_comment_end(&text) {
                        return Err(self.unexpected_comment_end_error(start + at));
                    }
                    self.position += idx;
                    if text.is_empty() {
                        continue;
                    }
                    self.record_start(start);
                    return Ok(Some(Token::Text(text)));
                }
            }
        }
    }

    pub fn next_token(&mut self) -> Result<Option<Token>> {
        if let Some(t) = self.pending.take() {
            self.record_start(self.pending_start);
            return Ok(Some(t));
        }
        match self.mode {
            LexerMode::Normal => self.next_token_normal(),
            LexerMode::Raw | LexerMode::Verbatim => self.next_token_block_mode(),
        }
    }
}

/// Resolves a lexer error's recorded (region-relative) byte offset to an absolute 1-based
/// line/column in `input`. `region_start` is the absolute offset of the region the error was
/// raised in. Error path only.
#[cold]
#[inline(never)]
fn locate_lexer_error(err: RunjucksError, input: &str, region_start: usize) -> RunjucksError {
    if err.line().is_some() {
        return err;
    }
    let rel = err.offset().unwrap_or(0);
    let abs = region_start.saturating_add(rel).min(input.len());
    let (line, column) = crate::errors::line_col_at(input, abs);
    err.with_offset(abs).with_location(line, column)
}

/// Converts an offset relative to the region body (after the opener) into one relative to the
/// opener itself (error path only).
#[cold]
#[inline(never)]
fn shift_relative_offset(err: RunjucksError, open_len: usize) -> RunjucksError {
    match err.offset() {
        Some(rel) => err.with_offset(rel + open_len),
        None => err,
    }
}

/// Tokenizes `input` and also returns the source byte offset at which each token starts
/// (parallel to the returned tokens). Used only on the error path to map parser token
/// indices back to source positions.
#[cold]
#[inline(never)]
pub(crate) fn tokenize_with_starts(
    input: &str,
    opts: LexerOptions,
) -> Result<(Vec<Token>, Vec<usize>)> {
    if input.is_empty() {
        return Ok((vec![Token::Text(String::new())], vec![0]));
    }
    let mut lexer = LexerInner::<true>::with_options(input, opts);
    lexer.record_starts = Some(Vec::new());
    let mut tokens = Vec::new();
    while let Some(t) = lexer.next_token()? {
        tokens.push(t);
    }
    let starts = lexer.record_starts.take().unwrap_or_default();
    Ok((tokens, starts))
}

/// Tokenizes the full `input` into a [`Vec`] of [`Token`]s.
///
/// An empty string yields a single [`Token::Text`] with empty content.
///
/// # Examples
///
/// ```
/// use runjucks_core::lexer::{tokenize, Token};
///
/// let tokens = tokenize("Hi {{ name }}").unwrap();
/// assert!(matches!(tokens[0], Token::Text(_)));
/// assert!(matches!(tokens[1], Token::Expression(_)));
/// ```
pub fn tokenize(input: &str) -> Result<Vec<Token>> {
    tokenize_with_options(input, LexerOptions::default())
}

/// Like [`tokenize`] but with explicit [`LexerOptions`].
pub fn tokenize_with_options(input: &str, opts: LexerOptions) -> Result<Vec<Token>> {
    if input.is_empty() {
        return Ok(vec![Token::Text(String::new())]);
    }
    let mut lexer = LexerInner::<false>::with_options(input, opts);
    // Heuristic: fewer tokens for long plain-text runs; more when delimiter-heavy. Cap to avoid huge
    // allocations on pathological inputs (full arena/interning is deferred until parse benches justify it).
    // Slightly higher estimate on delimiter-heavy templates reduces `Vec` growth (validate with
    // `cargo bench -p runjucks_core --bench parse_hotspots`).
    let est = (input.len() / 20).saturating_add(4).min(8192);
    let mut tokens = Vec::with_capacity(est);
    while let Some(t) = lexer.next_token()? {
        tokens.push(t);
    }
    Ok(tokens)
}
