//! Expression parsing for `{{ … }}` bodies (Nunjucks-style precedence).
//!
//! Reference: `nunjucks/nunjucks/src/parser.js` (`parseExpression` → `parseOr` → … → `parsePrimary`).

use crate::ast::{BinOp, CompareOp, Expr, MacroParam, UnaryOp};
use crate::errors::{Result, RunjucksError};
use crate::parser::split::split_top_level_commas;
use nom::branch::alt;
use nom::character::complete::{char, digit1};
use nom::combinator::{all_consuming, map_res, opt, recognize};
use nom::IResult;
use nom::Parser;
use serde_json::{json, Value};

/// Keyword arguments in a `foo(a, b, k=v)` call.
type CallKwArgs = Vec<(String, Expr)>;
/// Positional and keyword pieces of a `foo(a, b, k=v)` call.
type CallArgParts = (Vec<Expr>, CallKwArgs);

fn trim_start(s: &str) -> &str {
    s.trim_start()
}

/// True if `s` has a full ASCII keyword of length `kw_len` at the start (not a prefix of a longer identifier).
fn keyword_boundary(s: &str, kw_len: usize) -> bool {
    s.as_bytes()
        .get(kw_len)
        .is_none_or(|&b| !b.is_ascii_alphanumeric() && b != b'_')
}

fn parse_keyword<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
    let input = trim_start(input);
    if input.starts_with(kw) && keyword_boundary(input, kw.len()) {
        Some(&input[kw.len()..])
    } else {
        None
    }
}

fn parse_string(input: &str) -> IResult<&str, String> {
    let input = trim_start(input);
    let mut chars = input.chars();
    let quote = match chars.next() {
        Some('"') => '"',
        Some('\'') => '\'',
        _ => {
            return Err(nom::Err::Error(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Tag,
            )));
        }
    };
    let rest = &input[quote.len_utf8()..];
    let mut out = String::new();
    let mut i = 0usize;
    let rest_bytes = rest.as_bytes();
    while i < rest_bytes.len() {
        let c = rest[i..].chars().next().unwrap();
        if c == quote {
            return Ok((&rest[i + c.len_utf8()..], out));
        }
        if c == '\\' {
            i += 1;
            let Some(esc) = rest.get(i..).and_then(|s| s.chars().next()) else {
                return Err(nom::Err::Failure(nom::error::Error::new(
                    input,
                    nom::error::ErrorKind::Escaped,
                )));
            };
            match esc {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                q if q == quote => out.push(q),
                _ => out.push(esc),
            }
            i += esc.len_utf8();
            continue;
        }
        out.push(c);
        i += c.len_utf8();
    }
    Err(nom::Err::Failure(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Tag,
    )))
}

fn parse_number(input: &str) -> IResult<&str, Value> {
    let input = trim_start(input);
    map_res(
        recognize((
            opt(char('-')),
            alt((recognize((digit1, char('.'), opt(digit1))), digit1)),
            opt((
                alt((char('e'), char('E'))),
                opt(alt((char('+'), char('-')))),
                digit1,
            )),
        )),
        |s: &str| -> std::result::Result<Value, ()> {
            let has_exp = s.contains('e') || s.contains('E');
            if has_exp || s.contains('.') {
                let x = s.parse::<f64>().map_err(|_| ())?;
                if !x.is_finite() {
                    return Err(());
                }
                if (has_exp || s.ends_with('.'))
                    && x.fract() == 0.0
                    && !(x == 0.0 && x.is_sign_negative())
                    && x >= (i64::MIN as f64)
                    && x < (i64::MAX as f64)
                {
                    return Ok(json!(x as i64));
                }
                Ok(json!(x))
            } else if let Ok(n) = s.parse::<i64>() {
                Ok(json!(n))
            } else {
                let x = s.parse::<f64>().map_err(|_| ())?;
                if !x.is_finite() {
                    return Err(());
                }
                Ok(json!(x))
            }
        },
    )
    .parse(input)
}

fn parse_bool_or_none(input: &str) -> IResult<&str, Value> {
    let input = trim_start(input);
    if input.starts_with("true") && keyword_boundary(input, 4) {
        return Ok((&input[4..], json!(true)));
    }
    if input.starts_with("false") && keyword_boundary(input, 5) {
        return Ok((&input[5..], json!(false)));
    }
    if input.starts_with("none") && keyword_boundary(input, 4) {
        return Ok((&input[4..], Value::Null));
    }
    if input.starts_with("null") && keyword_boundary(input, 4) {
        return Ok((&input[4..], Value::Null));
    }
    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Tag,
    )))
}

fn parse_identifier(input: &str) -> IResult<&str, String> {
    let input = trim_start(input);
    let mut chars = input.chars();
    let first = match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => c,
        _ => {
            return Err(nom::Err::Error(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Tag,
            )));
        }
    };
    let len_first = first.len_utf8();
    let take = input[len_first..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .map(|c| c.len_utf8())
        .sum::<usize>();
    let end = len_first + take;
    Ok((&input[end..], input[..end].to_string()))
}

/// `ident` or `foo.bar` filter names (Nunjucks [`parseFilterName`](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/parser.js)).
fn parse_filter_name(input: &str) -> IResult<&str, String> {
    let (mut rest, mut name) = parse_identifier(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('.') {
            let (r3, part) = parse_identifier(trim_start(r2))?;
            name.push('.');
            name.push_str(&part);
            rest = r3;
        } else {
            break;
        }
    }
    Ok((rest, name))
}

