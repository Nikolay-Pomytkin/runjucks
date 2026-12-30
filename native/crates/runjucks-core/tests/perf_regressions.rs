//! Guardrails for P1 perf work: `Node::Text` (`Arc<str>`), `CtxStack` (`ahash` maps + `Arc<Value>`
//! per binding), unary `resolve_variable_ref` fast paths, literal filter shortcuts, dotted
//! attribute chains (`foo.bar.baz`), and member/index chains on plain variables without cloning the
//! whole container when possible.
//! Documented in `runjucks/ai_docs/RUNJUCKS_PERF.md` (changelog + P0 regression list).

use runjucks_core::value::value_to_string;
use runjucks_core::Environment;
use serde_json::{json, Value};
use std::sync::Arc;

#[test]
fn literal_string_upper_lower_unicode_matches_expectation() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ 'café' | upper }}".into(), json!({}))
            .unwrap(),
        "CAFÉ"
    );
    assert_eq!(
        env.render_string("{{ 'CAFÉ' | lower }}".into(), json!({}))
            .unwrap(),
        "café"
    );
}

#[test]
fn literal_upper_fast_path_skipped_when_custom_filter_registered() {
    let mut env = Environment::default();
    env.add_filter(
        "upper",
        Arc::new(|input, _args| Ok(Value::String(format!("custom:{}", value_to_string(input))))),
    );
    let out = env
        .render_string("{{ 'hello' | upper }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "custom:hello");
}

#[test]
fn chained_filters_on_literal_still_apply_in_order() {
    let env = Environment::default();
    let out = env
        .render_string("{{ 'aBc' | upper | lower }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "abc");
}

#[test]
fn chained_upper_lower_on_variable_matches_sequential_filters() {
    let env = Environment::default();
    let ctx = json!({ "s": "aBc" });
    assert_eq!(
        env.render_string("{{ s | upper | lower }}".into(), ctx.clone())
            .unwrap(),
        "abc"
    );
}

#[test]
fn variable_upper_then_length_counts_uppercased_string() {
    let env = Environment::default();
    let ctx = json!({ "s": "aBc" });
    assert_eq!(
        env.render_string("{{ s | upper | length }}".into(), ctx)
            .unwrap(),
        "3"
    );
}

#[test]
fn fused_filter_chain_trim_upper_variable() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ s | trim | upper }}".into(), json!({ "s": "  hello  " }),)
            .unwrap(),
        "HELLO"
    );
    assert_eq!(
        env.render_string("{{ s | upper | trim }}".into(), json!({ "s": "  hello  " }),)
            .unwrap(),
        "HELLO"
    );
}

#[test]
fn fused_filter_chain_trim_capitalize_variable() {
    let env = Environment::default();
    assert_eq!(
        env.render_string(
            "{{ s | trim | capitalize }}".into(),
            json!({ "s": "  hELLO  " }),
        )
        .unwrap(),
        "Hello"
    );
}

#[test]
fn capitalize_fusion_skipped_when_custom_capitalize_registered() {
    let mut env = Environment::default();
    env.add_filter(
        "capitalize",
        Arc::new(|input, _args| Ok(Value::String(format!("custom:{}", value_to_string(input))))),
    );
    let out = env
        .render_string("{{ 'ab' | capitalize }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "custom:ab");
}

#[test]
fn single_filter_capitalize_fast_path_literal_and_variable() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ 'heLLo' | capitalize }}".into(), json!({}))
            .unwrap(),
        "Hello"
    );
    assert_eq!(
        env.render_string("{{ s | capitalize }}".into(), json!({ "s": "heLLo" }))
            .unwrap(),
        "Hello"
    );
}

#[test]
fn fused_compare_single_step_avoids_redundant_clone_smoke() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ a == b }}".into(), json!({ "a": 1, "b": 1 }))
            .unwrap(),
        "true"
    );
    assert_eq!(
        env.render_string("{{ a == b }}".into(), json!({ "a": 1, "b": 2 }))
            .unwrap(),
        "false"
    );
}

#[test]
fn trim_fusion_skipped_when_custom_trim_registered() {
    let mut env = Environment::default();
    env.add_filter(
        "trim",
        Arc::new(|input, _args| Ok(Value::String(format!("custom:{}", value_to_string(input))))),
    );
    let out = env
        .render_string("{{ 'x' | trim }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "custom:x");
}

#[test]
fn is_divisibleby_borrows_variable_lhs_with_arg() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ v is divisibleby(2) }}".into(), json!({ "v": 8 }))
            .unwrap(),
        "true"
    );
    assert_eq!(
        env.render_string("{{ v is divisibleby(3) }}".into(), json!({ "v": 8 }))
            .unwrap(),
        "false"
    );
}

#[test]
fn get_attr_on_plain_variable_reads_one_field() {
    let env = Environment::default();
    let ctx = json!({ "user": { "name": "Ada", "noise": "ignore" } });
    let out = env.render_string("{{ user.name }}".into(), ctx).unwrap();
    assert_eq!(out, "Ada");
}

#[test]
fn nested_three_level_getattr_chain_reads_leaf() {
    let env = Environment::default();
    let ctx = json!({ "u": { "a": { "b": { "c": "leaf" } } } });
    let out = env.render_string("{{ u.a.b.c }}".into(), ctx).unwrap();
    assert_eq!(out, "leaf");
}

#[test]
fn get_item_literal_index_and_key_on_variable_base() {
    let env = Environment::default();
    let ctx = json!({
        "arr": [10, 20],
        "obj": { "k": "v" }
    });
    assert_eq!(
        env.render_string("{{ arr[1] }}".into(), ctx.clone())
            .unwrap(),
        "20"
    );
    assert_eq!(
        env.render_string("{{ obj['k'] }}".into(), ctx).unwrap(),
        "v"
    );
}

#[test]
fn slice_on_variable_base_matches_expectation() {
    let env = Environment::default();
    let out = env
        .render_string(
            "{{ arr[0:2] | join(',') }}".into(),
            json!({ "arr": [1, 2, 3] }),
        )
        .unwrap();
    assert_eq!(out, "1,2");
}

