//! Regression tests for Codex review findings on block scoping, caller, and extends parity.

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

fn render(env: &Environment, src: &str) -> String {
    env.render_string(src.to_string(), json!({})).expect("render")
}

#[test]
fn loop_local_import_is_visible_to_included_template() {
    let env = env_with(&[
        ("lib", "{% macro m() %}M{% endmacro %}"),
        ("part", "{{ m() }}"),
    ]);
    assert_eq!(
        render(
            &env,
            "{% for i in [1] %}{% from 'lib' import m %}{% include 'part' %}{% endfor %}"
        ),
        "M"
    );
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% call w() %}{% for i in [1] %}{% from 'lib' import m %}{% include 'part' %}{% endfor %}{% endcall %}"
        ),
        "M"
    );
    // The loop-local import does not leak past the loop.
    assert!(env
        .render_string(
            "{% for i in [1] %}{% from 'lib' import m %}{% endfor %}{{ m is defined }}".to_string(),
            json!({})
        )
        .unwrap()
        .ends_with("false"));
}

#[test]
fn caller_body_updates_defining_macro_parameter_from_loop() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% for i in [1] %}{% set x='new' %}{% endfor %}{{ x }}{% endcall %}{% endmacro %}{{ m('old') }}"
        ),
        "new"
    );
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% set x='new' %}{% endcall %}{{ x }}{% endmacro %}{{ m('old') }}"
        ),
        "new"
    );
}

#[test]
fn caller_body_in_block_uses_block_frame() {
    let env = env_with(&[("b", "{% block c %}P{% endblock %}")]);
    assert_eq!(
        render(
            &env,
            "{% extends 'b' %}{% macro w() %}{% set x = 'wx' %}{{ caller() }}{% endmacro %}{% block c %}{% set x = 'blk' %}{% call w() %}[{{ x }}]{% endcall %}{% endblock %}"
        ),
        "[blk]"
    );
}

#[test]
fn macro_is_not_defined_before_its_declaration_executes() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{{ m is defined }}|{% macro m() %}M{% endmacro %}{{ m is defined }}"
        ),
        "false|true"
    );
}

#[test]
fn explicit_caller_parameter_keeps_argument_in_call_block() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro m(caller) %}{{ caller }}{% endmacro %}{% call m('x') %}B{% endcall %}"
        ),
        "x"
    );
}

#[test]
fn nested_caller_body_updates_defining_macro_parameter() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro v() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% call v() %}{% set x='new' %}{% endcall %}{% endcall %}{{ x }}{% endmacro %}{{ m('old') }}"
        ),
        "new"
    );
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro v() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{% call v() %}{% for i in [1] %}{% set x='new' %}{% endfor %}{{ x }}{% endcall %}{% endcall %}{% endmacro %}{{ m('old') }}"
        ),
        "new"
    );
}

#[test]
fn caller_body_updates_macro_parameter_named_loop() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(loop) %}{% call w() %}{% for i in [1] %}{% set loop='new' %}{% endfor %}{{ loop }}{% endcall %}{% endmacro %}{{ m('old') }}"
        ),
        "new"
    );
}

#[test]
fn macro_called_from_block_keeps_parameter_in_caller_body() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}{% endcall %}{% endmacro %}{% block b %}{{ m('old') }}{% endblock %}"
        ),
        "old"
    );
}

#[test]
fn macro_called_from_caller_body_keeps_its_own_parameter_in_nested_call() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro h(x) %}{% call w() %}{{ x }}{% endcall %}{% endmacro %}{% for x in ['outer'] %}{% call w() %}{{ h('inner') }}{% endcall %}{% endfor %}"
        ),
        "inner"
    );
    // A nested {% call %} written inside the caller body still sees the caller's loop local.
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% macro v() %}{{ caller() }}{% endmacro %}{% for x in ['outer'] %}{% call w() %}{% call v() %}{{ x }}{% endcall %}{% endcall %}{% endfor %}"
        ),
        "outer"
    );
}

#[test]
fn defaulted_caller_parameter_is_not_written_back_by_nested_call() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% call(x='d') w() %}{% call w() %}{% set x='new' %}{% endcall %}{{ x }}{% endcall %}"
        ),
        "d"
    );
    // A caller parameter without a default is a compile-time local and is written back.
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{{ caller() }}{% endmacro %}{% call(x) w() %}{% call w() %}{% set x='new' %}{% endcall %}{{ x }}{% endcall %}"
        ),
        "new"
    );
}

