//! Built-in `is` tests and core tag edge cases (`{% raw %}`, `{% filter %}`, multi-target
//! `{% set %}`, `{% if %}`/`{% else %}`) against Nunjucks 3.2.4, sync and async.

use runjucks_core::Environment;
use serde_json::json;

/// `(template, context, expected)` where `expected == None` means Nunjucks 3.2.4 throws.
type Case = (&'static str, serde_json::Value, Option<&'static str>);

fn cases() -> Vec<Case> {
    vec![
        (
            "{% macro m() %}x{% endmacro %}{{ m is defined }},{{ m is truthy }},{{ m is iterable }},{{ m is mapping }},{{ m is callable }}",
            json!({}),
            Some("true,true,false,false,true"),
        ),
        (
            "{% macro m() %}x{% endmacro %}{% set m = 5 %}{{ m is callable }},{{ m is defined }}",
            json!({}),
            Some("false,true"),
        ),
        (
            "{{ range is defined }},{{ range is mapping }},{{ cycler is defined }},{{ joiner is defined }},{{ joiner() is mapping }}",
            json!({}),
            Some("true,false,true,true,false"),
        ),
        (
            "{{ 1 is equalto }},{{ u is equalto }},{{ n is equalto }},{{ 1 is eq }},{{ 1 is sameas }}",
            json!({ "n": null }),
            Some("false,true,false,false,false"),
        ),
        (
            "{{ 2 is even }},{{ 2.0 is even }},{{ 2.5 is even }},{{ 3 is odd }},{{ -0 is even }},{{ '4' is even }}",
            json!({}),
            Some("true,true,false,true,true,true"),
        ),
        (
            "{{ 6 is divisibleby(3) }},{{ 6 is divisibleby }},{{ 'a' is string }},{{ 1 is number }},{{ true is number }},{{ n is null }},{{ n is none }},{{ u is undefined }},{{ u is defined }}",
            json!({ "n": null }),
            Some("true,false,true,true,false,true,true,true,false"),
        ),
        ("{{ 1 is boolean }}", json!({}), None),
        ("{{ 1 is sequence }}", json!({}), None),
        (
            "{{ not one is defined }},{{ not one in [2] }},{{ not arr | length }},{{ not es | length }},{{ not 1 == 2 }},{{ not 2 is odd }},{{ not 2 * 3 }},{{ not 2 ** 2 }},{{ not 1 is not odd }}",
            json!({ "one": 1, "arr": [1], "es": "" }),
            Some("false,true,false,true,false,true,0,false,true"),
        ),
        (
            "{{ '<b>' }}|{{\"<i>\" }}|{{ '<b>' | safe }}|{{ ('<b>') }}",
            json!({}),
            Some("&lt;b&gt;|&lt;i&gt;|<b>|&lt;b&gt;"),
        ),
        (
            "{% raw %}{{ x }}{% if %}{% endraw %}|{{ x }}",
            json!({ "x": 1 }),
            Some("{{ x }}{% if %}|1"),
        ),
        (
            "{% raw %}{% raw %}x{% endraw %}{% endraw %}",
            json!({}),
            Some("{% raw %}x{% endraw %}"),
        ),
        ("a  {%- raw %}  b  {% endraw %}  c", json!({}), Some("a  b    c")),
        ("a  {% raw -%}  b  {% endraw %}  c", json!({}), Some("a    b  c")),
        ("a  {% raw %}  b  {% endraw -%}  c", json!({}), None),
        ("x\ny {% raw %}abc", json!({}), Some("x\ny abc")),
        ("{% raw %}{% raw %}x", json!({}), Some("{% raw %}x")),
        (
            "{% verbatim %}{% verbatim %}{{ x }}",
            json!({ "x": 1 }),
            Some("{% verbatim %}1"),
        ),
        ("{% raw %}a{% raw %}b{% endraw %}c", json!({}), Some("a{% raw %}b{% endraw %}c")),
        ("{% raw %}a{% endraw\u{a0} %}", json!({}), Some("a")),
        ("{% raw %}a{%- endraw %}", json!({}), None),
        ("{% raw +%}x{% endraw %}", json!({}), None),
        (
            "{% filter upper %}{{ '<b>' }}{% endfilter %}",
            json!({}),
            Some("&amp;LT;B&amp;GT;"),
        ),
        (
            "{% filter safe %}<b>{{ '<i>' }}{% endfilter %}",
            json!({}),
            Some("<b>&lt;i&gt;"),
        ),
        (
            "{% filter upper %}{% for i in [1,2] %}a{{ i }}{% endfor %}{% endfilter %}",
            json!({}),
            Some("A1A2"),
        ),
        (
            "{% set c %}{{ '<b>' }}{% endset %}{{ c | dump }}",
            json!({}),
            Some("&quot;&amp;lt;b&amp;gt;&quot;"),
        ),
        ("{% set a, b = 5 %}{{ a }},{{ b }}", json!({}), Some("5,5")),
        (
            "{% set a, b, c %}xy{% endset %}{{ a }}-{{ b }}-{{ c }}",
            json!({}),
            Some("xy-xy-xy"),
        ),
        ("{% set a, = 1 %}", json!({}), None),
        ("{% set a, b = 1, 2 %}", json!({}), None),
        ("{% if true %}a{% else if true %}b{% endif %}", json!({}), None),
        ("{% if true %}a{% endif foo %}", json!({}), None),
        ("{% if true %}a{% else foo %}b{% endif %}", json!({}), None),
        ("{% for x in [1] %}{{x}}{% endfor foo %}", json!({}), None),
        ("{% switch 1 %}{% case 1 %}a{% endswitch x %}", json!({}), None),
        (
            "{% if false %}a{% elif true %}b{% else %}c{% endif %}|{% if false %}a{% elif false %}b{% else %}c{% endif %}",
            json!({}),
            Some("b|c"),
        ),
    ]
}

#[test]
fn builtin_tests_and_tags_parity_sync() {
    let env = Environment::default();
    for (tpl, ctx, expected) in cases() {
        let got = env.render_string(tpl.to_string(), ctx);
        match expected {
            Some(exp) => assert_eq!(
                got.unwrap_or_else(|e| panic!("{tpl:?}: {e}")),
                exp,
                "{tpl:?}"
            ),
            None => assert!(
                got.is_err(),
                "{tpl:?} should fail like Nunjucks, got {got:?}"
            ),
        }
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn builtin_tests_and_tags_parity_async() {
    let env = Environment::default();
    for (tpl, ctx, expected) in cases() {
        let got = env.render_string_async(tpl.to_string(), ctx).await;
        match expected {
            Some(exp) => assert_eq!(
                got.unwrap_or_else(|e| panic!("{tpl:?}: {e}")),
                exp,
                "{tpl:?}"
            ),
            None => assert!(
                got.is_err(),
                "{tpl:?} should fail like Nunjucks, got {got:?}"
            ),
        }
    }
}
