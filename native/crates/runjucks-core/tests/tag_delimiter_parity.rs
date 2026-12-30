use runjucks_core::lexer::tokenize;
use runjucks_core::loader::map_loader;
use runjucks_core::parser::parse;
use runjucks_core::Environment;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn env() -> Environment {
    let mut env = Environment::default();
    env.autoescape = false;
    env.loader = Some(map_loader(HashMap::from([
        ("a.njk".to_string(), "A".to_string()),
        (
            "base.njk".to_string(),
            "base:{% block b %}parent{% endblock %}".to_string(),
        ),
        (
            "m.njk".to_string(),
            "{% macro greet() %}M{% endmacro %}".to_string(),
        ),
    ])));
    env
}

fn tree(source: &str) -> String {
    let tokens = tokenize(source).unwrap_or_else(|e| panic!("lex {source:?}: {e}"));
    format!(
        "{:?}",
        parse(&tokens).unwrap_or_else(|e| panic!("parse {source:?}: {e}"))
    )
}

fn render(env: &Environment, source: &str) -> String {
    env.render_string(source.to_string(), json!({"x": 2, "items": [1, 2]}))
        .unwrap_or_else(|e| panic!("render {source:?}: {e}"))
}

// '^' marks the boundary immediately following the built-in tag under test.
fn variant(template: &str, sep: &str) -> String {
    template.replace('^', sep)
}

fn assert_equivalent(template: &str, expected: &str) {
    let adjacent = variant(template, "");
    assert_eq!(tree(&adjacent), tree(&variant(template, " ")), "{adjacent}");
    assert_eq!(render(&env(), &adjacent), expected, "{adjacent}");
}

#[test]
fn conditional_tags_accept_adjacent_delimiters() {
    for (expression, expected) in [
        ("(x)", "Y"),
        ("-x", "Y"),
        ("+x", "Y"),
        ("[1]", "Y"),
        ("{a: 1}", "Y"),
        ("(false)", "N"),
        ("[]", "Y"),
    ] {
        assert_equivalent(
            &format!("{{% if^{expression} %}}Y{{% else %}}N{{% endif %}}"),
            expected,
        );
        for tag in ["elif", "elseif"] {
            assert_equivalent(
                &format!("{{% if false %}}N{{% {tag}^{expression} %}}Y{{% else %}}N{{% endif %}}"),
                expected,
            );
        }
    }
}

#[test]
fn switch_and_case_accept_adjacent_delimiters() {
    for e in ["(1)", "-1", "+1", "[1]", "{a: 1}"] {
        assert_equivalent(
            &format!("{{% switch^{e} %}}{{% case {e} %}}Y{{% endswitch %}}"),
            "Y",
        );
        assert_equivalent(
            &format!("{{% switch {e} %}}{{% case^{e} %}}Y{{% endswitch %}}"),
            "Y",
        );
    }
}

