//! Extension parity hardening: custom tag lexing (whitespace / delimiter-adjacent arguments),
//! block extension end tags and nesting, registration validation, parse-cache invalidation when
//! extensions are added / removed / replaced, SafeString results, and sync/async parity.

use runjucks_core::extension::{set_last_extension_output_safe, CustomExtensionHandler};
use runjucks_core::loader::map_loader;
use runjucks_core::Environment;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn args_handler() -> CustomExtensionHandler {
    Arc::new(|_ctx, args, body| {
        Ok(format!(
            "<{}|{}>",
            args,
            body.map(|b| format!("[{b}]")).unwrap_or_default()
        ))
    })
}

fn simple_env() -> Environment {
    let mut env = Environment::default();
    env.autoescape = false;
    env.register_extension("e", vec![("foo".into(), None)], args_handler())
        .unwrap();
    env
}

fn block_env() -> Environment {
    let mut env = Environment::default();
    env.autoescape = false;
    env.register_extension(
        "e",
        vec![("foo".into(), Some("endfoo".into()))],
        args_handler(),
    )
    .unwrap();
    env
}

fn render(env: &Environment, src: &str) -> String {
    env.render_string(src.into(), json!({})).unwrap()
}

fn render_err(env: &Environment, src: &str) -> String {
    env.render_string(src.into(), json!({}))
        .unwrap_err()
        .to_string()
}

// ---- Custom tag lexing -------------------------------------------------------------------

#[test]
fn any_nunjucks_whitespace_separates_tag_name_and_args() {
    let env = simple_env();
    for ws in [" ", "\t", "\n", "\r", "\u{a0}", " \t\n "] {
        let src = format!("{{% foo{ws}a, b %}}");
        assert_eq!(render(&env, &src), "<a, b|>", "ws={ws:?}");
    }
}

#[test]
fn block_tag_accepts_tab_and_newline_before_args() {
    let env = block_env();
    assert_eq!(render(&env, "{% foo\tx %}b{% endfoo %}"), "<x|[b]>");
    assert_eq!(render(&env, "{% foo\nx %}b{% endfoo %}"), "<x|[b]>");
}

#[test]
fn delimiter_adjacent_arguments_invoke_custom_tag() {
    let env = simple_env();
    // Nunjucks reads the tag name as a lexer symbol, which ends at delimiter characters.
    assert_eq!(render(&env, "{% foo-bar %}"), "<-bar|>");
    assert_eq!(render(&env, "{% foo+1 %}"), "<+1|>");
    assert_eq!(render(&env, "{% foo[1, 2] %}"), "<[1, 2]|>");
    assert_eq!(render(&env, "{% foo{a: 1} %}"), "<{a: 1}|>");
    assert_eq!(render(&env, "{% foo-(1) %}"), "<-(1)|>");
    assert_eq!(render(&env, "{%- foo-bar -%}"), "<-bar|>");
    assert_eq!(render(&env, "{% foo.bar %}"), "<.bar|>");
}

#[test]
fn delimiter_adjacent_arguments_invoke_block_custom_tag() {
    let env = block_env();
    assert_eq!(render(&env, "{% foo-x %}b{% endfoo %}"), "<-x|[b]>");
    assert_eq!(render(&env, "{% foo[x] %}b{% endfoo %}"), "<[x]|[b]>");
}

#[test]
fn registered_tag_name_containing_delimiter_wins_over_prefix() {
    let mut env = simple_env();
    env.register_extension(
        "hy",
        vec![("foo-bar".into(), None)],
        Arc::new(|_, args, _| Ok(format!("H({args})"))),
    )
    .unwrap();
    assert_eq!(render(&env, "{% foo-bar x %}"), "H(x)");
    assert_eq!(render(&env, "{% foo-baz %}"), "<-baz|>");
}

#[test]
fn unregistered_delimiter_adjacent_tag_still_errors() {
    let env = simple_env();
    assert!(render_err(&env, "{% nope-x %}").contains("unsupported tag keyword"));
    assert!(render_err(&env, "{% foobar x %}").contains("unsupported tag keyword"));
}

