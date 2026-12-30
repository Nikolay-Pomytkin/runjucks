//! Shared-parent `extends` and inheritance/import/include parity tests (sync + async).

use runjucks_core::loader::{map_loader, FileSystemLoader};
use runjucks_core::Environment;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn env_with_map(entries: &[(&str, &str)]) -> Environment {
    let mut m = HashMap::new();
    for (k, v) in entries {
        m.insert((*k).to_string(), (*v).to_string());
    }
    let mut env = Environment::default();
    env.autoescape = false;
    env.loader = Some(map_loader(m));
    env
}

fn assert_sync_ok(entries: &[(&str, &str)], entry: &str, ctx: Value, expected: &str) {
    let env = env_with_map(entries);
    let out = env
        .render_template(entry, ctx)
        .unwrap_or_else(|e| panic!("sync render of {entry} failed: {e}"));
    assert_eq!(out, expected, "sync mismatch for {entry}");
}

fn assert_sync_err_contains(entries: &[(&str, &str)], entry: &str, ctx: Value, needle: &str) {
    let env = env_with_map(entries);
    let err = env
        .render_template(entry, ctx)
        .expect_err(&format!("expected sync error for {entry}"));
    let msg = err.to_string();
    assert!(
        msg.contains(needle),
        "sync error for {entry} did not contain {needle:?}: {msg}"
    );
}

#[cfg(feature = "async")]
async fn assert_async_ok(entries: &[(&str, &str)], entry: &str, ctx: Value, expected: &str) {
    let env = env_with_map(entries);
    let out = env
        .render_template_async(entry, ctx)
        .await
        .unwrap_or_else(|e| panic!("async render of {entry} failed: {e}"));
    assert_eq!(out, expected, "async mismatch for {entry}");
}

#[cfg(feature = "async")]
async fn assert_async_err_contains(
    entries: &[(&str, &str)],
    entry: &str,
    ctx: Value,
    needle: &str,
) {
    let env = env_with_map(entries);
    let err = env
        .render_template_async(entry, ctx)
        .await
        .expect_err(&format!("expected async error for {entry}"));
    let msg = err.to_string();
    assert!(
        msg.contains(needle),
        "async error for {entry} did not contain {needle:?}: {msg}"
    );
}

