//! `{% import %}` / `{% from %}` macro loading (Nunjucks-style).

use runjucks_core::lexer::tokenize;
use runjucks_core::lexer::Tags;
use runjucks_core::loader::map_loader;
use runjucks_core::parser::parse;
use runjucks_core::Environment;
use serde_json::json;
use std::collections::HashMap;

fn env_with_map(templates: HashMap<String, String>) -> Environment {
    let mut env = Environment::default();
    env.loader = Some(map_loader(templates));
    env
}

fn custom_angle_tags() -> Tags {
    Tags {
        block_start: "<%".into(),
        block_end: "%>".into(),
        variable_start: "<$".into(),
        variable_end: "$>".into(),
        comment_start: "<#".into(),
        comment_end: "#>".into(),
    }
}

#[test]
fn import_as_namespace_calls_macro() {
    let mut m = HashMap::new();
    m.insert(
        "macros.html".into(),
        r#"{% macro greet(who) %}Hi {{ who }}{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import "macros.html" as m %}{{ m.greet("Ada") }}"#.into(),
    );
    let env = env_with_map(m);
    let out = env.render_template("main.html", json!({})).unwrap();
    assert_eq!(out, "Hi Ada");
}

#[test]
fn import_without_context_modifier_parses_and_renders() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        r#"{% macro x() %}X{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib without context %}{{ lib.x() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "X");
}