#[test]
fn literal_length_builtin_on_string_and_array() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ 'hello' | length }}".into(), json!({}))
            .unwrap(),
        "5"
    );
    assert_eq!(
        env.render_string("{{ [1,2,3] | length }}".into(), json!({}))
            .unwrap(),
        "3"
    );
}

#[test]
fn is_test_empty_args_uses_variable_lhs() {
    let env = Environment::default();
    let ctx = json!({ "v": Value::Null });
    assert_eq!(
        env.render_string("{{ v is none }}".into(), ctx.clone())
            .unwrap(),
        "true"
    );
    assert_eq!(
        env.render_string("{{ missing is defined }}".into(), ctx)
            .unwrap(),
        "false"
    );
}

#[test]
fn variable_builtin_upper_lower_length_matches_expectation() {
    let env = Environment::default();
    let ctx = json!({
        "s": "Hello",
        "arr": [1, 2, 3],
        "obj": { "a": 1, "b": 2 }
    });
    assert_eq!(
        env.render_string("{{ s | upper }}".into(), ctx.clone())
            .unwrap(),
        "HELLO"
    );
    assert_eq!(
        env.render_string("{{ s | lower }}".into(), ctx.clone())
            .unwrap(),
        "hello"
    );
    assert_eq!(
        env.render_string("{{ s | length }}".into(), ctx.clone())
            .unwrap(),
        "5"
    );
    assert_eq!(
        env.render_string("{{ arr | length }}".into(), ctx.clone())
            .unwrap(),
        "3"
    );
    assert_eq!(
        env.render_string("{{ obj | length }}".into(), ctx).unwrap(),
        "2"
    );
}

#[test]
fn literal_length_fast_path_skipped_when_custom_filter_registered() {
    let mut env = Environment::default();
    env.add_filter(
        "length",
        Arc::new(|input, _args| Ok(Value::String(format!("custom:{}", value_to_string(input))))),
    );
    let out = env
        .render_string("{{ 'hi' | length }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "custom:hi");
}

#[test]
fn unary_not_on_missing_variable_is_true() {
    let env = Environment::default();
    let out = env
        .render_string("{{ not missing }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "true");
}

#[test]
fn unary_plus_on_string_variable_is_js_tonumber() {
    let env = Environment::default();
    // Nunjucks compiles `+x` to JS unary plus (ToNumber): non-numeric strings → NaN.
    let out = env
        .render_string("{{ +x }}".into(), json!({ "x": "plain" }))
        .unwrap();
    assert_eq!(out, "NaN");
    let out = env
        .render_string("{{ +x }}".into(), json!({ "x": "3" }))
        .unwrap();
    assert_eq!(out, "3");
}

#[test]
fn unary_neg_on_string_is_js_tonumber() {
    let env = Environment::default();
    // Nunjucks compiles `-x` to JS unary minus (ToNumber): non-numeric strings → NaN.
    let out = env
        .render_string("{{ -x }}".into(), json!({ "x": "nope" }))
        .unwrap();
    assert_eq!(out, "NaN");
    let out = env
        .render_string("{{ -x }}".into(), json!({ "x": "3" }))
        .unwrap();
    assert_eq!(out, "-3");
}

#[test]
fn nested_for_loop_objects_independent_per_inner_iteration() {
    let env = Environment::default();
    let tpl = concat!(
        "{% for a in outer %}",
        "{% for b in a %}",
        "{{ loop.index }}/{{ loop.index0 }}/{{ loop.length }}|",
        "{% endfor %}",
        "{% endfor %}",
    );
    let out = env
        .render_string(tpl.into(), json!({ "outer": [["x", "y"], ["z"]] }))
        .unwrap();
    assert_eq!(out, "1/0/2|2/1/2|1/0/1|");
}

#[test]
fn plain_text_preserves_unicode_and_empty_adjacent_segments() {
    let env = Environment::default();
    let out = env.render_string("日本語🙂".into(), json!({})).unwrap();
    assert_eq!(out, "日本語🙂");
    assert_eq!(env.render_string("".into(), json!({})).unwrap(), "");
}

#[test]
fn mixed_text_output_if_switch_concatenation_order_is_stable() {
    let env = Environment::default();
    let tpl = concat!(
        "A",
        "{{ x }}",
        "B",
        "{% if flag %}C{{ y }}{% endif %}",
        "D",
        "{% switch kind %}",
        "{% case 'ok' %}E{{ z }}",
        "{% default %}F",
        "{% endswitch %}",
        "G",
    );
    let out = env
        .render_string(
            tpl.into(),
            json!({ "x": 1, "y": 2, "z": 3, "flag": true, "kind": "ok" }),
        )
        .unwrap();
    assert_eq!(out, "A1BC2DE3G");
}

#[test]
fn set_in_for_updates_existing_outer_binding() {
    // Nunjucks: `{% set %}` targets the innermost frame that already has the name; outer `x` is
    // updated from inside the loop, so the final `{{ x }}` sees the last assignment.
    let env = Environment::default();
    let tpl = concat!(
        "{% set x = 1 %}",
        "{{ x }}",
        "{% for i in [1] %}",
        "{% set x = 2 %}",
        "{{ x }}",
        "{% endfor %}",
        "{{ x }}",
    );
    let out = env.render_string(tpl.into(), json!({})).unwrap();
    assert_eq!(out, "122");
}

#[test]
fn binary_add_two_context_variables() {
    let env = Environment::default();
    let ctx = json!({ "a": 10, "b": 32 });
    assert_eq!(
        env.render_string("{{ a + b }}".into(), ctx.clone())
            .unwrap(),
        "42"
    );
}

#[test]
fn binary_add_variable_and_literal() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ x + 2 }}".into(), json!({ "x": 40 }))
            .unwrap(),
        "42"
    );
}

#[test]
fn binary_mul_variables_no_extra_resolve_clone_regression() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ x * y }}".into(), json!({ "x": 6, "y": 7 }))
            .unwrap(),
        "42"
    );
}

#[test]
fn fused_lower_title_matches_builtin_title_on_lowered_string() {
    let env = Environment::default();
    let ctx = json!({ "s": "hello WORLD foo" });
    let fused = env
        .render_string("{{ s | lower | title }}".into(), ctx.clone())
        .unwrap();
    let sequential = env
        .render_string("{{ (s | lower) | title }}".into(), ctx)
        .unwrap();
    assert_eq!(fused, sequential);
    assert_eq!(fused, "Hello World Foo");
}

