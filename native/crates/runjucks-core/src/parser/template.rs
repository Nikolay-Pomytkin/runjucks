//! `{% … %}` statement parsing: `if` / `elif` / `else`, `for`, `set`, `include`, `import`, `from`, `switch`, `extends` (expression), `block`, `macro`.

#![allow(clippy::manual_contains)]

use crate::ast::{Expr, ForVars, IfBranch, MacroDef, MacroParam, Node, SwitchCase};
use crate::errors::{Result, RunjucksError};
use crate::extension::ExtensionTagMeta;
use crate::lexer::Token;
use crate::parser::expr::parse_macro_param_segment;
use crate::parser::parse_expr;
use crate::parser::split::split_top_level_commas;
use std::collections::{HashMap, HashSet};

/// Longer keywords first so `elseif` does not match as `else`, `endblock` before `block`, etc.
const TAG_KEYWORDS: &[&str] = &[
    "endswitch",
    "endset",
    "elseif",
    "elif",
    "endcall",
    "endfilter",
    "endblock",
    "endmacro",
    "endif",
    "endfor",
    "endeach",
    "endall",
    "extends",
    "include",
    "import",
    "from",
    "macro",
    "call",
    "filter",
    "block",
    "switch",
    "case",
    "default",
    "asyncEach",
    "asyncAll",
    "ifAsync",
    "for",
    "set",
    "if",
    "else",
];

/// Built-in tag names that cannot be used as custom extension tags.
pub(crate) fn is_reserved_tag_keyword(s: &str) -> bool {
    TAG_KEYWORDS.iter().any(|&k| k == s)
        || matches!(s, "raw" | "verbatim" | "endraw" | "endverbatim")
}

pub(crate) struct ParseCtx<'a> {
    pub ext_tags: &'a HashMap<String, ExtensionTagMeta>,
    pub ext_closing: &'a HashSet<String>,
}

/// True when s is kw followed by an ASCII space (the original common path).
#[inline]
fn starts_with_keyword_space(s: &str, kw: &str) -> bool {
    s.len() > kw.len() && s.starts_with(kw) && s.as_bytes()[kw.len()] == b' '
}

/// True when s is kw followed by Nunjucks whitespace or a Nunjucks delimiter.
/// Quotes do not terminate a Nunjucks symbol, so an adjacent quoted string is not a separator.
/// Closing tags and else accept no delimiter-adjacent arguments in Nunjucks.
#[inline]
fn starts_with_keyword_separator(s: &str, kw: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() <= kw.len() || !s.starts_with(kw) {
        return false;
    }
    match bytes[kw.len()] {
        b' ' | b'\t' | b'\n' | b'\r' => true,
        b if b < 128 => {
            is_nunjucks_delim(char::from(b))
                && !matches!(
                    kw,
                    "else"
                        | "endif"
                        | "endfor"
                        | "endeach"
                        | "endall"
                        | "endblock"
                        | "endmacro"
                        | "endfilter"
                        | "endcall"
                        | "endset"
                        | "endswitch"
                )
        }
        0xc2 => bytes.get(kw.len() + 1) == Some(&0xa0),
        _ => false,
    }
}

/// Nunjucks lexer whitespace (`whitespaceChars = " \n\t\r\xA0"`).
#[inline]
fn is_nunjucks_ws(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\t' | '\r' | '\u{a0}')
}

/// Nunjucks lexer delimiters (`delimChars`). A custom tag name ends at whitespace or one of these,
/// so `{% foo-bar %}`, `{% foo[1] %}`, `{% foo{a: 1} %}` and `{% foo-(1) %}` all invoke `foo`.
#[inline]
fn is_nunjucks_delim(c: char) -> bool {
    matches!(
        c,
        '(' | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '%'
            | '*'
            | '-'
            | '+'
            | '~'
            | '/'
            | '#'
            | ','
            | ':'
            | '|'
            | '.'
            | '<'
            | '>'
            | '='
            | '!'
    )
}

/// Length in bytes of the leading Nunjucks symbol (identifier-like token) of `s`.
fn nunjucks_symbol_len(s: &str) -> usize {
    s.char_indices()
        .find(|&(_, c)| is_nunjucks_ws(c) || is_nunjucks_delim(c))
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

/// Resolves the registered custom extension tag (opening or closing) named by a tag body whose
/// first whitespace-delimited word `kw` is not itself registered.
///
/// Nunjucks reads the tag name as a lexer symbol, which also ends at delimiter characters, so
/// `{% foo-bar %}` names `foo`. The whole word wins when it is registered verbatim (runjucks also
/// allows delimiter characters inside registered tag names, e.g. `foo-bar`), and a registered
/// opening tag wins over a registered closing tag with the same name.
fn extension_symbol_alias<'a>(
    kw: &str,
    ctx: &ParseCtx<'a>,
) -> Option<(&'a str, Option<&'a ExtensionTagMeta>)> {
    if kw.is_empty()
        || ctx.ext_tags.contains_key(kw)
        || ctx.ext_closing.contains(kw)
        || is_reserved_tag_keyword(kw)
    {
        return None;
    }
    let n = nunjucks_symbol_len(kw);
    if n == 0 || n == kw.len() {
        return None;
    }
    let sym = &kw[..n];
    if let Some((k, m)) = ctx.ext_tags.get_key_value(sym) {
        return Some((k.as_str(), Some(m)));
    }
    if let Some(k) = ctx.ext_closing.get(sym) {
        return Some((k.as_str(), None));
    }
    None
}

