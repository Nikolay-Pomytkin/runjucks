//! [`FileSystemLoader`] safety and reads.

use runjucks_core::loader::{file_system_loader, FileSystemLoader};
use runjucks_core::{Environment, TemplateLoader};
use serde_json::json;
use std::fs;
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("runjucks-fs-test-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("mkdir");
    p
}

#[test]
fn loads_file_under_root() {
    let dir = temp_dir("ok");
    fs::write(dir.join("hello.njk"), "Hello {{ x }}").unwrap();
    let loader = FileSystemLoader::new(&dir).unwrap();
    assert_eq!(loader.load("hello.njk").unwrap(), "Hello {{ x }}");

    let mut env = Environment::default();
    env.loader = Some(file_system_loader(&dir).unwrap());
    let out = env
        .render_template("hello.njk", json!({ "x": "y" }))
        .unwrap();
    assert_eq!(out, "Hello y");
}

#[test]
fn rejects_parent_dir_in_name() {
    let dir = temp_dir("dotdot");
    fs::write(dir.join("a.njk"), "x").unwrap();
    let loader = FileSystemLoader::new(&dir).unwrap();
    assert!(loader.load("../a.njk").is_err());
}

#[test]
fn missing_template_errors() {
    let dir = temp_dir("missing");
    let loader = FileSystemLoader::new(&dir).unwrap();
    assert!(loader.load("nope.njk").is_err());
}

#[test]
fn inheritance_macro_relative_include_resolves_from_defining_template() {
    // Nunjucks 3.2.4: a macro declared by mid/page.njk resolves ./part.njk against mid/,
    // even when a leaf extends mid/page.njk and the root ancestor lives in root/.
    let dir = temp_dir("inherit-macro-relative");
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
    assert_eq!(env.render_string(leaf.into(), json!({})).unwrap(), "mid/part");
    assert_eq!(env.render_template("mid/page.njk", json!({})).unwrap(), "mid/part");
}
