//! Sync and async parity tests for object key insertion order, `{% set x -%}` block trimming,
//! and `in` / `not in` operator semantics against Nunjucks 3.2.4.

use runjucks_core::Environment;
use serde_json::{json, Map, Value};

fn ordered_obj(entries: &[(&str, i64)]) -> Value {
    let mut m = Map::new();
    for &(k, v) in entries {
        m.insert(k.to_string(), Value::from(v));
    }
    Value::Object(m)
}

#[test]
fn object_insertion_order_preserved_sync() {
    let env = Environment::default();
    let mut ctx = Map::new();
    ctx.insert("obj".into(), ordered_obj(&[("b", 1), ("a", 2), ("c", 3)]));
    let ctx_val = Value::Object(ctx);

    assert_eq!(
        env.render_string(
            "{% for k, v in obj %}{{ k }}={{ v }},{% endfor %}".into(),
            ctx_val.clone()
        )
        .unwrap(),
        "b=1,a=2,c=3,"
    );
    assert_eq!(
        env.render_string(
            "{% for k, v in { z: 9, m: 5, a: 1 } %}{{ k }}={{ v }},{% endfor %}".into(),
            json!({})
        )
        .unwrap(),
        "z=9,m=5,a=1,"
    );
    assert_eq!(
        env.render_string("{{ obj | list | dump }}".into(), ctx_val.clone())
            .unwrap(),
        "[{&quot;key&quot;:&quot;b&quot;,&quot;value&quot;:1},{&quot;key&quot;:&quot;a&quot;,&quot;value&quot;:2},{&quot;key&quot;:&quot;c&quot;,&quot;value&quot;:3}]"
    );
    assert_eq!(
        env.render_string("{{ obj | dump }}".into(), ctx_val.clone())
            .unwrap(),
        "{&quot;b&quot;:1,&quot;a&quot;:2,&quot;c&quot;:3}"
    );
    // dictsort must still sort by key or value regardless of insertion order
    assert_eq!(
        env.render_string(
            "{% for k, v in obj | dictsort %}{{ k }}={{ v }},{% endfor %}".into(),
            ctx_val.clone()
        )
        .unwrap(),
        "a=2,b=1,c=3,"
    );
    assert_eq!(
        env.render_string(
            "{% for k, v in obj | dictsort(false, 'value') %}{{ k }}={{ v }},{% endfor %}".into(),
            ctx_val
        )
        .unwrap(),
        "b=1,a=2,c=3,"
    );
}

#[test]
fn set_block_trim_tags_sync() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{% set x -%}  a  {%- endset %}[{{ x }}]".into(), json!({}))
            .unwrap(),
        "[  a]"
    );
    assert_eq!(
        env.render_string("{% set x %}  a  {%- endset %}[{{ x }}]".into(), json!({}))
            .unwrap(),
        "[  a]"
    );
    assert_eq!(
        env.render_string("{% set x -%}  a  {% endset %}[{{ x }}]".into(), json!({}))
            .unwrap(),
        "[  a  ]"
    );
    assert_eq!(
        env.render_string(
            "before   {%- set x -%}  a  {%- endset -%}   after[{{ x }}]".into(),
            json!({})
        )
        .unwrap(),
        "beforeafter[  a]"
    );
    assert_eq!(
        env.render_string(
            "{% set x -%}\n  a\n{%- endset %}[{{ x }}]".into(),
            json!({})
        )
        .unwrap(),
        "[\n  a]"
    );
    // Assignment form still trims following whitespace
    assert_eq!(
        env.render_string("{% set x = 1 -%}  after[{{ x }}]".into(), json!({}))
            .unwrap(),
        "after[1]"
    );

    // trim_blocks still strips a single newline after `{% set x -%}`
    let mut env_trim = Environment::default();
    env_trim.trim_blocks = true;
    assert_eq!(
        env_trim
            .render_string(
                "{% set x -%}\n  a\n{%- endset %}[{{ x }}]".into(),
                json!({})
            )
            .unwrap(),
        "[  a]"
    );
}

#[test]
fn in_operator_parity_sync() {
    let env = Environment::default();
    assert_eq!(
        env.render_string(
            "{{ [1] in [[1]] }}|{{ [1] not in [[1]] }}|{{ {a: 1} in [{a: 1}] }}|{{ r/a/ in [r/a/] }}"
                .into(),
            json!({})
        )
        .unwrap(),
        "false|true|false|false"
    );
    assert_eq!(
        env.render_string(
            "{{ (0/0) in [0/0] }}|{{ (1/0) in [1/0] }}|{{ (-1/0) in [-1/0] }}|{{ (1/0) in [-1/0] }}|{{ missing in [also_missing] }}|{{ missing in [null] }}"
                .into(),
            json!({})
        )
        .unwrap(),
        "false|true|true|false|true|false"
    );
    assert_eq!(
        env.render_string(
            "{{ ('a' | safe) in ['a'] }}|{{ 'a' in ['a' | safe] }}|{{ ('a' | safe) in ['a' | safe] }}"
                .into(),
            json!({})
        )
        .unwrap(),
        "false|false|false"
    );
    // Non-finite numbers (NaN, Infinity) are numbers, not objects: `in` must error.
    assert!(env
        .render_string("{{ 'a' in (0/0) }}".into(), json!({}))
        .is_err());
    assert!(env
        .render_string("{{ 'a' in (1/0) }}".into(), json!({}))
        .is_err());
}

#[cfg(feature = "async")]
#[tokio::test]
async fn object_order_set_trim_and_in_parity_async() {
    let env = Environment::default();
    let mut ctx = Map::new();
    ctx.insert("obj".into(), ordered_obj(&[("b", 1), ("a", 2), ("c", 3)]));
    let ctx_val = Value::Object(ctx);

    let out_obj = env
        .render_string_async(
            "{% for k, v in obj %}{{ k }}={{ v }},{% endfor %}|{% for k, v in { z: 9, m: 5, a: 1 } %}{{ k }}={{ v }},{% endfor %}|{% for k, v in obj | dictsort %}{{ k }}={{ v }},{% endfor %}".into(),
            ctx_val,
        )
        .await
        .unwrap();
    assert_eq!(out_obj, "b=1,a=2,c=3,|z=9,m=5,a=1,|a=2,b=1,c=3,");

    let out_set = env
        .render_string_async(
            "{% set x -%}  a  {%- endset %}[{{ x }}]|{% set y = 1 -%}  ok[{{ y }}]".into(),
            json!({}),
        )
        .await
        .unwrap();
    assert_eq!(out_set, "[  a]|ok[1]");

    let out_in = env
        .render_string_async(
            "{{ [1] in [[1]] }}|{{ [1] not in [[1]] }}|{{ {a: 1} in [{a: 1}] }}|{{ (0/0) in [0/0] }}|{{ (1/0) in [1/0] }}".into(),
            json!({}),
        )
        .await
        .unwrap();
    assert_eq!(out_in, "false|true|false|false|true");

    assert!(env
        .render_string_async("{{ 'a' in (0/0) }}".into(), json!({}))
        .await
        .is_err());
}