#[test]
fn from_import_named_macro() {
    let mut m = HashMap::new();
    m.insert(
        "macros.html".into(),
        r#"{% macro a() %}A{% endmacro %}{% macro b() %}B{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% from "macros.html" import a %}{{ a() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "A");
}

#[test]
fn from_import_rename() {
    let mut m = HashMap::new();
    m.insert(
        "macros.html".into(),
        r#"{% macro inner() %}ok{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% from "macros.html" import inner as outer %}{{ outer() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "ok");
}

#[test]
fn from_import_comma_list() {
    let mut m = HashMap::new();
    m.insert(
        "macros.html".into(),
        r#"{% macro p() %}P{% endmacro %}{% macro q() %}Q{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% from "macros.html" import p, q %}{{ p() }}{{ q() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "PQ");
}

#[test]
fn from_import_missing_macro_errors() {
    let mut m = HashMap::new();
    m.insert(
        "macros.html".into(),
        r#"{% macro only() %}x{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% from "macros.html" import only, missing %}"#.into(),
    );
    let env = env_with_map(m);
    let msg = env
        .render_template("main.html", json!({}))
        .unwrap_err()
        .to_string();
    assert!(
        msg.contains("cannot import") && msg.contains("missing"),
        "{msg}"
    );
}

#[test]
fn import_cycle_errors() {
    let mut m = HashMap::new();
    m.insert("a.html".into(), r#"{% import "b.html" as b %}"#.into());
    m.insert("b.html".into(), r#"{% import "a.html" as a %}"#.into());
    let env = env_with_map(m);
    let msg = env
        .render_template("a.html", json!({}))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("circular"), "{msg}");
}

#[test]
fn import_cycle_errors_with_custom_tags() {
    let mut m = HashMap::new();
    m.insert("a.html".into(), r#"<% import "b.html" as b %>"#.into());
    m.insert("b.html".into(), r#"<% import "a.html" as a %>"#.into());
    let mut env = env_with_map(m);
    env.tags = Some(custom_angle_tags());
    let msg = env
        .render_template("a.html", json!({}))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("circular"), "{msg}");
}

#[test]
fn import_requires_loader_at_render() {
    let env = Environment::default();
    let err = env
        .render_string(r#"{% import "x.html" as m %}"#.into(), json!({}))
        .unwrap_err();
    assert!(err.to_string().contains("import"));
}

#[test]
fn parse_import_without_running() {
    let tokens = tokenize(r#"{% import "m.html" as lib %}"#).unwrap();
    let root = parse(&tokens).unwrap();
    assert!(format!("{root:?}").contains("Import"));
}

#[test]
fn empty_imported_macros_namespace_call_errors() {
    let mut m = HashMap::new();
    m.insert("empty.html".into(), "".into());
    m.insert(
        "main.html".into(),
        r#"{% import "empty.html" as e %}{{ e.nope() }}"#.into(),
    );
    let env = env_with_map(m);
    let msg = env
        .render_template("main.html", json!({}))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("macro") || msg.contains("only"), "{msg}");
}

#[test]
fn dynamic_import_template_name_from_context() {
    let mut m = HashMap::new();
    m.insert(
        "macros.html".into(),
        r#"{% macro id() %}ok{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import name as m %}{{ m.id() }}"#.into(),
    );
    let env = env_with_map(m);
    let out = env
        .render_template("main.html", json!({ "name": "macros.html" }))
        .unwrap();
    assert_eq!(out, "ok");
}

#[test]
fn from_rejects_leading_underscore_name() {
    let tokens = tokenize(r#"{% from "x.html" import _hidden %}"#).unwrap();
    let err = parse(&tokens).unwrap_err();
    assert!(err.to_string().contains("underscore"));
}

#[test]
fn import_exports_top_level_set() {
    let mut m = HashMap::new();
    m.insert("lib.html".into(), r#"{% set exported = 42 %}"#.into());
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib %}{{ lib.exported }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "42");
}

#[test]
fn import_exports_multi_target_top_level_set() {
    let mut m = HashMap::new();
    m.insert("lib.html".into(), r#"{% set a, b = "ok" %}"#.into());
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib %}{{ lib.a }}-{{ lib.b }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(
        env.render_template("main.html", json!({})).unwrap(),
        "ok-ok"
    );
}

#[test]
fn import_exports_block_set_endset() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        r#"{% set cap %}a{{ 1 }}b{% endset %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib %}[{{ lib.cap }}]"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(
        env.render_template("main.html", json!({})).unwrap(),
        "[a1b]"
    );
}

#[test]
fn import_chained_top_level_sets_see_prior_export() {
    let mut m = HashMap::new();
    m.insert(
        "lib.njk".into(),
        r#"{% set first = 1 %}{% set second = first %}"#.into(),
    );
    m.insert(
        "main.njk".into(),
        r#"{% import "lib.njk" as lib %}{{ lib.second }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.njk", json!({})).unwrap(), "1");
}

#[test]
fn from_import_multi_target_and_block_exports() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        concat!(r#"{% set x, y = 7 %}"#, r#"{% set blk %}Z{% endset %}"#,).into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% from "lib.html" import x, y, blk %}{{ x }}{{ y }}{{ blk }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "77Z");
}

#[test]
fn import_with_context_macro_sees_parent_binding() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        r#"{% set x = ctxval %}{% macro m() %}{{ x }}{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib with context %}{{ lib.m() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(
        env.render_template("main.html", json!({ "ctxval": 42 }))
            .unwrap(),
        "42"
    );
}

#[test]
fn import_without_context_macro_does_not_see_parent_binding() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        r#"{% set x = ctxval %}{% macro m() %}{{ x }}{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib %}{{ lib.m() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(
        env.render_template("main.html", json!({ "ctxval": 42 }))
            .unwrap(),
        ""
    );
}

#[test]
fn from_import_top_level_set_and_macro() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        r#"{% set v = 99 %}{% macro m() %}M{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% from "lib.html" import v, m %}{{ v }}{{ m() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(env.render_template("main.html", json!({})).unwrap(), "99M");
}

#[test]
fn import_with_context_modifier_parses_like_without_for_macros_only() {
    let mut m = HashMap::new();
    m.insert(
        "lib.html".into(),
        r#"{% macro x() %}X{% endmacro %}"#.into(),
    );
    m.insert(
        "main.html".into(),
        r#"{% import "lib.html" as lib with context %}{{ lib.x() }}"#.into(),
    );
    let env = env_with_map(m);
    assert_eq!(
        env.render_template("main.html", json!({ "foo": 1 }))
            .unwrap(),
        "X"
    );
}

// ---- Import / macro scoping parity with Nunjucks 3.2.4 ------------------------------------

fn render_with_templates(templates: &[(&str, &str)], src: &str, ctx: serde_json::Value) -> String {
    let mut m = HashMap::new();
    for (k, v) in templates {
        m.insert((*k).to_string(), (*v).to_string());
    }
    let env = env_with_map(m);
    env.render_string(src.to_string(), ctx).unwrap()
}

const LIB_NAME: (&str, &str) = ("lib.njk", "{% macro m() %}[{{ name }}]{% endmacro %}");

#[test]
fn macro_alias_is_callable_sync() {
    assert_eq!(
        render_with_templates(
            &[],
            "{% macro m(x) %}M{{ x }}{% endmacro %}{% set s = m %}{{ s('b') }}|{% set t = s %}{{ t('c') }}",
            json!({}),
        ),
        "Mb|Mc"
    );
}

#[test]
fn import_without_context_hides_caller_context_sync() {
    let libs = &[LIB_NAME];
    assert_eq!(
        render_with_templates(
            libs,
            "{% import 'lib.njk' as lib %}{{ lib.m() }}|{% import 'lib.njk' as l2 without context %}{{ l2.m() }}|{% from 'lib.njk' import m %}{{ m() }}",
            json!({ "name": "CALLER" }),
        ),
        "[]|[]|[]"
    );
    assert_eq!(
        render_with_templates(
            libs,
            "{% import 'lib.njk' as lib with context %}{{ lib.m() }}|{% from 'lib.njk' import m with context %}{{ m() }}",
            json!({ "name": "CALLER" }),
        ),
        "[CALLER]|[CALLER]"
    );
}

#[test]
fn from_import_macro_sees_module_set_sync() {
    assert_eq!(
        render_with_templates(
            &[(
                "lib.njk",
                "{% set v = 'MOD' %}{% macro m() %}[{{ v }}]{% endmacro %}"
            )],
            "{% from 'lib.njk' import m %}{{ m() }}",
            json!({}),
        ),
        "[MOD]"
    );
}

#[test]
fn nested_import_visible_inside_imported_macro_sync() {
    assert_eq!(
        render_with_templates(
            &[
                (
                    "a.njk",
                    "{% import 'b.njk' as b %}{% macro m() %}[{{ b.x() }}]{% endmacro %}"
                ),
                ("b.njk", "{% macro x() %}X{% endmacro %}"),
            ],
            "{% import 'a.njk' as a %}{{ a.m() }}|{% from 'a.njk' import m %}{{ m() }}",
            json!({}),
        ),
        "[X]|[X]"
    );
}

#[test]
fn imported_macro_default_uses_module_scope_sync() {
    let libs = &[("lib.njk", "{% macro m(n=name) %}[{{ n }}]{% endmacro %}")];
    assert_eq!(
        render_with_templates(
            libs,
            "{% import 'lib.njk' as lib %}{{ lib.m() }}|{% from 'lib.njk' import m %}{{ m() }}",
            json!({ "name": "CALLER" }),
        ),
        "[]|[]"
    );
    assert_eq!(
        render_with_templates(
            libs,
            "{% import 'lib.njk' as lib with context %}{{ lib.m() }}",
            json!({ "name": "CALLER" }),
        ),
        "[CALLER]"
    );
    assert_eq!(
        render_with_templates(
            &[(
                "lib.njk",
                "{% set name = 'MOD' %}{% macro m(n=name) %}[{{ n }}]{% endmacro %}"
            )],
            "{% import 'lib.njk' as lib %}{{ lib.m() }}",
            json!({ "name": "CALLER" }),
        ),
        "[MOD]"
    );
}

#[cfg(feature = "async")]
mod async_scoping {
    use super::*;

    async fn render_with_templates_async(
        templates: &[(&str, &str)],
        src: &str,
        ctx: serde_json::Value,
    ) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        let env = env_with_map(m);
        env.render_string_async(src.to_string(), ctx).await.unwrap()
    }

    #[tokio::test]
    async fn macro_alias_is_callable_async() {
        assert_eq!(
            render_with_templates_async(
                &[],
                "{% macro m(x) %}M{{ x }}{% endmacro %}{% set s = m %}{{ s('b') }}|{% set t = s %}{{ t('c') }}",
                json!({}),
            )
            .await,
            "Mb|Mc"
        );
    }

    #[tokio::test]
    async fn import_without_context_hides_caller_context_async() {
        let libs = &[LIB_NAME];
        assert_eq!(
            render_with_templates_async(
                libs,
                "{% import 'lib.njk' as lib %}{{ lib.m() }}|{% import 'lib.njk' as l2 without context %}{{ l2.m() }}|{% from 'lib.njk' import m %}{{ m() }}",
                json!({ "name": "CALLER" }),
            )
            .await,
            "[]|[]|[]"
        );
        assert_eq!(
            render_with_templates_async(
                libs,
                "{% import 'lib.njk' as lib with context %}{{ lib.m() }}|{% from 'lib.njk' import m with context %}{{ m() }}",
                json!({ "name": "CALLER" }),
            )
            .await,
            "[CALLER]|[CALLER]"
        );
    }

    #[tokio::test]
    async fn from_import_macro_sees_module_set_async() {
        assert_eq!(
            render_with_templates_async(
                &[(
                    "lib.njk",
                    "{% set v = 'MOD' %}{% macro m() %}[{{ v }}]{% endmacro %}"
                )],
                "{% from 'lib.njk' import m %}{{ m() }}",
                json!({}),
            )
            .await,
            "[MOD]"
        );
    }

    #[tokio::test]
    async fn nested_import_visible_inside_imported_macro_async() {
        assert_eq!(
            render_with_templates_async(
                &[
                    (
                        "a.njk",
                        "{% import 'b.njk' as b %}{% macro m() %}[{{ b.x() }}]{% endmacro %}"
                    ),
                    ("b.njk", "{% macro x() %}X{% endmacro %}"),
                ],
                "{% import 'a.njk' as a %}{{ a.m() }}|{% from 'a.njk' import m %}{{ m() }}",
                json!({}),
            )
            .await,
            "[X]|[X]"
        );
    }

    #[tokio::test]
    async fn imported_macro_default_uses_module_scope_async() {
        let libs = &[("lib.njk", "{% macro m(n=name) %}[{{ n }}]{% endmacro %}")];
        assert_eq!(
            render_with_templates_async(
                libs,
                "{% import 'lib.njk' as lib %}{{ lib.m() }}|{% from 'lib.njk' import m %}{{ m() }}",
                json!({ "name": "CALLER" }),
            )
            .await,
            "[]|[]"
        );
        assert_eq!(
            render_with_templates_async(
                libs,
                "{% import 'lib.njk' as lib with context %}{{ lib.m() }}",
                json!({ "name": "CALLER" }),
            )
            .await,
            "[CALLER]"
        );
    }
}

#[test]
fn nested_imported_call_caller() {
    assert_eq!(
        render_with_templates(
            &[
                ("outer.njk", "{% import 'inner.njk' as i %}{% macro m(x) %}{% call i.wrap() %}{{ x }}{% endcall %}{% endmacro %}"),
                ("inner.njk", "{% macro wrap() %}[{{ caller() }}]{% endmacro %}"),
            ],
            "{% import 'outer.njk' as o %}{{ o.m('ARG') }}",
            json!({}),
        ),
        "[ARG]"
    );
}

#[test]
fn import_namespace_attributes_and_subscripts_sync() {
    assert_eq!(
        render_with_templates(
            &[("lib.njk", "{% set x = 'hi' %}")],
            "{% import 'lib.njk' as lib %}{{ lib.x }}|{{ lib.x|upper }}|{% if lib.x %}yes{% else %}no{% endif %}|{{ lib['x'] }}",
            json!({}),
        ),
        "hi|HI|yes|hi"
    );
}

#[test]
fn block_loop_set_stays_loop_local_sync() {
    assert_eq!(
        render_with_templates(
            &[],
            "{% block b %}{% for i in [1,2] %}{% set x = i %}{% endfor %}{{ x }}{% endblock %}",
            json!({}),
        ),
        ""
    );
}

#[cfg(feature = "async")]
mod async_codex_regressions {
    use super::*;

    async fn render_with_templates_async(
        templates: &[(&str, &str)],
        src: &str,
        ctx: serde_json::Value,
    ) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        let env = env_with_map(m);
        env.render_string_async(src.to_string(), ctx).await.unwrap()
    }

    #[tokio::test]
    async fn nested_imported_call_caller_async() {
        assert_eq!(
            render_with_templates_async(
                &[
                    ("outer.njk", "{% import 'inner.njk' as i %}{% macro m(x) %}{% call i.wrap() %}{{ x }}{% endcall %}{% endmacro %}"),
                    ("inner.njk", "{% macro wrap() %}[{{ caller() }}]{% endmacro %}"),
                ],
                "{% import 'outer.njk' as o %}{{ o.m('ARG') }}",
                json!({}),
            )
            .await,
            "[ARG]"
        );
    }

    #[tokio::test]
    async fn import_namespace_attributes_and_subscripts_async() {
        assert_eq!(
            render_with_templates_async(
                &[("lib.njk", "{% set x = 'hi' %}")],
                "{% import 'lib.njk' as lib %}{{ lib.x }}|{{ lib.x|upper }}|{% if lib.x %}yes{% else %}no{% endif %}|{{ lib['x'] }}",
                json!({}),
            )
            .await,
            "hi|HI|yes|hi"
        );
    }

    #[tokio::test]
    async fn block_loop_set_stays_loop_local_async() {
        assert_eq!(
            render_with_templates_async(
                &[],
                "{% block b %}{% for i in [1,2] %}{% set x = i %}{% endfor %}{{ x }}{% endblock %}",
                json!({}),
            )
            .await,
            ""
        );
    }
}