fn strip_first_tag_word<'a>(body: &'a str, tag: &str) -> Result<&'a str> {
    let s = body.trim();
    if s == tag {
        return Ok("");
    }
    if let Some(rest) = s.strip_prefix(tag) {
        // Arguments may be separated by any Nunjucks whitespace, or start directly with a
        // delimiter (`{% foo-1 %}`, `{% foo[x] %}`).
        if let Some(c) = rest.chars().next() {
            if is_nunjucks_ws(c) {
                return Ok(rest.trim_start_matches(is_nunjucks_ws));
            }
            if is_nunjucks_delim(c) {
                return Ok(rest);
            }
        }
    }
    Err(RunjucksError::new(format!(
        "malformed extension tag: expected `{tag}` or `{tag} …`"
    )))
}

fn parse_extension_stmt(
    tokens: &[Token],
    i: &mut usize,
    meta: &ExtensionTagMeta,
    tag_kw: &str,
    ctx: &ParseCtx<'_>,
) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected extension tag"));
    };
    let rest = strip_first_tag_word(body, tag_kw)?;
    *i += 1;
    let body_nodes = if let Some(ref end) = meta.end_tag {
        let nodes = parse_until_extension_end(tokens, i, end, ctx)?;
        if *i >= tokens.len() {
            return Err(RunjucksError::new(format!(
                "unclosed `{{% {tag_kw} %}}`: missing `{{% {end} %}}`"
            )));
        }
        *i += 1;
        Some(nodes)
    } else {
        None
    };
    Ok(Node::ExtensionTag {
        extension_name: meta.extension_name.clone(),
        tag: tag_kw.to_string(),
        args: rest.trim().to_string(),
        body: body_nodes,
    })
}

#[inline]
fn lookup_tag_keyword(word: &str) -> Option<&'static str> {
    match word {
        "endswitch" => Some("endswitch"),
        "endset" => Some("endset"),
        "elseif" => Some("elseif"),
        "elif" => Some("elif"),
        "endcall" => Some("endcall"),
        "endfilter" => Some("endfilter"),
        "endblock" => Some("endblock"),
        "endmacro" => Some("endmacro"),
        "endif" => Some("endif"),
        "endfor" => Some("endfor"),
        "endeach" => Some("endeach"),
        "endall" => Some("endall"),
        "extends" => Some("extends"),
        "include" => Some("include"),
        "import" => Some("import"),
        "from" => Some("from"),
        "macro" => Some("macro"),
        "call" => Some("call"),
        "filter" => Some("filter"),
        "block" => Some("block"),
        "switch" => Some("switch"),
        "case" => Some("case"),
        "default" => Some("default"),
        "asyncEach" => Some("asyncEach"),
        "asyncAll" => Some("asyncAll"),
        "ifAsync" => Some("ifAsync"),
        "for" => Some("for"),
        "set" => Some("set"),
        "if" => Some("if"),
        "else" => Some("else"),
        _ => None,
    }
}

#[inline]
fn first_tag_keyword<'a>(body: &'a str, ctx: &ParseCtx<'_>) -> &'a str {
    let s = body.trim();
    let bytes = s.as_bytes();
    let mut end = 0;
    while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
        end += 1;
    }
    if let Some(kw) = lookup_tag_keyword(&s[..end]) {
        if end == bytes.len() || bytes[end] == b' ' {
            return kw;
        }
        if starts_with_keyword_separator(s, kw) {
            let next = bytes[end];
            // Preserve previously registered custom tag names containing delimiter characters,
            // except for the existing precedence of call(...).
            if (!ctx.ext_tags.is_empty() || !ctx.ext_closing.is_empty())
                && is_nunjucks_delim(char::from(next))
                && !s.starts_with("call(")
            {
                let word = s.split_whitespace().next().unwrap_or("");
                if ctx.ext_tags.contains_key(word) || ctx.ext_closing.contains(word) {
                    return word;
                }
            }
            return kw;
        }
    }
    s.split_whitespace().next().unwrap_or("")
}

fn strip_keyword_prefix<'a>(body: &'a str, kws: &[&str]) -> Result<&'a str> {
    let s = body.trim();
    for kw in kws {
        if s == *kw {
            return Ok("");
        }
        if starts_with_keyword_space(s, kw) {
            return Ok(s[kw.len() + 1..].trim_start());
        }
    }
    for kw in kws {
        if starts_with_keyword_separator(s, kw) {
            return Ok(s[kw.len()..].trim_start());
        }
    }
    Err(RunjucksError::new(format!(
        "expected tag starting with one of {kws:?}, got {body:?}"
    )))
}

/// Strips the call keyword from a call statement.
fn strip_call_prefix(body: &str) -> Result<&str> {
    let s = body.trim();
    if s == "call" {
        return Ok("");
    }
    if let Some(rest) = s.strip_prefix("call ") {
        return Ok(rest.trim_start());
    }
    if starts_with_keyword_separator(s, "call") {
        return Ok(s[4..].trim_start());
    }
    Err(RunjucksError::new(format!(
        "expected tag starting with `call`, got {body:?}"
    )))
}

fn peek_tag_keyword<'a>(tokens: &'a [Token], i: usize, ctx: &ParseCtx<'_>) -> Option<&'a str> {
    match tokens.get(i)? {
        Token::Tag(b) => Some(first_tag_keyword(b, ctx)),
        _ => None,
    }
}