#[test]
fn empty_loop_else_in_block_writes_through_to_outer_binding() {
    let env = Environment::default();
    for tpl in [
        "{% set x='old' %}{% block b %}{% for i in [] %}{% else %}{% set x='new' %}{% endfor %}{% endblock %}{{ x }}",
        "{% set x='old' %}{% block b %}{% for k, v in obj %}{% else %}{% set x='new' %}{% endfor %}{% endblock %}{{ x }}",
        "{% set x='old' %}{% block b %}{% for i in n %}{% else %}{% set x='new' %}{% endfor %}{% endblock %}{{ x }}",
    ] {
        assert_eq!(
            env.render_string(tpl.to_string(), json!({"obj": {}, "n": 5}))
                .expect("render"),
            "new",
            "{tpl}"
        );
    }
}

#[test]
fn caller_lexical_locals_do_not_leak_into_includes() {
    let env = env_with(&[("part.njk", "{{ x }}")]);
    // Direct expressions in the caller body read the loop local; the include inherits
    // runtime bindings and sees the wrapper's `{% set %}`.
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{% set x = 'W' %}{{ caller() }}{% endmacro %}{% for x in ['O'] %}{% call w() %}{{ x }}{% include 'part.njk' %}{% endcall %}{% endfor %}"
        ),
        "OW"
    );
    assert_eq!(
        render(
            &env,
            "{% macro w() %}{% set x = 'W' %}{{ caller() }}{% endmacro %}{% macro m(x) %}{% call w() %}{{ x }}|{% include 'part.njk' %}{% endcall %}{% endmacro %}{{ m('P') }}"
        ),
        "P|W"
    );
}

#[test]
fn block_defined_macro_called_through_value_can_call_super() {
    let env = env_with(&[("base", "{% block b %}P{% endblock %}")]);
    assert_eq!(
        render(
            &env,
            "{% extends 'base' %}{% block b %}{% macro m() %}{{ super() }}{% endmacro %}[{{ m() }}]{% endblock %}"
        ),
        "[]"
    );
}

#[test]
fn caller_body_macro_calls_resolve_at_the_call_site() {
    let env = Environment::default();
    assert_eq!(
        render(
            &env,
            "{% macro m() %}old{% endmacro %}{% macro wrap() %}{% macro m() %}inner{% endmacro %}{{ caller() }}{% endmacro %}{% call wrap() %}{{ m() }}{% endcall %}"
        ),
        "old"
    );
    assert_eq!(
        render(
            &env,
            "{% set v = 'outer' %}{% macro m() %}{% set v = 'macro' %}{{ caller() }}{% endmacro %}{% call m() %}{{ v }}{% endcall %}"
        ),
        "macro"
    );
}

#[test]
fn caller_body_macros_and_imports_shadow_captured_locals() {
    let env = env_with(&[
        ("lib", "{% macro x() %}I{% endmacro %}{% set v %}V{% endset %}"),
        ("inc", "inc={{ x }}"),
    ]);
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
        assert_eq!(render(&env, tpl), expected, "{tpl}");
    }
}

#[test]
fn imported_modules_isolate_inheritance_state() {
    let env = env_with(&[
        ("outer", "Q[{% block b %}OUTER{% endblock %}]"),
        ("base", "{% macro m() %}BASE{% endmacro %}P[{% block b %}B{% endblock %}]"),
        ("child", "{% extends 'base' %}"),
        ("nested", "{% extends 'child2' %}"),
        ("child2", "{% extends 'base' %}"),
    ]);
    // Expected values verified against Nunjucks 3.2.4.
    let cases = [
        ("{% block b %}{% from 'child' import m %}{{ m() }}{% endblock %}", "BASE"),
        ("{% block b %}{% import 'child' as c %}{{ c.m() }}{% endblock %}", "BASE"),
        ("{% block b %}{% from 'child' import m with context %}{{ m() }}{% endblock %}", "BASE"),
        ("{% block b %}{% from 'nested' import m %}{{ m() }}{% endblock %}", "BASE"),
        ("{% extends 'outer' %}{% block b %}{% from 'child' import m %}{{ super() }}{{ m() }}{% endblock %}", "Q[OUTERBASE]"),
    ];
    for (tpl, expected) in cases {
        assert_eq!(render(&env, tpl), expected, "{tpl}");
    }
}

#[test]
fn super_parent_blocks_export_macros_and_wrapper_loops_hide_frames() {
    let env = env_with(&[
        ("base", "{% block b %}{% macro m() %}M{% endmacro %}{% endblock %}"),
        ("child", "{% extends 'base' %}{% block b %}{{ super() }}{% endblock %}"),
        ("grand", "{% extends 'base' %}{% block b %}G{{ super() }}{% endblock %}"),
        ("great", "{% extends 'grand' %}{% block b %}H{{ super() }}{% endblock %}"),
    ]);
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
        assert_eq!(render(&env, tpl), expected, "{tpl}");
    }
}
