//! Compatibility tests for Nunjucks globals and JavaScript regular expressions.

use runjucks_core::globals::{builtin_range, CyclerState, JoinerState};
use runjucks_core::value::{mark_safe, nonfinite_value, undefined_value};
use runjucks_core::Environment;
use serde_json::{json, Value};

fn render_with(template: &str, ctx: Value, autoescape: bool) -> String {
    let mut env = Environment::default();
    env.autoescape = autoescape;
    env.render_string(template.to_string(), ctx)
        .unwrap_or_else(|e| panic!("{template}: {e}"))
}

fn render(template: &str) -> String {
    render_with(template, json!({}), true)
}

fn error(template: &str) {
    let env = Environment::default();
    assert!(
        env.render_string(template.to_string(), json!({})).is_err(),
        "expected an error: {template}"
    );
}

#[test]
fn range_numeric_forms() {
    let cases = [
        (vec![], json!([])),
        (vec![json!(3)], json!([0, 1, 2])),
        (vec![json!(2), json!(5)], json!([2, 3, 4])),
        (vec![json!(1), json!(9), json!(3)], json!([1, 4, 7])),
        (vec![json!(3), json!(-3), json!(-2)], json!([3, 1, -1])),
        (vec![json!(-3)], json!([])),
        (vec![json!(-3), json!(0)], json!([-3, -2, -1])),
        (vec![json!(3), json!(3)], json!([])),
        (vec![json!(4), json!(1)], json!([])),
        (vec![json!(1), json!(4), json!(-1)], json!([])),
        (vec![json!(0), json!(3), json!(0)], json!([0, 1, 2])),
        (vec![json!(0), json!(1.5), json!(0.5)], json!([0, 0.5, 1])),
        (
            vec![json!(1), json!(4), json!(1), json!(99)],
            json!([1, 2, 3]),
        ),
    ];
    for (args, expected) in cases {
        assert_eq!(builtin_range(&args).unwrap(), expected, "{args:?}");
    }
}

#[test]
fn range_coercion_and_defaults() {
    let cases = [
        (vec![json!("3")], json!([0, 1, 2])),
        (vec![json!("8"), json!(10)], json!(["8"])),
        (vec![json!("0"), json!(3)], json!(["0", "01"])),
        (vec![json!(0), json!("3")], json!([0, 1, 2])),
        (vec![json!(0), json!(3), json!("1")], json!([0, "01"])),
        (vec![json!(3), undefined_value()], json!([0, 1, 2])),
        (vec![json!(3), Value::Null], json!([])),
        (vec![json!(false), json!(3)], json!([false, 1, 2])),
        (vec![json!(true)], json!([0])),
        (vec![json!([2])], json!([0, 1])),
        (vec![json!({})], json!([])),
        (vec![json!("abc")], json!([])),
        (vec![Value::Null], json!([])),
        (vec![undefined_value()], json!([])),
    ];
    for (args, expected) in cases {
        assert_eq!(builtin_range(&args).unwrap(), expected, "{args:?}");
    }
    for step in [
        Value::Null,
        undefined_value(),
        json!(false),
        json!(""),
        json!(0),
    ] {
        assert_eq!(
            builtin_range(&[json!(0), json!(2), step]).unwrap(),
            json!([0, 1])
        );
    }
}

#[test]
fn range_large_and_infinite() {
    let values = builtin_range(&[json!(10000)]).unwrap();
    let values = values.as_array().unwrap();
    assert_eq!(values.len(), 10000);
    assert_eq!(values[9999], json!(9999));

    let inf = nonfinite_value(f64::INFINITY).unwrap();
    let neg = nonfinite_value(f64::NEG_INFINITY).unwrap();
    let nan = nonfinite_value(f64::NAN).unwrap();
    for args in [
        vec![inf.clone()],
        vec![json!(0), neg.clone(), json!(-1)],
        vec![json!(9007199254740992u64), json!(9007199254740996u64)],
    ] {
        assert!(builtin_range(&args).is_err(), "{args:?}");
    }
    // A negative-infinity start with the default positive step is already past any bound.
    assert_eq!(builtin_range(&[neg]).unwrap(), json!([]));
    assert_eq!(
        builtin_range(&[json!(0), json!(3), inf]).unwrap(),
        json!([0])
    );
    assert_eq!(
        builtin_range(&[json!(0), json!(2), nan]).unwrap(),
        json!([0, 1])
    );
}