fn simple_ident_str(s: &str) -> bool {
    let mut ch = s.chars();
    let Some(first) = ch.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    ch.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// If `seg` is `name = expr` at depth 0 (not `==`), returns `(name, expr source)`.
fn split_call_kw_seg(seg: &str) -> Option<(&str, &str)> {
    let seg = seg.trim();
    let bytes = seg.as_bytes();
    let mut depth = 0i32;
    let mut in_string: Option<u8> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = in_string {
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
            if c == q {
                in_string = None;
            }
            i += 1;
            continue;
        }
        if c == b'r'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'/'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            i += 2;
            let mut rx_esc = false;
            while i < bytes.len() {
                let rc = bytes[i];
                if rx_esc {
                    rx_esc = false;
                } else if rc == b'\\' {
                    rx_esc = true;
                } else if rc == b'/' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'"' || c == b'\'' {
            in_string = Some(c);
            i += 1;
            continue;
        }
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    i += 2;
                    continue;
                }
                if i > 0 && matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>') {
                    i += 1;
                    continue;
                }
                let left = seg[..i].trim();
                let right = seg[i + 1..].trim();
                if simple_ident_str(left) {
                    return Some((left, right));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// After `(` of a call, splits at the matching `)` and returns `(rest_after_close, inner)`.
fn split_call_inner_rest(rest_after_open_paren: &str) -> IResult<&str, &str> {
    let s = trim_start(rest_after_open_paren);
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_string: Option<u8> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = in_string {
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
            if c == q {
                in_string = None;
            }
            i += 1;
            continue;
        }
        if c == b'r'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'/'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            i += 2;
            let mut rx_esc = false;
            while i < bytes.len() {
                let rc = bytes[i];
                if rx_esc {
                    rx_esc = false;
                } else if rc == b'\\' {
                    rx_esc = true;
                } else if rc == b'/' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'"' || c == b'\'' {
            in_string = Some(c);
            i += 1;
            continue;
        }
        match c {
            b'(' => depth += 1,
            b')' if depth == 0 => {
                return Ok((&s[i + 1..], &s[..i]));
            }
            b')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    Err(nom::Err::Failure(nom::error::Error::new(
        s,
        nom::error::ErrorKind::Tag,
    )))
}

fn parse_call_argument_list_inner(inner: &str) -> Result<CallArgParts> {
    let inner = inner.trim();
    if inner.is_empty() {
        return Ok((vec![], vec![]));
    }
    let segs = split_top_level_commas(inner);
    let mut pos = Vec::new();
    let mut kw = Vec::new();
    for seg in segs {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        if let Some((name, rhs)) = split_call_kw_seg(seg) {
            kw.push((name.to_string(), parse_expression(rhs)?));
        } else {
            pos.push(parse_expression(seg)?);
        }
    }
    Ok((pos, kw))
}

fn parse_call_argument_list(input: &str) -> IResult<&str, CallArgParts> {
    let input = trim_start(input);
    if let Some(r) = input.strip_prefix(')') {
        return Ok((r, (vec![], vec![])));
    }
    let (rest, inner) = split_call_inner_rest(input)?;
    match parse_call_argument_list_inner(inner) {
        Ok(pair) => Ok((rest, pair)),
        Err(_) => Err(nom::Err::Failure(nom::error::Error::new(
            inner,
            nom::error::ErrorKind::Verify,
        ))),
    }
}

/// Index of the closing `]` for subscript content (caller has already consumed the opening `[`).
fn bracket_content_end(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = in_string {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == q {
                in_string = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_string = Some(c),
            '[' => depth += 1,
            ']' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn has_top_level_colon(body: &str) -> bool {
    let mut d_paren = 0i32;
    let mut d_bracket = 0i32;
    let mut d_brace = 0i32;
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    for c in body.chars() {
        if let Some(q) = in_string {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == q {
                in_string = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_string = Some(c),
            '(' => d_paren += 1,
            ')' => d_paren -= 1,
            '[' => d_bracket += 1,
            ']' => d_bracket -= 1,
            '{' => d_brace += 1,
            '}' => d_brace -= 1,
            ':' if d_paren == 0 && d_bracket == 0 && d_brace == 0 => return true,
            _ => {}
        }
    }
    false
}

fn split_top_level_colon(body: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut d_paren = 0i32;
    let mut d_bracket = 0i32;
    let mut d_brace = 0i32;
    let mut in_string: Option<char> = None;
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        if let Some(q) = in_string {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == q {
                in_string = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_string = Some(c),
            '(' => d_paren += 1,
            ')' => d_paren -= 1,
            '[' => d_bracket += 1,
            ']' => d_bracket -= 1,
            '{' => d_brace += 1,
            '}' => d_brace -= 1,
            ':' if d_paren == 0 && d_bracket == 0 && d_brace == 0 => {
                parts.push(body[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(body[start..].trim());
    parts
}

fn parse_optional_slice_segment(
    seg: &str,
) -> std::result::Result<Option<Expr>, nom::Err<nom::error::Error<&str>>> {
    let seg = seg.trim();
    if seg.is_empty() {
        return Ok(None);
    }
    all_consuming(parse_inline_if)
        .parse(seg)
        .map(|(_, e)| Some(e))
}

fn parse_subscript(input: &str) -> IResult<&str, Expr> {
    let end = bracket_content_end(input).ok_or_else(|| {
        nom::Err::Failure(nom::error::Error::new(input, nom::error::ErrorKind::Tag))
    })?;
    let body = trim_start(&input[..end]);
    let rest = &input[end + 1..];

    if !has_top_level_colon(body) {
        let (_, e) = all_consuming(parse_inline_if).parse(body)?;
        return Ok((rest, e));
    }

    let segs = split_top_level_colon(body);
    if segs.len() > 3 {
        return Err(nom::Err::Failure(nom::error::Error::new(
            body,
            nom::error::ErrorKind::TooLarge,
        )));
    }
    let start_e = parse_optional_slice_segment(segs.first().copied().unwrap_or(""))?;
    let stop_e = parse_optional_slice_segment(segs.get(1).copied().unwrap_or(""))?;
    let step_e = parse_optional_slice_segment(segs.get(2).copied().unwrap_or(""))?;
    let start = start_e.map(Box::new);
    let stop = stop_e.map(Box::new);
    let step = step_e.map(Box::new);
    Ok((rest, Expr::Slice { start, stop, step }))
}

fn parse_postfix(input: &str, mut node: Expr) -> IResult<&str, Expr> {
    let mut rest = input;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('.') {
            let (r3, attr) = parse_lookup_name(trim_start(r2))?;
            node = Expr::GetAttr {
                base: Box::new(node),
                attr,
            };
            rest = r3;
            continue;
        }
        if let Some(r2) = r.strip_prefix('[') {
            let (r4, idx) = parse_subscript(trim_start(r2))?;
            node = Expr::GetItem {
                base: Box::new(node),
                index: Box::new(idx),
            };
            rest = r4;
            continue;
        }
        if let Some(r2) = r.strip_prefix('(') {
            let (r3, (args, kwargs)) = parse_call_argument_list(r2)?;
            // `(range)(3)` calls `range`: parentheses around a callee do not change dispatch.
            let mut callee = node;
            while matches!(
                callee,
                Expr::Unary {
                    op: UnaryOp::Group,
                    ..
                }
            ) {
                let Expr::Unary { expr, .. } = &mut callee else {
                    unreachable!();
                };
                let inner = take_expr(expr.as_mut());
                callee = inner;
            }
            node = Expr::Call {
                callee: Box::new(callee),
                args,
                kwargs,
            };
            rest = r3;
            continue;
        }
        break;
    }
    Ok((rest, node))
}

fn parse_list_literal(input: &str) -> IResult<&str, Expr> {
    let input = trim_start(input);
    let after = input.strip_prefix('[').ok_or_else(|| {
        nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Tag))
    })?;
    let mut rest = trim_start(after);
    if let Some(r) = rest.strip_prefix(']') {
        return Ok((r, Expr::List(vec![])));
    }
    let mut items = Vec::new();
    loop {
        let (r, e) = parse_inline_if(rest)?;
        items.push(e);
        let r = trim_start(r);
        if let Some(r2) = r.strip_prefix(']') {
            return Ok((r2, Expr::List(items)));
        }
        let r = r.strip_prefix(',').ok_or_else(|| {
            nom::Err::Failure(nom::error::Error::new(r, nom::error::ErrorKind::Tag))
        })?;
        rest = trim_start(r);
    }
}

fn parse_dict_literal(input: &str) -> IResult<&str, Expr> {
    let input = trim_start(input);
    let after = input.strip_prefix('{').ok_or_else(|| {
        nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Tag))
    })?;
    let mut rest = trim_start(after);
    if let Some(r) = rest.strip_prefix('}') {
        return Ok((r, Expr::Dict(vec![])));
    }
    let mut pairs = Vec::new();
    loop {
        let (r, k) = parse_dict_key(rest)?;
        let r = trim_start(r);
        let r = r.strip_prefix(':').ok_or_else(|| {
            nom::Err::Failure(nom::error::Error::new(r, nom::error::ErrorKind::Tag))
        })?;
        let (r, v) = parse_inline_if(trim_start(r))?;
        pairs.push((k, v));
        let r = trim_start(r);
        if let Some(r2) = r.strip_prefix('}') {
            return Ok((r2, Expr::Dict(pairs)));
        }
        let r = r.strip_prefix(',').ok_or_else(|| {
            nom::Err::Failure(nom::error::Error::new(r, nom::error::ErrorKind::Tag))
        })?;
        rest = trim_start(r);
    }
}

/// `true` for `+`/`-` binary chains, or parentheses already marked around one.
fn is_additive_chain(e: &Expr) -> bool {
    match e {
        Expr::Binary {
            op: BinOp::Add | BinOp::Sub,
            ..
        } => true,
        Expr::Unary {
            op: UnaryOp::Group, ..
        } => true,
        _ => false,
    }
}

/// Nunjucks lexer whitespace inside code.
fn is_nj_ws(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\t' | '\r' | '\u{a0}')
}

/// Nunjucks `delimChars`.
fn is_nj_delim(c: char) -> bool {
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

enum Word<'a> {
    Int(&'a str),
    Float(String),
    Bool(bool),
    None,
    Symbol(&'a str),
}

/// Reads one Nunjucks code token that is not a string, regex, or delimiter.
///
/// The lexer extracts until whitespace or a delimiter, then classifies the text: a run of
/// ASCII digits is an int, and if `.` follows it becomes a float (fraction digits optional);
/// `true`/`false`/`none`/`null` are literals; anything else, including `1e5`, `0x10`, `$a`,
/// is a symbol.
fn parse_word(input: &str) -> IResult<&str, Word<'_>> {
    let input = input.trim_start_matches(is_nj_ws);
    let end = input
        .char_indices()
        .find(|(_, c)| is_nj_ws(*c) || is_nj_delim(*c))
        .map(|(i, _)| i)
        .unwrap_or(input.len());
    if end == 0 {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        )));
    }
    let word = &input[..end];
    let rest = &input[end..];
    if word.bytes().all(|b| b.is_ascii_digit()) {
        if let Some(after_dot) = rest.strip_prefix('.') {
            let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
            let lit = format!("{word}.{}", &after_dot[..frac_len]);
            return Ok((&after_dot[frac_len..], Word::Float(lit)));
        }
        return Ok((rest, Word::Int(word)));
    }
    Ok((
        rest,
        match word {
            "true" => Word::Bool(true),
            "false" => Word::Bool(false),
            "none" | "null" => Word::None,
            _ => Word::Symbol(word),
        },
    ))
}

fn number_literal(x: f64) -> Value {
    if !x.is_finite() {
        return crate::value::nonfinite_value(x).unwrap_or(Value::Null);
    }
    if x.fract() == 0.0
        && !(x == 0.0 && x.is_sign_negative())
        && x >= i64::MIN as f64
        && x < i64::MAX as f64
    {
        return json!(x as i64);
    }
    json!(x)
}

fn word_to_expr(word: Word<'_>) -> Expr {
    match word {
        // `parseInt(tok, 10)` / `parseFloat` produce doubles, so integer literals beyond
        // 2^53 round to the nearest representable value.
        Word::Int(s) => Expr::Literal(number_literal(s.parse::<f64>().unwrap_or(f64::NAN))),
        Word::Float(s) => Expr::Literal(number_literal(s.parse::<f64>().unwrap_or(f64::NAN))),
        Word::Bool(b) => Expr::Literal(json!(b)),
        Word::None => Expr::Literal(Value::Null),
        Word::Symbol(s) => Expr::Variable(s.to_string()),
    }
}

/// Name after `.` in a lookup: must be a symbol token, not a number or `true`/`false`/`none`/`null`.
fn parse_lookup_name(input: &str) -> IResult<&str, String> {
    let (rest, word) = parse_word(input)?;
    match word {
        Word::Symbol(s) => Ok((rest, s.to_string())),
        _ => Err(nom::Err::Failure(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        ))),
    }
}

/// Dict literal key: Nunjucks parses a primary (with postfix) but compiles only string
/// literals and symbol names.
fn parse_dict_key(input: &str) -> IResult<&str, Expr> {
    let input = trim_start(input);
    if let Ok((rest, v)) = parse_string(input) {
        return Ok((rest, Expr::Literal(json!(v))));
    }
    let (rest, name) = parse_lookup_name(input)?;
    // Postfix after the key (`a.b`, `a[0]`, `a()`) makes the key a lookup/call, which
    // Nunjucks rejects at compile time.
    let after = trim_start(rest);
    if after.starts_with('.') || after.starts_with('[') || after.starts_with('(') {
        return Err(nom::Err::Failure(nom::error::Error::new(
            rest,
            nom::error::ErrorKind::Tag,
        )));
    }
    Ok((rest, Expr::Variable(name)))
}

fn parse_atom(input: &str) -> IResult<&str, Expr> {
    crate::stack_guard::grow(|| parse_atom_inner(input))
}

fn parse_atom_inner(input: &str) -> IResult<&str, Expr> {
    let input = trim_start(input);
    if let Some(after) = input.strip_prefix('(') {
        // Nunjucks parenthesized groups are aggregates: `(a, b)` compiles to the JavaScript
        // comma operator and yields the last element. `()` and trailing commas are errors.
        let mut items = Vec::new();
        let mut rest = after;
        if trim_start(rest).starts_with(')') {
            return Err(nom::Err::Failure(nom::error::Error::new(
                rest,
                nom::error::ErrorKind::Tag,
            )));
        }
        loop {
            let (r, e) = parse_inline_if(rest)?;
            items.push(e);
            let r = trim_start(r);
            if let Some(r2) = r.strip_prefix(',') {
                let r2 = trim_start(r2);
                if r2.starts_with(')') {
                    return Err(nom::Err::Failure(nom::error::Error::new(
                        r2,
                        nom::error::ErrorKind::Tag,
                    )));
                }
                rest = r2;
                continue;
            }
            let r = r.strip_prefix(')').ok_or_else(|| {
                nom::Err::Failure(nom::error::Error::new(r, nom::error::ErrorKind::Tag))
            })?;
            // Always keep parentheses: Nunjucks emits them, so `(1 == 2) < 3` must stay
            // isolated from JavaScript precedence reassociation (see [`UnaryOp::Group`]).
            let e = if items.len() == 1 {
                items.pop().unwrap()
            } else {
                Expr::Comma(items)
            };
            return Ok((
                r,
                Expr::Unary {
                    op: UnaryOp::Group,
                    expr: Box::new(e),
                },
            ));
        }
    }
    if input.starts_with('[') {
        return parse_list_literal(input);
    }
    if input.starts_with('{') {
        return parse_dict_literal(input);
    }
    if let Ok((rest, v)) = parse_string(input) {
        return Ok((rest, Expr::Literal(json!(v))));
    }
    match parse_regex_literal(input) {
        Ok((rest, rx)) => return Ok((rest, rx)),
        Err(nom::Err::Failure(e)) if e.code == nom::error::ErrorKind::Verify => {
            return Err(nom::Err::Failure(e));
        }
        Err(_) => {}
    }
    let (rest, word) = parse_word(input)?;
    Ok((rest, word_to_expr(word)))
}

/// `r/pattern/flags` — see [Nunjucks lexer](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/lexer.js).
fn parse_regex_literal(input: &str) -> IResult<&str, Expr> {
    let input = trim_start(input);
    let Some(after_r_slash) = input.strip_prefix("r/") else {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        )));
    };
    let mut prev = None::<char>;
    let mut body = String::new();
    let mut end_slash = None::<usize>;
    for (i, c) in after_r_slash.char_indices() {
        if c == '/' && prev != Some('\\') {
            end_slash = Some(i);
            break;
        }
        body.push(c);
        prev = Some(c);
    }
    let end_idx = end_slash.ok_or_else(|| {
        nom::Err::Failure(nom::error::Error::new(input, nom::error::ErrorKind::Eof))
    })?;
    let after_slash = &after_r_slash[end_idx + 1..];
    let mut flags = String::new();
    for ch in after_slash.chars() {
        if matches!(ch, 'g' | 'i' | 'm' | 'y') {
            flags.push(ch);
        } else {
            break;
        }
    }
    crate::js_regex::compiled(&body, &flags).map_err(|_| {
        nom::Err::Failure(nom::error::Error::new(input, nom::error::ErrorKind::Verify))
    })?;
    let rest = &after_slash[flags.len()..];
    Ok((
        rest,
        Expr::RegexLiteral {
            pattern: body,
            flags,
        },
    ))
}

