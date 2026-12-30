//! Built-in filter parity tests against Nunjucks 3.2.4 (sync + async).

use runjucks_core::Environment;
use serde_json::json;

fn render_sync(tpl: &str, ctx: serde_json::Value) -> Result<String, String> {
    let mut env = Environment::default();
    env.autoescape = false;
    env.render_string(tpl.to_string(), ctx).map_err(|e| e.to_string())
}

fn render_sync_throw_undef(tpl: &str, ctx: serde_json::Value) -> Result<String, String> {
    let mut env = Environment::default();
    env.throw_on_undefined = true;
    env.render_string(tpl.to_string(), ctx).map_err(|e| e.to_string())
}

#[test]
fn builtin_filter_kwargs_match_nunjucks_3_2_4() {
    let cases = [
        // Non-macro filters receive { ..., __keywords: true } as a trailing positional arg.
        (r#"{{ [1,2,3,4,5] | batch(linecount=2) | dump }}"#, "[[1,2,3,4,5]]"),
        (r#"{{ "hi" | center(width=6) }}"#, "hi"),
        (r#"{{ "" | default("fallback", bool=true) }}"#, "fallback"),
        (r#"{{ "" | d("fallback", bool=true) }}"#, "fallback"),
        (
            r#"{{ [{k: "a", v: 1}, {k: "b", v: 2}] | groupby(attr="k") | dump }}"#,
            r#"{"undefined":[{"k":"a","v":1},{"k":"b","v":2}]}"#,
        ),
        (r#"{{ "a
b" | indent(width=2) }}"#, "a
b"),
        (r#"{% filter indent(width=2) %}a
b{% endfilter %}"#, "a
b"),
        (r#"{{ "aaa" | replace("a", "b", count=1) }}"#, "aaa"),
        (r#"{% filter replace("a", "b", count=1) %}aaa{% endfilter %}"#, "aaa"),
        (r#"{{ 1.25 | round(precision=1) }}"#, "NaN"),
        (r#"{{ [1,2,3,4,5] | slice(slices=2) | dump }}"#, "[]"),
        (
            r#"{{ "<p>a</p>

<p>b</p>" | striptags(preserveLinebreaks=true) }}"#,
            "a

b",
        ),
        (r#"{{ [1,2,3] | sum(start=10) }}"#, "NaN"),
        (r#"{{ [{v:1},{v:2}] | sum(attr="v") }}"#, "NaN"),
        (r#"{{ "hello world" | truncate(length=5) }}"#, "hello..."),
        (r#"{% filter truncate(length=5) %}hello world{% endfilter %}"#, "hello..."),
        (
            r#"{{ "http://example.com/abcdef" | urlize(length=10) }}"#,
            r#"<a href="http://example.com/abcdef"></a>"#,
        ),
        // Macro filters (int, sort) unpack named keyword arguments.
        (r#"{{ "ff" | int(base=16) }}"#, "255"),
        (r#"{{ "abc" | int(default=7, base=16) }}"#, "2748"),
        (r#"{{ "xyz" | int(default=7, base=16) }}"#, "7"),
        (r#"{{ [3,1,2] | sort(reverse=true) | dump }}"#, "[3,2,1]"),
        (
            r#"{{ [{a:2},{a:1}] | sort(attribute="a") | dump }}"#,
            r#"[{"a":1},{"a":2}]"#,
        ),
    ];

    for (tpl, expected) in cases {
        let out = render_sync(tpl, json!({})).unwrap_or_else(|e| panic!("{tpl}: {e}"));
        assert_eq!(out, expected, "template: {tpl}");
    }

    assert!(
        render_sync(r#"{{ {b: 1, a: 2} | dictsort(false, by="value") | dump }}"#, json!({})).is_err()
    );
}

#[test]
fn builtin_filter_omitted_and_edge_args_match_nunjucks() {
    let cases = [
        // batch
        (r#"{{ [1,2,3] | batch | dump }}"#, "[[1,2,3]]"),
        (r#"{{ [1,2,3] | batch(0) | dump }}"#, "[[1,2,3]]"),
        (r#"{{ [1,2,3] | batch(-1) | dump }}"#, "[[1],[2],[3]]"),
        (r#"{{ [1,2,3,4,5] | batch(2.5) | dump }}"#, "[[1,2,3,4,5]]"),
        (r#"{{ [1,2,3] | batch(2, 0) | dump }}"#, "[[1,2],[3]]"),
        // center
        (r#"{{ "hi" | center(0) | length }}"#, "80"),
        (r#"{{ "hi" | center(-5) }}"#, "hi"),
        (r#"{{ "hi" | center(7.9) }}"#, "  hi   "),
        // dump
        (r#"{{ {a: 1} | dump("  ") }}"#, "{\n  \"a\": 1\n}"),
        (r#"{{ {a: 1} | dump(12) }}"#, "{\n          \"a\": 1\n}"),
        (
            r#"{{ {a: 1} | dump("0123456789abcdef") }}"#,
            "{\n0123456789\"a\": 1\n}",
        ),
        // groupby
        (
            r#"{{ [{a:1},{a:2}] | groupby | dump }}"#,
            r#"{"[object Object]":[{"a":1},{"a":2}]}"#,
        ),
        (
            r#"{{ [{a:1},{b:2}] | groupby("a") | dump }}"#,
            r#"{"1":[{"a":1}],"undefined":[{"b":2}]}"#,
        ),
        // indent
        (r#"{{ "a
b" | indent(0) }}"#, "a
    b"),
        (r#"{{ "a
b" | indent(-2) }}"#, "a
b"),
        (r#"{{ "a
b" | indent(2.9) }}"#, "a
   b"),
        // join
        (r#"{{ [1,2,3] | join(0) }}"#, "123"),
        // replace
        (r#"{{ "hello" | replace }}"#, "hello"),
        (r#"{{ "hello" | replace("l") }}"#, "heundefinedundefinedo"),
        (r#"{% filter replace %}hello{% endfilter %}"#, "hello"),
        (r#"{% filter replace("l") %}hello{% endfilter %}"#, "heundefinedundefinedo"),
        // select / reject / selectattr / rejectattr
        (
            r#"{{ [0, 1, "", "a", false, true, null] | select | dump }}"#,
            r#"[1,"a",true]"#,
        ),
        (
            r#"{{ [0, 1, "", "a", false, true, null] | reject | dump }}"#,
            r#"[0,"",false,null]"#,
        ),
        (r#"{{ [{a:1},{a:0},{b:1}] | selectattr | dump }}"#, "[]"),
        (
            r#"{{ [{a:1},{a:0},{b:1}] | rejectattr | dump }}"#,
            r#"[{"a":1},{"a":0},{"b":1}]"#,
        ),
        // slice
        (r#"{{ [1,2,3,4,5] | slice | dump }}"#, "[]"),
        (r#"{{ [1,2,3,4,5] | slice(-1) | dump }}"#, "[]"),
        (r#"{{ [1,2,3,4,5] | slice(2.5) | dump }}"#, "[[1,2],[3,4],[5]]"),
        (r#"{{ [1,2,3] | slice(0.00000000000000000001) | dump }}"#, "[[1,2,3]]"),
        (
            r#"{{ [{a:1},{a:missing}] | sort(false, false, "a") | dump }}"#,
            r#"[{"a":1},{}]"#,
        ),
        // sum
        (r#"{{ ["a","b"] | sum }}"#, "00ab"),
        (r#"{{ [1,2] | sum(null, "x") }}"#, "x3"),
        (r#"{{ [{a:1},{b:2}] | sum("a") }}"#, "NaN"),
        // truncate
        (r#"{{ "hello world" | truncate(0) }}"#, "hello world"),
        (r#"{{ "hello world" | truncate(-5) }}"#, "..."),
        (r#"{{ "hello world" | truncate(5, true, null) }}"#, "hello..."),
        // urlize
        (
            r#"{{ "visit http://example.com" | urlize(null, true) }}"#,
            r#"visit <a href="http://example.com" rel="nofollow"></a>"#,
        ),
        (
            r#"{{ "http://example.com" | urlize(-5) }}"#,
            r#"<a href="http://example.com"></a>"#,
        ),
        // wordcount
        (r#"{{ 0 | wordcount }}"#, ""),
        (r#"{{ "😀 café ñ" | wordcount }}"#, "1"),
        // urlencode uppercase hex
        (r#"{{ "a/b?c" | urlencode }}"#, "a%2Fb%3Fc"),
        (r#"{{ "😀" | urlencode }}"#, "%F0%9F%98%80"),
        // SafeString on reverse and list
        (r#"{{ "<b>" | safe | reverse }}"#, ",,"),
        (
            r#"{{ "<b>" | safe | list | dump }}"#,
            r#"[{"key":"val","value":"<b>"},{"key":"length","value":3}]"#,
        ),
    ];

    for (tpl, expected) in cases {
        let out = render_sync(tpl, json!({})).unwrap_or_else(|e| panic!("{tpl}: {e}"));
        assert_eq!(out, expected, "template: {tpl}");
    }

    assert!(render_sync(r#"{{ {b: 2, a: 1} | dictsort(false, "invalid") }}"#, json!({})).is_err());
    assert!(render_sync(r#"{{ [1] | batch(1 / 0, "x") }}"#, json!({})).is_err());
    assert!(
        render_sync_throw_undef(r#"{{ [{a:1},{b:2}] | groupby("a") | dump }}"#, json!({})).is_err()
    );
    assert!(
        render_sync_throw_undef(
            r#"{{ [{a:1},{b:2}] | sort(false, false, "a") | dump }}"#,
            json!({})
        )
        .is_err()
    );
}

#[test]
fn length_fast_paths_use_utf16_code_units() {
    let ctx = json!({ "s": "😀", "padded": "  😀  " });
    assert_eq!(render_sync(r#"{{ "😀" | length }}"#, ctx.clone()).unwrap(), "2");
    assert_eq!(render_sync(r#"{{ s | length }}"#, ctx.clone()).unwrap(), "2");
    assert_eq!(render_sync(r#"{{ padded | trim | length }}"#, ctx.clone()).unwrap(), "2");
    assert_eq!(render_sync(r#"{{ s | upper | length }}"#, ctx).unwrap(), "2");
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_renderer_matches_sync_for_builtin_filter_parity() {
    let env = Environment::default();
    let ctx = json!({ "s": "😀", "padded": "  😀  " });
    let templates = [
        r#"{{ "😀" | length }}"#,
        r#"{{ s | length }}"#,
        r#"{{ padded | trim | length }}"#,
        r#"{{ "a
b" | indent(width=2) }}"#,
        r#"{% filter indent(width=2) %}a
b{% endfilter %}"#,
        r#"{{ "aaa" | replace("a", "b", count=1) }}"#,
        r#"{{ "hello" | replace }}"#,
        r#"{{ "hello" | replace("l") }}"#,
        r#"{{ [0, 1, "", "a"] | select | dump }}"#,
        r#"{{ [0, 1, "", "a"] | reject | dump }}"#,
        r#"{{ "😀 café ñ" | wordcount }}"#,
        r#"{{ "a/b" | urlencode }}"#,
    ];
    for tpl in templates {
        let sync_out = env.render_string(tpl.to_string(), ctx.clone()).unwrap();
        let async_out = env
            .render_string_async(tpl.to_string(), ctx.clone())
            .await
            .unwrap();
        assert_eq!(async_out, sync_out, "async vs sync mismatch for: {tpl}");
    }
}
