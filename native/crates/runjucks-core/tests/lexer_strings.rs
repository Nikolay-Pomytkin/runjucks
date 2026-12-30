//! Delimiter sequences inside double-quoted strings (string-aware lexer scanning).

use runjucks_core::lexer::{tokenize, Token};

fn tag(s: &str) -> Token {
    Token::Tag(s.into())
}

#[test]
fn tag_body_with_percent_brace_inside_string() {
    let tokens = tokenize(r#"{% set s = "x %}y" %}"#).unwrap();
    assert_eq!(tokens, vec![tag(r#"set s = "x %}y""#)]);
}

#[test]
fn expression_with_close_braces_inside_string() {
    let tokens = tokenize(r#"{{ "a }}b" }}"#).unwrap();
    assert_eq!(tokens, vec![Token::Expression(r#" "a }}b" "#.into())]);
}

#[test]
fn expression_escaped_quote_before_close_braces_in_string() {
    let tokens = tokenize(r#"{{ "foo\" }}bar" }}"#).unwrap();
    assert_eq!(tokens, vec![Token::Expression(r#" "foo\" }}bar" "#.into())]);
}

#[test]
fn expression_quoted_double_braces_not_nested_error() {
    let tokens = tokenize(r#"{{ "{{ not nested }}" }}"#).unwrap();
    assert_eq!(
        tokens,
        vec![Token::Expression(r#" "{{ not nested }}" "#.into())]
    );
}

#[test]
fn single_quoted_strings_with_closing_delimiters() {
    let tokens = tokenize("{% set s = 'x %}y' %}{{ 'a }}b' }}{{ 'c\\' }}d' }}").unwrap();
    assert_eq!(
        tokens,
        vec![
            tag("set s = 'x %}y'"),
            Token::Expression(" 'a }}b' ".into()),
            Token::Expression(" 'c\\' }}d' ".into()),
        ]
    );
}

#[test]
fn comment_whitespace_trim_markers() {
    let env = runjucks_core::environment::Environment::default();
    assert_eq!(
        env.render_string("a   {#- note -#}   b".into(), serde_json::json!({})).unwrap(),
        "ab"
    );
    assert_eq!(
        env.render_string("a   {#- note #}   b".into(), serde_json::json!({})).unwrap(),
        "a   b"
    );
    assert_eq!(
        env.render_string("a   {# note -#}   b".into(), serde_json::json!({})).unwrap(),
        "a   b"
    );
}

#[test]
fn regex_literal_with_apostrophe_does_not_open_string() {
    let env = runjucks_core::environment::Environment::default();
    assert_eq!(
        env.render_string(r#"{{ "a'b" | replace(r/'/g, "-") }}"#.into(), serde_json::json!({})).unwrap(),
        "a-b"
    );
    assert_eq!(
        env.render_string(r#"{% set s = "a'b" | replace(r/'/g, "-") %}{{ s }}"#.into(), serde_json::json!({})).unwrap(),
        "a-b"
    );
}