fn expect_tag(tokens: &[Token], i: &mut usize, kws: &[&str], ctx: &ParseCtx<'_>) -> Result<()> {
    let Some(Token::Tag(b)) = tokens.get(*i) else {
        return Err(RunjucksError::new("expected `{% %}` tag"));
    };
    let kw = first_tag_keyword(b, ctx);
    if !kws.iter().any(|k| *k == kw) {
        return Err(RunjucksError::new(format!(
            "expected one of {kws:?}, found `{kw}`"
        )));
    }
    // Nunjucks advanceAfterBlockEnd requires the block end right after the keyword.
    if !strip_keyword_prefix(b, &[kw])?.trim().is_empty() {
        return Err(RunjucksError::new(format!(
            "expected block end in {kw} statement"
        )));
    }
    *i += 1;
    Ok(())
}

fn parse_for_header(rest: &str) -> Result<(ForVars, Expr)> {
    let s = rest.trim();
    let pos = s
        .find(" in ")
        .ok_or_else(|| RunjucksError::new("expected `for <names> in <expr>`"))?;
    let left = s[..pos].trim();
    let right = s[pos + 4..].trim();
    let names: Vec<String> = left
        .split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if names.is_empty() {
        return Err(RunjucksError::new("`for` requires at least one variable"));
    }
    for n in &names {
        if !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(RunjucksError::new("invalid `for` variable name"));
        }
    }
    let vars = if names.len() == 1 {
        ForVars::Single(names[0].clone())
    } else {
        ForVars::Multi(names)
    };
    Ok((vars, parse_expr(right)?))
}