#[test]
fn cycler_state_transitions() {
    let mut c = CyclerState::new(vec![json!("a"), json!(2), Value::Null]);
    assert_eq!(c.current(), Value::Null);
    assert_eq!(c.next(), json!("a"));
    assert_eq!(c.current(), json!("a"));
    assert_eq!(c.next(), json!(2));
    assert_eq!(c.next(), Value::Null);
    assert_eq!(c.next(), json!("a"));
    c.reset();
    assert_eq!(c.current(), Value::Null);
    assert_eq!(c.next(), json!("a"));

    let mut empty = CyclerState::new(vec![]);
    assert_eq!(empty.current(), Value::Null);
    assert_eq!(empty.next(), undefined_value());
    assert_eq!(empty.current(), undefined_value());
    empty.reset();
    assert_eq!(empty.current(), Value::Null);
}

#[test]
fn cycler_template_properties_and_loops() {
    assert_eq!(
        render(
            "{% set c=cycler('odd', 'even') %}\
             [{{ c.current }}]\
             {% for x in range(3) %}{{ c.next() }}={{ c.current }};{% endfor %}\
             {{ c.reset() }}[{{ c['current'] }}]{{ c.next() }}"
        ),
        "[]odd=odd;even=even;odd=odd;[]odd"
    );
    assert_eq!(
        render(
            "{% set box={'c': cycler({'n':'x'}, ['y'])} %}\
             {{ box.c.current | dump }}|{{ box.c.next() | length }}|\
             {{ box.c.current.n }}|{{ box['c']['current'].n }}|\
             {{ box.c.current.n | replace('x', 'z') }}"
        ),
        "null|1|x|x|z"
    );
    assert_eq!(
        render("{% set c=cycler() %}{{ c.current is none }} {{ c.next() is undefined }}"),
        "true true"
    );
}

#[test]
fn joiner_values_and_template_escaping() {
    let mut j = JoinerState::new("|".into());
    assert_eq!(j.invoke(), "");
    assert_eq!(j.invoke(), "|");

    for args in [
        vec![],
        vec![json!("")],
        vec![json!(0)],
        vec![json!(false)],
        vec![Value::Null],
        vec![undefined_value()],
    ] {
        let mut j = JoinerState::from_args(&args);
        assert_eq!(j.invoke_value(), json!(""));
        assert_eq!(j.invoke_value(), json!(","));
        assert_eq!(j.invoke_value(), json!(","));
    }

    let safe = mark_safe("<br>".into());
    let mut j = JoinerState::from_args(&[safe.clone(), json!("ignored")]);
    assert_eq!(j.invoke_value(), json!(""));
    assert_eq!(j.invoke_value(), safe);

    assert_eq!(
        render("{% set j=joiner('<&>') %}{{ j() }}a{{ j() }}b{{ j() }}"),
        "a&lt;&amp;&gt;b&lt;&amp;&gt;"
    );
    assert_eq!(
        render_with(
            "{% set j=joiner('<&>') %}{{ j() }}a{{ j() }}",
            json!({}),
            false
        ),
        "a<&>"
    );
    assert_eq!(
        render("{% set j=joiner('<br>'|safe) %}{{ j() }}{{ j() }}"),
        "<br>"
    );
    assert_eq!(
        render("{% set xs=[joiner(';')] %}{{ xs[0]() }}{{ xs[0](1) }}{{ joiner()() }}"),
        ";"
    );
    assert_eq!(
        render("{% set j=joiner() %}{{ j is callable }} {{ cycler() is callable }}"),
        "true false"
    );
}

