//! Line/column/template-name diagnostics on lex and parse errors.
use runjucks_core::lexer::{tokenize, Tags};
use runjucks_core::loader::map_loader;
use runjucks_core::parser::{parse, parse_expr};
use runjucks_core::{Environment, RunjucksError};
use serde_json::json;
use std::collections::HashMap;

fn render_err(src: &str) -> RunjucksError {
    Environment::default()
        .render_string(src.to_string(), json!({}))
        .unwrap_err()
}

fn loc(e: &RunjucksError) -> (Option<usize>, Option<usize>) {
    (e.line(), e.column())
}

#[test]
fn display_without_metadata_is_unchanged() {
    let e = RunjucksError::new("bad thing");
    assert_eq!(e.to_string(), "bad thing");
    assert_eq!(e.raw_message(), "bad thing");
    assert_eq!(e.line(), None);
    assert_eq!(e.column(), None);
    assert_eq!(e.template_name(), None);
}

#[test]
fn display_formats_nunjucks_style_metadata() {
    let e = RunjucksError::new("boom").with_location(3, 7);
    assert_eq!(e.to_string(), "[Line 3, Column 7]\n  boom");

    let e = RunjucksError::new("boom").with_template_name("a.njk");
    assert_eq!(e.to_string(), "(a.njk)\n  boom");

    let e = RunjucksError::new("boom")
        .with_location(3, 7)
        .with_template_name("a.njk");
    assert_eq!(e.to_string(), "(a.njk) [Line 3, Column 7]\n  boom");
    assert_eq!(e.raw_message(), "boom");
    assert_eq!(e.template_name(), Some("a.njk"));
    assert_eq!(loc(&e), (Some(3), Some(7)));
}

#[test]
fn template_name_keeps_innermost_and_ignores_empty() {
    let e = RunjucksError::new("boom").with_template_name("");
    assert_eq!(e.template_name(), None);
    let e = RunjucksError::new("boom")
        .with_template_name("inner.njk")
        .with_template_name("outer.njk");
    assert_eq!(e.template_name(), Some("inner.njk"));
}

#[test]
fn lexer_errors_report_position_when_tokenized_directly() {
    let err = tokenize("ab\ncd {{ x").unwrap_err();
    assert!(err.raw_message().contains("unclosed variable tag"));
    assert_eq!(loc(&err), (Some(2), Some(4)));

    let err = tokenize("x\n\n  {# comment").unwrap_err();
    assert!(err.raw_message().contains("unclosed comment"));
    assert_eq!(loc(&err), (Some(3), Some(3)));

    let err = tokenize("ok\n{% if x ").unwrap_err();
    assert!(err.raw_message().contains("unclosed template tag"));
    assert_eq!(loc(&err), (Some(2), Some(1)));
}

#[test]
fn lexer_unclosed_string_and_nested_variable() {
    let err = render_err("a\nb {{ 'abc }}");
    assert!(err.raw_message().contains("unclosed variable tag"), "{err}");
    assert_eq!(loc(&err), (Some(2), Some(3)));

    let err = render_err("{{ a {{ b }} }}");
    assert!(err.raw_message().contains("nested"), "{err}");
    assert_eq!(loc(&err), (Some(1), Some(6)));
}

#[test]
fn unclosed_raw_parses_remainder_like_nunjucks() {
    // Nunjucks `parseRaw` does not fail on a missing end tag: the remainder is parsed normally.
    let env = Environment::default();
    assert_eq!(
        env.render_string("x\ny {% raw %}abc".into(), json!({})).unwrap(),
        "x\ny abc"
    );
    assert_eq!(
        env.render_string("{% verbatim %}{% verbatim %}x{% endverbatim %}".into(), json!({}))
            .unwrap(),
        "{% verbatim %}x{% endverbatim %}"
    );
}

#[test]
fn lexer_positions_count_utf8_characters_not_bytes() {
    // "héllo " is 6 characters (7 bytes) before `{{`.
    let err = render_err("héllo {{ x");
    assert_eq!(loc(&err), (Some(1), Some(7)));

    // Multi-byte characters on earlier lines do not affect the column.
    let err = render_err("日本語\n→ {{ 'x");
    assert_eq!(loc(&err), (Some(2), Some(3)));

    // A 4-byte emoji counts as one column.
    let err = render_err("😀{{ x");
    assert_eq!(loc(&err), (Some(1), Some(2)));
}