fn parse_atom_with_postfix(input: &str) -> IResult<&str, Expr> {
    let (rest, atom) = parse_atom(input)?;
    parse_postfix(rest, atom)
}

fn parse_filter_chain(input: &str, mut node: Expr) -> IResult<&str, Expr> {
    let mut rest = input;
    loop {
        let r = trim_start(rest);
        if !r.starts_with('|') {
            break;
        }
        let after = &r[1..];
        let after = trim_start(after);
        let (r2, name) = parse_filter_name(after)?;
        let after_name = trim_start(r2);
        let (r3, (extra_args, filter_kw)) = if let Some(inner) = after_name.strip_prefix('(') {
            parse_call_argument_list(inner)?
        } else {
            (after_name, (vec![], vec![]))
        };
        node = Expr::Filter {
            name,
            input: Box::new(node),
            args: extra_args,
            kwargs: filter_kw,
        };
        rest = r3;
    }
    Ok((rest, node))
}

fn parse_unary_no_filters(input: &str) -> IResult<&str, Expr> {
    crate::stack_guard::grow(|| parse_unary_no_filters_inner(input))
}

fn parse_unary_no_filters_inner(input: &str) -> IResult<&str, Expr> {
    let t = trim_start(input);
    if let Some(rest) = t.strip_prefix('-') {
        let (rest, e) = parse_unary_no_filters(rest)?;
        return Ok((
            rest,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(e),
            },
        ));
    }
    if let Some(rest) = t.strip_prefix('+') {
        let (rest, e) = parse_unary_no_filters(rest)?;
        return Ok((
            rest,
            Expr::Unary {
                op: UnaryOp::Pos,
                expr: Box::new(e),
            },
        ));
    }
    parse_atom_with_postfix(input)
}