#[test]
fn title_fusion_skipped_when_custom_title_registered() {
    let mut env = Environment::default();
    env.add_filter(
        "title",
        Arc::new(|input, _args| Ok(Value::String(format!("custom:{}", value_to_string(input))))),
    );
    let out = env
        .render_string("{{ 'ab' | title }}".into(), json!({}))
        .unwrap();
    assert_eq!(out, "custom:ab");
}

#[test]
fn trim_fast_path_on_variable_matches_explicit_filter() {
    let env = Environment::default();
    let ctx = json!({ "s": "  hi  " });
    let a = env
        .render_string("{{ s | trim }}".into(), ctx.clone())
        .unwrap();
    let b = env
        .render_string("{{ s | trim | upper }}".into(), ctx)
        .unwrap();
    assert_eq!(a, "hi");
    assert_eq!(b, "HI");
}

#[test]
fn joiner_call_path_matches_comma_separated_output() {
    let env = Environment::default();
    let out = env
        .render_string(
            "{% set j = joiner(',') %}{{ j() }}a{{ j() }}b{{ j() }}c".into(),
            json!({}),
        )
        .unwrap();
    assert_eq!(out, "a,b,c");
}

#[test]
fn for_loop_without_loop_binding_still_renders_items() {
    let env = Environment::default();
    let tpl = "{% for n in nums %}{{ n }}{% endfor %}";
    let out = env
        .render_string(tpl.into(), json!({ "nums": [1, 2, 3] }))
        .unwrap();
    assert_eq!(out, "123");
}

#[test]
fn for_loop_with_loop_binding_keeps_metadata_semantics() {
    let env = Environment::default();
    let tpl = "{% for n in nums %}{{ loop.index0 }}:{{ n }}|{% endfor %}";
    let out = env
        .render_string(tpl.into(), json!({ "nums": [10, 20] }))
        .unwrap();
    assert_eq!(out, "0:10|1:20|");
}

#[test]
fn switch_uses_first_matching_case_and_fallthrough_on_empty_body() {
    let env = Environment::default();
    let tpl = concat!(
        "{% switch kind %}",
        "{% case 'x' %}",
        "{% case 'y' %}Y",
        "{% default %}D",
        "{% endswitch %}",
    );
    let out = env
        .render_string(tpl.into(), json!({ "kind": "x" }))
        .unwrap();
    assert_eq!(out, "Y");
}

#[test]
fn inline_if_with_variable_predicate_matches_expected_branch() {
    let env = Environment::default();
    let t = "{{ 'A' if flag else 'B' }}";
    assert_eq!(
        env.render_string(t.into(), json!({ "flag": true }))
            .unwrap(),
        "A"
    );
    assert_eq!(
        env.render_string(t.into(), json!({ "flag": false }))
            .unwrap(),
        "B"
    );
}

#[test]
fn repeated_renders_keep_loop_visible_inside_include() {
    let env = Environment::default();
    let ctx = json!({ "nums": [4, 5, 6] });
    let tpl = "{% for n in nums %}{{ loop.index0 }}:{{ n }}|{% endfor %}";
    let first = env.render_string(tpl.into(), ctx.clone()).unwrap();
    let second = env.render_string(tpl.into(), ctx).unwrap();
    assert_eq!(first, "0:4|1:5|2:6|");
    assert_eq!(second, "0:4|1:5|2:6|");
}

#[test]
fn macro_default_expression_not_evaluated_when_arg_is_passed() {
    let env = Environment::default();
    let tpl = concat!(
        "{% macro m(x=missing.attr) %}{{ x }}{% endmacro %}",
        "{{ m('ok') }}",
    );
    let out = env.render_string(tpl.into(), json!({})).unwrap();
    assert_eq!(out, "ok");
}

#[test]
fn caller_default_expression_not_evaluated_when_arg_is_passed() {
    let env = Environment::default();
    let tpl = concat!(
        "{% macro wrap() %}{{ caller('ok') }}{% endmacro %}",
        "{% call(x=missing.attr) wrap() %}{{ x }}{% endcall %}",
    );
    let out = env.render_string(tpl.into(), json!({})).unwrap();
    assert_eq!(out, "ok");
}

#[test]
fn caller_default_expression_can_see_prior_param_binding() {
    let env = Environment::default();
    let tpl = concat!(
        "{% macro wrap() %}{{ caller('seen') }}{% endmacro %}",
        "{% call(x, y=x) wrap() %}{{ y }}{% endcall %}",
    );
    let out = env.render_string(tpl.into(), json!({})).unwrap();
    assert_eq!(out, "seen");
}

#[test]
fn caller_output_order_and_outer_scope_remain_stable() {
    let env = Environment::default();
    let tpl = concat!(
        "{% set x = 'outer' %}",
        "{% macro wrap() %}[{{ caller('A') }}|{{ caller('B') }}]{% endmacro %}",
        "{% call(item) wrap() %}{{ item }}{{ x }}{% endcall %}",
        "|{{ x }}",
    );
    let out = env.render_string(tpl.into(), json!({})).unwrap();
    assert_eq!(out, "[Aouter|Bouter]|outer");
}

#[test]
fn macro_set_does_not_leak_back_to_caller_scope() {
    let env = Environment::default();
    let tpl = concat!(
        "{% set x = 'outer' %}",
        "{% macro mutate() %}{% set x = 'inner' %}{{ x }}{% endmacro %}",
        "{{ mutate() }}|{{ x }}",
    );
    let out = env.render_string(tpl.into(), json!({})).unwrap();
    assert_eq!(out, "inner|outer");
}

#[test]
fn macro_param_rebind_does_not_mutate_caller_binding() {
    let env = Environment::default();
    let tpl = concat!(
        "{% macro mutate(row) %}{% set row = 'inner' %}{{ row }}{% endmacro %}",
        "{{ mutate(row) }}|{{ row.msg }}",
    );
    let out = env
        .render_string(tpl.into(), json!({ "row": { "msg": "outer" } }))
        .unwrap();
    assert_eq!(out, "inner|outer");
}