#[test]
fn lexer_errors_with_custom_tags_report_position() {
    let mut env = Environment::default();
    env.tags = Some(Tags {
        block_start: "[%".into(),
        block_end: "%]".into(),
        variable_start: "[[".into(),
        variable_end: "]]".into(),
        comment_start: "[#".into(),
        comment_end: "#]".into(),
    });
    let err = env
        .render_string("a\nb [[ x".into(), json!({}))
        .unwrap_err();
    assert!(err.raw_message().contains("unclosed variable tag"), "{err}");
    assert_eq!(loc(&err), (Some(2), Some(3)));
}

#[test]
fn parser_unclosed_blocks_report_end_of_source() {
    let err = render_err("{% if true %}x");
    assert!(err.raw_message().contains("endif"), "{err}");
    assert_eq!(loc(&err), (Some(1), Some(15)));

    let err = render_err("x\n{% for i in y %}z");
    assert!(err.raw_message().contains("expected `{% %}` tag"), "{err}");
    assert_eq!(loc(&err), (Some(2), Some(18)));

    // Previously panicked (index out of bounds) instead of reporting an error.
    let err = render_err("{% block b %}x");
    assert!(err.raw_message().contains("endblock"), "{err}");
    assert_eq!(loc(&err), (Some(1), Some(15)));

    let err = render_err("a\n{% macro m() %}x\n");
    assert!(err.raw_message().contains("expected `{% %}` tag"), "{err}");
    assert_eq!(loc(&err), (Some(3), Some(1)));
}

#[test]
fn parser_unexpected_tag_reports_tag_position() {
    let err = render_err("hello\n{% endif %}");
    assert!(err.raw_message().contains("unexpected"), "{err}");
    assert_eq!(loc(&err), (Some(2), Some(1)));

    let err = render_err("{% if x %}{% else %}{% else %}{% endif %}");
    assert!(err.raw_message().contains("unexpected"), "{err}");
    assert_eq!(loc(&err), (Some(1), Some(21)));

    let err = render_err("é\n  {% endmacro %}");
    assert_eq!(loc(&err), (Some(2), Some(3)));
}

#[test]
fn parser_invalid_expression_reports_token_position() {
    let err = render_err("\n\n  {{ x + }}");
    assert!(
        err.raw_message().contains("expression parse error"),
        "{err}"
    );
    assert_eq!(loc(&err), (Some(3), Some(3)));

    let err = render_err("ab\ncd {% if %}x{% endif %}");
    assert!(err.raw_message().contains("empty expression"), "{err}");
    assert_eq!(loc(&err), (Some(2), Some(4)));

    let err = render_err("{% for x %}y{% endfor %}");
    assert!(err.raw_message().contains("expected `for"), "{err}");
    assert_eq!(loc(&err), (Some(1), Some(1)));

    let err = render_err("x\n{% set = 1 %}");
    assert_eq!(loc(&err), (Some(2), Some(1)), "{err}");
}

#[test]
fn parser_errors_after_raw_literal_map_to_correct_token() {
    // The raw body is one Text token followed by the `{% endraw %}` tag; the error is on the
    // `{% endif %}` that follows.
    let err = render_err("{% raw %}\nxx\n{% endraw %}\n{% endif %}");
    assert!(err.raw_message().contains("unexpected"), "{err}");
    assert_eq!(loc(&err), (Some(4), Some(1)));

    // Empty raw body: endraw is emitted directly.
    let err = render_err("{% raw %}{% endraw %}{% endfor %}");
    assert_eq!(loc(&err), (Some(1), Some(22)), "{err}");
}