#[test]
fn imported_namespace_macro_arguments_evaluate_once_sync() {
    assert_eq!(
        render_with_templates(
            &[("lib.njk", "{% macro echo(v) %}{{ v }}{% endmacro %}{% macro add(a, b=10) %}{{ a }}+{{ b }}{% endmacro %}")],
            "{% import 'lib.njk' as lib %}{% set c = cycler('a','b','c') %}{{ lib.echo(c.next()) }}|{{ c.next() }}|{% set d = cycler('a','b','c') %}{{ lib.add(d.next(), b=d.next()) }}|{{ d.next() }}|{% set e = cycler('a','b','c') %}{% set r = lib.echo(e.next()) %}{{ r }}|{{ e.next() }}",
            json!({}),
        ),
        "a|b|a+b|c|a|b"
    );
}

fn render_named(templates: &[(&str, &str)], name: &str) -> String {
    let mut m = HashMap::new();
    for (k, v) in templates {
        m.insert((*k).to_string(), (*v).to_string());
    }
    env_with_map(m).render_template(name, json!({})).unwrap()
}

const INHERITED_IMPORT_TEMPLATES: &[(&str, &str)] = &[
    ("lib2.njk", "{% block b %}LIB{% endblock %}{% macro m() %}M{% endmacro %}"),
    ("base.njk", "[{% block b %}BASE{% endblock %}]"),
    ("child.njk", "{% extends 'base.njk' %}{% block b %}{% import 'lib2.njk' as lib %}{{ lib.m() }}{% endblock %}"),
    ("childfrom.njk", "{% extends 'base.njk' %}{% block b %}{% from 'lib2.njk' import m %}{{ m() }}{% endblock %}"),
    ("childtop.njk", "{% extends 'base.njk' %}{% import 'lib2.njk' as lib %}{% block b %}{{ lib.m() }}|{{ super() }}{% endblock %}"),
];