#[test]
fn raw_args_preserve_strings_commas_and_kwargs_verbatim() {
    let env = simple_env();
    assert_eq!(
        render(&env, r#"{% foo "a\"b", 'c%}', [1, 2], {x: 1}, k=2 %}"#),
        r#"<"a\"b", 'c%}', [1, 2], {x: 1}, k=2|>"#
    );
    assert_eq!(render(&env, "{% foo %}"), "<|>");
    assert_eq!(render(&env, "{%\n foo\n 1,\n 2 %}"), "<1,\n 2|>");
}

#[test]
fn whitespace_control_around_custom_tags() {
    let env = simple_env();
    assert_eq!(render(&env, "a  \n  {%- foo x -%}  \n  b"), "a<x|>b");
    assert_eq!(
        render(&env, "a  \n  {% foo x %}  \n  b"),
        "a  \n  <x|>  \n  b"
    );
    let env = block_env();
    assert_eq!(render(&env, "a \n {%- foo -%} x {%- endfoo -%} \n b"), "a<|[x]>b");
}

// ---- Block extensions --------------------------------------------------------------------

#[test]
fn nested_same_name_block_extensions_pair_innermost_first() {
    let env = block_env();
    assert_eq!(
        render(&env, "{% foo %}A{% foo %}B{% endfoo %}C{% endfoo %}"),
        "<|[A<|[B]>C]>"
    );
    assert_eq!(
        render(&env, "{% foo %}{% foo %}{% foo %}x{% endfoo %}{% endfoo %}{% endfoo %}"),
        "<|[<|[<|[x]>]>]>"
    );
}

#[test]
fn unclosed_block_extension_reports_missing_end_tag() {
    let env = block_env();
    let err = render_err(&env, "{% foo %}x");
    assert!(err.contains("unclosed") && err.contains("endfoo"), "{err}");
    let err = render_err(&env, "{% foo %}{% foo %}x{% endfoo %}");
    assert!(err.contains("unclosed") && err.contains("endfoo"), "{err}");
}

#[test]
fn end_tag_with_trailing_arguments_does_not_close_block() {
    let env = block_env();
    for src in [
        "{% foo %}x{% endfoo junk %}",
        "{% foo %}x{% endfoo- %}",
        "{% foo %}x{% endfoo(1) %}",
    ] {
        let err = render_err(&env, src);
        assert!(err.contains("without matching opening"), "{src}: {err}");
    }
    assert_eq!(render(&env, "{% foo %}x{% endfoo  %}"), "<|[x]>");
}

#[test]
fn orphan_end_tag_with_delimiter_suffix_errors() {
    let env = block_env();
    let err = render_err(&env, "{% endfoo-x %}");
    assert!(err.contains("without matching opening"), "{err}");
}

#[test]
fn block_body_sees_loop_and_local_variables() {
    let env = block_env();
    let out = env
        .render_string(
            "{% for i in [1, 2] %}{% foo %}{{ i }}:{{ loop.index }}{% endfoo %}{% endfor %}".into(),
            json!({}),
        )
        .unwrap();
    assert_eq!(out, "<|[1:1]><|[2:2]>");
    let out = env
        .render_string(
            "{% macro m(v) %}{% foo %}{{ v }}{% endfoo %}{% endmacro %}{{ m('q') }}".into(),
            json!({}),
        )
        .unwrap();
    assert_eq!(out, "<|[q]>");
}

#[test]
fn raw_block_inside_block_extension_hides_end_tag() {
    let env = block_env();
    assert_eq!(
        render(&env, "{% foo %}{% raw %}{% endfoo %}{% endraw %}{% endfoo %}"),
        "<|[{% endfoo %}]>"
    );
}

// ---- Registration / management API -------------------------------------------------------

#[test]
fn end_tag_colliding_with_opening_tag_is_rejected() {
    let mut env = block_env();
    let err = env
        .register_extension("b", vec![("endfoo".into(), None)], args_handler())
        .unwrap_err()
        .to_string();
    assert!(err.contains("already the end tag"), "{err}");

    let mut env = simple_env();
    let err = env
        .register_extension(
            "b",
            vec![("bar".into(), Some("foo".into()))],
            args_handler(),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("already registered as a tag"), "{err}");

    let mut env = Environment::default();
    let err = env
        .register_extension(
            "s",
            vec![("foo".into(), Some("foo".into()))],
            args_handler(),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("also declared as an opening tag"), "{err}");
    assert!(!env.has_extension("s"));
}

#[test]
fn empty_or_whitespace_tag_names_are_rejected() {
    let mut env = Environment::default();
    assert!(env
        .register_extension("e", vec![("".into(), None)], args_handler())
        .is_err());
    assert!(env
        .register_extension("e", vec![("a b".into(), None)], args_handler())
        .is_err());
    assert!(env
        .register_extension("e", vec![("foo".into(), Some("".into()))], args_handler())
        .is_err());
    assert!(env
        .register_extension(
            "e",
            vec![("foo".into(), Some("end foo".into()))],
            args_handler()
        )
        .is_err());
    assert!(!env.has_extension("e"));
}

#[test]
fn failed_reregistration_keeps_previous_tags() {
    let mut env = block_env();
    assert!(env
        .register_extension("e", vec![("if".into(), None)], args_handler())
        .is_err());
    assert_eq!(render(&env, "{% foo %}x{% endfoo %}"), "<|[x]>");
    assert!(env
        .register_extension("e", vec![("bar".into(), Some("foo".into()))], args_handler())
        .is_err()
        || env.has_extension("e"));
}

#[test]
fn removing_nonexistent_extension_returns_false_and_changes_nothing() {
    let mut env = simple_env();
    assert!(!env.remove_extension("missing"));
    assert!(env.get_extension_descriptor("missing").is_none());
    assert_eq!(render(&env, "{% foo x %}"), "<x|>");
    assert!(env.remove_extension("e"));
    assert!(!env.remove_extension("e"));
    assert!(!env.has_extension("e"));
    assert!(env.get_extension_descriptor("e").is_none());
}

// ---- Parse cache invalidation ------------------------------------------------------------

fn named_env(src: &str) -> Environment {
    let mut env = Environment::default();
    env.autoescape = false;
    let mut m = HashMap::new();
    m.insert("t.njk".to_string(), src.to_string());
    env.loader = Some(map_loader(m));
    env
}

#[test]
fn inline_cache_invalidated_when_tag_moves_to_another_extension() {
    let mut env = Environment::default();
    env.autoescape = false;
    env.register_extension("e1", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("1".into())))
        .unwrap();
    assert_eq!(render(&env, "{% foo %}"), "1");
    assert!(env.remove_extension("e1"));
    env.register_extension("e2", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("2".into())))
        .unwrap();
    assert_eq!(render(&env, "{% foo %}"), "2");
}