#[test]
fn direct_parse_api_keeps_plain_messages() {
    // `tokenize` + `parse` without source text cannot resolve a line/column, so the message is
    // unchanged from before.
    let tokens = tokenize("{% if true %}x").unwrap();
    let err = parse(&tokens).unwrap_err();
    assert_eq!(
        err.to_string(),
        "unclosed `{% if %}`: missing `{% endif %}`"
    );
    let err = parse_expr("x +").unwrap_err();
    assert!(err.to_string().starts_with("expression parse error"));
}

fn named_env() -> Environment {
    let mut m = HashMap::new();
    m.insert("bad.njk".to_string(), "line1\nxy {{ oops".to_string());
    m.insert("unclosed.njk".to_string(), "{% if true %}x".to_string());
    m.insert(
        "inc.njk".to_string(),
        "a\n{% include \"bad.njk\" %}".to_string(),
    );
    m.insert(
        "ext.njk".to_string(),
        "x\n{% extends \"bad.njk\" %}".to_string(),
    );
    m.insert(
        "imp.njk".to_string(),
        "{% import \"unclosed.njk\" as b %}".to_string(),
    );
    m.insert(
        "from.njk".to_string(),
        "{% from \"bad.njk\" import x %}".to_string(),
    );
    m.insert(
        "runtime.njk".to_string(),
        "{{ 1 | nosuchfilter }}".to_string(),
    );
    let mut env = Environment::default();
    env.loader = Some(map_loader(m));
    env
}

#[test]
fn named_template_errors_include_name_and_position() {
    let env = named_env();
    let err = env.render_template("bad.njk", json!({})).unwrap_err();
    assert_eq!(err.template_name(), Some("bad.njk"));
    assert_eq!(loc(&err), (Some(2), Some(4)));
    assert_eq!(
        err.to_string(),
        "(bad.njk) [Line 2, Column 4]\n  unclosed variable tag: expected `}}` or `-}}` after `{{`"
    );

    let err = env.render_template("unclosed.njk", json!({})).unwrap_err();
    assert_eq!(
        err.to_string(),
        "(unclosed.njk) [Line 1, Column 15]\n  unclosed `{% if %}`: missing `{% endif %}`"
    );
}

#[test]
fn included_extended_imported_template_errors_name_the_inner_template() {
    let env = named_env();
    for name in ["inc.njk", "ext.njk", "from.njk"] {
        let err = env.render_template(name, json!({})).unwrap_err();
        assert_eq!(err.template_name(), Some("bad.njk"), "{name}: {err}");
        assert_eq!(loc(&err), (Some(2), Some(4)), "{name}: {err}");
        assert!(
            err.to_string()
                .starts_with("(bad.njk) [Line 2, Column 4]\n  "),
            "{name}: {err}"
        );
    }
    let err = env.render_template("imp.njk", json!({})).unwrap_err();
    assert_eq!(err.template_name(), Some("unclosed.njk"), "{err}");
    assert_eq!(loc(&err), (Some(1), Some(15)), "{err}");
}

#[test]
fn runtime_errors_in_named_templates_carry_name_only() {
    let env = named_env();
    let err = env.render_template("runtime.njk", json!({})).unwrap_err();
    assert_eq!(err.template_name(), Some("runtime.njk"));
    assert_eq!(loc(&err), (None, None));
    assert_eq!(
        err.to_string(),
        "(runtime.njk)\n  unknown filter `nosuchfilter`"
    );
}

#[test]
fn missing_named_template_message_is_unchanged() {
    let env = named_env();
    let err = env.render_template("missing.njk", json!({})).unwrap_err();
    assert_eq!(err.to_string(), "template not found: missing.njk");
}

#[test]
fn inline_render_errors_have_no_template_name() {
    let err = render_err("{{ x");
    assert_eq!(err.template_name(), None);
    assert_eq!(
        err.to_string(),
        "[Line 1, Column 1]\n  unclosed variable tag: expected `}}` or `-}}` after `{{`"
    );
}

#[test]
fn validate_lex_parse_reports_positions() {
    let env = Environment::default();
    let err = env.validate_lex_parse("a\n{{ x").unwrap_err();
    assert_eq!(loc(&err), (Some(2), Some(1)));
    let err = env.validate_lex_parse("a\n{% endif %}").unwrap_err();
    assert_eq!(loc(&err), (Some(2), Some(1)));
}