#[test]
fn template_composition_and_call_accept_adjacent_delimiters() {
    assert_equivalent(r#"{% include^("a.njk") %}"#, "A");
    assert_equivalent(
        r#"{% extends^("base.njk") %}{% block b %}C{% endblock %}"#,
        "base:C",
    );
    assert_equivalent(r#"{% import^("m.njk") as m %}{{ m.greet() }}"#, "M");
    assert_equivalent(r#"{% from^("m.njk") import greet %}{{ greet() }}"#, "M");
    assert_equivalent(
        "{% macro z() %}[{{caller()}}]{% endmacro %}{% call^() z() %}C{% endcall %}",
        "[C]",
    );
    assert_equivalent(
        "{% macro z(a) %}[{{caller(a)}}]{% endmacro %}{% call^(a) z(3) %}{{a}}{% endcall %}",
        "[3]",
    );
}

#[test]
fn every_builtin_accepts_nunjucks_whitespace() {
    let cases = [
        ("{% if^x %}Y{% endif %}", "Y"),
        ("{% if false %}N{% elif^x %}Y{% endif %}", "Y"),
        ("{% if false %}N{% elseif^x %}Y{% endif %}", "Y"),
        ("{% if false %}N{% else^ %}Y{% endif %}", "Y"),
        ("{% if x %}Y{% endif^ %}", "Y"),
        ("{% for^i in items %}{{i}}{% endfor %}", "12"),
        ("{% for i in items %}{{i}}{% endfor^ %}", "12"),
        ("{% set^z=3 %}{{z}}", "3"),
        ("{% set z %}B{% endset^ %}{{z}}", "B"),
        (r#"{% include^"a.njk" %}"#, "A"),
        (r#"{% extends^"base.njk" %}"#, "base:parent"),
        (r#"{% import^"m.njk" as m %}{{m.greet()}}"#, "M"),
        (r#"{% from^"m.njk" import greet %}{{greet()}}"#, "M"),
        ("{% macro^z() %}M{% endmacro %}", ""),
        ("{% macro z() %}M{% endmacro^ %}{{z()}}", "M"),
        (
            "{% macro z() %}{{caller()}}{% endmacro %}{% call^z() %}C{% endcall %}",
            "C",
        ),
        (
            "{% macro z() %}{{caller()}}{% endmacro %}{% call z() %}C{% endcall^ %}",
            "C",
        ),
        ("{% filter^upper %}b{% endfilter %}", "B"),
        ("{% filter upper %}b{% endfilter^ %}", "B"),
        ("{% block^b %}B{% endblock %}", "B"),
        ("{% block b %}B{% endblock^b %}", "B"),
        ("{% switch^1 %}{% case 1 %}Y{% endswitch %}", "Y"),
        ("{% switch 1 %}{% case^1 %}Y{% endswitch %}", "Y"),
        // A lone `{% default %}` is parsed by Nunjucks as a case on the variable `default`,
        // so `{% switch 1 %}` renders nothing.
        ("{% switch 1 %}{% default^ %}D{% endswitch %}", ""),
        ("{% switch 1 %}{% default %}D{% endswitch^ %}", ""),
        ("{% raw^ %}{{x}}{% endraw %}", "{{x}}"),
        ("{% raw %}{{x}}{% endraw^ %}", "{{x}}"),
        ("{% verbatim^ %}{{x}}{% endverbatim %}", "{{x}}"),
        ("{% verbatim %}{{x}}{% endverbatim^ %}", "{{x}}"),
    ];
    let env = env();
    let separators = [" ", "\t", "\n", "\r", "\u{a0}", "\r\n"];
    for (template, expected) in cases {
        for sep in separators {
            let source = variant(template, sep);
            assert_eq!(tree(&source), tree(&variant(template, " ")), "{source:?}");
            assert_eq!(render(&env, &source), expected, "{source:?}");
        }
    }
    for template in [
        "{% ifAsync^x %}Y{% endif %}",
        "{% asyncEach^i in items %}{{i}}{% endeach %}",
        "{% asyncEach i in items %}{{i}}{% endeach^ %}",
        "{% asyncAll^i in items %}{{i}}{% endall %}",
        "{% asyncAll i in items %}{{i}}{% endall^ %}",
    ] {
        for sep in separators {
            assert_eq!(
                tree(&variant(template, sep)),
                tree(&variant(template, " ")),
                "{template}"
            );
        }
    }
}

#[test]
fn non_delimiters_and_invalid_closing_arguments_are_rejected() {
    for tag in [
        r#"if"a""#,
        "if'a'",
        "ifx",
        "if_1",
        "if1",
        r#"elif"a""#,
        r#"switch"a""#,
        r#"case"a""#,
        r#"include"a.njk""#,
        r#"extends"base.njk""#,
        r#"import"m.njk" as m"#,
        r#"from"m.njk" import greet"#,
        "if\u{2003}x",
        "if\u{c}x",
        "if\u{b}x",
        "ifé",
        "endif(1)",
    ] {
        let source = format!("{{% {tag} %}}");
        assert!(parse(&tokenize(&source).unwrap()).is_err(), "{source:?}");
    }
    for source in [
        "{% if true %}Y{% endif(1) %}",
        "{% if false %}N{% else(1) %}Y{% endif %}",
        "{% for i in items %}Y{% endfor-1 %}",
        "{% switch 1 %}{% endswitch(1) %}",
        "{% block b %}B{% endblock() %}",
        "{% macro m() %}M{% endmacro() %}",
    ] {
        assert!(parse(&tokenize(source).unwrap()).is_err(), "{source}");
    }
}

#[test]
fn custom_tags_keep_their_existing_syntax() {
    let mut env = env();
    env.register_extension(
        "custom",
        vec![
            ("echo".into(), None),
            ("if-custom".into(), None),
            ("endif-custom".into(), None),
            ("wrap".into(), Some("endwrap".into())),
        ],
        Arc::new(|_, args, body| Ok(format!("C[{args}]{}", body.unwrap_or_default()))),
    )
    .unwrap();
    for (source, expected) in [
        ("{% echo(1) %}", "C[(1)]"),
        ("{% echo[1] %}", "C[[1]]"),
        ("{% echo-1 %}", "C[-1]"),
        ("{% echo\ta %}", "C[a]"),
        ("{% if-custom %}", "C[]"),
        ("{% if(x) %}{% endif-custom %}{% endif %}", "C[]"),
        ("{% if(x) %}{% wrap %}B{% endwrap %}{% endif %}", "C[]B"),
        ("{% if(x) %}Y{% endif %}", "Y"),
    ] {
        assert_eq!(render(&env, source), expected, "{source}");
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_builtin_tags_accept_adjacent_expressions() {
    let mut env = env();
    for template in [
        "{% ifAsync^(x) %}Y{% endif %}",
        "{% ifAsync^-x %}Y{% endif %}",
        "{% ifAsync^+x %}Y{% endif %}",
        "{% ifAsync^[1] %}Y{% endif %}",
        "{% ifAsync(false) %}N{% elif^(x) %}Y{% endif %}",
    ] {
        let source = variant(template, "");
        assert_eq!(tree(&source), tree(&variant(template, " ")));
        env.loader = Some(map_loader(HashMap::from([(
            "t".to_string(),
            source.clone(),
        )])));
        assert_eq!(
            env.render_string_async(source, json!({"x": 2}))
                .await
                .unwrap(),
            "Y"
        );
        assert_eq!(
            env.render_template_async("t", json!({"x": 2}))
                .await
                .unwrap(),
            "Y"
        );
    }
}