#[test]
fn regex_template_flags_and_literals() {
    for (template, expected) in [
        (r#"{{ r/abc/i.test('ABC') }}"#, "true"),
        (r#"{{ r/^b$/m.test(input) }}"#, "true"),
        (r#"{{ r/^b$/.test(input) }}"#, "false"),
        (r#"{{ r/a\/b/.test('a/b') }}"#, "true"),
        (r#"{{ r/a\\b/.test(slash) }}"#, "true"),
        (r#"{{ r/a/y.test('ba') }}"#, "false"),
        (r#"{{ r/a/y.test('ab') }}"#, "true"),
        (r#"{{ r/\d+/.test('٣') }}"#, "false"),
        (r#"{{ r/(?<=\$)\d+(?=!)/.test('$12!') }}"#, "true"),
        (r#"{{ r/(ab)\1/.test('abab') }}"#, "true"),
        (r#"{{ r/😀/.test('😀') }}"#, "true"),
        (r#"{{ r/a/ymig }}"#, "/a/gimy"),
        (r#"{{ r// }}"#, "/(?:)/"),
    ] {
        assert_eq!(
            render_with(
                template,
                json!({"input": "a\nb\nc", "slash": "a\\b"}),
                false
            ),
            expected,
            "{template}"
        );
    }
}

#[test]
fn regex_invalid_patterns_and_flags_fail_before_rendering() {
    for pattern in ["(", "[", "[z-a]", "a{2,1}", "*", "(?P<x>a)"] {
        error(&format!(
            "{{% if false %}}{{{{ r/{pattern}/ }}}}{{% endif %}}"
        ));
    }
    for flags in ["gg", "ii", "mm", "yy", "x", "s", "u", "I"] {
        error(&format!("{{{{ r/a/{flags}.test('a') }}}}"));
        error(&format!(
            "{{% if false %}}{{{{ r/a/{flags} }}}}{{% endif %}}"
        ));
    }
}

#[test]
fn regex_test_state_and_argument_conversion() {
    assert_eq!(
        render(
            "{% set x=r/a/g %}{% set y=x %}\
             {% for i in range(4) %}{{ y.test('aa') }}:{{ x.lastIndex }};{% endfor %}"
        ),
        "true:1;true:2;false:0;true:1;"
    );
    assert_eq!(
        render("{% for i in range(3) %}{{ r/a/g.test('a') }};{% endfor %}"),
        "true;true;true;"
    );
    assert_eq!(
        render("{{ r/^undefined$/.test() }} {{ r/^null$/.test(none) }} {{ r/a/.test('a', 2) }}"),
        "true true true"
    );
    assert_eq!(
        render(
            "{% set x=r/a/y %}{{ x.test('aa') }} {{ 'aa' | replace(x, 'b') }} {{ x.lastIndex }}"
        ),
        "true ab 2"
    );
    assert_eq!(
        render_with(
            "{% set x=r/a/y %}{{ input | lower | replace(x, 'b') }} {{ x.sticky }} {{ x.source }} {{ x.lastIndex }}",
            json!({"input": "AA"}),
            true,
        ),
        "ba true a 1"
    );
}

#[test]
fn regex_replacement_substitutions() {
    let cases = [
        ("$1", "a"),
        ("$2$1", "a"),
        ("$&$&", "aa"),
        ("$$", "$"),
        ("$'", ">"),
        ("$01", "a"),
        ("$10", "a0"),
        ("$99", "$99"),
        ("$0", "$0"),
        ("$<first>", "a"),
        ("$<other>", ""),
    ];
    for (replacement, expected) in cases {
        assert_eq!(
            render_with(
                "{{ '<a>' | replace(r/(?<first>a)(z)?/, replacement) }}",
                json!({"replacement": replacement}),
                false
            ),
            format!("<{expected}>"),
            "{replacement}"
        );
    }
    let mut prefix = String::from("$");
    prefix.push(char::from(96u8));
    assert_eq!(
        render_with(
            "{{ '<a>' | replace(r/a/, replacement) }}",
            json!({"replacement": prefix}),
            false
        ),
        "<<>"
    );
    assert_eq!(render("{{ 'aAa' | replace(r/a/gi, 'x', 1) }}"), "xxx");
    assert_eq!(render("{{ 'aaa' | replace(r/a/, '$&$&') }}"), "aaaa");
    assert_eq!(render("{{ 'ab' | replace(r//g, '-') }}"), "-a-b-");
    assert_eq!(render("{{ 'baa' | replace(r/a/gy, '-') }}"), "baa");
    assert_eq!(render("{{ 'aaa' | replace(r/a/gy, '-') }}"), "---");
    assert_eq!(render("{{ 'a' | replace(r/a/) }}"), "undefined");
    assert_eq!(render("{{ 'a' | replace(r/a/, none) }}"), "null");
    error("{{ 12 | replace(r/1/, 'x') }}");
    // Literal replacement does not interpret replacement patterns.
    assert_eq!(render("{{ 'aa' | replace('a', '$&', 1) }}"), "$&amp;a");
}

#[test]
fn regex_replacement_respects_custom_filter_override() {
    let mut env = Environment::default();
    let filter: runjucks_core::CustomFilter = std::sync::Arc::new(|_, _| Ok(json!("custom")));
    env.add_filter("replace", filter);
    assert_eq!(
        env.render_string("{{ 'a' | replace(r/a/, 'x') }}".into(), json!({}))
            .unwrap(),
        "custom"
    );
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_globals_and_regex_match_sync() {
    let env = Environment::default();
    let templates = [
        "{{ range('3') | dump }}",
        "{% set c=cycler('a','b') %}{{ c.next() }}{{ c.current }}{{ c.reset() }}{{ c['current'] | dump }}",
        "{% set j=joiner(0) %}{{ j() }}{{ j() }}{{ joiner()() }}",
        "{% set x=r/a/g %}{{ x.test('aa') }}{{ x.lastIndex }}{{ x.test('aa') }}{{ x.test('aa') }}",
        "{% set x=r/(a)/y %}{{ 'aa' | replace(x, '$1$1') }}{{ x.lastIndex }}",
        "{{ r/(/ }}",
        "{{ r/a/gg }}",
    ];
    for template in templates {
        let sync = env
            .render_string(template.into(), json!({}))
            .map_err(|e| e.to_string());
        let asynchronous = env
            .render_string_async(template.into(), json!({}))
            .await
            .map_err(|e| e.to_string());
        assert_eq!(sync.is_ok(), asynchronous.is_ok(), "{template}");
        if sync.is_ok() {
            assert_eq!(sync, asynchronous, "{template}");
        }
    }
}

#[test]
fn filter_inputs_are_captured_before_mutating_arguments() {
    let cases = [
        (r#"{% set c=cycler("a","b") %}{{ c.next() }}{{ c.current | replace(c.next(), "X") }}"#, "aa"),
        (r#"{% set c=cycler("a","b") %}{{ c.next() }}{{ c.current | replace(from=c.next(), to="X") }}"#, "aa"),
        (r#"{% set box={"r":r/a/g} %}{{ box.r.test("aa") }}{{ box.r.lastIndex | round(box.r.test("z") and 1 or 0) }}|{{ box.r.lastIndex }}"#, "true1|0"),
    ];
    for ((template, expected)) in cases {
        assert_eq!(render(template), expected, "{template}");
    }
}

#[test]
fn range_bounds_cumulative_string_storage() {
    assert_eq!(
        builtin_range(&[json!("0"), json!(3)]).unwrap(),
        json!(["0", "01"])
    );
    for args in [
        vec![json!("1"), json!("2")],
        vec![json!("1"), json!("2"), json!("11")],
    ] {
        assert!(builtin_range(&args).is_err());
    }
}

#[test]
fn joiners_stored_under_method_like_property_names() {
    let cases = [
        (r#"{% set box={"next":joiner(";")} %}{{ box.next() }}a{{ box.next() }}b"#, "a;b"),
        (r#"{% set box={"reset":joiner("|")} %}{{ box.reset(ignored=1) }}a{{ box.reset() }}b"#, "a|b"),
        (r#"{% set box={"test":joiner(":")} %}{{ box.test() }}a{{ box.test() }}b"#, "a:b"),
        (r#"{% set c=cycler({"next":joiner("-")}) %}{{ c.next() | length }}{{ c.current.next() }}a{{ c.current.next() }}b"#, "1a-b"),
    ];
    for ((template, expected)) in cases {
        assert_eq!(render(template), expected, "{template}");
    }
}