#[test]
fn fused_filter_chain_on_attr_chain_matches_expected_output() {
    let env = Environment::default();
    let ctx = json!({
        "row": {
            "payload": {
                "title": "  Hello World  "
            }
        }
    });
    let out = env
        .render_string("{{ row.payload.title | trim | upper }}".into(), ctx)
        .unwrap();
    assert_eq!(out, "HELLO WORLD");
}

#[test]
fn attr_chain_filter_fast_path_respects_custom_overrides() {
    let mut env = Environment::default();
    env.add_filter(
        "upper",
        Arc::new(|input, _args| Ok(Value::String(format!("custom:{}", value_to_string(input))))),
    );
    let out = env
        .render_string(
            "{{ row.payload.title | upper }}".into(),
            json!({ "row": { "payload": { "title": "hello" } } }),
        )
        .unwrap();
    assert_eq!(out, "custom:hello");
}

#[test]
fn if_condition_on_attr_chain_uses_expected_branch() {
    let env = Environment::default();
    let tpl = "{% if row.enabled %}yes{% else %}no{% endif %}";
    assert_eq!(
        env.render_string(tpl.into(), json!({ "row": { "enabled": true } }))
            .unwrap(),
        "yes"
    );
    assert_eq!(
        env.render_string(tpl.into(), json!({ "row": { "enabled": false } }))
            .unwrap(),
        "no"
    );
}

#[test]
fn switch_on_attr_chain_matches_literal_case() {
    let env = Environment::default();
    let tpl = concat!(
        "{% switch row.kind %}",
        "{% case 'warn' %}W",
        "{% case 'ok' %}O",
        "{% default %}D",
        "{% endswitch %}",
    );
    let out = env
        .render_string(tpl.into(), json!({ "row": { "kind": "ok" } }))
        .unwrap();
    assert_eq!(out, "O");
}

#[test]
fn filter_block_captures_rendered_body_before_filtering() {
    let env = Environment::default();
    let tpl = concat!(
        "{% filter upper %}",
        "a{{ x }}",
        "{% if flag %}b{{ y }}{% endif %}",
        "{% endfilter %}",
    );
    let out = env
        .render_string(tpl.into(), json!({ "x": "m", "y": "n", "flag": true }))
        .unwrap();
    assert_eq!(out, "AMBN");
}

#[test]
fn extension_block_receives_rendered_body_string() {
    let mut env = Environment::default();
    env.register_extension(
        "capture",
        vec![("capture".into(), Some("endcapture".into()))],
        Arc::new(|_ctx, args, body| Ok(format!("{}=>{}", args.trim(), body.unwrap_or_default()))),
    )
    .unwrap();
    let tpl = concat!(
        "{% capture tagged %}",
        "a{{ x }}",
        "{% if flag %}b{{ y }}{% endif %}",
        "{% endcapture %}",
    );
    let out = env
        .render_string(tpl.into(), json!({ "x": 1, "y": 2, "flag": true }))
        .unwrap();
    assert_eq!(out, "tagged=&gt;a1b2");
}

#[test]
fn inline_if_on_attr_chain_uses_expected_branch() {
    let env = Environment::default();
    let tpl = "{{ 'up' if row.enabled else 'down' }}";
    assert_eq!(
        env.render_string(tpl.into(), json!({ "row": { "enabled": true } }))
            .unwrap(),
        "up"
    );
    assert_eq!(
        env.render_string(tpl.into(), json!({ "row": { "enabled": false } }))
            .unwrap(),
        "down"
    );
}

#[test]
fn output_streaming_escapes_html_and_preserves_safe_across_fast_paths() {
    let env = Environment::default();
    let ctx = json!({
        "raw": r##"<b>&'"</b>"##,
        "nested": { "raw": " <tag> & 'x' " },
        "arr": ["<a>", "<b>"],
        "obj": { "k": "x<y" },
        "flag": true,
    });
    assert_eq!(
        env.render_string("{{ raw }}".into(), ctx.clone()).unwrap(),
        "&lt;b&gt;&amp;&#39;&quot;&lt;/b&gt;"
    );
    assert_eq!(
        env.render_string("{{ nested.raw | trim | upper }}".into(), ctx.clone())
            .unwrap(),
        "&lt;TAG&gt; &amp; &#39;X&#39;"
    );
    assert_eq!(
        env.render_string("{{ arr[0] }}|{{ obj['k'] }}".into(), ctx.clone())
            .unwrap(),
        "&lt;a&gt;|x&lt;y"
    );
    assert_eq!(
        env.render_string(
            "{{ (nested.raw | trim | upper) if flag else (nested.raw | trim | lower) }}".into(),
            ctx.clone()
        )
        .unwrap(),
        "&lt;TAG&gt; &amp; &#39;X&#39;"
    );
    assert_eq!(
        env.render_string("{{ raw | safe }}".into(), ctx).unwrap(),
        r##"<b>&'"</b>"##
    );
}

#[test]
fn deep_attr_chain_over_eight_levels_uses_overflow_path() {
    let env = Environment::default();
    let ctx = json!({
        "a": { "b": { "c": { "d": { "e": { "f": { "g": { "h": { "i": { "j": "deep-ok" } } } } } } } } }
    });
    assert_eq!(
        env.render_string("{{ a.b.c.d.e.f.g.h.i.j }}".into(), ctx.clone())
            .unwrap(),
        "deep-ok"
    );
    assert_eq!(
        env.render_string("{{ a.b.c.d.e.f.g.h.i.j | upper }}".into(), ctx)
            .unwrap(),
        "DEEP-OK"
    );
}

#[test]
fn macro_and_caller_streaming_with_kwargs_and_defaults() {
    let env = Environment::default();
    let tpl = "{% macro badge(label, tone='info', suffix='!') %}[{{ tone }}:{{ label | trim | upper }}{{ suffix }}]{% endmacro %}{{ badge(label=item.text, tone='warn') }}";
    let out = env
        .render_string(tpl.into(), json!({ "item": { "text": "  hi <3  " } }))
        .unwrap();
    assert_eq!(out, "[warn:HI &lt;3!]");

    let call_tpl = "{% macro wrap(items) %}{% for it in items %}({{ caller(it, tag='ok') }}){% endfor %}{% endmacro %}{% call(row, tag='no', sep=':') wrap(rows) %}{{ tag }}{{ sep }}{{ row.v | trim | lower }}{% endcall %}";
    let out2 = env
        .render_string(
            call_tpl.into(),
            json!({ "rows": [{ "v": "  A  " }, { "v": "  B  " }] }),
        )
        .unwrap();
    assert_eq!(out2, "(ok:a)(ok:b)");
}