fn parse_unary(input: &str) -> IResult<&str, Expr> {
    let (rest, e) = parse_unary_no_filters(input)?;
    parse_filter_chain(rest, e)
}

fn parse_pow(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_unary(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix("**") {
            rest = r2;
            let (r2, rhs) = parse_unary(rest)?;
            rest = r2;
            acc = Expr::Binary {
                op: BinOp::Pow,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

/// Prefix `not`.
///
/// Nunjucks parses `not` loosely (parseNot calls parseIn), but compiles it to JavaScript `!`
/// without parentheses. JS `!` binds tighter than `**`? No: `!` binds looser than `**` and
/// tighter than `*`, `/`, `+`, `-`, `~`, and comparisons, so `not 2 * 3` is `(!2) * 3` and
/// `not 2 ** 2` is `!(2 ** 2)`. `is` compiles to `test.call(...) === true`, and `!` binds
/// tighter than `===`, so `not x is odd` is `(!test) === true`, i.e. the negation of the test
/// when the test returns a boolean. `in` compiles to a call, so `not` negates the `in` result.
fn parse_not_prefix(input: &str) -> IResult<&str, Expr> {
    crate::stack_guard::grow(|| parse_not_prefix_inner(input))
}

fn parse_not_prefix_inner(input: &str) -> IResult<&str, Expr> {
    let t = trim_start(input);
    let Some(rest) = parse_keyword(t, "not") else {
        return parse_pow(input);
    };
    let (rest, e) = parse_not_prefix(rest)?;
    let (rest, e) = parse_is_in_suffix(rest, e)?;
    Ok((
        rest,
        Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(e),
        },
    ))
}

/// Applies trailing `is [not] test` and `[not] in` operators to an already parsed operand.
fn parse_is_in_suffix(input: &str, mut acc: Expr) -> IResult<&str, Expr> {
    let mut rest = input;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = parse_keyword(r, "is") {
            let mut after = trim_start(r2);
            let mut negated = false;
            if let Some(r3) = parse_keyword(after, "not") {
                negated = true;
                after = trim_start(r3);
            }
            let (r3, rhs) = parse_compare(after)?;
            rest = r3;
            let node = Expr::Binary {
                op: BinOp::Is,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            acc = if negated {
                Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(node),
                }
            } else {
                node
            };
            continue;
        }
        let (invert, after_not) = if let Some(r2) = parse_keyword(r, "not") {
            let r3 = trim_start(r2);
            if let Some(r4) = parse_keyword(r3, "in") {
                (true, r4)
            } else {
                break;
            }
        } else if let Some(r2) = parse_keyword(r, "in") {
            (false, r2)
        } else {
            break;
        };
        let (r2, rhs) = parse_is(after_not)?;
        rest = r2;
        let mut node = Expr::Binary {
            op: BinOp::In,
            left: Box::new(acc),
            right: Box::new(rhs),
        };
        if invert {
            node = Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(node),
            };
        }
        acc = node;
    }
    Ok((rest, acc))
}

fn parse_mod(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_not_prefix(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('%') {
            if r2.starts_with('%') {
                break;
            }
            let (r3, rhs) = parse_pow(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Mod,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_floor_div(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_mod(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix("//") {
            let (r3, rhs) = parse_mod(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::FloorDiv,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_div(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_floor_div(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('/') {
            if r2.starts_with('/') {
                break;
            }
            let (r3, rhs) = parse_floor_div(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Div,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_mul(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_div(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('*') {
            if r2.starts_with('*') {
                break;
            }
            let (r3, rhs) = parse_div(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_sub(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_mul(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('-') {
            let (r3, rhs) = parse_mul(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Sub,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_add(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_sub(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('+') {
            let (r3, rhs) = parse_sub(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Add,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_concat(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_add(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = r.strip_prefix('~') {
            let (r3, rhs) = parse_add(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Concat,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_compare_op(rest: &str) -> Option<(CompareOp, usize)> {
    if rest.starts_with("===") {
        Some((CompareOp::StrictEq, 3))
    } else if rest.starts_with("!==") {
        Some((CompareOp::StrictNe, 3))
    } else if rest.starts_with("==") {
        Some((CompareOp::Eq, 2))
    } else if rest.starts_with("!=") {
        Some((CompareOp::Ne, 2))
    } else if rest.starts_with("<=") {
        Some((CompareOp::Le, 2))
    } else if rest.starts_with(">=") {
        Some((CompareOp::Ge, 2))
    } else if rest.starts_with('<') {
        Some((CompareOp::Lt, 1))
    } else if rest.starts_with('>') {
        Some((CompareOp::Gt, 1))
    } else {
        None
    }
}

fn parse_compare(input: &str) -> IResult<&str, Expr> {
    let (mut rest, head) = parse_concat(input)?;
    let mut rest_vec: Vec<(CompareOp, Expr)> = Vec::new();
    loop {
        let r = trim_start(rest);
        if let Some((op, len)) = parse_compare_op(r) {
            let after = &r[len..];
            let (r2, rhs) = parse_concat(after)?;
            rest = r2;
            rest_vec.push((op, rhs));
            continue;
        }
        break;
    }
    if rest_vec.is_empty() {
        Ok((rest, head))
    } else {
        Ok((
            rest,
            Expr::Compare {
                head: Box::new(head),
                rest: rest_vec,
            },
        ))
    }
}

fn parse_is(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_compare(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = parse_keyword(r, "is") {
            let mut after = trim_start(r2);
            let mut negated = false;
            if let Some(r3) = parse_keyword(after, "not") {
                negated = true;
                after = trim_start(r3);
            }
            let (r3, rhs) = parse_compare(after)?;
            rest = r3;
            let node = Expr::Binary {
                op: BinOp::Is,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            acc = if negated {
                Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(node),
                }
            } else {
                node
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_in(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_is(input)?;
    loop {
        let r = trim_start(rest);
        let (invert, after_not) = if let Some(r2) = parse_keyword(r, "not") {
            let r3 = trim_start(r2);
            if let Some(r4) = parse_keyword(r3, "in") {
                (true, r4)
            } else {
                break;
            }
        } else if let Some(r2) = parse_keyword(r, "in") {
            (false, r2)
        } else {
            break;
        };
        let (r2, rhs) = parse_is(after_not)?;
        rest = r2;
        let mut node = Expr::Binary {
            op: BinOp::In,
            left: Box::new(acc),
            right: Box::new(rhs),
        };
        if invert {
            node = Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(node),
            };
        }
        acc = node;
    }
    Ok((rest, acc))
}

fn parse_and(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_in(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = parse_keyword(r, "and") {
            let (r3, rhs) = parse_in(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::And,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

fn parse_or(input: &str) -> IResult<&str, Expr> {
    let (mut rest, mut acc) = parse_and(input)?;
    loop {
        let r = trim_start(rest);
        if let Some(r2) = parse_keyword(r, "or") {
            let (r3, rhs) = parse_and(r2)?;
            rest = r3;
            acc = Expr::Binary {
                op: BinOp::Or,
                left: Box::new(acc),
                right: Box::new(rhs),
            };
            continue;
        }
        break;
    }
    Ok((rest, acc))
}

pub(crate) fn parse_macro_param_segment(seg: &str) -> Result<MacroParam> {
    let seg = seg.trim();
    if seg.is_empty() {
        return Err(RunjucksError::new("empty macro parameter"));
    }
    if let Some((name, rhs)) = split_call_kw_seg(seg) {
        Ok(MacroParam {
            name: name.to_string(),
            default: Some(parse_expression(rhs)?),
        })
    } else if simple_ident_str(seg) {
        Ok(MacroParam {
            name: seg.to_string(),
            default: None,
        })
    } else {
        Err(RunjucksError::new(format!(
            "invalid macro parameter `{seg}` (expected `name` or `name = default`)"
        )))
    }
}

pub(crate) fn parse_inline_if(input: &str) -> IResult<&str, Expr> {
    let (rest, first) = parse_or(input)?;
    let r = trim_start(rest);
    if let Some(r2) = parse_keyword(r, "if") {
        let (r3, cond) = parse_or(r2)?;
        let r3 = trim_start(r3);
        let (rest, else_expr) = if let Some(r4) = parse_keyword(r3, "else") {
            let (r5, e) = parse_or(r4)?;
            (r5, Some(e))
        } else {
            (r3, None)
        };
        return Ok((
            rest,
            Expr::InlineIf {
                cond: Box::new(cond),
                then_expr: Box::new(first),
                else_expr: else_expr.map(Box::new),
            },
        ));
    }
    Ok((rest, first))
}

/// Parses a full `{{ … }}` body (must consume all non-whitespace).
/// Words that the precedence-climbing parser treats specially when they appear as a whole
/// identifier (literals, unary/binary keyword operators, inline-if keywords).
#[inline]
fn is_reserved_expr_word(w: &str) -> bool {
    matches!(
        w,
        "true" | "false" | "none" | "null" | "not" | "and" | "or" | "in" | "is" | "if" | "else"
    )
}

#[inline]
fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Fast path for the most common expression shapes: a bare identifier ({{ v }}) or a dotted
/// attribute chain ({{ a.b.c }}), with optional ASCII whitespace around the dots.
///
/// Returns None (fall back to the full parser) for anything else, including reserved words in
/// head position, non-ASCII whitespace, trailing dots, and non-ASCII identifier bytes.
fn try_parse_simple_path(s: &str) -> Option<Expr> {
    let b = s.as_bytes();
    let n = b.len();
    // Leading identifier.
    let first = *b.first()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut i = 1usize;
    while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    let head = &s[..i];
    if is_reserved_expr_word(head) {
        return None;
    }
    let mut node: Option<Expr> = None;
    loop {
        // Skip ASCII whitespace.
        let mut j = i;
        while j < n && is_ascii_ws(b[j]) {
            j += 1;
        }
        if j == n {
            return Some(node.unwrap_or_else(|| Expr::Variable(head.to_string())));
        }
        if b[j] != b'.' {
            return None;
        }
        j += 1;
        while j < n && is_ascii_ws(b[j]) {
            j += 1;
        }
        if j == n {
            return None;
        }
        let start = j;
        if !(b[j].is_ascii_alphabetic() || b[j] == b'_') {
            return None;
        }
        j += 1;
        while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
        // `a.true` / `a.null` are syntax errors in Nunjucks (those are literal tokens).
        if matches!(&s[start..j], "true" | "false" | "none" | "null") {
            return None;
        }
        let base = node
            .take()
            .unwrap_or_else(|| Expr::Variable(head.to_string()));
        node = Some(Expr::GetAttr {
            base: Box::new(base),
            attr: s[start..j].to_string(),
        });
        i = j;
    }
}

/// JavaScript binary operators as emitted by the Nunjucks compiler (which prints binary
/// operators without parentheses, so the compiled JavaScript precedence applies).
#[derive(Clone, Copy, PartialEq, Eq)]
enum JsBin {
    Or,
    And,
    Eq,
    StrictEq,
    Ne,
    StrictNe,
    Lt,
    Gt,
    Le,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

impl JsBin {
    fn prec(self) -> u8 {
        match self {
            JsBin::Or => 1,
            JsBin::And => 2,
            JsBin::Eq | JsBin::StrictEq | JsBin::Ne | JsBin::StrictNe => 3,
            JsBin::Lt | JsBin::Gt | JsBin::Le | JsBin::Ge => 4,
            JsBin::Add | JsBin::Sub => 5,
            JsBin::Mul | JsBin::Div | JsBin::Mod => 6,
        }
    }
}

#[derive(Clone, Copy)]
enum JsUn {
    Neg,
    Pos,
    Not,
}

enum Tok {
    Atom(Expr),
    Bin(JsBin),
    Un(JsUn),
}

fn compare_js(op: CompareOp) -> JsBin {
    match op {
        CompareOp::Eq => JsBin::Eq,
        CompareOp::StrictEq => JsBin::StrictEq,
        CompareOp::Ne => JsBin::Ne,
        CompareOp::StrictNe => JsBin::StrictNe,
        CompareOp::Lt => JsBin::Lt,
        CompareOp::Gt => JsBin::Gt,
        CompareOp::Le => JsBin::Le,
        CompareOp::Ge => JsBin::Ge,
    }
}

fn boxed(e: Expr) -> Box<Expr> {
    Box::new(e)
}

fn take_expr(e: &mut Expr) -> Expr {
    std::mem::replace(e, Expr::Variable(String::new()))
}

/// Rewrites children of an isolated construct (one whose compiled form is delimited).
fn rewrite_isolated(mut e: Expr) -> Result<Expr> {
    crate::stack_guard::grow(|| {
        fn rewrite(e: &mut Expr) -> Result<()> {
            *e = rewrite_js_precedence(take_expr(e))?;
            Ok(())
        }
        match &mut e {
            Expr::Unary { expr, .. } => rewrite(expr)?,
            Expr::Binary { left, right, .. } => {
                rewrite(left)?;
                rewrite(right)?;
            }
            Expr::Compare { head, rest } => {
                rewrite(head)?;
                for (_, e) in rest {
                    rewrite(e)?;
                }
            }
            Expr::InlineIf {
                cond,
                then_expr,
                else_expr,
            } => {
                rewrite(cond)?;
                rewrite(then_expr)?;
                if let Some(e) = else_expr {
                    rewrite(e)?;
                }
            }
            Expr::List(items) | Expr::Comma(items) => {
                for e in items {
                    rewrite(e)?;
                }
            }
            Expr::Dict(pairs) => {
                for (k, v) in pairs {
                    rewrite(k)?;
                    rewrite(v)?;
                }
            }
            Expr::GetAttr { base, .. } => rewrite(base)?,
            Expr::GetItem { base, index } => {
                rewrite(base)?;
                rewrite(index)?;
            }
            Expr::Slice { start, stop, step } => {
                for e in [start, stop, step].into_iter().flatten() {
                    rewrite(e)?;
                }
            }
            Expr::Call {
                callee: first,
                args,
                kwargs,
                ..
            }
            | Expr::Filter {
                input: first,
                args,
                kwargs,
                ..
            } => {
                rewrite(first)?;
                for e in args {
                    rewrite(e)?;
                }
                for (_, e) in kwargs {
                    rewrite(e)?;
                }
            }
            Expr::Literal(_) | Expr::Variable(_) | Expr::RegexLiteral { .. } => {}
        }
        Ok(e)
    })
}

fn flatten(mut e: Expr, out: &mut Vec<Tok>) -> Result<()> {
    crate::stack_guard::grow(|| flatten_inner(&mut e, out))
}

fn flatten_inner(e: &mut Expr, out: &mut Vec<Tok>) -> Result<()> {
    match e {
        Expr::Binary { op, left, right } => {
            let op = *op;
            let left = take_expr(left.as_mut());
            let right = take_expr(right.as_mut());
            match op {
                BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Mod
                | BinOp::And
                | BinOp::Or => {
                    flatten(left, out)?;
                    out.push(Tok::Bin(match op {
                        BinOp::Add => JsBin::Add,
                        BinOp::Sub => JsBin::Sub,
                        BinOp::Mul => JsBin::Mul,
                        BinOp::Div => JsBin::Div,
                        BinOp::Mod => JsBin::Mod,
                        BinOp::And => JsBin::And,
                        _ => JsBin::Or,
                    }));
                    flatten(right, out)
                }
                BinOp::Concat => {
                    flatten(left, out)?;
                    out.push(Tok::Bin(JsBin::Add));
                    out.push(Tok::Atom(Expr::Literal(Value::String(String::new()))));
                    out.push(Tok::Bin(JsBin::Add));
                    flatten(right, out)
                }
                BinOp::FloorDiv => {
                    let mut inner = Vec::new();
                    flatten(left, &mut inner)?;
                    inner.push(Tok::Bin(JsBin::Div));
                    flatten(right, &mut inner)?;
                    let interior = parse_js(&mut inner, &mut 0, 0)?;
                    out.push(Tok::Atom(Expr::Binary {
                        op: BinOp::FloorDiv,
                        left: boxed(interior),
                        right: boxed(Expr::Literal(json!(1))),
                    }));
                    Ok(())
                }
                BinOp::Pow | BinOp::In | BinOp::Is => {
                    out.push(Tok::Atom(rewrite_isolated(Expr::Binary {
                        op,
                        left: boxed(left),
                        right: boxed(right),
                    })?));
                    Ok(())
                }
            }
        }
        Expr::Compare { head, rest } => {
            flatten(take_expr(head.as_mut()), out)?;
            for (op, rhs) in std::mem::take(rest) {
                out.push(Tok::Bin(compare_js(op)));
                flatten(rhs, out)?;
            }
            Ok(())
        }
        Expr::Unary {
            op: op @ (UnaryOp::Neg | UnaryOp::Pos | UnaryOp::Not),
            expr,
        } => {
            out.push(Tok::Un(match op {
                UnaryOp::Neg => JsUn::Neg,
                UnaryOp::Pos => JsUn::Pos,
                _ => JsUn::Not,
            }));
            flatten(take_expr(expr.as_mut()), out)
        }
        _ => {
            out.push(Tok::Atom(rewrite_isolated(take_expr(e))?));
            Ok(())
        }
    }
}

fn parse_js(toks: &mut [Tok], pos: &mut usize, min_prec: u8) -> Result<Expr> {
    crate::stack_guard::grow(|| parse_js_deep(toks, pos, min_prec))
}

fn parse_js_deep(toks: &mut [Tok], pos: &mut usize, min_prec: u8) -> Result<Expr> {
    let mut left = parse_js_unary(toks, pos)?;
    while let Some(Tok::Bin(op)) = toks.get(*pos) {
        let op = *op;
        if op.prec() < min_prec {
            break;
        }
        *pos += 1;
        let right = parse_js(toks, pos, op.prec() + 1)?;
        left = combine_js(left, op, right);
    }
    Ok(left)
}

fn parse_js_unary(toks: &mut [Tok], pos: &mut usize) -> Result<Expr> {
    crate::stack_guard::grow(|| parse_js_unary_deep(toks, pos))
}

fn parse_js_unary_deep(toks: &mut [Tok], pos: &mut usize) -> Result<Expr> {
    match toks.get(*pos) {
        Some(Tok::Un(u)) => {
            let u = *u;
            *pos += 1;
            let operand = parse_js_unary(toks, pos)?;
            Ok(Expr::Unary {
                op: match u {
                    JsUn::Neg => UnaryOp::Neg,
                    JsUn::Pos => UnaryOp::Pos,
                    JsUn::Not => UnaryOp::Not,
                },
                expr: boxed(operand),
            })
        }
        Some(Tok::Atom(_)) => {
            // Move atoms out: cloning would repeatedly copy the whole subtree at every
            // nesting level (parentheses, lists, calls, etc.).
            let consumed = std::mem::replace(
                &mut toks[*pos],
                Tok::Atom(Expr::Literal(Value::Null)),
            );
            let Tok::Atom(e) = consumed else {
                unreachable!();
            };
            *pos += 1;
            Ok(e)
        }
        _ => Err(RunjucksError::new(
            "expression parse error: expected operand",
        )),
    }
}

fn combine_js(left: Expr, op: JsBin, right: Expr) -> Expr {
    match op {
        JsBin::Or => Expr::Binary {
            op: BinOp::Or,
            left: boxed(left),
            right: boxed(right),
        },
        JsBin::And => Expr::Binary {
            op: BinOp::And,
            left: boxed(left),
            right: boxed(right),
        },
        JsBin::Add => Expr::Binary {
            op: BinOp::Add,
            left: boxed(left),
            right: boxed(right),
        },
        JsBin::Sub => Expr::Binary {
            op: BinOp::Sub,
            left: boxed(left),
            right: boxed(right),
        },
        JsBin::Mul => Expr::Binary {
            op: BinOp::Mul,
            left: boxed(left),
            right: boxed(right),
        },
        JsBin::Div => Expr::Binary {
            op: BinOp::Div,
            left: boxed(left),
            right: boxed(right),
        },
        JsBin::Mod => Expr::Binary {
            op: BinOp::Mod,
            left: boxed(left),
            right: boxed(right),
        },
        cmp => {
            let cop = match cmp {
                JsBin::Eq => CompareOp::Eq,
                JsBin::StrictEq => CompareOp::StrictEq,
                JsBin::Ne => CompareOp::Ne,
                JsBin::StrictNe => CompareOp::StrictNe,
                JsBin::Lt => CompareOp::Lt,
                JsBin::Gt => CompareOp::Gt,
                JsBin::Le => CompareOp::Le,
                _ => CompareOp::Ge,
            };
            Expr::Compare {
                head: boxed(left),
                rest: vec![(cop, right)],
            }
        }
    }
}

/// First character of the JavaScript emitted by Nunjucks for `e`.
fn compiled_start(e: &Expr) -> char {
    crate::stack_guard::grow(|| compiled_start_deep(e))
}

fn compiled_start_deep(e: &Expr) -> char {
    match e {
        Expr::Unary { op, .. } => match op {
            UnaryOp::Neg => '-',
            UnaryOp::Pos => '+',
            UnaryOp::Not => '!',
            UnaryOp::Group => '(',
        },
        Expr::Binary { op, left, .. } => match op {
            BinOp::Pow | BinOp::FloorDiv => 'M',
            BinOp::In => 'r',
            BinOp::Is => 'e',
            _ => compiled_start(left),
        },
        Expr::Compare { head, .. } => compiled_start(head),
        Expr::InlineIf { .. } | Expr::Call { .. } => '(',
        Expr::Filter { .. } => 'e',
        Expr::GetAttr { .. } | Expr::GetItem { .. } | Expr::Variable(_) => 'r',
        Expr::List(_) => '[',
        Expr::Dict(_) => '{',
        Expr::RegexLiteral { .. } => '/',
        Expr::Comma(_) => '(',
        Expr::Slice { .. } => 'r',
        Expr::Literal(v) => match v {
            Value::String(_) => '"',
            Value::Bool(true) => 't',
            Value::Bool(false) => 'f',
            Value::Null => 'n',
            Value::Number(n) => {
                if n.as_f64().is_some_and(|f| f < 0.0) {
                    '-'
                } else {
                    '0'
                }
            }
            _ => 'r',
        },
    }
}

fn check_unary_syntax(e: &Expr) -> Result<()> {
    crate::stack_guard::grow(|| check_unary_syntax_deep(e))
}

fn check_unary_syntax_deep(e: &Expr) -> Result<()> {
    match e {
        Expr::Unary { op, expr } => {
            let start = compiled_start(expr);
            if (*op == UnaryOp::Neg && start == '-') || (*op == UnaryOp::Pos && start == '+') {
                return Err(RunjucksError::new(
                    "SyntaxError: Invalid left-hand side expression in prefix operation",
                ));
            }
            check_unary_syntax(expr)
        }
        Expr::Binary { left, right, .. } => {
            check_unary_syntax(left)?;
            check_unary_syntax(right)
        }
        Expr::Compare { head, rest } => {
            check_unary_syntax(head)?;
            for (_, r) in rest {
                check_unary_syntax(r)?;
            }
            Ok(())
        }
        Expr::InlineIf {
            cond,
            then_expr,
            else_expr,
        } => {
            check_unary_syntax(cond)?;
            check_unary_syntax(then_expr)?;
            if let Some(e) = else_expr {
                check_unary_syntax(e)?;
            }
            Ok(())
        }
        Expr::List(items) | Expr::Comma(items) => {
            for i in items {
                check_unary_syntax(i)?;
            }
            Ok(())
        }
        Expr::Dict(pairs) => {
            for (k, v) in pairs {
                check_unary_syntax(k)?;
                check_unary_syntax(v)?;
            }
            Ok(())
        }
        Expr::GetAttr { base, .. } => check_unary_syntax(base),
        Expr::GetItem { base, index } => {
            check_unary_syntax(base)?;
            check_unary_syntax(index)
        }
        Expr::Slice { start, stop, step } => {
            for b in [start, stop, step].into_iter().flatten() {
                check_unary_syntax(b)?;
            }
            Ok(())
        }
        Expr::Call {
            callee,
            args,
            kwargs,
        } => {
            check_unary_syntax(callee)?;
            for a in args {
                check_unary_syntax(a)?;
            }
            for (_, v) in kwargs {
                check_unary_syntax(v)?;
            }
            Ok(())
        }
        Expr::Filter {
            input,
            args,
            kwargs,
            ..
        } => {
            check_unary_syntax(input)?;
            for a in args {
                check_unary_syntax(a)?;
            }
            for (_, v) in kwargs {
                check_unary_syntax(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn rewrite_js_precedence(e: Expr) -> Result<Expr> {
    let mut toks = Vec::new();
    flatten(e, &mut toks)?;
    let mut pos = 0usize;
    let out = parse_js(&mut toks, &mut pos, 0)?;
    if pos != toks.len() {
        return Err(RunjucksError::new(
            "expression parse error: unexpected token",
        ));
    }
    Ok(out)
}

pub fn parse_expression(source: &str) -> Result<Expr> {
    let s = source.trim();
    if let Some(e) = try_parse_simple_path(s) {
        return Ok(e);
    }
    if s.is_empty() {
        return Err(RunjucksError::new(
            "empty expression inside `{{ }}` is not allowed",
        ));
    }
    match all_consuming(parse_inline_if).parse(s) {
        Ok((_, expr)) => {
            check_unary_syntax(&expr)?;
            rewrite_js_precedence(expr)
        }
        Err(e) => Err(RunjucksError::new(format!("expression parse error: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::BinOp;

    #[test]
    fn precedence_mul_before_add() {
        let e = parse_expression("2 + 3 * 4").unwrap();
        match &e {
            Expr::Binary {
                op: BinOp::Add,
                left,
                right,
            } => {
                assert!(matches!(left.as_ref(), Expr::Literal(_)));
                assert!(matches!(right.as_ref(), Expr::Binary { op: BinOp::Mul, .. }));
            }
            _ => panic!("unexpected {:?}", e),
        }
    }
}

/// Parses the header of `{% filter name %}` or `{% filter name(a, k=v) %}` (including dotted filter names).
pub(crate) fn parse_filter_tag_header(rest: &str) -> Result<(String, Vec<Expr>, CallKwArgs)> {
    let s = rest.trim();
    if s.is_empty() {
        return Err(RunjucksError::new("`filter` requires a filter name"));
    }
    let (after_name, name) =
        parse_filter_name(s).map_err(|_| RunjucksError::new("invalid filter name"))?;
    let after_name = trim_start(after_name);
    let (tail, (args, kwargs)) = if let Some(inner) = after_name.strip_prefix('(') {
        parse_call_argument_list(inner)
            .map_err(|_| RunjucksError::new("invalid arguments in `filter` tag"))?
    } else {
        (after_name, (vec![], vec![]))
    };
    if !tail.trim().is_empty() {
        return Err(RunjucksError::new("unexpected tokens after `filter` call"));
    }
    Ok((name, args, kwargs))
}