#[test]
fn named_cache_invalidated_when_tag_moves_to_another_extension() {
    let mut env = named_env("{% foo %}");
    env.register_extension("e1", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("1".into())))
        .unwrap();
    assert_eq!(env.render_template("t.njk", json!({})).unwrap(), "1");
    assert!(env.remove_extension("e1"));
    env.register_extension("e2", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("2".into())))
        .unwrap();
    assert_eq!(env.render_template("t.njk", json!({})).unwrap(), "2");
}

#[test]
fn cache_invalidated_when_tag_changes_between_block_and_simple_across_extensions() {
    let mut env = Environment::default();
    env.autoescape = false;
    env.register_extension(
        "e1",
        vec![("foo".into(), Some("endfoo".into()))],
        Arc::new(|_, _, b| Ok(format!("1[{}]", b.unwrap_or_default()))),
    )
    .unwrap();
    assert_eq!(render(&env, "{% foo %}x{% endfoo %}"), "1[x]");
    env.remove_extension("e1");
    env.register_extension("e2", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("S".into())))
        .unwrap();
    assert!(render_err(&env, "{% foo %}x{% endfoo %}").contains("unsupported tag keyword"));
    assert_eq!(render(&env, "{% foo %}"), "S");

    let mut env = Environment::default();
    env.autoescape = false;
    env.register_extension(
        "e1",
        vec![("foo".into(), Some("endfoo".into()))],
        Arc::new(|_, _, b| Ok(format!("1[{}]", b.unwrap_or_default()))),
    )
    .unwrap();
    assert_eq!(render(&env, "{% foo %}x{% endfoo %}"), "1[x]");
    env.remove_extension("e1");
    env.register_extension(
        "e2",
        vec![("foo".into(), Some("endbar".into()))],
        Arc::new(|_, _, b| Ok(format!("2[{}]", b.unwrap_or_default()))),
    )
    .unwrap();
    assert_eq!(render(&env, "{% foo %}x{% endbar %}"), "2[x]");
}