#[test]
fn borrow_paths_for_in_is_compare_and_boolean_truthiness() {
    let env = Environment::default();
    let ctx = json!({
        "row": { "kind": "warn", "enabled": true, "tags": ["a", "b"], "meta": { "x": 1 } },
        "needle": "b",
        "other": { "kind": "warn" }
    });
    assert_eq!(
        env.render_string(
            "{% if row.enabled and not row.missing and row.kind == other.kind and needle in row.tags and row.tags is iterable and row.meta is mapping %}YES{% endif %}".into(),
            ctx.clone()
        )
        .unwrap(),
        "YES"
    );
    assert_eq!(
        env.render_string(
            "{{ row.kind is string }}|{{ row.missing is defined }}".into(),
            ctx
        )
        .unwrap(),
        "true|false"
    );
}

#[test]
fn custom_filter_override_bypasses_small_filter_chain_fast_path() {
    let mut env = Environment::default();
    env.add_filter(
        "upper",
        Arc::new(|input, _args| Ok(Value::String(format!("CUSTOM({})", value_to_string(input))))),
    );
    let out = env
        .render_string(
            "{{ row.msg | trim | upper }}".into(),
            json!({ "row": { "msg": "  hi  " } }),
        )
        .unwrap();
    assert_eq!(out, "CUSTOM(hi)");
}

#[test]
fn custom_global_callable_not_shadowed_by_macro_output_fast_path() {
    let mut env = Environment::default();
    env.add_global_callable(
        "greet",
        Arc::new(|args, _kwargs| {
            let who = args.first().map(value_to_string).unwrap_or_default();
            Ok(Value::String(format!("hi <{who}>")))
        }),
    );
    let out = env
        .render_string("{{ greet(name) }}".into(), json!({ "name": "ada" }))
        .unwrap();
    assert_eq!(out, "hi &lt;ada&gt;");
}

#[test]
fn borrowed_for_loop_over_shared_array_and_object_with_else() {
    let env = Environment::default();
    let ctx = json!({
        "items": ["x", "y"],
        "obj": { "b": 2, "a": 1 },
        "empty": []
    });
    assert_eq!(
        env.render_string(
            "{% for x in items %}{{ loop.index }}:{{ x }},{% endfor %}|{% for k, v in obj %}{{ k }}={{ v }};{% endfor %}|{% for e in empty %}no{% else %}empty{% endfor %}".into(),
            ctx
        )
        .unwrap(),
        "1:x,2:y,|b=2;a=1;|empty"
    );
}

#[test]
fn general_filter_borrow_path_with_and_without_args() {
    let env = Environment::default();
    let ctx = json!({
        "row": { "nums": [3, 1, 2], "text": "a-b-c" }
    });
    assert_eq!(
        env.render_string("{{ row.nums | sort | join(',') }}".into(), ctx.clone())
            .unwrap(),
        "1,2,3"
    );
    assert_eq!(
        env.render_string("{{ row.text | replace('-', '_') }}".into(), ctx)
            .unwrap(),
        "a_b_c"
    );
}

#[test]
fn inline_conditional_literals_respect_autoescape() {
    let mut env = Environment::default();
    env.autoescape = true;
    assert_eq!(
        env.render_string("{{ '<b>' if true else '' }}".into(), json!({}))
            .unwrap(),
        "&lt;b&gt;"
    );
    assert_eq!(
        env.render_string("{{ '' if false else '<b>' }}".into(), json!({}))
            .unwrap(),
        "&lt;b&gt;"
    );
    assert_eq!(
        env.render_string(
            "{{ ('<b>' if true else '') if true else '' }}".into(),
            json!({})
        )
        .unwrap(),
        "&lt;b&gt;"
    );
    assert_eq!(
        env.render_string("{{ ('<b>' | safe) if true else '' }}".into(), json!({}))
            .unwrap(),
        "<b>"
    );
    assert_eq!(
        // Nunjucks autoescapes directly rendered string literals too.
        env.render_string("{{ '<b>' }}".into(), json!({})).unwrap(),
        "&lt;b&gt;"
    );
    env.autoescape = false;
    assert_eq!(
        env.render_string("{{ '<b>' if true else '' }}".into(), json!({}))
            .unwrap(),
        "<b>"
    );
}

#[test]
fn capitalize_and_title_preserve_greek_final_sigma() {
    let env = Environment::default();
    let ctx = json!({ "s": "ΟΣΟΣ" });
    for (template, expected) in [
        ("{{ 'ΟΣΟΣ' | capitalize }}", "Οσος"),
        ("{{ 'ΟΣΟΣ' | title }}", "Οσος"),
        ("{{ s | capitalize }}", "Οσος"),
        ("{{ s | title }}", "Οσος"),
        ("{{ s | trim | capitalize }}", "Οσος"),
        ("{{ s | trim | title }}", "Οσος"),
        ("{% set x = s | capitalize %}{{ x }}", "Οσος"),
        ("{% set x = s | title %}{{ x }}", "Οσος"),
    ] {
        assert_eq!(
            env.render_string(template.into(), ctx.clone()).unwrap(),
            expected,
            "{template}"
        );
    }
}

#[test]
fn nested_call_block_arguments_use_enclosing_caller() {
    let env = Environment::default();
    for invocation in ["wrap(caller())", "wrap(value=caller())"] {
        let template = concat!(
            "{% macro wrap(value) %}[{{ value }}|{{ caller() }}]{% endmacro %}",
            "{% macro outer() %}{% call INVOCATION %}INNER{% endcall %}{% endmacro %}",
            "{% call outer() %}OUTER{% endcall %}"
        )
        .replace("INVOCATION", invocation);
        assert_eq!(
            env.render_string(template, json!({})).unwrap(),
            "[OUTER|INNER]"
        );
    }
}