fn find_set_equals(after_set: &str) -> Option<usize> {
    let bytes = after_set.as_bytes();
    let mut i = 0usize;
    let mut in_dq = false;
    let mut escaped = false;
    while i < bytes.len() {
        let c = bytes[i];
        if in_dq {
            if escaped {
                escaped = false;
                i += 1;
                continue;
            }
            if c == b'\\' {
                escaped = true;
                i += 1;
                continue;
            }
            if c == b'"' {
                in_dq = false;
            }
            i += 1;
            continue;
        }
        if c == b'"' {
            in_dq = true;
            i += 1;
            continue;
        }
        if c == b'=' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_set_targets(lhs: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for part in lhs.split(',') {
        let name = part.trim();
        if name.is_empty() {
            // Nunjucks parseSet requires a primary expression for every comma-separated target.
            return Err(RunjucksError::new("`set` target must be an identifier"));
        }
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(RunjucksError::new("`set` target must be an identifier"));
        }
        out.push(name.to_string());
    }
    if out.is_empty() {
        return Err(RunjucksError::new("expected at least one `set` target"));
    }
    Ok(out)
}

/// Strips trailing `ignore missing`, `without context`, and `with context` (longest-first where needed).
fn strip_trailing_include_modifiers(mut s: &str) -> (&str, bool, Option<bool>) {
    let mut ignore_missing = false;
    let mut with_context: Option<bool> = None;
    loop {
        let t = s.trim_end();
        const WOC: &[u8] = b"without context";
        const WC: &[u8] = b"with context";
        const IM: &[u8] = b"ignore missing";
        let b = t.as_bytes();
        if b.len() >= WOC.len() && b[b.len() - WOC.len()..].eq_ignore_ascii_case(WOC) {
            s = t[..t.len() - WOC.len()].trim_end();
            with_context = Some(false);
            continue;
        }
        if b.len() >= WC.len() && b[b.len() - WC.len()..].eq_ignore_ascii_case(WC) {
            s = t[..t.len() - WC.len()].trim_end();
            with_context = Some(true);
            continue;
        }
        if b.len() >= IM.len() && b[b.len() - IM.len()..].eq_ignore_ascii_case(IM) {
            s = t[..t.len() - IM.len()].trim_end();
            ignore_missing = true;
            continue;
        }
        s = t;
        break;
    }
    (s.trim(), ignore_missing, with_context)
}

/// Byte index of `needle` in `rest` only when outside double-quoted regions (`\"` escapes respected).
fn find_keyword_outside_quotes(rest: &str, needle: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let nlen = needle.len();
    if nlen == 0 || rest.len() < nlen {
        return None;
    }
    let mut i = 0usize;
    let mut in_dq = false;
    let mut escaped = false;
    while i + nlen <= bytes.len() {
        if in_dq {
            if escaped {
                escaped = false;
                i += 1;
                continue;
            }
            if bytes[i] == b'\\' {
                escaped = true;
                i += 1;
                continue;
            }
            if bytes[i] == b'"' {
                in_dq = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_dq = true;
            i += 1;
            continue;
        }
        // `i` advances byte-wise and may sit inside a multi-byte character (e.g. U+FEFF);
        // such a position can never start the ASCII `needle`.
        if rest.as_bytes()[i..].starts_with(needle.as_bytes()) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_simple_ident(rest: &str) -> Result<(String, &str)> {
    let s = rest.trim();
    let end = s
        .char_indices()
        .find(|(_, c)| !c.is_ascii_alphanumeric() && *c != '_')
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    if end == 0 {
        return Err(RunjucksError::new("expected identifier"));
    }
    let name = s[..end].to_string();
    Ok((name, s[end..].trim_start()))
}

fn parse_import_as_suffix(rest_after_alias: &str) -> Result<Option<bool>> {
    let t = rest_after_alias.trim();
    if t.is_empty() {
        return Ok(None);
    }
    if t == "without context" {
        return Ok(Some(false));
    }
    if t == "with context" {
        return Ok(Some(true));
    }
    Err(RunjucksError::new(format!(
        "expected end of tag, `with context`, or `without context`, found {t:?}"
    )))
}

fn split_comma_outside_quotes(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_dq = false;
    let mut escaped = false;
    while i < bytes.len() {
        if in_dq {
            if escaped {
                escaped = false;
                i += 1;
                continue;
            }
            if bytes[i] == b'\\' {
                escaped = true;
                i += 1;
                continue;
            }
            if bytes[i] == b'"' {
                in_dq = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_dq = true;
            i += 1;
            continue;
        }
        if bytes[i] == b',' {
            out.push(s[start..i].trim());
            start = i + 1;
        }
        i += 1;
    }
    out.push(s[start..].trim());
    out
}

fn strip_trailing_with_context_segment(seg: &str) -> (&str, Option<bool>) {
    let t = seg.trim();
    if let Some(p) = t.strip_suffix("without context") {
        return (p.trim_end(), Some(false));
    }
    if let Some(p) = t.strip_suffix("with context") {
        return (p.trim_end(), Some(true));
    }
    (t, None)
}

fn parse_from_import_name_segment(seg: &str) -> Result<(String, Option<String>, Option<bool>)> {
    let (core, wc_seg) = strip_trailing_with_context_segment(seg);
    let core = core.trim();
    if let Some(idx) = find_keyword_outside_quotes(core, " as ") {
        let left = core[..idx].trim();
        let right = core[idx + 4..].trim();
        if left.starts_with('_') {
            return Err(RunjucksError::new(
                "names starting with an underscore cannot be imported",
            ));
        }
        let (export_name, tail_left) = parse_simple_ident(left)?;
        if !tail_left.trim().is_empty() {
            return Err(RunjucksError::new("invalid `from` import name"));
        }
        let (alias, tail) = parse_simple_ident(right)?;
        if !tail.trim().is_empty() {
            return Err(RunjucksError::new("unexpected tokens after `as` alias"));
        }
        return Ok((export_name, Some(alias), wc_seg));
    }
    let (name, tail) = parse_simple_ident(core)?;
    if !tail.trim().is_empty() {
        return Err(RunjucksError::new(
            "unexpected tokens in `from` import list",
        ));
    }
    if name.starts_with('_') {
        return Err(RunjucksError::new(
            "names starting with an underscore cannot be imported",
        ));
    }
    Ok((name, None, wc_seg))
}

fn parse_import_stmt(tokens: &[Token], i: &mut usize, _ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `import` tag"));
    };
    let rest = strip_keyword_prefix(body, &["import"])?;
    let idx = find_keyword_outside_quotes(rest, " as ")
        .ok_or_else(|| RunjucksError::new("expected `{% import <expr> as <name> %}`"))?;
    let template_part = rest[..idx].trim();
    let after_as = rest[idx + 4..].trim();
    let template = parse_expr(template_part)?;
    let (alias, after_alias) = parse_simple_ident(after_as)?;
    let with_context = parse_import_as_suffix(after_alias)?;
    *i += 1;
    Ok(Node::Import {
        template,
        alias,
        with_context,
    })
}

fn parse_from_stmt(tokens: &[Token], i: &mut usize, _ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `from` tag"));
    };
    let rest = strip_keyword_prefix(body, &["from"])?;
    let idx = find_keyword_outside_quotes(rest, " import ")
        .ok_or_else(|| RunjucksError::new("expected `{% from <expr> import <names> %}`"))?;
    let template_part = rest[..idx].trim();
    let list_part = rest[idx + " import ".len()..].trim();
    if list_part.is_empty() {
        return Err(RunjucksError::new(
            "expected at least one name in `from` import list",
        ));
    }
    let template = parse_expr(template_part)?;
    let segments = split_comma_outside_quotes(list_part);
    let mut names: Vec<(String, Option<String>)> = Vec::new();
    let mut with_context: Option<bool> = None;
    for seg in segments {
        if seg.is_empty() {
            continue;
        }
        let (export_name, alias, wc) = parse_from_import_name_segment(seg)?;
        names.push((export_name, alias));
        if let Some(w) = wc {
            with_context = Some(w);
        }
    }
    if names.is_empty() {
        return Err(RunjucksError::new(
            "expected at least one name in `from` import list",
        ));
    }
    *i += 1;
    Ok(Node::FromImport {
        template,
        names,
        with_context,
    })
}

fn parse_block_name(rest: &str) -> Result<String> {
    let mut it = rest.split_whitespace();
    let name = it
        .next()
        .ok_or_else(|| RunjucksError::new("`block` requires a name"))?;
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(RunjucksError::new("invalid `block` name"));
    }
    if it.next().is_some() {
        return Err(RunjucksError::new("unexpected tokens after `block` name"));
    }
    Ok(name.to_string())
}

fn parse_macro_header(rest: &str) -> Result<(String, Vec<MacroParam>)> {
    let rest = rest.trim();
    let open = rest
        .find('(')
        .ok_or_else(|| RunjucksError::new("expected `macro name(...)`"))?;
    let name_part = rest[..open].trim();
    if name_part.is_empty()
        || !name_part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(RunjucksError::new("invalid macro name"));
    }
    let close = rest
        .rfind(')')
        .ok_or_else(|| RunjucksError::new("unclosed `)` in macro"))?;
    let inner = rest[open + 1..close].trim();
    let params: Vec<MacroParam> = if inner.is_empty() {
        vec![]
    } else {
        split_top_level_commas(inner)
            .into_iter()
            .map(parse_macro_param_segment)
            .collect::<Result<_>>()?
    };
    let tail = rest[close + 1..].trim();
    if !tail.is_empty() {
        return Err(RunjucksError::new("unexpected tokens after macro header"));
    }
    Ok((name_part.to_string(), params))
}

/// True when tag `body` closes a block extension whose end tag is `end`. Nunjucks extension
/// parsers consume the end tag with `advanceAfterBlockEnd`, which requires the block end right
/// after the tag name, so only `end` alone (plus ignored trailing whitespace) closes the block;
/// `end` followed by arguments or delimiters is an error, as in Nunjucks.
fn is_extension_end_tag(body: &str, end: &str) -> bool {
    body.trim() == end
}

/// Parses a block-extension body until its end tag (tag not consumed).
fn parse_until_extension_end(
    tokens: &[Token],
    i: &mut usize,
    end: &str,
    ctx: &ParseCtx<'_>,
) -> Result<Vec<Node>> {
    let mut out = Vec::new();
    while *i < tokens.len() {
        if let Some(Token::Tag(b)) = tokens.get(*i) {
            if is_extension_end_tag(b, end) {
                break;
            }
        }
        out.push(parse_node(tokens, i, ctx)?);
    }
    Ok(out)
}

/// Parses a sequence of nodes until a tag whose first keyword is in `stop` (tag not consumed).
fn parse_until_tags(
    tokens: &[Token],
    i: &mut usize,
    stop: &[&str],
    ctx: &ParseCtx<'_>,
) -> Result<Vec<Node>> {
    let mut out = Vec::new();
    while *i < tokens.len() {
        if let Some(kw) = peek_tag_keyword(tokens, *i, ctx) {
            if stop.iter().any(|s| *s == kw) {
                break;
            }
        }
        out.push(parse_node(tokens, i, ctx)?);
    }
    Ok(out)
}

fn parse_if_chain(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `if` tag"));
    };
    let cond_s = strip_keyword_prefix(body, &["if"])?;
    let cond = parse_expr(cond_s)?;
    *i += 1;
    let mut branches = vec![IfBranch {
        cond: Some(cond),
        body: parse_until_tags(tokens, i, &["elif", "elseif", "else", "endif"], ctx)?,
    }];
    loop {
        if *i >= tokens.len() {
            return Err(RunjucksError::new(
                "unclosed `{% if %}`: missing `{% endif %}`",
            ));
        }
        let Token::Tag(b) = &tokens[*i] else {
            return Err(RunjucksError::new("internal parse state"));
        };
        let kw = first_tag_keyword(b, ctx);
        match kw {
            "elif" | "elseif" => {
                let rest = strip_keyword_prefix(b, &["elif", "elseif"])?;
                let c = parse_expr(rest)?;
                *i += 1;
                branches.push(IfBranch {
                    cond: Some(c),
                    body: parse_until_tags(tokens, i, &["elif", "elseif", "else", "endif"], ctx)?,
                });
            }
            "else" => {
                if !strip_keyword_prefix(b, &["else"])?.trim().is_empty() {
                    return Err(RunjucksError::new("expected block end in else statement"));
                }
                *i += 1;
                let body = parse_until_tags(tokens, i, &["endif"], ctx)?;
                branches.push(IfBranch { cond: None, body });
                expect_tag(tokens, i, &["endif"], ctx)?;
                return Ok(Node::If { branches });
            }
            "endif" => {
                if !strip_keyword_prefix(b, &["endif"])?.trim().is_empty() {
                    return Err(RunjucksError::new("expected block end in endif statement"));
                }
                *i += 1;
                return Ok(Node::If { branches });
            }
            _ => {
                return Err(RunjucksError::new(format!(
                    "unexpected tag `{kw}` inside `if` block"
                )));
            }
        }
    }
}