#[test]
fn cache_invalidated_when_same_extension_is_reregistered_with_block_change() {
    let mut env = simple_env();
    assert_eq!(render(&env, "{% foo %}"), "<|>");
    env.register_extension(
        "e",
        vec![("foo".into(), Some("endfoo".into()))],
        args_handler(),
    )
    .unwrap();
    assert_eq!(render(&env, "{% foo %}x{% endfoo %}"), "<|[x]>");
    env.register_extension("e", vec![("foo".into(), None)], args_handler())
        .unwrap();
    assert!(render_err(&env, "{% foo %}x{% endfoo %}").contains("unsupported tag keyword"));
}

// ---- SafeString results ------------------------------------------------------------------

#[test]
fn safe_string_extension_output_is_not_escaped() {
    let mut env = Environment::default();
    env.autoescape = true;
    env.register_extension(
        "safe",
        vec![("safe".into(), None)],
        Arc::new(|_, _, _| {
            set_last_extension_output_safe(true);
            Ok("<b>".into())
        }),
    )
    .unwrap();
    env.register_extension(
        "plain",
        vec![("plain".into(), None)],
        Arc::new(|_, _, _| Ok("<i>".into())),
    )
    .unwrap();
    assert_eq!(render(&env, "{% safe %}{% plain %}"), "<b>&lt;i&gt;");
    // Flag is consumed: a later plain extension is escaped normally.
    assert_eq!(render(&env, "{% plain %}"), "&lt;i&gt;");
}

#[test]
fn safe_flag_does_not_leak_from_failing_handler() {
    let mut env = Environment::default();
    env.autoescape = true;
    env.register_extension(
        "boom",
        vec![("boom".into(), None)],
        Arc::new(|_, _, _| {
            set_last_extension_output_safe(true);
            Err(runjucks_core::errors::RunjucksError::new("boom"))
        }),
    )
    .unwrap();
    env.register_extension(
        "plain",
        vec![("plain".into(), None)],
        Arc::new(|_, _, _| Ok("<i>".into())),
    )
    .unwrap();
    assert!(env.render_string("{% boom %}".into(), json!({})).is_err());
    assert_eq!(render(&env, "{% plain %}"), "&lt;i&gt;");
}

// ---- Errors ------------------------------------------------------------------------------

#[test]
fn handler_errors_propagate_from_simple_and_block_tags() {
    let mut env = Environment::default();
    env.register_extension(
        "e",
        vec![("bad".into(), None), ("badblock".into(), Some("endbadblock".into()))],
        Arc::new(|_, _, _| Err(runjucks_core::errors::RunjucksError::new("handler failed"))),
    )
    .unwrap();
    assert!(render_err(&env, "{% bad %}").contains("handler failed"));
    assert!(render_err(&env, "{% badblock %}x{% endbadblock %}").contains("handler failed"));
    assert!(render_err(&env, "{% for i in [1] %}{% bad %}{% endfor %}").contains("handler failed"));
}

// ---- Sync / async parity -----------------------------------------------------------------

#[cfg(feature = "async")]
mod async_parity {
    use super::*;