#[test]
fn filter_captures_input_before_arguments_mutate_context() {
    for throw_on_undefined in [false, true] {
        let mut env = Environment::default();
        env.throw_on_undefined = throw_on_undefined;
        let template = concat!(
            "{% macro wrap() %}{% set x='old' %}",
            "{{ x | replace(caller(), 'new') }}|{{ x }}{% endmacro %}",
            "{% call wrap() %}{% set x='changed' %}old{% endcall %}"
        );
        assert_eq!(
            env.render_string(template.into(), json!({})).unwrap(),
            "old|old"
        );
    }
}

#[test]
fn filter_captures_attribute_input_before_arguments_mutate_context() {
    let env = Environment::default();
    let template = concat!(
        "{% macro wrap() %}{% set x={'text':'old'} %}",
        "{{ x.text | replace(caller(), 'new') }}|{{ x.text }}{% endmacro %}",
        "{% call wrap() %}{% set x={'text':'changed'} %}old{% endcall %}"
    );
    assert_eq!(
        env.render_string(template.into(), json!({})).unwrap(),
        "old|old"
    );
}

#[test]
fn user_macros_named_caller_or_super_keep_macro_precedence() {
    let env = Environment::default();
    assert_eq!(
        env.render_string(
            "{% macro super() %}hello{% endmacro %}{{ super() }}".into(),
            json!({})
        )
        .unwrap(),
        "hello"
    );
    assert_eq!(
        env.render_string(
            "{% macro caller() %}from-macro{% endmacro %}{{ caller() }}".into(),
            json!({})
        )
        .unwrap(),
        "from-macro"
    );
    assert_eq!(
        env.render_string(
            "{% macro super() %}hello{% endmacro %}{% set x = super() %}{{ x }}".into(),
            json!({})
        )
        .unwrap(),
        "hello"
    );
}

#[test]
fn safe_string_length_and_case_filter_autoescape_match_parity() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ (s | safe) | length }}".into(), json!({ "s": "<b>" }))
            .unwrap(),
        "3"
    );
    assert_eq!(
        env.render_string("{{ (s | safe) | upper }}".into(), json!({ "s": "<b>" }))
            .unwrap(),
        "&lt;B&gt;"
    );
    assert_eq!(
        env.render_string("{{ (s | safe) | trim }}".into(), json!({ "s": " <b> " }))
            .unwrap(),
        "<b>"
    );
    assert_eq!(
        env.render_string(
            "{{ (s | safe) | upper | trim }}".into(),
            json!({ "s": " <b> " })
        )
        .unwrap(),
        "&lt;B&gt;"
    );
}

#[test]
fn lazy_loop_all_fields_output_and_conditions() {
    let env = Environment::default();
    let tpl = "{% for x in items %}[{{ x }}:{{ loop.index }}/{{ loop.index0 }}/{{ loop.revindex }}/{{ loop.revindex0 }}/{{ loop.first }}/{{ loop.last }}/{{ loop.length }}]{% if not loop.last %},{% endif %}{% endfor %}";
    let out = env
        .render_string(tpl.into(), json!({ "items": ["a", "b", "c"] }))
        .unwrap();
    assert_eq!(
        out,
        "[a:1/0/3/2/true/false/3],[b:2/1/2/1/false/false/3],[c:3/2/1/0/false/true/3]"
    );
}

#[test]
fn lazy_loop_nested_for_preserves_outer_loop() {
    let env = Environment::default();
    let tpl = "{% for g in groups %}O{{ loop.index }}({% for x in g %}{{ loop.index }}{{ x }}{% endfor %})E{{ loop.last }};{% endfor %}";
    let out = env
        .render_string(tpl.into(), json!({ "groups": [["a", "b"], ["c"]] }))
        .unwrap();
    assert_eq!(out, "O1(1a2b)Efalse;O2(1c)Etrue;");
}

#[test]
fn lazy_loop_shadowed_by_set_does_not_clobber_outer_loop_context() {
    let env = Environment::default();
    let tpl = "{{ loop.tag }}|{% for x in items %}{% if loop.first %}{% set loop = {'index': 99} %}{% endif %}{{ loop.index }}{% endfor %}|{{ loop.tag }}";
    let out = env
        .render_string(
            tpl.into(),
            json!({ "loop": { "tag": "outer" }, "items": ["a", "b"] }),
        )
        .unwrap();
    // On iter 0: loop.first is true, sets loop in loop frame -> loop.index == 99.
    // On iter 1: loop metadata is refreshed at the start of the iteration -> loop.index == 2
    // (matches main and Nunjucks).
    // After loop: outer context loop.tag is untouched!
    assert_eq!(out, "outer|992|outer");
}

#[test]
fn lazy_loop_shadowed_by_loop_var_and_macro_param() {
    let env = Environment::default();
    // Nunjucks binds loop metadata onto the loop variable, which fails for strings.
    let tpl = "{% for loop in items %}{{ loop }}{% endfor %}";
    assert!(env
        .render_string(tpl.into(), json!({ "items": ["x", "y"] }))
        .is_err());

    let tpl_macro = "{% macro show(loop) %}{{ loop.v }}{% endmacro %}{% for x in items %}{{ show({'v': x}) }}:{{ loop.index }};{% endfor %}";
    assert_eq!(
        env.render_string(tpl_macro.into(), json!({ "items": ["p", "q"] }))
            .unwrap(),
        "p:1;q:2;"
    );
}

#[test]
fn lazy_loop_materialized_as_whole_object_and_subscript() {
    let env = Environment::default();
    let tpl = "{% for x in items %}{{ loop['index'] }}-{{ loop is defined }}-{{ loop.missing }};{% endfor %}";
    assert_eq!(
        env.render_string(tpl.into(), json!({ "items": [10, 20] }))
            .unwrap(),
        "1-true-;2-true-;"
    );
    let dump_tpl = "{% for x in items %}{{ loop | dump | safe }}{% endfor %}";
    let dumped = env
        .render_string(dump_tpl.into(), json!({ "items": ["only"] }))
        .unwrap();
    let parsed: Value = serde_json::from_str(&dumped).unwrap();
    assert_eq!(parsed["index"], json!(1));
    assert_eq!(parsed["index0"], json!(0));
    assert_eq!(parsed["revindex"], json!(1));
    assert_eq!(parsed["revindex0"], json!(0));
    assert_eq!(parsed["first"], json!(true));
    assert_eq!(parsed["last"], json!(true));
    assert_eq!(parsed["length"], json!(1));
}