fn parse_for_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `for` tag"));
    };
    let rest = strip_keyword_prefix(body, &["for"])?;
    let (vars, iter) = parse_for_header(rest)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["else", "endfor"], ctx)?;
    let else_body = if peek_tag_keyword(tokens, *i, ctx).as_deref() == Some("else") {
        if let Some(Token::Tag(eb)) = tokens.get(*i) {
            if !strip_keyword_prefix(eb, &["else"])?.trim().is_empty() {
                return Err(RunjucksError::new("expected block end in else statement"));
            }
        }
        *i += 1;
        Some(parse_until_tags(tokens, i, &["endfor"], ctx)?)
    } else {
        None
    };
    expect_tag(tokens, i, &["endfor"], ctx)?;
    Ok(Node::For {
        vars,
        iter,
        body,
        else_body,
    })
}

fn parse_set_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `set` tag"));
    };
    let after = strip_keyword_prefix(body, &["set"])?;
    if let Some(eq_pos) = find_set_equals(after) {
        let lhs = after[..eq_pos].trim();
        let rhs = after[eq_pos + 1..].trim();
        let targets = parse_set_targets(lhs)?;
        let value = parse_expr(rhs)?;
        *i += 1;
        return Ok(Node::Set {
            targets,
            value: Some(value),
            body: None,
        });
    }
    let targets = parse_set_targets(after.trim())?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["endset"], ctx)?;
    expect_tag(tokens, i, &["endset"], ctx)?;
    Ok(Node::Set {
        targets,
        value: None,
        body: Some(body),
    })
}

