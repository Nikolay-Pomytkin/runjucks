//! Tests for the async renderer.

#[cfg(feature = "async")]
mod tests {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;
    use std::pin::Pin;
    use std::sync::Arc;

    #[tokio::test]
    async fn public_async_render_returns_decoded_output() {
        use runjucks_core::ast::Node;
        let env = Environment::default();
        for text in ["\u{E000}", "A\u{1}\u{2}\u{E000}B"] {
            let ast = Node::Text(text.into());
            assert_eq!(
                runjucks_core::async_renderer::render_async(&env, &ast, json!({}))
                    .await
                    .unwrap(),
                text
            );
        }
    }

    /// Basic async render should produce the same output as sync render.
    #[tokio::test]
    async fn async_render_matches_sync() {
        let env = Environment::default();
        let tpl = "Hello, {{ name }}!".to_string();
        let ctx = json!({ "name": "World" });
        let sync_out = env.render_string(tpl.clone(), ctx.clone()).unwrap();
        let async_out = env.render_string_async(tpl, ctx).await.unwrap();
        assert_eq!(sync_out, async_out);
    }

    /// Async render with arithmetic expressions.
    #[tokio::test]
    async fn async_render_arithmetic() {
        let env = Environment::default();
        let out = env
            .render_string_async("{{ 1 + 2 }}".to_string(), json!({}))
            .await
            .unwrap();
        assert_eq!(out, "3");
    }