#[test]
fn root_array_cow_safe_when_mutated_during_for_loop() {
    let env = Environment::default();
    let tpl = "{% for row in rows %}{{ row.name }}{% if loop.first %}{% set rows = [{'name': 'replaced'}] %}{% endif %},{% endfor %}|{{ rows[0].name }}";
    let out = env
        .render_string(
            tpl.into(),
            json!({ "rows": [{"name": "a"}, {"name": "b"}] }),
        )
        .unwrap();
    // Rebinding `rows` inside the loop does not change the array being iterated,
    // and the loop frame hides the new value afterwards (Nunjucks prints `a,b,|a`).
    assert_eq!(out, "a,b,|a");
}

#[test]
fn macro_without_and_with_set_preserve_scope_isolation() {
    let env = Environment::default();
    let tpl = "{% set x = 'outer' %}{% macro pure(v) %}{{ v.k }}:{{ x }}{% endmacro %}{% macro mutating(v) %}{% set x = 'inner' %}{{ v.k }}:{{ x }}{% endmacro %}{% for row in rows %}{{ pure(row) }}/{{ mutating(row) }}/{{ x }};{% endfor %}";
    let out = env
        .render_string(tpl.into(), json!({ "rows": [{"k": "1"}, {"k": "2"}] }))
        .unwrap();
    assert_eq!(out, "1:outer/1:inner/outer;2:outer/2:inner/outer;");
}

#[test]
fn call_block_with_args_in_loop_reuses_arc_caller_frame() {
    let env = Environment::default();
    let tpl = "{% macro wrap(prefix) %}[{{ prefix }}:{{ caller('ok') }}]{% endmacro %}{% for r in rows %}{% call(tag) wrap(r.id) %}{{ r.name }}-{{ tag }}{% endcall %}{% endfor %}";
    let out = env
        .render_string(
            tpl.into(),
            json!({ "rows": [{"id": 1, "name": "a"}, {"id": 2, "name": "b"}] }),
        )
        .unwrap();
    assert_eq!(out, "[1:a-ok][2:b-ok]");
}

#[test]
fn nl2br_fast_path_handles_crlf_lf_plain_and_safe() {
    let env = Environment::default();
    assert_eq!(
        env.render_string("{{ s | nl2br }}".into(), json!({ "s": "plain" }))
            .unwrap(),
        "plain"
    );
    assert_eq!(
        env.render_string("{{ s | nl2br }}".into(), json!({ "s": "a\nb\r\nc" }))
            .unwrap(),
        "a&lt;br /&gt;
b&lt;br /&gt;
c"
    );
    assert_eq!(
        env.render_string(
            "{{ (s | safe) | nl2br }}".into(),
            json!({ "s": "<b>a</b>\r\nc" })
        )
        .unwrap(),
        "<b>a</b><br />
c"
    );
}

#[test]
fn macro_calling_super_in_overridden_block_keeps_parent_set_isolated() {
    use runjucks_core::loader::map_loader;
    use std::collections::HashMap;

    let mut m = HashMap::new();
    m.insert(
        "base.html".to_string(),
        "{% block b %}parent{% set x = 'inner' %}{% endblock %}".to_string(),
    );
    m.insert(
        "child.html".to_string(),
        r#"{% extends "base.html" %}{% macro mac() %}{{ super() }}{% endmacro %}{% block b %}{{ mac() }}|{{ x }}{% endblock %}"#.to_string(),
    );
    let mut env = Environment::default();
    env.loader = Some(map_loader(m));
    let err = env
        .render_template("child.html", json!({ "x": "outer" }))
        .unwrap_err();
    // Nunjucks 3.2.4: `super()` inside a top-level macro calls an undefined `super`.
    assert!(err.to_string().contains("Unable to call `super`"), "{err}");
}

#[test]
fn lazy_loop_shadows_outer_loop_binding_in_filter_snapshot() {
    let env = Environment::default();
    let ctx = json!({ "items": [1, 2], "loop": { "index": 99 }, "fallback": "fallback" });
    assert_eq!(
        env.render_string(
            "{% for x in items %}{{ loop.index | default(fallback) }};{% endfor %}".into(),
            ctx.clone()
        )
        .unwrap(),
        "1;2;"
    );
    let dumped = env
        .render_string(
            "{% for x in items %}{{ loop | default(fallback) | dump }};{% endfor %}".into(),
            ctx.clone(),
        )
        .unwrap();
    assert!(dumped.contains("index&quot;:1"), "{dumped}");
    assert!(!dumped.contains("99"), "{dumped}");
    // Outside the loop the outer binding is still used.
    assert_eq!(
        env.render_string("{{ loop.index | default(fallback) }}".into(), ctx.clone())
            .unwrap(),
        "99"
    );
    // An explicit loop set inside the loop body shadows the lazy metadata.
    assert_eq!(
        env.render_string(
            "{% for x in items %}{% set loop = {'index': 42} %}{{ loop.index | default(fallback) }};{% endfor %}".into(),
            ctx
        )
        .unwrap(),
        "42;42;"
    );
}

#[test]
fn macro_with_block_overridden_by_child_keeps_override_set_isolated() {
    use runjucks_core::loader::map_loader;
    use std::collections::HashMap;

    let mut m = HashMap::new();
    m.insert(
        "base.html".to_string(),
        "{% macro m() %}{% block b %}parent{% endblock %}{% endmacro %}{{ m() }}|{{ x }}"
            .to_string(),
    );
    m.insert(
        "child.html".to_string(),
        r#"{% extends "base.html" %}{% block b %}child{% set x = 'inner' %}{% endblock %}"#
            .to_string(),
    );
    let mut env = Environment::default();
    env.loader = Some(map_loader(m));
    assert_eq!(
        env.render_template("child.html", json!({ "x": "outer" }))
            .unwrap(),
        "child|outer"
    );
}