fn parse_include_stmt(tokens: &[Token], i: &mut usize, _ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `include` tag"));
    };
    let rest0 = strip_keyword_prefix(body, &["include"])?;
    let (expr_src, ignore_missing, with_context) = strip_trailing_include_modifiers(rest0);
    let template = parse_expr(expr_src.trim())?;
    *i += 1;
    Ok(Node::Include {
        template,
        ignore_missing,
        with_context,
    })
}

fn parse_switch_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `switch` tag"));
    };
    let rest = strip_keyword_prefix(body, &["switch"])?;
    let expr = parse_expr(rest)?;
    *i += 1;
    // Content before the first `case` / `default` is dropped (Nunjucks `parseSwitch`).
    while *i < tokens.len()
        && !matches!(
            peek_tag_keyword(tokens, *i, ctx),
            Some("case" | "default" | "endswitch")
        )
    {
        parse_node(tokens, i, ctx)?;
    }
    let mut cases: Vec<SwitchCase> = Vec::new();
    let mut default_body: Option<Vec<Node>> = None;
    // Nunjucks always parses the first branch as a `case`: a leading `{% default %}` becomes a
    // case whose condition is the variable `default` (and its body is not a default branch).
    if matches!(peek_tag_keyword(tokens, *i, ctx), Some("case" | "default")) {
        loop {
            let Token::Tag(b) = &tokens[*i] else {
                return Err(RunjucksError::new("internal parse state"));
            };
            let cond = if peek_tag_keyword(tokens, *i, ctx) == Some("case") {
                parse_expr(strip_keyword_prefix(b, &["case"])?)?
            } else {
                if !strip_keyword_prefix(b, &["default"])?.is_empty() {
                    return Err(RunjucksError::new("unexpected content after `default`"));
                }
                Expr::Variable("default".to_string())
            };
            *i += 1;
            let body = parse_until_tags(tokens, i, &["case", "default", "endswitch"], ctx)?;
            cases.push(SwitchCase { cond, body });
            if *i >= tokens.len() {
                return Err(RunjucksError::new(
                    "unclosed `{% switch %}`: missing `{% endswitch %}`",
                ));
            }
            if peek_tag_keyword(tokens, *i, ctx) != Some("case") {
                break;
            }
        }
    }
    if *i >= tokens.len() {
        return Err(RunjucksError::new(
            "unclosed `{% switch %}`: missing `{% endswitch %}`",
        ));
    }
    match peek_tag_keyword(tokens, *i, ctx) {
        Some("default") => {
            let Token::Tag(b) = &tokens[*i] else {
                return Err(RunjucksError::new("internal parse state"));
            };
            if !strip_keyword_prefix(b, &["default"])?.is_empty() {
                return Err(RunjucksError::new("unexpected content after `default`"));
            }
            *i += 1;
            // The default body runs until `{% endswitch %}`; a `case`/`default` inside it is an
            // unexpected tag, as in Nunjucks.
            default_body = Some(parse_until_tags(tokens, i, &["endswitch"], ctx)?);
            expect_tag(tokens, i, &["endswitch"], ctx)?;
        }
        Some("endswitch") => {
            if let Some(Token::Tag(eb)) = tokens.get(*i) {
                if !strip_keyword_prefix(eb, &["endswitch"])?.trim().is_empty() {
                    return Err(RunjucksError::new(
                        "expected block end in endswitch statement",
                    ));
                }
            }
            *i += 1;
        }
        _ => {
            return Err(RunjucksError::new(
                "unclosed `{% switch %}`: missing `{% endswitch %}`",
            ));
        }
    }
    Ok(Node::Switch {
        expr,
        cases,
        default_body,
    })
}

fn parse_extends_stmt(tokens: &[Token], i: &mut usize, _ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `extends` tag"));
    };
    let rest = strip_keyword_prefix(body, &["extends"])?;
    let parent = parse_expr(rest.trim())?;
    *i += 1;
    Ok(Node::Extends { parent })
}

fn parse_block_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `block` tag"));
    };
    let rest = strip_keyword_prefix(body, &["block"])?;
    let block_name = parse_block_name(rest)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["endblock"], ctx)?;
    let Some(Token::Tag(eb)) = tokens.get(*i) else {
        return Err(RunjucksError::new("expected `{% endblock %}`"));
    };
    let after = strip_keyword_prefix(eb, &["endblock"])?;
    let end_name = after.trim();
    if !end_name.is_empty() && end_name != block_name {
        return Err(RunjucksError::new(format!(
            "`endblock` name `{end_name}` does not match `block {block_name}`"
        )));
    }
    *i += 1;
    Ok(Node::Block {
        name: block_name,
        body: body.into(),
    })
}

fn parse_filter_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `filter` tag"));
    };
    let rest = strip_keyword_prefix(body, &["filter"])?;
    let (name, args, kwargs) = crate::parser::expr::parse_filter_tag_header(rest)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["endfilter"], ctx)?;
    expect_tag(tokens, i, &["endfilter"], ctx)?;
    Ok(Node::FilterBlock {
        name,
        args,
        kwargs,
        body,
    })
}