    /// Async render with for loop.
    #[tokio::test]
    async fn async_render_for_loop() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% for x in items %}{{ x }}{% endfor %}".to_string(),
                json!({ "items": [1, 2, 3] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "123");
    }

    /// Async render with if/else.
    #[tokio::test]
    async fn async_render_if_else() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% if show %}yes{% else %}no{% endif %}".to_string(),
                json!({ "show": true }),
            )
            .await
            .unwrap();
        assert_eq!(out, "yes");
    }

    /// Async custom filter.
    #[tokio::test]
    async fn async_custom_filter() {
        let mut env = Environment::default();
        env.add_async_filter(
            "shout".to_string(),
            Arc::new(|input: &serde_json::Value, _args: &[serde_json::Value]| {
                let s = input.as_str().unwrap_or("").to_uppercase();
                Box::pin(async move { Ok(serde_json::Value::String(s)) })
                    as Pin<
                        Box<
                            dyn std::future::Future<
                                    Output = runjucks_core::errors::Result<serde_json::Value>,
                                > + Send,
                        >,
                    >
            }),
        );
        let out = env
            .render_string_async("{{ name | shout }}".to_string(), json!({ "name": "hello" }))
            .await
            .unwrap();
        assert_eq!(out, "HELLO");
    }

    /// Async custom global function.
    #[tokio::test]
    async fn async_custom_global() {
        let mut env = Environment::default();
        env.add_async_global_callable(
            "fetchData".to_string(),
            Arc::new(
                |_args: &[serde_json::Value], _kwargs: &[(String, serde_json::Value)]| {
                    Box::pin(async { Ok(serde_json::Value::String("fetched!".into())) })
                        as Pin<
                            Box<
                                dyn std::future::Future<
                                        Output = runjucks_core::errors::Result<serde_json::Value>,
                                    > + Send,
                            >,
                        >
                },
            ),
        );
        let out = env
            .render_string_async("{{ fetchData() }}".to_string(), json!({}))
            .await
            .unwrap();
        assert_eq!(out, "fetched!");
    }

    /// asyncEach tag works in async mode.
    #[tokio::test]
    async fn async_each_tag() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% asyncEach item in items %}{{ item }}{% endeach %}".to_string(),
                json!({ "items": ["a", "b", "c"] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "abc");
    }

    /// asyncAll tag works in async mode.
    #[tokio::test]
    async fn async_all_tag() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% asyncAll item in items %}{{ item }}{% endall %}".to_string(),
                json!({ "items": [1, 2, 3] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "123");
    }

    /// ifAsync tag works in async mode.
    #[tokio::test]
    async fn if_async_tag() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% ifAsync show %}visible{% endif %}".to_string(),
                json!({ "show": true }),
            )
            .await
            .unwrap();
        assert_eq!(out, "visible");
    }

    /// Sync renderer should return error for async-only tags.
    #[test]
    fn sync_renderer_rejects_async_tags() {
        let env = Environment::default();
        let result = env.render_string(
            "{% asyncEach x in items %}{{ x }}{% endeach %}".to_string(),
            json!({ "items": [1] }),
        );
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("async render mode"));
    }

    /// Set tag in async mode.
    #[tokio::test]
    async fn async_set_tag() {
        let env = Environment::default();
        let out = env
            .render_string_async("{% set x = 42 %}{{ x }}".to_string(), json!({}))
            .await
            .unwrap();
        assert_eq!(out, "42");
    }

    /// Filters chain in async mode.
    #[tokio::test]
    async fn async_filter_chain() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{{ name | upper | length }}".to_string(),
                json!({ "name": "hello" }),
            )
            .await
            .unwrap();
        assert_eq!(out, "5");
    }

    #[tokio::test]
    async fn render_template_async_uses_map_loader() {
        let mut m = HashMap::new();
        m.insert("page.njk".into(), "n={{ n }}".into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        let out = env
            .render_template_async("page.njk", json!({ "n": 9 }))
            .await
            .unwrap();
        assert_eq!(out, "n=9");
    }

    #[tokio::test]
    async fn render_template_async_missing_errors() {
        let mut env = Environment::default();
        env.loader = Some(map_loader(HashMap::new()));
        let err = env
            .render_template_async("nope.njk", json!({}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("nope") || err.to_string().contains("template"));
    }

    #[tokio::test]
    async fn async_each_else_when_empty() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% asyncEach x in items %}{{ x }}{% else %}empty{% endeach %}".into(),
                json!({ "items": [] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "empty");
    }

    #[tokio::test]
    async fn if_async_false_branch() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% ifAsync ok %}yes{% endif %}".into(),
                json!({ "ok": false }),
            )
            .await
            .unwrap();
        assert_eq!(out, "");
    }

    #[tokio::test]
    async fn async_switch_dispatches() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% switch x %}{% case 1 %}a{% case 2 %}b{% default %}z{% endswitch %}".into(),
                json!({ "x": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(out, "b");
    }

    #[tokio::test]
    async fn async_all_iteration_order_matches_input() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% asyncAll i in items %}{{ i }}{% endall %}".into(),
                json!({ "items": [3, 1, 4] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "314");
    }

    /// Passing the lazy loop object directly to a macro must materialize it (sync and async).
    #[tokio::test]
    async fn async_macro_argument_materializes_lazy_loop() {
        let env = Environment::default();
        let tpl = "{% macro show(l) %}[{{ l.index }}:{{ l.first }}]{% endmacro %}{% for x in items %}{{ show(loop) }}{% endfor %}".to_string();
        let ctx = json!({ "items": ["a", "b"] });
        let sync_out = env.render_string(tpl.clone(), ctx.clone()).unwrap();
        assert_eq!(sync_out, "[1:true][2:false]");
        let async_out = env.render_string_async(tpl, ctx).await.unwrap();
        assert_eq!(async_out, "[1:true][2:false]");

        // Three positional args go through the same shared-argument path.
        let tpl2 = "{% macro show(a, l, b) %}{{ a }}{{ l.index }}{{ b }};{% endmacro %}{% for x in items %}{{ show('(', loop, ')') }}{% endfor %}".to_string();
        let async_out = env
            .render_string_async(tpl2, json!({ "items": ["a", "b"] }))
            .await
            .unwrap();
        assert_eq!(async_out, "(1);(2);");

        // An explicit loop binding shadows the lazy loop and is passed through unchanged.
        let tpl3 = "{% macro show(l) %}[{{ l.tag }}]{% endmacro %}{% for x in items %}{% set loop = {'tag': 'shadow'} %}{{ show(loop) }}{% endfor %}".to_string();
        let async_out = env
            .render_string_async(tpl3, json!({ "items": ["a"] }))
            .await
            .unwrap();
        assert_eq!(async_out, "[shadow]");
    }

    /// A macro whose body is only super() must still isolate parent-block assignments (async).
    #[tokio::test]
    async fn async_macro_calling_super_keeps_parent_set_isolated() {
        let mut m = HashMap::new();
        m.insert(
            "base.html".into(),
            "{% block b %}parent{% set x = 'inner' %}{% endblock %}".into(),
        );
        m.insert(
            "child.html".into(),
            r#"{% extends "base.html" %}{% macro mac() %}{{ super() }}{% endmacro %}{% block b %}{{ mac() }}|{{ x }}{% endblock %}"#.into(),
        );
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        let err = env
            .render_template_async("child.html", json!({ "x": "outer" }))
            .await
            .unwrap_err();
        // Nunjucks 3.2.4: `super()` inside a top-level macro is a call to an undefined `super`.
        assert!(err.to_string().contains("Unable to call `super`"), "{err}");
    }

    /// Loop metadata refresh and lazy loop shadowing of a root loop array (async).
    #[tokio::test]
    async fn async_loop_assignment_refresh_and_root_loop_shadowing() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% for x in [1,2] %}{{ loop.index }};{% set loop = {'index': 99} %}{% endfor %}"
                    .to_string(),
                json!({}),
            )
            .await
            .unwrap();
        assert_eq!(out, "1;2;");
        let out = env
            .render_string_async(
                "{% for x in items %}{% for y in loop %}{{ y }}{% else %}empty{% endfor %}{% endfor %}".to_string(),
                json!({ "items": [1], "loop": ["wrong"] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "empty");
    }

    #[tokio::test]
    async fn async_macro_default_calling_caller_matches_sync_snapshot() {
        let env = Environment::default();
        let t = "{% macro m(v=caller()) %}{{ x }}{% endmacro %}{% macro wrap() %}{{ m() }}|{{ x }}{% endmacro %}{% call wrap() %}{% set x = 'changed' %}{% endcall %}".to_string();
        let sync_out = env.render_string(t.clone(), json!({ "x": "old" })).unwrap();
        let async_out = env
            .render_string_async(t, json!({ "x": "old" }))
            .await
            .unwrap();
        // Caller bodies are isolated frames, so `{% set x %}` inside `{% call %}` does not leak.
        assert_eq!(sync_out, "old|old");
        assert_eq!(async_out, "old|old");
    }

    /// Async output streaming matches sync rendering across output expression kinds.
    #[tokio::test]
    async fn async_output_streaming_matches_sync() {
        let cases: Vec<(&str, serde_json::Value, bool)> = vec![
            ("{{ \"<b>\" }} {{ x }} {{ n }} {{ t }} {{ missing }}", serde_json::json!({ "x": "<i>", "n": 1.5, "t": true }), true),
            ("{{ o.a.b }}|{{ o.missing }}|{{ arr[1] }}|{{ arr[9] }}|{{ o['k'] }}", serde_json::json!({ "o": { "a": { "b": "<x>" }, "k": "&" }, "arr": ["<", ">"] }), true),
            ("{{ x | upper }}{{ x | upper | trim | lower }}{{ \" a \" | trim | upper }}{{ arr | length }}{{ x | capitalize | title }}", serde_json::json!({ "x": " q<z ", "arr": [1, 2] }), true),
            ("{{ \"<b>\" if c else y }}{{ y if c }}{{ x | safe }}{{ arr }}{{ o }}", serde_json::json!({ "c": false, "y": "<y>", "x": "<s>", "arr": [1, "<"], "o": { "a": 1 } }), true),
            ("{% for i in xs %}{{ loop.index }}:{{ i | upper }};{% else %}E{% endfor %}", serde_json::json!({ "xs": ["a", "b"] }), true),
            ("{% macro m(v) %}<{{ v }}>{% endmacro %}{{ m(1) }}{% call m(2) %}c{% endcall %}", serde_json::json!({}), true),
        ];
        for (tpl, ctx, autoescape) in cases {
            let mut env = Environment::default();
            env.autoescape = autoescape;
            let sync_out = env.render_string(tpl.to_string(), ctx.clone()).unwrap();
            let async_out = env
                .render_string_async(tpl.to_string(), ctx.clone())
                .await
                .unwrap();
            assert_eq!(sync_out, async_out, "template: {tpl}");
        }
    }

    /// `include` (with and without context, ignore missing) streams the same output as sync.
    #[tokio::test]
    async fn async_include_streaming_matches_sync() {
        let mut m = HashMap::new();
        m.insert("part.njk".to_string(), "[{{ v }}]".to_string());
        m.insert(
            "main.njk".to_string(),
            "A{% include \"part.njk\" %}B{% include \"part.njk\" without context %}C{% include \"nope.njk\" ignore missing %}D{% include \"main2.njk\" %}".to_string(),
        );
        m.insert(
            "main2.njk".to_string(),
            "{% extends \"base.njk\" %}{% block b %}child{% endblock %}".to_string(),
        );
        m.insert(
            "base.njk".to_string(),
            "({% block b %}base{% endblock %})".to_string(),
        );
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        let sync_out = env
            .render_template("main.njk", serde_json::json!({ "v": 7 }))
            .unwrap();
        let async_out = env
            .render_template_async("main.njk", serde_json::json!({ "v": 7 }))
            .await
            .unwrap();
        assert_eq!(sync_out, "A[7]B[]CD(child)");
        assert_eq!(async_out, sync_out);
    }

    /// `asyncEach` / `asyncAll` / `ifAsync` with `loop.*`, `else`, and nesting.
    #[tokio::test]
    async fn async_loop_tags_loop_vars_else_and_nesting() {
        let env = Environment::default();
        let out = env
            .render_string_async(
                "{% asyncEach x in xs %}{{ loop.index }}{{ loop.first }}{{ loop.last }};{% else %}E{% endeach %}".into(),
                serde_json::json!({ "xs": [1, 2] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "1truefalse;2falsetrue;");
        let out = env
            .render_string_async(
                "{% asyncAll x in xs %}{{ x }}{% else %}empty{% endall %}".into(),
                serde_json::json!({ "xs": [] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "empty");
        let out = env
            .render_string_async(
                "{% asyncEach x in xs %}{% asyncAll y in ys %}{{ loop.index }}{% endall %}{{ loop.index }}{% endeach %}".into(),
                serde_json::json!({ "xs": [1, 2], "ys": ["a", "b"] }),
            )
            .await
            .unwrap();
        assert_eq!(out, "121122");
        let out = env
            .render_string_async(
                "{% ifAsync a %}A{% elif b %}B{% else %}C{% endif %}".into(),
                serde_json::json!({ "a": false, "b": true }),
            )
            .await
            .unwrap();
        assert_eq!(out, "B");
    }

    /// Async filters work in `filter` blocks and their errors propagate.
    #[tokio::test]
    async fn async_filter_block_and_error_propagation() {
        let mut env = Environment::default();
        env.add_async_filter(
            "shout".to_string(),
            Arc::new(|input: &serde_json::Value, _args: &[serde_json::Value]| {
                let s = input.as_str().unwrap_or("").to_uppercase();
                Box::pin(async move { Ok(serde_json::Value::String(s)) })
                    as Pin<
                        Box<
                            dyn std::future::Future<
                                    Output = runjucks_core::errors::Result<serde_json::Value>,
                                > + Send,
                        >,
                    >
            }),
        );
        env.add_async_filter(
            "boom".to_string(),
            Arc::new(|_input: &serde_json::Value, _args: &[serde_json::Value]| {
                Box::pin(async move { Err(runjucks_core::errors::RunjucksError::new("kaboom")) })
                    as Pin<
                        Box<
                            dyn std::future::Future<
                                    Output = runjucks_core::errors::Result<serde_json::Value>,
                                > + Send,
                        >,
                    >
            }),
        );
        let out = env
            .render_string_async(
                "{% filter shout %}hi {{ n }}{% endfilter %}!".into(),
                serde_json::json!({ "n": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(out, "HI 2!");
        let err = env
            .render_string_async("{{ \"a\" | boom }}".into(), serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("kaboom"));
        let err = env
            .render_string_async(
                "{% filter boom %}a{% endfilter %}".into(),
                serde_json::json!({}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("kaboom"));
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_renderer_filter_kwargs_builtin_block_and_custom() {
    let mut env = runjucks_core::environment::Environment::default();
    env.add_async_filter(
        "async_kw".to_string(),
        std::sync::Arc::new(|input, args| {
            let input = input.clone();
            let args = args.to_vec();
            Box::pin(async move { Ok(serde_json::json!({ "input": input, "args": args })) })
        }),
    );

    let out = env
        .render_string_async(
            r#"{{ "abc" | int(default=7) }}|{{ [1, 3, 2] | sort(reverse=true) }}|{% filter int(base=16) %}ff{% endfilter %}"#.into(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(out, "7|3,2,1|255");

    let custom = env
        .render_string_async(
            r#"{{ "hi" | async_kw(1, sep="-") | dump | safe }}"#.into(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&custom).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!({ "input": "hi", "args": [1, { "sep": "-", "__keywords": true }] })
    );

    let block_custom = env
        .render_string_async(
            r#"{% filter async_kw(tag="b") %}body{% endfilter %}"#.into(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
    assert_eq!(block_custom, "[object Object]");
}

#[cfg(feature = "async")]
mod block_extends_parity {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;

    #[tokio::test]
    async fn async_block_set_caller_and_extends_match_nunjucks_324() {
        let env = Environment::default();
        assert_eq!(
            env.render_string_async(
                "{% set x = 'outer' %}{% block b %}{% set x = 'block' %}{{ x }}{% endblock %}|{{ x }}".into(),
                json!({}),
            )
            .await
            .unwrap(),
            "block|outer"
        );
        assert_eq!(
            env.render_string_async(
                "{% macro m() %}[{{ caller() if caller else 'no caller' }}]{% endmacro %}{{ m() }}{% call m() %}C{% endcall %}".into(),
                json!({}),
            )
            .await
            .unwrap(),
            "[no caller][C]"
        );
        assert_eq!(
            env.render_string_async(
                "{% block b %}{% macro m() %}M{% endmacro %}{{ m() }}{% endblock %}|{{ m is defined }}".into(),
                json!({}),
            )
            .await
            .unwrap(),
            "M|true"
        );

        let mut templates = HashMap::new();
        templates.insert(
            "base.njk".into(),
            "{% set v = 'base' %}{% block b %}{% endblock %}|{{ v }}".into(),
        );
        templates.insert("a.njk".into(), "A:{% block x %}{% endblock %}".into());
        templates.insert("b.njk".into(), "B:{% block x %}{% endblock %}".into());
        templates.insert(
            "root.njk".into(),
            "{% block outer %}[{% block inner %}R{% endblock %}]{% endblock %}".into(),
        );
        templates.insert(
            "mid.njk".into(),
            "{% extends 'root.njk' %}{% block outer %}M[{% block inner %}{{ super() }}{% endblock %}]{% endblock %}".into(),
        );
        templates.insert(
            "macrobase.njk".into(),
            "{% block b %}{% endblock %}|{% block c %}{{ m is defined }}{% endblock %}".into(),
        );
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates));
        assert_eq!(
            env.render_string_async(
                "{% extends 'base.njk' %}{% block b %}{% set v = 'inblock' %}{{ v }}{% endblock %}|{{ v }}".into(),
                json!({}),
            )
            .await
            .unwrap(),
            "inblock|base"
        );
        assert_eq!(
            env.render_string_async(
                "{% if use %}{% extends 'a.njk' %}{% else %}{% extends 'b.njk' %}{% endif %}{% block x %}C{% endblock %}".into(),
                json!({ "use": false }),
            )
            .await
            .unwrap(),
            "B:C"
        );
        assert_eq!(
            env.render_string_async(
                "{% extends 'mid.njk' %}{% block inner %}L+{{ super() }}{% endblock %}".into(),
                json!({}),
            )
            .await
            .unwrap(),
            "M[L+]"
        );
        assert_eq!(
            env.render_string_async(
                "{% extends 'macrobase.njk' %}{% macro m() %}childmacro{% endmacro %}{% block b %}{{ m() }}{% endblock %}".into(),
                json!({}),
            )
            .await
            .unwrap(),
            "childmacro|true"
        );
    }
}

#[cfg(feature = "async")]
mod codex_review_regressions {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;

    /// Codex review findings on block scoping, caller, imports, includes, and conditional
    /// extends; expected values come from Nunjucks 3.2.4.
    #[tokio::test]
    async fn sync_and_async_match_nunjucks_324() {
        let mut templates: HashMap<String, String> = HashMap::new();
        templates.clear();
        templates.insert(r#"lib.njk"#.into(), r#"{% macro m() %}IMP{% endmacro %}"#.into());
        templates.insert(r#"base.njk"#.into(), r#"{% block b %}base{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'base.njk' %}{% from 'lib.njk' import m %}{% block b %}{{ m() }}{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'base.njk' %}{% from 'lib.njk' import m %}{% block b %}{{ m() }}{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"IMP"#, r#"codex_extends_child_from_import sync"#);
        assert_eq!(async_out, r#"IMP"#, r#"codex_extends_child_from_import async"#);

        templates.clear();
        templates.insert(r#"B.njk"#.into(), r#"B[{% block c %}X{% endblock %}]"#.into());
        templates.insert(r#"inc.njk"#.into(), r#"{% extends 'B.njk' %}{% block c %}C{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% block b %}{% include 'inc.njk' %}{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% block b %}{% include 'inc.njk' %}{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"B[C]"#, r#"codex_include_extends_inside_block sync"#);
        assert_eq!(async_out, r#"B[C]"#, r#"codex_include_extends_inside_block async"#);

        templates.clear();
        templates.insert(r#"B.njk"#.into(), r#"B[{% block c %}X{% endblock %}]"#.into());
        templates.insert(r#"inc.njk"#.into(), r#"{% extends 'B.njk' %}{% block c %}C{% endblock %}"#.into());
        templates.insert(r#"base.njk"#.into(), r#"{% block b %}base{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'base.njk' %}{% block b %}{% include 'inc.njk' %}{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'base.njk' %}{% block b %}{% include 'inc.njk' %}{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"B[C]"#, r#"codex_include_extends_inside_child_block sync"#);
        assert_eq!(async_out, r#"B[C]"#, r#"codex_include_extends_inside_child_block async"#);

        templates.clear();
        templates.insert(r#"inc.njk"#.into(), r#"{% block z %}Z{% endblock %}"#.into());
        templates.insert(r#"base.njk"#.into(), r#"{% block b %}base{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'base.njk' %}{% block b %}{% set cap %}{% include 'inc.njk' %}{% endset %}[{{ cap }}]{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'base.njk' %}{% block b %}{% set cap %}{% include 'inc.njk' %}{% endset %}[{{ cap }}]{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"[Z]"#, r#"codex_capture_included_block_after_extends sync"#);
        assert_eq!(async_out, r#"[Z]"#, r#"codex_capture_included_block_after_extends async"#);

        templates.clear();
        templates.insert(r#"lib.njk"#.into(), r#"{% macro m() %}new{% endmacro %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro m() %}old{% endmacro %}{% from 'lib.njk' import m %}{{ m() }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro m() %}old{% endmacro %}{% from 'lib.njk' import m %}{{ m() }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"new"#, r#"codex_macro_then_from_import_same_name sync"#);
        assert_eq!(async_out, r#"new"#, r#"codex_macro_then_from_import_same_name async"#);

        templates.clear();
        templates.insert(r#"base.njk"#.into(), r#"{% block b %}P{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'base.njk' %}{% macro wrap() %}[{{ caller() }}]{% endmacro %}{% block b %}{% call wrap() %}{{ super() }}{% endcall %}{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'base.njk' %}{% macro wrap() %}[{{ caller() }}]{% endmacro %}{% block b %}{% call wrap() %}{{ super() }}{% endcall %}{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"[P]"#, r#"codex_super_in_call_body_via_wrapper sync"#);
        assert_eq!(async_out, r#"[P]"#, r#"codex_super_in_call_body_via_wrapper async"#);

        templates.clear();
        templates.insert(r#"mid.njk"#.into(), r#"{% extends 'top.njk' %}{% macro m() %}mid{% endmacro %}"#.into());
        templates.insert(r#"top.njk"#.into(), r#"{% block b %}{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'mid.njk' %}{% macro m() %}child{% endmacro %}{% block b %}{{ m() }}{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'mid.njk' %}{% macro m() %}child{% endmacro %}{% block b %}{{ m() }}{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"mid"#, r#"codex_three_level_inheritance_macro sync"#);
        assert_eq!(async_out, r#"mid"#, r#"codex_three_level_inheritance_macro async"#);

        templates.clear();
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro m(caller) %}{{ caller }}{% endmacro %}{{ m('x') }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro m(caller) %}{{ caller }}{% endmacro %}{{ m('x') }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"x"#, r#"codex_macro_explicit_caller_param sync"#);
        assert_eq!(async_out, r#"x"#, r#"codex_macro_explicit_caller_param async"#);

        templates.clear();
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro m(caller='d') %}{{ caller }}{% endmacro %}{{ m() }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro m(caller='d') %}{{ caller }}{% endmacro %}{{ m() }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"d"#, r#"codex_macro_default_caller_param sync"#);
        assert_eq!(async_out, r#"d"#, r#"codex_macro_default_caller_param async"#);

        templates.clear();
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro plain() %}x{% endmacro %}{% macro wrap() %}{{ caller is defined }}{{ plain() }}{{ caller is defined }}{% endmacro %}{% call wrap() %}B{% endcall %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro plain() %}x{% endmacro %}{% macro wrap() %}{{ caller is defined }}{{ plain() }}{{ caller is defined }}{% endmacro %}{% call wrap() %}B{% endcall %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"truextrue"#, r#"codex_wrapper_helper_keeps_caller sync"#);
        assert_eq!(async_out, r#"truextrue"#, r#"codex_wrapper_helper_keeps_caller async"#);

        templates.clear();
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro plain() %}{{ caller() if caller else 'N' }}{% endmacro %}{% macro wrap(a=plain()) %}{{ a }}|{{ caller() }}{% endmacro %}{% call wrap() %}BODY{% endcall %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro plain() %}{{ caller() if caller else 'N' }}{% endmacro %}{% macro wrap(a=plain()) %}{{ a }}|{{ caller() }}{% endmacro %}{% call wrap() %}BODY{% endcall %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"N|BODY"#, r#"codex_call_default_invokes_macro sync"#);
        assert_eq!(async_out, r#"N|BODY"#, r#"codex_call_default_invokes_macro async"#);

        templates.clear();
        templates.insert(r#"mid.njk"#.into(), r#"{% if false %}{% extends 'base.njk' %}{% endif %}{{ c.next() }}{% block b %}{% endblock %}"#.into());
        templates.insert(r#"base.njk"#.into(), r#"BASE{% block b %}{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% set c = cycler('A','B','C') %}{% extends 'mid.njk' %}{% block b %}b{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% set c = cycler('A','B','C') %}{% extends 'mid.njk' %}{% block b %}b{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"Ab"#, r#"codex_conditional_root_ancestor_runs_once sync"#);
        assert_eq!(async_out, r#"Ab"#, r#"codex_conditional_root_ancestor_runs_once async"#);

        templates.clear();
        templates.insert(r#"mid2.njk"#.into(), r#"{% extends 'mid.njk' %}{% block b %}M2{{ super() }}{% endblock %}"#.into());
        templates.insert(r#"mid.njk"#.into(), r#"{% if false %}{% extends 'base.njk' %}{% endif %}{{ c.next() }}{% block b %}MID{% endblock %}"#.into());
        templates.insert(r#"base.njk"#.into(), r#"BASE{% block b %}{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% set c = cycler('A','B','C') %}{% extends 'mid2.njk' %}{% block b %}L{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% set c = cycler('A','B','C') %}{% extends 'mid2.njk' %}{% block b %}L{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"AL"#, r#"codex_conditional_root_ancestor_four_levels sync"#);
        assert_eq!(async_out, r#"AL"#, r#"codex_conditional_root_ancestor_four_levels async"#);

        templates.clear();
        templates.insert(r#"mid.njk"#.into(), r#"{% extends 'root.njk' %}{% block b %}M({{ super() }}){% endblock %}"#.into());
        templates.insert(r#"root.njk"#.into(), r#"{% if false %}{% extends 'unused.njk' %}{% endif %}{% block b %}R{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'mid.njk' %}{% block b %}L({{ super() }}){% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'mid.njk' %}{% block b %}L({{ super() }}){% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"L(M(R))"#, r#"codex_conditional_root_keeps_intermediate_super_layers sync"#);
        assert_eq!(async_out, r#"L(M(R))"#, r#"codex_conditional_root_keeps_intermediate_super_layers async"#);

        templates.clear();
        templates.insert(r#"m1.njk"#.into(), r#"{% extends 'm2.njk' %}{% block b %}1({{ super() }}){% endblock %}"#.into());
        templates.insert(r#"m2.njk"#.into(), r#"{% extends 'm3.njk' %}{% block b %}2({{ super() }}){% endblock %}"#.into());
        templates.insert(r#"m3.njk"#.into(), r#"{% extends 'root.njk' %}{% block b %}3({{ super() }}){% endblock %}"#.into());
        templates.insert(r#"root.njk"#.into(), r#"{% if false %}{% extends 'unused.njk' %}{% endif %}{% block b %}R{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% extends 'm1.njk' %}{% block b %}0({{ super() }}){% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% extends 'm1.njk' %}{% block b %}0({{ super() }}){% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"0(1(2(3(R))))"#, r#"codex_conditional_root_five_level_super_chain sync"#);
        assert_eq!(async_out, r#"0(1(2(3(R))))"#, r#"codex_conditional_root_five_level_super_chain async"#);

        templates.clear();
        templates.insert(r#"lib.njk"#.into(), r#"{% macro m() %}new{% endmacro %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro m() %}old{% endmacro %}{% for x in [1] %}{% from 'lib.njk' import m %}{{ m() }}{% endfor %}|{{ m() }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro m() %}old{% endmacro %}{% for x in [1] %}{% from 'lib.njk' import m %}{{ m() }}{% endfor %}|{{ m() }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"new|old"#, r#"codex_loop_from_import_shadows_outer_macro sync"#);
        assert_eq!(async_out, r#"new|old"#, r#"codex_loop_from_import_shadows_outer_macro async"#);

        templates.clear();
        templates.insert(r#"lib.njk"#.into(), r#"{% macro m() %}new{% endmacro %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro n() %}old{% endmacro %}{% for x in [1] %}{% from 'lib.njk' import m as n %}{{ n() }}{% endfor %}|{{ n() }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro n() %}old{% endmacro %}{% for x in [1] %}{% from 'lib.njk' import m as n %}{{ n() }}{% endfor %}|{{ n() }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"new|old"#, r#"codex_loop_from_import_alias_shadows_outer_macro sync"#);
        assert_eq!(async_out, r#"new|old"#, r#"codex_loop_from_import_alias_shadows_outer_macro async"#);

        templates.clear();
        templates.insert(r#"lib.njk"#.into(), r#"{% macro m() %}new{% endmacro %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% for x in [1] %}{% from 'lib.njk' import m %}{{ m() }}{% endfor %}|{{ m is defined }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% for x in [1] %}{% from 'lib.njk' import m %}{{ m() }}{% endfor %}|{{ m is defined }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"new|false"#, r#"codex_loop_from_import_does_not_leak sync"#);
        assert_eq!(async_out, r#"new|false"#, r#"codex_loop_from_import_does_not_leak async"#);

        templates.clear();
        templates.insert(r#"lib.njk"#.into(), r#"{% macro m() %}new{% endmacro %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% macro w() %}{{ caller() }}{% endmacro %}{% call w() %}{% from 'lib.njk' import m %}{{ m() }}{% endcall %}|{{ m is defined }}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% macro w() %}{{ caller() }}{% endmacro %}{% call w() %}{% from 'lib.njk' import m %}{{ m() }}{% endcall %}|{{ m is defined }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"new|false"#, r#"codex_caller_body_from_import_does_not_leak sync"#);
        assert_eq!(async_out, r#"new|false"#, r#"codex_caller_body_from_import_does_not_leak async"#);

        let sync_out = Environment::default().render_string(r#"{% macro m() %}old{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}"#.into(), json!({})).unwrap();
        let async_out = Environment::default().render_string_async(r#"{% macro m() %}old{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"old"#, r#"codex_caller_body_uses_call_site_lexical_macros sync"#);
        assert_eq!(async_out, r#"old"#, r#"codex_caller_body_uses_call_site_lexical_macros async"#);

        let sync_out = Environment::default().render_string(r#"{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}"#.into(), json!({})).unwrap();
        let async_out = Environment::default().render_string_async(r#"{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"inner"#, r#"codex_caller_body_sees_wrapper_macro_when_not_shadowed sync"#);
        assert_eq!(async_out, r#"inner"#, r#"codex_caller_body_sees_wrapper_macro_when_not_shadowed async"#);

        let sync_out = Environment::default().render_string(r#"{% for i in [1] %}{% macro m() %}loop{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}{% endfor %}"#.into(), json!({})).unwrap();
        let async_out = Environment::default().render_string_async(r#"{% for i in [1] %}{% macro m() %}loop{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}{% endfor %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"loop"#, r#"codex_caller_body_in_loop_uses_loop_macro sync"#);
        assert_eq!(async_out, r#"loop"#, r#"codex_caller_body_in_loop_uses_loop_macro async"#);

        let sync_out = Environment::default().render_string(r#"{% macro outer() %}{% macro m() %}outer{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}{% endmacro %}{{ outer() }}"#.into(), json!({})).unwrap();
        let async_out = Environment::default().render_string_async(r#"{% macro outer() %}{% macro m() %}outer{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}{% endmacro %}{{ outer() }}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"outer"#, r#"codex_caller_body_inside_macro_uses_enclosing_macro_scope sync"#);
        assert_eq!(async_out, r#"outer"#, r#"codex_caller_body_inside_macro_uses_enclosing_macro_scope async"#);

        templates.clear();
        templates.insert(r#"mid.njk"#.into(), r#"{% block b %}MIDBLOCK{% endblock %}|{% if false %}{% extends 'base.njk' %}{% endif %}|{{ c.next() }}"#.into());
        templates.insert(r#"base.njk"#.into(), r#"BASE{% block b %}{% endblock %}"#.into());
        let mut env = Environment::default();
        env.loader = Some(map_loader(templates.clone()));
        let sync_out = env.render_string(r#"{% set c = cycler('A','B','C') %}{% extends 'mid.njk' %}{% block b %}L{% endblock %}"#.into(), json!({})).unwrap();
        let async_out = env.render_string_async(r#"{% set c = cycler('A','B','C') %}{% extends 'mid.njk' %}{% block b %}L{% endblock %}"#.into(), json!({})).await.unwrap();
        assert_eq!(sync_out, r#"L||A"#, r#"codex_block_before_false_conditional_extends sync"#);
        assert_eq!(async_out, r#"L||A"#, r#"codex_block_before_false_conditional_extends async"#);

    }
}

#[cfg(feature = "async")]
mod inheritance_macro_relative_include {
    use runjucks_core::loader::file_system_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::fs;

    #[tokio::test]
    async fn async_relative_include_resolves_from_defining_template() {
        let dir = std::env::temp_dir().join(format!(
            "runjucks-async-inherit-macro-relative-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mid")).unwrap();
        fs::create_dir_all(dir.join("root")).unwrap();
        fs::write(
            dir.join("mid/page.njk"),
            "{% extends 'root/base.njk' %}{% macro m() %}{% include './part.njk' %}{% endmacro %}",
        )
        .unwrap();
        fs::write(dir.join("root/base.njk"), "{% block b %}{{ m() }}{% endblock %}").unwrap();
        fs::write(dir.join("mid/part.njk"), "mid/part").unwrap();
        fs::write(dir.join("root/part.njk"), "root/part").unwrap();
        let mut env = Environment::default();
        env.loader = Some(file_system_loader(&dir).unwrap());
        let leaf = "{% extends 'mid/page.njk' %}{% block b %}{{ super() }}{% endblock %}";
        assert_eq!(
            env.render_string_async(leaf.into(), json!({})).await.unwrap(),
            "mid/part"
        );
    }
}

#[cfg(feature = "async")]
mod nested_caller_macro_boundary {
    use runjucks_core::Environment;
    use serde_json::json;

    #[tokio::test]
    async fn macro_called_from_caller_body_keeps_its_own_parameter() {
        let env = Environment::default();
        let tpl = "{% macro w() %}{{ caller() }}{% endmacro %}{% macro h(x) %}{% call w() %}{{ x }}{% endcall %}{% endmacro %}{% for x in ['outer'] %}{% call w() %}{{ h('inner') }}{% endcall %}{% endfor %}";
        assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), "inner");
        assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), "inner");
    }
}

#[cfg(feature = "async")]
mod codex_review_followups {
    use runjucks_core::Environment;
    use serde_json::json;

    #[tokio::test]
    async fn defaulted_caller_parameter_and_empty_loop_else_match_nunjucks() {
        let env = Environment::default();
        let tpl = "{% macro w() %}{{ caller() }}{% endmacro %}{% call(x='d') w() %}{% call w() %}{% set x='new' %}{% endcall %}{{ x }}{% endcall %}";
        assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), "d");
        assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), "d");

        let tpl = "{% set x='old' %}{% block b %}{% for i in [] %}{% else %}{% set x='new' %}{% endfor %}{% endblock %}{{ x }}";
        assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), "new");
        assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), "new");

        let tpl = "{% set x='old' %}{% block b %}{% asyncAll i in [] %}{% else %}{% set x='new' %}{% endall %}{% endblock %}{{ x }}";
        assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), "new");
        let tpl = "{% set x='old' %}{% block b %}{% asyncEach i in [] %}{% else %}{% set x='new' %}{% endeach %}{% endblock %}{{ x }}";
        assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), "new");
    }
}

mod merge_followups {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;

    fn env_with(pairs: &[(&str, &str)]) -> Environment {
        let mut m = HashMap::new();
        for (k, v) in pairs {
            m.insert((*k).to_string(), (*v).to_string());
        }
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        env
    }

    #[tokio::test]
    async fn caller_includes_block_super_and_call_site_macros_match_nunjucks() {
        let env = env_with(&[("part.njk", "{{ x }}"), ("base", "{% block b %}P{% endblock %}")]);
        let cases = [
            ("{% macro w() %}{% set x = 'W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{{ x }}{% include 'part.njk' %}{% endcall %}{% endfor %}", "OW"),
            ("{% macro w() %}{% set x = 'W' %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}|{% include 'part.njk' %}{% endcall %}{% endmacro %}{{ m('P') }}", "P|W"),
            ("{% extends 'base' %}{% block b %}{% macro m() %}{{ super() }}{% endmacro %}[{{ m() }}]{% endblock %}", "[]"),
            ("{% macro m() %}old{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}", "old"),
            ("{% set v = 'outer' %}{% macro m() %}{% set v = 'macro' %}{{ caller() }}{% endmacro %}{% call m() %}{{ v }}{% endcall %}", "macro"),
        ];
        for (tpl, expected) in cases {
            assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), expected, "{tpl}");
            assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), expected, "{tpl}");
        }
    }
}

#[cfg(feature = "async")]
mod caller_macro_shadowing {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;

    #[tokio::test]
    async fn caller_body_macros_and_imports_shadow_captured_locals() {
        let m = HashMap::from([
            ("lib".to_string(), "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}".to_string()),
            ("inc".to_string(), "inc={{ x }}".to_string()),
        ]);
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        // Expected values verified against Nunjucks 3.2.4.
        let cases = [
            ("{% macro w() %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{{ x() }}{% endcall %}{{ x }}{% endfor %}", "CO"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}|{% macro x() %}C{% endmacro %}{{ x() }}{% endcall %}|{{ x }}{% endmacro %}{{ m('O') }}", "O|C|O"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{{ x }}|{% from 'lib' import x %}{{ x() }}{% endcall %}|{{ x }}{% endfor %}", "O|I|O"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}|{% from 'lib' import v as x %}{{ x }}|{% include 'inc' %}{% endcall %}|{{ x }}{% endmacro %}{{ m('O') }}", "O|V|inc=V|O"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% import 'lib' as x %}{{ x.x() }}{% endcall %}|{{ x }}{% endfor %}", "I|O"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% for i in [1,2] %}{% macro x() %}C{% endmacro %}{{ x() }}{% endfor %}|{{ x }}|{% for i in [1] %}{% from 'lib' import x %}{{ x() }}{% endfor %}|{{ x }}{% endcall %}{% endfor %}", "CC|O|I|O"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{% call w() %}{{ x() }}{% from 'lib' import x %}{{ x() }}{% endcall %}|{{ x() }}{% endcall %}|{{ x }}{% endfor %}", "CI|C|O"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{% for x in ['L'] %}{{ x }}{% endfor %}{{ x() }}{% endcall %}{% endfor %}", "LC"),
            ("{% macro w() %}{% set x='W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{% macro x() %}C{% endmacro %}{% set x='S' %}{{ x }}{% endcall %}|{{ x }}{% endfor %}", "S|O"),
        ];
        for (tpl, expected) in cases {
            assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), expected, "{tpl}");
            assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), expected, "{tpl}");
        }
    }
}

#[cfg(feature = "async")]
mod imported_module_inheritance {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;

    #[tokio::test]
    async fn imported_modules_isolate_inheritance_state() {
        let m = HashMap::from([
            ("outer".to_string(), "Q[{% block b %}OUTER{% endblock %}]".to_string()),
            ("base".to_string(), "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]".to_string()),
            ("child".to_string(), "{% extends 'base' %}".to_string()),
            ("nested".to_string(), "{% extends 'child2' %}".to_string()),
            ("child2".to_string(), "{% extends 'base' %}".to_string()),
        ]);
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        // Expected values verified against Nunjucks 3.2.4.
        let cases = [
            ("{% block b %}{% from 'child' import m %}{{ m() }}{% endblock %}", "BASE"),
            ("{% block b %}{% import 'child' as c %}{{ c.m() }}{% endblock %}", "BASE"),
            ("{% block b %}{% from 'child' import m with context %}{{ m() }}{% endblock %}", "BASE"),
            ("{% block b %}{% from 'nested' import m %}{{ m() }}{% endblock %}", "BASE"),
            ("{% extends 'outer' %}{% block b %}{% from 'child' import m %}{{ super() }}{{ m() }}{% endblock %}", "Q[OUTERBASE]"),
        ];
        for (tpl, expected) in cases {
            assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), expected, "{tpl}");
            assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), expected, "{tpl}");
        }
    }
}

#[cfg(feature = "async")]
mod super_exports_and_wrapper_loops {
    use runjucks_core::loader::map_loader;
    use runjucks_core::Environment;
    use serde_json::json;
    use std::collections::HashMap;

    #[tokio::test]
    async fn super_parent_blocks_export_macros_and_wrapper_loops_hide_frames() {
        let m = HashMap::from([
            ("base".to_string(), "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}".to_string()),
            ("child".to_string(), "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}".to_string()),
            ("grand".to_string(), "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}".to_string()),
            ("great".to_string(), "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}".to_string()),
        ]);
        let mut env = Environment::default();
        env.loader = Some(map_loader(m));
        // Expected values verified against Nunjucks 3.2.4.
        let cases = [
            ("{% from 'child' import m %}{{ m() }}", "M"),
            ("{% from 'great' import m %}{{ m() }}", "M"),
            ("{% from 'base' import m %}{{ m() }}", "M"),
            ("{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% call w() %}{{ caller is defined }}{% endcall %}{% endblock %}", "false"),
            ("{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% call w() %}{{ caller is defined }}{% endcall %}", "true"),
            ("{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% macro h() %}{% call w() %}{{ caller is defined }}{% endcall %}{% endmacro %}{{ h() }}", "true"),
            ("{% macro w() %}{% set x='W' %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% set x='B' %}{% call w() %}{{ x }}{% endcall %}{% endblock %}", "B"),
            ("{% extends 'child' %}{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% call w() %}{{ caller is defined }}{% endcall %}{{ super() }}{% endblock %}", "false"),
            ("{% macro w() %}{% for i in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% macro v() %}{% for j in [1] %}{{ caller() }}{% endfor %}{% endmacro %}{% block b %}{% call w() %}A{{ caller is defined }}{% call v() %}B{{ caller is defined }}{% endcall %}{% endcall %}{% endblock %}", "AfalseBfalse"),
        ];
        for (tpl, expected) in cases {
            assert_eq!(env.render_string(tpl.into(), json!({})).unwrap(), expected, "{tpl}");
            assert_eq!(env.render_string_async(tpl.into(), json!({})).await.unwrap(), expected, "{tpl}");
        }
    }
}