#[test]
fn import_inside_inherited_block_isolates_module_blocks_sync() {
    assert_eq!(render_named(INHERITED_IMPORT_TEMPLATES, "child.njk"), "[M]");
    assert_eq!(render_named(INHERITED_IMPORT_TEMPLATES, "childfrom.njk"), "[M]");
    assert_eq!(render_named(INHERITED_IMPORT_TEMPLATES, "childtop.njk"), "[M|BASE]");
    // The importer's own inheritance still works after the module finishes.
    assert_eq!(render_named(INHERITED_IMPORT_TEMPLATES, "base.njk"), "[BASE]");
}

#[cfg(feature = "async")]
mod async_codex_followups {
    use super::*;

    async fn render_with_templates_async(
        templates: &[(&str, &str)],
        src: &str,
    ) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_string_async(src.to_string(), json!({}))
            .await
            .unwrap()
    }

    async fn render_named_async(templates: &[(&str, &str)], name: &str) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_template_async(name, json!({}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn imported_namespace_macro_arguments_evaluate_once_async() {
        assert_eq!(
            render_with_templates_async(
                &[("lib.njk", "{% macro echo(v) %}{{ v }}{% endmacro %}{% macro add(a, b=10) %}{{ a }}+{{ b }}{% endmacro %}")],
                "{% import 'lib.njk' as lib %}{% set c = cycler('a','b','c') %}{{ lib.echo(c.next()) }}|{{ c.next() }}|{% set d = cycler('a','b','c') %}{{ lib.add(d.next(), b=d.next()) }}|{{ d.next() }}|{% set e = cycler('a','b','c') %}{% set r = lib.echo(e.next()) %}{{ r }}|{{ e.next() }}",
            )
            .await,
            "a|b|a+b|c|a|b"
        );
    }

    #[tokio::test]
    async fn import_inside_inherited_block_isolates_module_blocks_async() {
        assert_eq!(render_named_async(INHERITED_IMPORT_TEMPLATES, "child.njk").await, "[M]");
        assert_eq!(render_named_async(INHERITED_IMPORT_TEMPLATES, "childfrom.njk").await, "[M]");
        assert_eq!(render_named_async(INHERITED_IMPORT_TEMPLATES, "childtop.njk").await, "[M|BASE]");
    }
}

#[test]
fn import_alias_in_loop_is_frame_local_sync() {
    let lib = ("lib.njk", "{% macro m() %}M{% endmacro %}");
    assert_eq!(
        render_with_templates(
            &[lib],
            "{% set lib = 'OUT' %}{% for i in [1] %}{% import 'lib.njk' as lib %}{{ lib.m() }}{% endfor %}|{{ lib }}",
            json!({}),
        ),
        "M|OUT"
    );
    assert_eq!(
        render_with_templates(
            &[lib],
            "{% set m = 'OUT' %}{% for i in [1] %}{% from 'lib.njk' import m %}{{ m() }}{% endfor %}|{{ m }}",
            json!({}),
        ),
        "M|OUT"
    );
    assert_eq!(
        render_with_templates(
            &[lib],
            "{% for i in [1] %}{% from 'lib.njk' import m %}{% endfor %}{{ m is defined }}",
            json!({}),
        ),
        "false"
    );
}

#[test]
fn local_macro_callback_keeps_defining_scope_sync() {
    assert_eq!(
        render_with_templates(
            &[
                ("lib.njk", "{% set title = 'LIB' %}{% macro apply(cb) %}{{ cb() }}{% endmacro %}{% import 'lib2.njk' as l2 %}{% macro fwd(cb) %}{{ l2.apply(cb) }}{% endmacro %}"),
                ("lib2.njk", "{% set title = 'L2' %}{% macro apply(cb) %}{{ cb() }}{% endmacro %}"),
            ],
            "{% set title = 'MAIN' %}{% macro callback() %}{{ title }}{% endmacro %}{% import 'lib.njk' as lib %}{{ lib.apply(callback) }}|{{ lib.fwd(callback) }}|{% set cb = callback %}{{ lib.apply(cb) }}",
            json!({}),
        ),
        "MAIN|MAIN|MAIN"
    );
}

#[test]
fn loop_local_macro_does_not_leak_sync() {
    assert_eq!(
        render_with_templates(
            &[],
            "{% for i in [1] %}{% macro m() %}M{% endmacro %}{{ m() }}{% endfor %}|{{ m is defined }}",
            json!({}),
        ),
        "M|false"
    );
    assert_eq!(
        render_with_templates(
            &[],
            "{% macro m() %}T{% endmacro %}{% for i in [1] %}{% macro m() %}M{% endmacro %}{{ m() }}{% endfor %}{{ m() }}",
            json!({}),
        ),
        "MT"
    );
}

#[test]
fn module_exports_survive_implicit_top_level_frame_sync() {
    assert_eq!(
        render_with_templates(
            &[("lib.njk", "{% macro m() %}M{% endmacro %}{% set x = 'X' %}{% set y = 'Y' %}")],
            "{% import 'lib.njk' as lib %}{{ lib.x }}|{{ lib.y }}|{{ lib.m() }}",
            json!({}),
        ),
        "X|Y|M"
    );
}
#[cfg(feature = "async")]
mod async_codex_scope_followups {
    use super::*;

    async fn render_async(templates: &[(&str, &str)], src: &str) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_string_async(src.to_string(), json!({}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn import_alias_in_loop_is_frame_local_async() {
        let lib = ("lib.njk", "{% macro m() %}M{% endmacro %}");
        assert_eq!(
            render_async(
                &[lib],
                "{% set lib = 'OUT' %}{% for i in [1] %}{% import 'lib.njk' as lib %}{{ lib.m() }}{% endfor %}|{{ lib }}",
            )
            .await,
            "M|OUT"
        );
        assert_eq!(
            render_async(
                &[lib],
                "{% set m = 'OUT' %}{% for i in [1] %}{% from 'lib.njk' import m %}{{ m() }}{% endfor %}|{{ m }}",
            )
            .await,
            "M|OUT"
        );
    }

    #[tokio::test]
    async fn local_macro_callback_keeps_defining_scope_async() {
        assert_eq!(
            render_async(
                &[
                    ("lib.njk", "{% set title = 'LIB' %}{% macro apply(cb) %}{{ cb() }}{% endmacro %}{% import 'lib2.njk' as l2 %}{% macro fwd(cb) %}{{ l2.apply(cb) }}{% endmacro %}"),
                    ("lib2.njk", "{% set title = 'L2' %}{% macro apply(cb) %}{{ cb() }}{% endmacro %}"),
                ],
                "{% set title = 'MAIN' %}{% macro callback() %}{{ title }}{% endmacro %}{% import 'lib.njk' as lib %}{{ lib.apply(callback) }}|{{ lib.fwd(callback) }}|{% set cb = callback %}{{ lib.apply(cb) }}",
            )
            .await,
            "MAIN|MAIN|MAIN"
        );
    }

    #[tokio::test]
    async fn loop_local_macro_does_not_leak_async() {
        assert_eq!(
            render_async(
                &[],
                "{% for i in [1] %}{% macro m() %}M{% endmacro %}{{ m() }}{% endfor %}|{{ m is defined }}",
            )
            .await,
            "M|false"
        );
        assert_eq!(
            render_async(
                &[],
                "{% macro m() %}T{% endmacro %}{% for i in [1] %}{% macro m() %}M{% endmacro %}{{ m() }}{% endfor %}{{ m() }}",
            )
            .await,
            "MT"
        );
    }

    #[tokio::test]
    async fn module_exports_survive_implicit_top_level_frame_async() {
        assert_eq!(
            render_async(
                &[("lib.njk", "{% macro m() %}M{% endmacro %}{% set x = 'X' %}{% set y = 'Y' %}")],
                "{% import 'lib.njk' as lib %}{{ lib.x }}|{{ lib.y }}|{{ lib.m() }}",
            )
            .await,
            "X|Y|M"
        );
    }
}

#[test]
fn joiner_dispatch_evaluates_indirect_callee_once_sync() {
    assert_eq!(
        render_with_templates(
            &[],
            "{% macro a() %}A{% endmacro %}{% macro b() %}B{% endmacro %}{% set j=joiner(',') %}{% set c=cycler(a,b) %}{{ c.next()() }}|{{ c.next()() }}",
            json!({}),
        ),
        "A|B"
    );
}

#[test]
fn module_macros_inside_containers_keep_module_scope_sync() {
    assert_eq!(
        render_with_templates(
            &[("lib.njk", "{% set secret='LIB' %}{% macro m() %}{{ secret }}{% endmacro %}{% set callbacks=[m] %}{% set obj={'k': m} %}{% set nested=[[m]] %}")],
            "{% set secret='MAIN' %}{% import 'lib.njk' as lib %}{{ lib.callbacks[0]() }}|{{ lib.obj.k() }}|{{ lib.nested[0][0]() }}",
            json!({}),
        ),
        "LIB|LIB|LIB"
    );
}

#[cfg(feature = "async")]
mod async_codex_container_followups {
    use super::*;

    async fn render_async(templates: &[(&str, &str)], src: &str) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_string_async(src.to_string(), json!({}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn joiner_dispatch_evaluates_indirect_callee_once_async() {
        assert_eq!(
            render_async(
                &[],
                "{% macro a() %}A{% endmacro %}{% macro b() %}B{% endmacro %}{% set j=joiner(',') %}{% set c=cycler(a,b) %}{{ c.next()() }}|{{ c.next()() }}",
            )
            .await,
            "A|B"
        );
    }

    #[tokio::test]
    async fn module_macros_inside_containers_keep_module_scope_async() {
        assert_eq!(
            render_async(
                &[("lib.njk", "{% set secret='LIB' %}{% macro m() %}{{ secret }}{% endmacro %}{% set callbacks=[m] %}{% set obj={'k': m} %}{% set nested=[[m]] %}")],
                "{% set secret='MAIN' %}{% import 'lib.njk' as lib %}{{ lib.callbacks[0]() }}|{{ lib.obj.k() }}|{{ lib.nested[0][0]() }}",
            )
            .await,
            "LIB|LIB|LIB"
        );
    }
}

#[test]
fn nested_macro_definition_shadows_outer_sync() {
    assert_eq!(
        render_with_templates(
            &[],
            "{% macro m() %}OUT{% endmacro %}{% macro outer() %}{% macro m() %}IN{% endmacro %}X{% endmacro %}{{ outer() }}|{{ m() }}",
            json!({}),
        ),
        "X|OUT"
    );
}

#[test]
fn indirect_macro_callee_evaluates_before_arguments_sync() {
    assert_eq!(
        render_with_templates(
            &[],
            "{% macro a() %}A{% endmacro %}{% macro b() %}B{% endmacro %}{% set c=cycler(a,b) %}{{ c.next()(c.next()) }}|{{ c.next()() }}",
            json!({}),
        ),
        "A|A"
    );
}

#[test]
fn with_context_import_keeps_caller_macro_scope_sync() {
    assert_eq!(
        render_with_templates(
            &[("lib.njk", "{% set title='LIB' %}{% macro apply() %}{{ cb() }}{% endmacro %}")],
            "{% set title='MAIN' %}{% macro cb() %}{{ title }}{% endmacro %}{% import 'lib.njk' as lib with context %}{{ lib.apply() }}",
            json!({}),
        ),
        "MAIN"
    );
}

#[test]
fn with_context_import_reads_parent_frames_sync() {
    let lib = [("lib.njk", "{% set x = i %}{% macro m() %}M{{ x }}|{{ i }}{% endmacro %}{{ i }}")];
    assert_eq!(
        render_with_templates(&lib, "{% for i in ['LOOP'] %}{% import 'lib.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endfor %}", json!({})),
        "LOOP|MLOOP|"
    );
    let libb = [("libb.njk", "{% set x = q %}{% macro m() %}{{ x }}|{{ q }}{% endmacro %}")];
    assert_eq!(
        render_with_templates(&libb, "{% block b %}{% set q = 'Q' %}{% import 'libb.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endblock %}|{% macro outer(q) %}{% import 'libb.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endmacro %}{{ outer('P') }}", json!({})),
        "Q|Q||P|P|"
    );
    assert_eq!(
        render_with_templates(&libb, "{% set q='ROOT' %}{% for q in ['LOOP'] %}{% import 'libb.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endfor %}", json!({})),
        "LOOP|LOOP|ROOT"
    );
    assert_eq!(
        render_with_templates(&[("liba.njk", "{% set i = 'MOD' %}{% set x = i %}{% macro m() %}{{ i }}|{{ x }}{% endmacro %}")], "{% for i in ['LOOP'] %}{% import 'liba.njk' as l with context %}{{ l.m() }}|{{ l.i }}|{{ l.x }}{% endfor %}", json!({})),
        "MOD|MOD|MOD|MOD"
    );
}

#[test]
fn block_level_import_alias_survives_block_sync() {
    let libm = [("libm.njk", "{% macro m() %}M{% endmacro %}")];
    assert_eq!(
        render_with_templates(&libm, "{% block b %}{% import 'libm.njk' as l %}{% endblock %}{{ l.m() }}", json!({})),
        "M"
    );
    assert_eq!(
        render_named(&[("libm.njk", "{% macro m() %}M{% endmacro %}"), ("base.njk", "{% block b %}{% endblock %}{{ l.m() }}"), ("main_ext.njk", "{% extends 'base.njk' %}{% block b %}{% import 'libm.njk' as l %}{% endblock %}")], "main_ext.njk"),
        "M"
    );
    // Imports inside a loop that sits in a block stay loop-local.
    assert_eq!(
        render_with_templates(&libm, "{% block b %}{% for i in [1] %}{% import 'libm.njk' as l %}{% endfor %}{% endblock %}{{ l is defined }}", json!({})),
        "false"
    );
}

#[test]
fn private_module_assignment_survives_parent_frame_overlap_sync() {
    let lib = [("libp.njk", "{% set _x='LIB' %}{% macro m() %}{{ _x }}{% endmacro %}")];
    assert_eq!(
        render_with_templates(&lib, "{% set _x='ROOT' %}{% for _x in ['LOOP'] %}{% import 'libp.njk' as l with context %}{{ l.m() }}{% endfor %}", json!({})),
        "LIB"
    );
    assert_eq!(
        render_with_templates(&lib, "{% for _x in ['LOOP'] %}{% import 'libp.njk' as l with context %}{{ l.m() }}{% endfor %}", json!({})),
        "LIB"
    );
}

#[test]
fn macro_body_import_alias_survives_macro_sync() {
    let lib = [("libm.njk", "{% macro m() %}M{% endmacro %}")];
    assert_eq!(
        render_with_templates(&lib, "{% macro load() %}{% import 'libm.njk' as l %}{% endmacro %}{{ load() }}{{ l.m() }}", json!({})),
        "M"
    );
    assert_eq!(
        render_with_templates(&lib, "{% macro load() %}{% from 'libm.njk' import m %}{% endmacro %}{{ load() }}{{ m() }}", json!({})),
        "M"
    );
    // Imports inside a loop in a macro body stay loop-local.
    assert_eq!(
        render_with_templates(&lib, "{% macro load() %}{% for i in [1] %}{% import 'libm.njk' as l %}{% endfor %}{% endmacro %}{{ load() }}{{ l is defined }}", json!({})),
        "false"
    );
    // A macro called from inside a loop still publishes its import to the template context.
    assert_eq!(
        render_with_templates(&lib, "{% macro load() %}{% import 'libm.njk' as l %}{% endmacro %}{% for i in [1] %}{{ load() }}{% endfor %}{{ l.m() }}", json!({})),
        "M"
    );
    // An imported macro's import is stored in its module for later calls into that module.
    let mods = [
        ("innerp.njk", "{% macro m() %}I{% endmacro %}"),
        ("libp2.njk", "{% macro load() %}{% import 'innerp.njk' as i %}{% endmacro %}{% macro use() %}{{ i.m() }}{% endmacro %}"),
    ];
    assert_eq!(
        render_with_templates(&mods, "{% import 'libp2.njk' as l %}{{ l.load() }}{{ l.use() }}|{{ i is defined }}", json!({})),
        "I|false"
    );
}

#[cfg(feature = "async")]
mod async_codex_order_followups {
    use super::*;

    async fn render_named_async(templates: &[(&str, &str)], name: &str) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_template_async(name, json!({}))
            .await
            .unwrap()
    }

    async fn render_async(templates: &[(&str, &str)], src: &str) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_string_async(src.to_string(), json!({}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn nested_macro_definition_shadows_outer_async() {
        assert_eq!(
            render_async(
                &[],
                "{% macro m() %}OUT{% endmacro %}{% macro outer() %}{% macro m() %}IN{% endmacro %}X{% endmacro %}{{ outer() }}|{{ m() }}",
            )
            .await,
            "X|OUT"
        );
    }

    #[tokio::test]
    async fn indirect_macro_callee_evaluates_before_arguments_async() {
        assert_eq!(
            render_async(
                &[],
                "{% macro a() %}A{% endmacro %}{% macro b() %}B{% endmacro %}{% set c=cycler(a,b) %}{{ c.next()(c.next()) }}|{{ c.next()() }}",
            )
            .await,
            "A|A"
        );
    }

    #[tokio::test]
    async fn with_context_import_keeps_caller_macro_scope_async() {
        assert_eq!(
            render_async(
                &[("lib.njk", "{% set title='LIB' %}{% macro apply() %}{{ cb() }}{% endmacro %}")],
                "{% set title='MAIN' %}{% macro cb() %}{{ title }}{% endmacro %}{% import 'lib.njk' as lib with context %}{{ lib.apply() }}",
            )
            .await,
            "MAIN"
        );
    }

    #[tokio::test]
    async fn with_context_import_reads_parent_frames_async() {
        let lib = [("lib.njk", "{% set x = i %}{% macro m() %}M{{ x }}|{{ i }}{% endmacro %}{{ i }}")];
        assert_eq!(
            render_async(&lib, "{% for i in ['LOOP'] %}{% import 'lib.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endfor %}").await,
            "LOOP|MLOOP|"
        );
        let libb = [("libb.njk", "{% set x = q %}{% macro m() %}{{ x }}|{{ q }}{% endmacro %}")];
        assert_eq!(
            render_async(&libb, "{% block b %}{% set q = 'Q' %}{% import 'libb.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endblock %}|{% macro outer(q) %}{% import 'libb.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endmacro %}{{ outer('P') }}").await,
            "Q|Q||P|P|"
        );
        assert_eq!(
            render_async(&libb, "{% set q='ROOT' %}{% for q in ['LOOP'] %}{% import 'libb.njk' as l with context %}{{ l.x }}|{{ l.m() }}{% endfor %}").await,
            "LOOP|LOOP|ROOT"
        );
    }

    #[tokio::test]
    async fn block_level_import_alias_survives_block_async() {
        assert_eq!(
            render_async(&[("libm.njk", "{% macro m() %}M{% endmacro %}")], "{% block b %}{% import 'libm.njk' as l %}{% endblock %}{{ l.m() }}").await,
            "M"
        );
        assert_eq!(
            render_named_async(&[("libm.njk", "{% macro m() %}M{% endmacro %}"), ("base.njk", "{% block b %}{% endblock %}{{ l.m() }}"), ("main_ext.njk", "{% extends 'base.njk' %}{% block b %}{% import 'libm.njk' as l %}{% endblock %}")], "main_ext.njk").await,
            "M"
        );
    }
}

#[cfg(feature = "async")]
mod async_codex_private_and_macro_import {
    use super::*;

    async fn render_async(templates: &[(&str, &str)], src: &str) -> String {
        let mut m = HashMap::new();
        for (k, v) in templates {
            m.insert((*k).to_string(), (*v).to_string());
        }
        env_with_map(m)
            .render_string_async(src.to_string(), json!({}))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn private_module_assignment_survives_parent_frame_overlap_async() {
        let lib = [("libp.njk", "{% set _x='LIB' %}{% macro m() %}{{ _x }}{% endmacro %}")];
        assert_eq!(
            render_async(&lib, "{% set _x='ROOT' %}{% for _x in ['LOOP'] %}{% import 'libp.njk' as l with context %}{{ l.m() }}{% endfor %}").await,
            "LIB"
        );
        assert_eq!(
            render_async(&lib, "{% for _x in ['LOOP'] %}{% import 'libp.njk' as l with context %}{{ l.m() }}{% endfor %}").await,
            "LIB"
        );
    }

    #[tokio::test]
    async fn macro_body_import_alias_survives_macro_async() {
        let lib = [("libm.njk", "{% macro m() %}M{% endmacro %}")];
        assert_eq!(
            render_async(&lib, "{% macro load() %}{% import 'libm.njk' as l %}{% endmacro %}{{ load() }}{{ l.m() }}").await,
            "M"
        );
        assert_eq!(
            render_async(&lib, "{% macro load() %}{% from 'libm.njk' import m %}{% endmacro %}{{ load() }}{{ m() }}").await,
            "M"
        );
        assert_eq!(
            render_async(&lib, "{% macro load() %}{% for i in [1] %}{% import 'libm.njk' as l %}{% endfor %}{% endmacro %}{{ load() }}{{ l is defined }}").await,
            "false"
        );
        assert_eq!(
            render_async(&lib, "{% macro load() %}{% import 'libm.njk' as l %}{% endmacro %}{% for i in [1] %}{{ load() }}{% endfor %}{{ l.m() }}").await,
            "M"
        );
          let mods = [
            ("innerp.njk", "{% macro m() %}I{% endmacro %}"),
            ("libp2.njk", "{% macro load() %}{% import 'innerp.njk' as i %}{% endmacro %}{% macro use() %}{{ i.m() }}{% endmacro %}"),
        ];
        assert_eq!(
            render_async(&mods, "{% import 'libp2.njk' as l %}{{ l.load() }}{{ l.use() }}|{{ i is defined }}").await,
            "I|false"
        );
    }
}