/// After `call`, optional `(a, b, …)` is the caller-signature; the rest must be a macro call expression.
fn split_call_caller_prefix(rest: &str) -> Result<(Vec<MacroParam>, String)> {
    let rest = rest.trim();
    if !rest.starts_with('(') {
        return Ok((vec![], rest.to_string()));
    }
    let mut depth = 0i32;
    let mut end = None;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end.ok_or_else(|| RunjucksError::new("unclosed `(` in `{% call`"))?;
    let inner = rest[1..end].trim();
    let params: Vec<MacroParam> = if inner.is_empty() {
        vec![]
    } else {
        split_top_level_commas(inner)
            .into_iter()
            .map(parse_macro_param_segment)
            .collect::<Result<_>>()?
    };
    let tail = rest[end + 1..].trim();
    if tail.is_empty() {
        return Err(RunjucksError::new(
            "`{% call %}` requires a macro call after the caller signature",
        ));
    }
    Ok((params, tail.to_string()))
}

fn parse_call_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `call` tag"));
    };
    let rest = strip_call_prefix(body)?;
    let (caller_params, callee_src) = split_call_caller_prefix(rest)?;
    let callee = parse_expr(&callee_src)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["endcall"], ctx)?;
    expect_tag(tokens, i, &["endcall"], ctx)?;
    Ok(Node::CallBlock {
        caller_params: caller_params.into(),
        callee,
        body: body.into(),
    })
}

fn parse_macro_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `macro` tag"));
    };
    let rest = strip_keyword_prefix(body, &["macro"])?;
    let (name, params) = parse_macro_header(rest)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["endmacro"], ctx)?;
    expect_tag(tokens, i, &["endmacro"], ctx)?;
    Ok(Node::MacroDef(MacroDef { name, params, body }))
}

/// `{% raw %}…{% endraw %}` / `{% verbatim %}…{% endverbatim %}` — lexer emits literal [`Token::Text`]
/// between opening and closing tags (including nested inner raw/verbatim pairs).
fn parse_raw_block(
    tokens: &[Token],
    i: &mut usize,
    close_tags: &[&str],
    ctx: &ParseCtx<'_>,
) -> Result<Node> {
    let Some(Token::Tag(open)) = tokens.get(*i) else {
        return Err(RunjucksError::new("internal: expected raw/verbatim tag"));
    };
    // Nunjucks advanceAfterBlockEnd: nothing but whitespace may follow 'raw' / 'verbatim'.
    let open_kw = if close_tags.contains(&"endraw") { "raw" } else { "verbatim" };
    if !strip_keyword_prefix(open, &[open_kw])?.trim().is_empty() {
        return Err(RunjucksError::new(format!(
            "expected block end in {open_kw} statement"
        )));
    }
    *i += 1;
    let mut content = String::new();
    if let Some(Token::Text(s)) = tokens.get(*i) {
        content = s.clone();
        *i += 1;
    }
    expect_tag(tokens, i, close_tags, ctx)?;
    Ok(Node::Text(content.into()))
}

fn parse_async_each_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `asyncEach` tag"));
    };
    let rest = strip_keyword_prefix(body, &["asyncEach"])?;
    let (vars, iter) = parse_for_header(rest)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["else", "endeach"], ctx)?;
    let else_body = if peek_tag_keyword(tokens, *i, ctx).as_deref() == Some("else") {
        if let Some(Token::Tag(eb)) = tokens.get(*i) {
            if !strip_keyword_prefix(eb, &["else"])?.trim().is_empty() {
                return Err(RunjucksError::new("expected block end in else statement"));
            }
        }
        *i += 1;
        Some(parse_until_tags(tokens, i, &["endeach"], ctx)?)
    } else {
        None
    };
    expect_tag(tokens, i, &["endeach"], ctx)?;
    Ok(Node::AsyncEach {
        vars,
        iter,
        body,
        else_body,
    })
}

fn parse_async_all_stmt(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `asyncAll` tag"));
    };
    let rest = strip_keyword_prefix(body, &["asyncAll"])?;
    let (vars, iter) = parse_for_header(rest)?;
    *i += 1;
    let body = parse_until_tags(tokens, i, &["else", "endall"], ctx)?;
    let else_body = if peek_tag_keyword(tokens, *i, ctx).as_deref() == Some("else") {
        if let Some(Token::Tag(eb)) = tokens.get(*i) {
            if !strip_keyword_prefix(eb, &["else"])?.trim().is_empty() {
                return Err(RunjucksError::new("expected block end in else statement"));
            }
        }
        *i += 1;
        Some(parse_until_tags(tokens, i, &["endall"], ctx)?)
    } else {
        None
    };
    expect_tag(tokens, i, &["endall"], ctx)?;
    Ok(Node::AsyncAll {
        vars,
        iter,
        body,
        else_body,
    })
}