#[test]
fn loop_assignment_is_refreshed_at_start_of_next_iteration() {
    let env = Environment::default();
    assert_eq!(
        env.render_string(
            "{% for x in [1,2] %}{{ loop.index }};{% set loop = {'index': 99} %}{% endfor %}"
                .into(),
            json!({})
        )
        .unwrap(),
        "1;2;"
    );
    // Within the same iteration the assignment stays visible.
    assert_eq!(
        env.render_string(
            "{% for x in [1,2] %}{% set loop = {'index': 99, 'tag': 't'} %}{{ loop.index }}{{ loop.tag }};{% endfor %}".into(),
            json!({})
        )
        .unwrap(),
        "99t;99t;"
    );
    // A loop variable named loop receives loop metadata, which numbers reject.
    assert!(env
        .render_string(
            "{% for loop in [1,2] %}{{ loop }}{% endfor %}".into(),
            json!({})
        )
        .is_err());
}

#[test]
fn nested_for_over_loop_uses_active_loop_metadata_not_root_array() {
    let env = Environment::default();
    assert_eq!(
        env.render_string(
            "{% for x in items %}{% for y in loop %}{{ y }}{% else %}empty{% endfor %}{% endfor %}"
                .into(),
            json!({ "items": [1], "loop": ["wrong"] })
        )
        .unwrap(),
        ""
    );
    // Outside any loop, a root array named loop is iterated, but the loop variable
    // named `loop` receives metadata and strings fail like Nunjucks.
    assert!(env
        .render_string(
            "{% for loop in loop %}{{ loop }}{% endfor %}".into(),
            json!({ "loop": ["a", "b"] })
        )
        .is_err());
    // An explicit array assigned to loop inside the loop is iterated.
    assert_eq!(
        env.render_string(
            "{% for x in items %}{% set loop = ['s'] %}{% for y in loop %}{{ y }}{% endfor %}{% endfor %}".into(),
            json!({ "items": [1], "loop": ["wrong"] })
        )
        .unwrap(),
        "s"
    );
}

#[test]
fn macro_default_calling_caller_does_not_leak_into_macro_snapshot() {
    let env = Environment::default();
    let t = "{% macro m(v=caller()) %}{{ x }}{% endmacro %}{% macro wrap() %}{{ m() }}|{{ x }}{% endmacro %}{% call wrap() %}{% set x = 'changed' %}{% endcall %}";
    // `{% set %}` inside a `{% call %}` body stays local to that body, so `x` stays "old"
    // (Nunjucks itself raises because `caller` is not defined in the default argument).
    assert_eq!(
        env.render_string(t.into(), json!({ "x": "old" })).unwrap(),
        "old|old"
    );
}

#[test]
fn macro_assigning_root_variable_in_loop_stays_isolated() {
    let env = Environment::default();
    let rows: Vec<String> = (0..50).map(|i| format!("r{i}")).collect();
    let t = "{% macro m(row) %}{% set flag = true %}{{ row }}:{{ flag }};{% endmacro %}{% for row in rows %}{{ m(row) }}{% endfor %}|{{ flag }}";
    let out = env
        .render_string(t.into(), json!({ "flag": false, "rows": rows }))
        .unwrap();
    assert!(out.starts_with("r0:true;r1:true;"), "{out}");
    assert!(out.ends_with("r49:true;|false"), "{out}");
    // Root assignment outside macros is visible afterwards, including via filters and flatten paths.
    assert_eq!(
        env.render_string(
            "{% set flag = true %}{{ flag }}|{{ flag | dump | safe }}".into(),
            json!({ "flag": false })
        )
        .unwrap(),
        "true|true"
    );
}

#[test]
fn macro_calling_helper_with_caller_default_keeps_assignment_isolated() {
    let env = Environment::default();
    let t = "{% macro n(v=caller()) %}N{% endmacro %}{% macro m() %}{{ n() }}{% endmacro %}{% call m() %}{% set x = 'changed' %}{% endcall %}|{{ x }}";
    assert_eq!(
        env.render_string(t.into(), json!({ "x": "old" })).unwrap(),
        "N|old"
    );
}

#[test]
fn filter_snapshot_of_root_sees_reassignment_between_uses() {
    let env = Environment::default();
    let t = "{{ data.title | default(fallback) }}|{% set data = {'title': 'B'} %}{{ data.title | default(fallback) }}|{% set data = {'title': 'C'} %}{{ data | default(fallback) | dump | safe }}";
    assert_eq!(
        env.render_string(
            t.into(),
            json!({ "data": { "title": "A", "rows": [1, 2] }, "fallback": "F" })
        )
        .unwrap(),
        "A|B|{\"title\":\"C\"}"
    );
}

#[test]
fn static_template_fast_path_works_for_inline_and_named() {
    let mut map = std::collections::HashMap::new();
    map.insert("empty.njk".to_string(), String::new());
    map.insert("plain.njk".to_string(), "static ok".to_string());
    let mut env = Environment::default();
    env.loader = Some(runjucks_core::loader::map_loader(map));

    assert_eq!(env.render_string(String::new(), json!({})).unwrap(), "");
    assert_eq!(
        env.render_string("plain text".into(), json!({})).unwrap(),
        "plain text"
    );
    assert_eq!(env.render_template("empty.njk", json!({})).unwrap(), "");
    assert_eq!(
        env.render_template("plain.njk", json!({})).unwrap(),
        "static ok"
    );
}

#[test]
fn lazy_rng_respects_random_seed_when_random_filter_is_used() {
    let mut env = Environment::default();
    env.random_seed = Some(42);
    let a = env
        .render_string(
            "{{ items | random }}".into(),
            json!({ "items": ["a", "b", "c", "d"] }),
        )
        .unwrap();
    let b = env
        .render_string(
            "{{ items | random }}".into(),
            json!({ "items": ["a", "b", "c", "d"] }),
        )
        .unwrap();
    assert_eq!(a, b);
    assert!(["a", "b", "c", "d"].contains(&a.as_str()));
}

#[test]
fn named_template_root_template_detects_circular_include() {
    let mut map = std::collections::HashMap::new();
    map.insert("a.njk".to_string(), "{% include 'b.njk' %}".to_string());
    map.insert("b.njk".to_string(), "{% include 'a.njk' %}".to_string());
    let mut env = Environment::default();
    env.loader = Some(runjucks_core::loader::map_loader(map));
    let err = env.render_template("a.njk", json!({})).unwrap_err();
    assert!(
        err.to_string().contains("circular template reference"),
        "unexpected error: {err}"
    );
}