fn shared_parent_cases() -> Vec<(&'static str, Vec<(&'static str, &'static str)>, &'static str, Value, &'static str)> {
    vec![
        (
            "shared_parent_import_top_level",
            vec![
                ("base.njk", "{% block body %}BASE{% endblock %}"),
                ("lib.njk", r#"{% extends "base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}{% block body %}LIB{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% import "lib.njk" as lib %}{% block body %}{{ lib.greet("world") }}|{{ super() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "hi world|BASE",
        ),
        (
            "shared_parent_import_in_block",
            vec![
                ("base.njk", "[{% block body %}BASE{% endblock %}]"),
                ("lib.njk", r#"{% extends "base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}{% block body %}LIB{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}{% import "lib.njk" as lib %}{{ lib.greet("world") }}|{{ super() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "[hi world|BASE]",
        ),
        (
            "shared_parent_from_import_in_block",
            vec![
                ("base.njk", "[{% block body %}BASE{% endblock %}]"),
                ("lib.njk", r#"{% extends "base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}{% block body %}LIB{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}{% from "lib.njk" import greet %}{{ greet("world") }}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "[hi world]",
        ),
        (
            "shared_parent_include_in_block",
            vec![
                ("base.njk", "[{% block body %}BASE{% endblock %}]"),
                ("helper.njk", r#"{% extends "base.njk" %}{% block body %}HELPER{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}CHILD+{% include "helper.njk" %}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "[CHILD+[HELPER]]",
        ),
        (
            "child_extends_base_includes_base_directly",
            vec![
                ("base.njk", "[{% block body %}BASE{% endblock %}]"),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}C+{% include "base.njk" %}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "[C+[BASE]]",
        ),
        (
            "three_level_shared_mid_include",
            vec![
                ("base.njk", "({% block body %}B{% endblock %})"),
                ("mid.njk", r#"{% extends "base.njk" %}{% block body %}M[{{ super() }}]{% endblock %}"#),
                ("helper.njk", r#"{% extends "mid.njk" %}{% block body %}H[{{ super() }}]{% endblock %}"#),
                ("child.njk", r#"{% extends "mid.njk" %}{% block body %}C[{{ super() }}]+{% include "helper.njk" %}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "(C[M[B]]+(H[M[B]]))",
        ),
        (
            "macro_in_imported_lib_includes_helper_extending_base",
            vec![
                ("base.njk", "[{% block body %}B{% endblock %}]"),
                ("helper.njk", r#"{% extends "base.njk" %}{% block body %}H{% endblock %}"#),
                ("lib.njk", r#"{% macro m() %}{% include "helper.njk" %}{% endmacro %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% import "lib.njk" as lib %}{% block body %}C:{{ lib.m() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "[C:[H]]",
        ),
        (
            "macro_in_imported_lib_includes_base_directly",
            vec![
                ("base.njk", "[{% block body %}B{% endblock %}]"),
                ("lib.njk", r#"{% macro m() %}{% include "base.njk" %}{% endmacro %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% import "lib.njk" as lib %}{% block body %}C:{{ lib.m() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "[C:[B]]",
        ),
        (
            "conditional_extends_shared_parent",
            vec![
                ("base_a.njk", "A({% block body %}a{% endblock %})"),
                ("base_b.njk", "B({% block body %}b{% endblock %})"),
                ("lib.njk", r#"{% extends "base_a.njk" %}{% macro m() %}M{% endmacro %}"#),
                ("child.njk", r#"{% if use_a %}{% extends "base_a.njk" %}{% else %}{% extends "base_b.njk" %}{% endif %}{% block body %}{% from "lib.njk" import m %}{{ m() }}+{{ super() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({ "use_a": true }),
            "A(M+a)",
        ),
        (
            "base_default_block_includes_helper_extending_base",
            vec![
                ("base.njk", r#"({% block body %}{% include "helper.njk" %}{% endblock %})"#),
                ("helper.njk", r#"{% extends "base.njk" %}{% block body %}H{% endblock %}"#),
            ],
            "base.njk",
            json!({}),
            "((H))",
        ),
        (
            "base_includes_helper_extending_base_guarded",
            vec![
                ("base.njk", r#"{% if depth > 0 %}{% set depth = depth - 1 %}{% include "helper.njk" %}{% endif %}[{% block body %}BASE{% endblock %}]"#),
                ("helper.njk", r#"{% extends "base.njk" %}{% block body %}HELPER{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}CHILD{% endblock %}"#),
            ],
            "child.njk",
            json!({ "depth": 1 }),
            "[HELPER][CHILD]",
        ),
        (
            "nested_block_includes_helper_extending_base",
            vec![
                ("base.njk", "{% block outer %}O({% block inner %}I{% endblock %}){% endblock %}"),
                ("helper.njk", r#"{% extends "base.njk" %}{% block inner %}H{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block inner %}C+{% include "helper.njk" %}{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
            "O(C+O(H))",
        ),
        (
            "diamond_include",
            vec![
                ("shared.njk", "S"),
                ("a.njk", r#"A({% include "shared.njk" %})"#),
                ("b.njk", r#"B({% include "shared.njk" %})"#),
                ("child.njk", r#"{% include "a.njk" %}-{% include "b.njk" %}"#),
            ],
            "child.njk",
            json!({}),
            "A(S)-B(S)",
        ),
        (
            "four_level_extends_super_import_include",
            vec![
                ("l0.njk", "L0({% block b %}b0{% endblock %})"),
                ("l1.njk", r#"{% extends "l0.njk" %}{% from "m.njk" import tag %}{% block b %}L1[{{ tag(super()) }}]{% endblock %}"#),
                ("l2.njk", r#"{% extends "l1.njk" %}{% block b %}L2[{{ super() }}|{% include "p.njk" %}]{% endblock %}"#),
                ("l3.njk", r#"{% extends "l2.njk" %}{% set val = "v3" %}{% block b %}L3[{{ super() }}]{% endblock %}"#),
                ("m.njk", "{% macro tag(x) %}<{{ x }}>{% endmacro %}"),
                ("p.njk", "P({{ val }})"),
            ],
            "l3.njk",
            json!({}),
            "L0(L3[L2[L1[<b0>]|P(v3)]])",
        ),
        (
            "dynamic_extends_ternary_and_filter",
            vec![
                ("base_a.njk", "A:{% block b %}a{% endblock %}"),
                ("base_b.njk", "B:{% block b %}b{% endblock %}"),
                ("child.njk", r#"{% extends ("base_" ~ ("A" if use_a else "B") ~ ".njk") | lower %}{% block b %}X{{ super() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({ "use_a": true }),
            "A:Xa",
        ),
        (
            "dynamic_extends_second_level",
            vec![
                ("gp.njk", "GP({% block body %}g{% endblock %})"),
                ("mid.njk", "{% extends gp_name %}{% block body %}M:{{ super() }}{% endblock %}"),
                ("child.njk", r#"{% extends "mid.njk" %}{% block body %}C:{{ super() }}{% endblock %}"#),
            ],
            "child.njk",
            json!({ "gp_name": "gp.njk" }),
            "GP(C:M:g)",
        ),
        (
            "dynamic_include_options",
            vec![
                ("inc.njk", r#"{{ x | default("none") }}"#),
                ("main.njk", r#"{% set x = "outer" %}{% include ("missing" ~ ".njk") ignore missing %}|{% include ("inc" ~ ".njk") without context %}|{% include ("inc" ~ ".njk") with context %}"#),
            ],
            "main.njk",
            json!({}),
            "|none|outer",
        ),
    ]
}

fn true_cycle_cases() -> Vec<(&'static str, Vec<(&'static str, &'static str)>, &'static str, Value)> {
    vec![
        (
            "circular_extends_literal",
            vec![
                ("a.njk", r#"{% extends "b.njk" %}{% block b %}A{% endblock %}"#),
                ("b.njk", r#"{% extends "a.njk" %}{% block b %}B{% endblock %}"#),
            ],
            "a.njk",
            json!({}),
        ),
        (
            "circular_extends_dynamic",
            vec![
                ("a.njk", r#"{% extends parent %}{% block b %}A{% endblock %}"#),
                ("b.njk", r#"{% extends "a.njk" %}{% block b %}B{% endblock %}"#),
            ],
            "a.njk",
            json!({ "parent": "b.njk" }),
        ),
        (
            "self_extends_literal",
            vec![("a.njk", r#"{% extends "a.njk" %}{% block b %}A{% endblock %}"#)],
            "a.njk",
            json!({}),
        ),
        (
            "self_extends_dynamic",
            vec![("a.njk", r#"{% extends parent %}{% block b %}A{% endblock %}"#)],
            "a.njk",
            json!({ "parent": "a.njk" }),
        ),
        (
            "circular_include",
            vec![
                ("a.njk", r#"{% include "b.njk" %}"#),
                ("b.njk", r#"{% include "a.njk" %}"#),
            ],
            "a.njk",
            json!({}),
        ),
        (
            "circular_import",
            vec![
                ("a.njk", r#"{% import "b.njk" as b %}{{ b }}"#),
                ("b.njk", r#"{% import "a.njk" as a %}{{ a }}"#),
            ],
            "a.njk",
            json!({}),
        ),
        (
            "base_includes_helper_extending_base_cycle",
            vec![
                ("base.njk", r#"{% include "helper.njk" %}{% block body %}BASE{% endblock %}"#),
                ("helper.njk", r#"{% extends "base.njk" %}{% block body %}HELPER{% endblock %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}CHILD{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
        ),
        (
            "base_imports_lib_extending_base_cycle",
            vec![
                ("base.njk", r#"{% import "lib.njk" as lib %}{% block body %}B{% endblock %}"#),
                ("lib.njk", r#"{% extends "base.njk" %}{% macro m() %}M{% endmacro %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}C{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
        ),
        (
            "extends_plus_include_cycle",
            vec![
                ("base.njk", r#"{% block body %}B{% endblock %}{% include "child.njk" %}"#),
                ("child.njk", r#"{% extends "base.njk" %}{% block body %}C{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
        ),
        (
            "import_plus_extends_cycle",
            vec![
                ("lib.njk", r#"{% extends "child.njk" %}{% macro m() %}M{% endmacro %}"#),
                ("child.njk", r#"{% import "lib.njk" as lib %}{{ lib.m() }}"#),
            ],
            "child.njk",
            json!({}),
        ),
        (
            "included_template_circular_extends",
            vec![
                ("main.njk", r#"{% include "a.njk" %}"#),
                ("a.njk", r#"{% extends "b.njk" %}{% block x %}A{% endblock %}"#),
                ("b.njk", r#"{% extends "a.njk" %}{% block x %}B{% endblock %}"#),
            ],
            "main.njk",
            json!({}),
        ),
        (
            "imported_template_circular_extends",
            vec![
                ("main.njk", r#"{% import "a.njk" as a %}"#),
                ("a.njk", r#"{% extends "b.njk" %}{% macro m() %}A{% endmacro %}"#),
                ("b.njk", r#"{% extends "a.njk" %}{% macro m() %}B{% endmacro %}"#),
            ],
            "main.njk",
            json!({}),
        ),
    ]
}

fn non_string_template_name_cases() -> Vec<(&'static str, Vec<(&'static str, &'static str)>, &'static str, Value)> {
    vec![
        (
            "extends_safestring",
            vec![
                ("base.njk", "B({% block b %}b{% endblock %})"),
                ("child.njk", r#"{% extends ("base.njk" | safe) %}{% block b %}C{% endblock %}"#),
            ],
            "child.njk",
            json!({}),
        ),
        (
            "extends_number",
            vec![("child.njk", "{% extends 123 %}{% block b %}C{% endblock %}")],
            "child.njk",
            json!({}),
        ),
        (
            "extends_null",
            vec![("child.njk", "{% extends layout %}{% block b %}C{% endblock %}")],
            "child.njk",
            json!({ "layout": null }),
        ),
        (
            "import_safestring",
            vec![
                ("lib.njk", "{% macro m() %}M{% endmacro %}"),
                ("main.njk", r#"{% import ("lib.njk" | safe) as l %}{{ l.m() }}"#),
            ],
            "main.njk",
            json!({}),
        ),
        (
            "from_import_safestring",
            vec![
                ("lib.njk", "{% macro m() %}M{% endmacro %}"),
                ("main.njk", r#"{% from ("lib.njk" | safe) import m %}{{ m() }}"#),
            ],
            "main.njk",
            json!({}),
        ),
        (
            "include_safestring",
            vec![
                ("part.njk", "PART"),
                ("main.njk", r#"{% include ("part.njk" | safe) %}"#),
            ],
            "main.njk",
            json!({}),
        ),
    ]
}

#[test]
fn sync_shared_parent_and_inheritance_parity() {
    for (name, entries, entry, ctx, expected) in shared_parent_cases() {
        assert_sync_ok(&entries, entry, ctx, expected);
        let _ = name;
    }
}

#[test]
fn sync_true_cycles_still_error() {
    for (_name, entries, entry, ctx) in true_cycle_cases() {
        assert_sync_err_contains(&entries, entry, ctx, "circular");
    }
}

#[test]
fn sync_non_string_template_names_error() {
    for (_name, entries, entry, ctx) in non_string_template_name_cases() {
        assert_sync_err_contains(&entries, entry, ctx, "template names must be a string");
    }
}

fn make_rel_fixture(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "runjucks_shared_parent_{}_{}",
        std::process::id(),
        tag
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let sub = dir.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(dir.join("base.njk"), "[{% block body %}BASE{% endblock %}]").unwrap();
    std::fs::write(
        sub.join("helper.njk"),
        r#"{% extends "../base.njk" %}{% block body %}HELPER{% endblock %}"#,
    )
    .unwrap();
    std::fs::write(
        sub.join("lib.njk"),
        r#"{% extends "../base.njk" %}{% macro greet(x) %}hi {{ x }}{% endmacro %}"#,
    )
    .unwrap();
    std::fs::write(
        sub.join("child.njk"),
        r#"{% extends "../base.njk" %}{% block body %}{% import "./lib.njk" as lib %}{{ lib.greet("rel") }}+{% include "./helper.njk" %}{% endblock %}"#,
    )
    .unwrap();
    dir
}

#[test]
fn sync_relative_filesystem_shared_parent() {
    let dir = make_rel_fixture("sync");
    let mut env = Environment::default();
    env.autoescape = false;
    env.loader = Some(Arc::new(FileSystemLoader::new(&dir).unwrap()));
    let out = env.render_template("sub/child.njk", json!({})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out, "[hi rel+[HELPER]]");
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_shared_parent_and_inheritance_parity() {
    for (_name, entries, entry, ctx, expected) in shared_parent_cases() {
        assert_async_ok(&entries, entry, ctx, expected).await;
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_true_cycles_still_error() {
    for (_name, entries, entry, ctx) in true_cycle_cases() {
        assert_async_err_contains(&entries, entry, ctx, "circular").await;
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_non_string_template_names_error() {
    for (_name, entries, entry, ctx) in non_string_template_name_cases() {
        assert_async_err_contains(&entries, entry, ctx, "template names must be a string").await;
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_relative_filesystem_shared_parent() {
    let dir = make_rel_fixture("async");
    let mut env = Environment::default();
    env.autoescape = false;
    env.loader = Some(Arc::new(FileSystemLoader::new(&dir).unwrap()));
    let out = env
        .render_template_async("sub/child.njk", json!({}))
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out, "[hi rel+[HELPER]]");
}