fn parse_if_async_chain(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    let Token::Tag(body) = &tokens[*i] else {
        return Err(RunjucksError::new("internal: expected `ifAsync` tag"));
    };
    let cond_s = strip_keyword_prefix(body, &["ifAsync"])?;
    let cond = parse_expr(cond_s)?;
    *i += 1;
    let mut branches = vec![IfBranch {
        cond: Some(cond),
        body: parse_until_tags(tokens, i, &["elif", "elseif", "else", "endif"], ctx)?,
    }];
    loop {
        if *i >= tokens.len() {
            return Err(RunjucksError::new(
                "unclosed `{% ifAsync %}`: missing `{% endif %}`",
            ));
        }
        let Token::Tag(b) = &tokens[*i] else {
            return Err(RunjucksError::new("internal parse state"));
        };
        let kw = first_tag_keyword(b, ctx);
        match kw {
            "elif" | "elseif" => {
                let rest = strip_keyword_prefix(b, &["elif", "elseif"])?;
                let c = parse_expr(rest)?;
                *i += 1;
                branches.push(IfBranch {
                    cond: Some(c),
                    body: parse_until_tags(tokens, i, &["elif", "elseif", "else", "endif"], ctx)?,
                });
            }
            "else" => {
                if !strip_keyword_prefix(b, &["else"])?.trim().is_empty() {
                    return Err(RunjucksError::new("expected block end in else statement"));
                }
                *i += 1;
                let body = parse_until_tags(tokens, i, &["endif"], ctx)?;
                branches.push(IfBranch { cond: None, body });
                expect_tag(tokens, i, &["endif"], ctx)?;
                return Ok(Node::IfAsync { branches });
            }
            "endif" => {
                *i += 1;
                return Ok(Node::IfAsync { branches });
            }
            _ => {
                return Err(RunjucksError::new(format!(
                    "unexpected tag `{kw}` inside `ifAsync` block"
                )));
            }
        }
    }
}

fn parse_node(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    crate::stack_guard::grow(|| parse_node_inner(tokens, i, ctx))
}

fn parse_node_inner(tokens: &[Token], i: &mut usize, ctx: &ParseCtx<'_>) -> Result<Node> {
    match &tokens[*i] {
        Token::Text(s) => {
            *i += 1;
            Ok(Node::Text(std::sync::Arc::from(s.as_str())))
        }
        Token::Expression(inner) => {
            let e = parse_expr(inner)?;
            *i += 1;
            Ok(Node::Output(vec![e]))
        }
        Token::Tag(body) => {
            let kw = first_tag_keyword(body, ctx);
            match kw {
                "if" => parse_if_chain(tokens, i, ctx),
                "for" => parse_for_stmt(tokens, i, ctx),
                "switch" => parse_switch_stmt(tokens, i, ctx),
                "set" => parse_set_stmt(tokens, i, ctx),
                "include" => parse_include_stmt(tokens, i, ctx),
                "import" => parse_import_stmt(tokens, i, ctx),
                "from" => parse_from_stmt(tokens, i, ctx),
                "extends" => parse_extends_stmt(tokens, i, ctx),
                "block" => parse_block_stmt(tokens, i, ctx),
                "filter" => parse_filter_stmt(tokens, i, ctx),
                "call" => parse_call_stmt(tokens, i, ctx),
                "macro" => parse_macro_stmt(tokens, i, ctx),
                "asyncEach" => parse_async_each_stmt(tokens, i, ctx),
                "asyncAll" => parse_async_all_stmt(tokens, i, ctx),
                "ifAsync" => parse_if_async_chain(tokens, i, ctx),
                "raw" => parse_raw_block(tokens, i, &["endraw"], ctx),
                "verbatim" => parse_raw_block(tokens, i, &["endverbatim"], ctx),
                "elif" | "elseif" | "else" | "endif" | "endfor" | "endeach" | "endall"
                | "endblock" | "endmacro" | "endfilter" | "endcall" | "case" | "default"
                | "endswitch" | "endset" | "endraw" | "endverbatim" => Err(RunjucksError::new(
                    format!("unexpected `{{%{body}%}}` (no matching opening tag)"),
                )),
                _ => {
                    if let Some((alias, meta)) = extension_symbol_alias(kw, ctx) {
                        return match meta {
                            Some(meta) => parse_extension_stmt(tokens, i, meta, alias, ctx),
                            None => Err(RunjucksError::new(format!(
                                "unexpected `{{%{body}%}}` (extension end tag `{alias}` without matching opening tag)"
                            ))),
                        };
                    }
                    if ctx.ext_closing.contains(kw) {
                        return Err(RunjucksError::new(format!(
                            "unexpected `{{%{body}%}}` (extension end tag `{kw}` without matching opening tag)"
                        )));
                    }
                    if let Some(meta) = ctx.ext_tags.get(kw) {
                        return parse_extension_stmt(tokens, i, meta, kw, ctx);
                    }
                    Err(RunjucksError::new(format!(
                        "unsupported tag keyword `{kw}`"
                    )))
                }
            }
        }
    }
}

pub(crate) fn parse_template_tokens(
    tokens: &[Token],
    ext_tags: &HashMap<String, ExtensionTagMeta>,
    ext_closing: &HashSet<String>,
) -> Result<Node> {
    let ctx = ParseCtx {
        ext_tags,
        ext_closing,
    };
    let mut i = 0usize;
    let mut nodes = Vec::with_capacity(tokens.len().min(65536));
    while i < tokens.len() {
        match parse_node(tokens, &mut i, &ctx) {
            Ok(node) => nodes.push(node),
            // `i` is the index of the token the error was raised at (or `tokens.len()` at EOF).
            Err(e) => return Err(e.with_token_index(i)),
        }
    }
    Ok(Node::Root(nodes))
}