    async fn both(env: &Environment, src: &str) -> (String, String) {
        let s = env.render_string(src.into(), json!({})).unwrap();
        let a = env.render_string_async(src.into(), json!({})).await.unwrap();
        (s, a)
    }

    #[tokio::test]
    async fn custom_tags_match_in_sync_and_async_contexts() {
        let mut env = block_env();
        env.register_extension("s", vec![("bar".into(), None)], args_handler())
            .unwrap();
        let mut m = HashMap::new();
        m.insert("inc.njk".to_string(), "I{% bar inc %}{% foo %}{{ v }}{% endfoo %}".to_string());
        m.insert(
            "base.njk".to_string(),
            "{% block c %}{% bar base %}{% endblock %}".to_string(),
        );
        m.insert(
            "child.njk".to_string(),
            "{% extends 'base.njk' %}{% block c %}{% bar child %}{% foo %}{{ loop.index }}{% endfoo %}{% endblock %}".to_string(),
        );
        env.loader = Some(map_loader(m));
        for src in [
            "{% bar\tx %}",
            "{% bar-x %}",
            "{% foo\ny %}A{% foo %}B{% endfoo %}{% endfoo %}",
            "a {%- bar x -%} b",
            "{% for i in [1, 2] %}{% bar i %}{% foo %}{{ i }}{{ loop.index }}{% endfoo %}{% endfor %}",
            "{% macro m(v) %}{% bar v %}{% endmacro %}{{ m(3) }}",
            "{% set s %}{% bar set %}{% endset %}{{ s }}",
            "{% include 'inc.njk' %}",
            "{% include 'child.njk' %}",
        ] {
            let (s, a) = both(&env, src).await;
            assert_eq!(s, a, "{src}");
        }
        let s = env.render_template("child.njk", json!({})).unwrap();
        let a = env.render_template_async("child.njk", json!({})).await.unwrap();
        assert_eq!(s, a);
        assert!(s.contains("<child|>"), "{s}");
    }

    #[tokio::test]
    async fn async_each_and_async_all_run_custom_tags() {
        let env = block_env();
        for src in [
            "{% asyncEach i in [1, 2] %}{% foo %}{{ i }}{% endfoo %}{% endeach %}",
            "{% asyncAll i in [1, 2] %}{% foo\ti %}{{ i }}{% endfoo %}{% endall %}",
        ] {
            let out = env.render_string_async(src.into(), json!({})).await.unwrap();
            assert_eq!(out, if src.contains("foo\ti") { "<i|[1]><i|[2]>" } else { "<|[1]><|[2]>" }, "{src}");
        }
    }

    #[tokio::test]
    async fn async_handler_errors_and_safe_output() {
        let mut env = Environment::default();
        env.autoescape = true;
        env.register_extension(
            "bad",
            vec![("bad".into(), None)],
            Arc::new(|_, _, _| Err(runjucks_core::errors::RunjucksError::new("async boom"))),
        )
        .unwrap();
        let err = env
            .render_string_async("{% bad %}".into(), json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("async boom"), "{err}");
        env.register_extension(
            "safe",
            vec![("safe".into(), None)],
            Arc::new(|_, _, _| {
                set_last_extension_output_safe(true);
                Ok("<b>".into())
            }),
        )
        .unwrap();
        let out = env
            .render_string_async("{% safe %}".into(), json!({}))
            .await
            .unwrap();
        assert_eq!(out, "<b>");
    }

    #[tokio::test]
    async fn async_cache_invalidated_on_extension_ownership_change() {
        let mut env = Environment::default();
        env.autoescape = false;
        env.register_extension("e1", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("1".into())))
            .unwrap();
        assert_eq!(
            env.render_string_async("{% foo %}".into(), json!({})).await.unwrap(),
            "1"
        );
        env.remove_extension("e1");
        env.register_extension("e2", vec![("foo".into(), None)], Arc::new(|_, _, _| Ok("2".into())))
            .unwrap();
        assert_eq!(
            env.render_string_async("{% foo %}".into(), json!({})).await.unwrap(),
            "2"
        );
    }
}
