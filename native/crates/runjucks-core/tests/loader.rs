use runjucks_core::errors::RunjucksError;
use runjucks_core::loader::{
    is_relative_template_ref, map_loader, resolve_relative_template_name, FileSystemLoader,
    SourceLoader, TemplateSource,
};
use runjucks_core::{Environment, TemplateLoader};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "runjucks-loader-parity-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn p(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, source: &str) {
        let p = self.p(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, source).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn env_for(loader: impl TemplateLoader + 'static) -> Environment {
    let mut env = Environment::default();
    env.loader = Some(Arc::new(loader));
    env
}

fn map(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn multi_root_precedence_duplicates_and_nested_directories() {
    let f = Fixture::new();
    f.write("a/shared", "A");
    f.write("b/shared", "B");
    f.write("b/nested/deep/only", "B-only");
    f.write("a/empty", "");
    f.write("b/empty", "not empty");
    let a = f.p("a");
    let b = f.p("b");
    let loader = FileSystemLoader::with_roots([&a, &a, &b]).unwrap();
    assert_eq!(loader.load("shared").unwrap(), "A");
    assert_eq!(loader.load("nested/deep/only").unwrap(), "B-only");
    assert_eq!(
        loader.resolved_path("nested/deep/only").unwrap(),
        text(&b.join("nested/deep/only"))
    );
    assert_eq!(loader.load("empty").unwrap(), "");

    let reverse = FileSystemLoader::with_roots([b.clone(), a.clone()]).unwrap();
    assert_eq!(reverse.load("shared").unwrap(), "B");
    assert_eq!(loader.load(text(&b.join("shared"))).unwrap(), "B");
}

#[test]
fn missing_roots_appear_later_and_empty_search_lists_find_nothing() {
    let f = Fixture::new();
    let late = f.p("late");
    let b = f.p("b");
    f.write("b/page", "B");
    f.write("not-a-dir", "file");
    assert!(FileSystemLoader::new(&late).is_err());
    let loader = FileSystemLoader::with_roots([late.clone(), f.p("not-a-dir/child"), b]).unwrap();
    assert_eq!(loader.load("page").unwrap(), "B");
    f.write("late/page", "late");
    assert_eq!(loader.load("page").unwrap(), "late");
    fs::remove_dir_all(&late).unwrap();
    assert_eq!(loader.load("page").unwrap(), "B");

    let empty = FileSystemLoader::with_roots(Vec::<PathBuf>::new()).unwrap();
    assert!(empty
        .load("page")
        .unwrap_err()
        .to_string()
        .contains("template not found"));
    assert!(empty.cache_key("page").is_none());
}

#[test]
fn empty_root_uses_current_directory() {
    let cwd = std::env::current_dir().unwrap();
    // Read an existing file relative to the crate's working directory without changing cwd.
    let loader = FileSystemLoader::new("").unwrap();
    assert_eq!(
        loader.load("Cargo.toml").unwrap(),
        fs::read_to_string(cwd.join("Cargo.toml")).unwrap()
    );
}

#[test]
fn normalizes_contained_paths_and_rejects_traversal() {
    let f = Fixture::new();
    f.write("a/sub/page", "page");
    f.write("a/..dots", "dots");
    f.write("a-other/secret", "secret");
    let single = FileSystemLoader::new(f.p("a")).unwrap();
    let multi = FileSystemLoader::with_roots([f.p("a"), f.p("b")]).unwrap();
    for loader in [&single, &multi] {
        for name in [
            "sub/page",
            "./sub/page",
            "sub//./page",
            "sub/../sub/page",
            ".//sub/page",
        ] {
            assert_eq!(loader.load(name).unwrap(), "page", "{name}");
            assert_eq!(
                loader.cache_key(name),
                Some(text(&f.p("a/sub/page")).to_string())
            );
        }
        assert_eq!(loader.load("..dots").unwrap(), "dots");
        assert_eq!(loader.load(text(&f.p("a/sub/page"))).unwrap(), "page");
        for name in [
            "../a-other/secret",
            "sub/../../a-other/secret",
            "../../secret",
            "sub/page\0",
            "sub/../\0/sub/page",
            "",
            ".",
            "sub",
            "/",
        ] {
            assert!(loader.load(name).is_err(), "{name:?}");
        }
        assert!(loader.load(text(&f.p("a-other/secret"))).is_err());
        assert!(loader.load(text(&f.p("a/../a-other/secret"))).is_err());
    }
}

#[cfg(unix)]
#[test]
fn symlinks_remain_contained_and_root_aliases_are_supported() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.write("a/real/page", "PAGE[{% include \"./sib\" %}]");
    f.write("a/real/sib", "REAL");
    f.write("a/sib", "ALIAS");
    f.write("outside/secret", "SECRET");
    f.write("b/escape", "FALLBACK");
    symlink(f.p("a"), f.p("alias")).unwrap();
    symlink(f.p("a/real/page"), f.p("a/link")).unwrap();
    symlink(f.p("outside/secret"), f.p("a/escape")).unwrap();
    symlink(f.p("outside"), f.p("a/outside-dir")).unwrap();
    symlink(f.p("a/missing"), f.p("a/broken")).unwrap();
    symlink(f.p("a/loop"), f.p("a/loop")).unwrap();

    let single = FileSystemLoader::new(f.p("alias")).unwrap();
    assert_eq!(
        single.load(text(&f.p("alias/real/page"))).unwrap(),
        "PAGE[{% include \"./sib\" %}]"
    );
    assert_eq!(single.load(text(&f.p("a/sib"))).unwrap(), "ALIAS");
    for name in ["escape", "outside-dir/secret", "broken", "loop"] {
        assert!(single.load(name).is_err(), "{name}");
        assert!(single.cache_key(name).is_none(), "{name}");
    }

    let multi = FileSystemLoader::with_roots([f.p("alias"), f.p("a"), f.p("b")]).unwrap();
    assert!(multi.load("outside-dir/secret").is_err());
    assert_eq!(multi.load("escape").unwrap(), "FALLBACK");
    let env = env_for(multi);
    assert_eq!(
        env.render_template("link", json!({})).unwrap(),
        "PAGE[ALIAS]"
    );
    let env = env_for(single);
    assert_eq!(
        env.render_template("link", json!({})).unwrap(),
        "PAGE[ALIAS]"
    );

    // An absolute path using the configured alias is still checked after canonicalization.
    assert!(env.render_template(text(&f.p("alias/outside-dir/secret")), json!({})).is_err());
}

#[test]
fn multi_root_relative_includes_and_directory_fallback() {
    let f = Fixture::new();
    f.write("a/part", "A-PART");
    f.write("b/part", "B-PART");
    f.write("b/sub/page", "[{% include \"./../part\" %}]");
    f.write("a/sub/part", "A-SUB");
    f.write("b/sub/part", "B-SUB");
    f.write("b/sub/page2", "[{% include \"./part\" %}]");
    f.write("a/dir/placeholder", "");
    f.write("b/dir", "B-DIR");
    let env = env_for(FileSystemLoader::with_roots([f.p("a"), f.p("b")]).unwrap());
    assert_eq!(
        env.render_template("sub/page", json!({})).unwrap(),
        "[B-PART]"
    );
    assert_eq!(
        env.render_template("sub/page2", json!({})).unwrap(),
        "[B-SUB]"
    );
    assert_eq!(env.render_template("dir", json!({})).unwrap(), "B-DIR");
}

#[test]
fn relative_reference_resolution_normalizes_parent_and_child() {
    for (parent, name, expected) in [
        ("page", "./x", "x"),
        ("a/b/page", "../x", "a/x"),
        ("a/../b/page", "../x", "x"),
        ("a/./b/page", "./../x", "a/x"),
        ("../a/page", "../../x", "../../x"),
        ("page", "../../x", "../../x"),
        ("/root/page", "./sub//x", "/root/sub/x"),
        ("/root/page", "../../../x", "/x"),
        ("a\\b\\page", ".\\x", "a/b/x"),
    ] {
        assert_eq!(
            resolve_relative_template_name(parent, name),
            expected,
            "{parent} {name}"
        );
    }
    assert!(is_relative_template_ref("./x"));
    assert!(is_relative_template_ref("../x"));
    for name in ["x", "/x", "..x", ".", "..", ".\\x"] {
        assert!(!is_relative_template_ref(name), "{name}");
    }
}

#[test]
fn disk_changes_deletions_and_invalid_templates_are_detected() {
    let f = Fixture::new();
    f.write("a/main", "old:{% include \"child\" %}");
    f.write("a/child", "{{ x }}");
    let env = env_for(FileSystemLoader::with_roots([f.p("a"), f.p("b")]).unwrap());
    let first = env.load_named_ast("child").unwrap();
    assert!(Arc::ptr_eq(&first, &env.load_named_ast("child").unwrap()));
    assert_eq!(
        env.render_template("main", json!({"x": 1})).unwrap(),
        "old:1"
    );

    // Same-length content and atomic replacement must both invalidate parsed trees.
    f.write("a/main", "new:{% include \"child\" %}");
    f.write("a/replacement", "R{{ x }}");
    fs::rename(f.p("a/replacement"), f.p("a/child")).unwrap();
    assert_eq!(
        env.render_template("main", json!({"x": 2})).unwrap(),
        "new:R2"
    );

    f.write("a/child", "{% if %}");
    assert!(env.load_named_ast("child").is_err());
    f.write("a/child", "fixed");
    assert_eq!(env.render_template("child", json!({})).unwrap(), "fixed");
    fs::remove_file(f.p("a/child")).unwrap();
    assert!(env.load_named_ast("child").is_err());
    f.write("b/child", "fallback");
    assert_eq!(env.render_template("child", json!({})).unwrap(), "fallback");
}

#[cfg(unix)]
#[test]
fn cached_file_cannot_be_served_after_replacement_with_external_symlink() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.write("a/page", "inside");
    f.write("outside", "outside");
    let env = env_for(FileSystemLoader::new(f.p("a")).unwrap());
    assert_eq!(env.render_template("page", json!({})).unwrap(), "inside");
    fs::remove_file(f.p("a/page")).unwrap();
    symlink(f.p("outside"), f.p("a/page")).unwrap();
    assert!(env.render_template("page", json!({})).is_err());
}

#[test]
fn no_cache_filesystem_loader_reparses_each_load() {
    let f = Fixture::new();
    f.write("a/page", "{{ x }}");
    let cached = env_for(FileSystemLoader::new(f.p("a")).unwrap());
    let a = cached.load_named_ast("page").unwrap();
    assert!(Arc::ptr_eq(&a, &cached.load_named_ast("page").unwrap()));

    let loader = FileSystemLoader::new(f.p("a")).unwrap().with_no_cache(true);
    assert!(loader.cache_key("page").is_none());
    let env = env_for(loader);
    let a = env.load_named_ast("page").unwrap();
    let b = env.load_named_ast("page").unwrap();
    assert!(!Arc::ptr_eq(&a, &b));
    f.write("a/page", "changed");
    assert_eq!(env.render_template("page", json!({})).unwrap(), "changed");
}

#[test]
fn replacing_loaders_never_reuses_ast_from_dropped_loader() {
    let mut env = Environment::default();
    let mut previous: Option<Arc<runjucks_core::ast::Node>> = None;
    for i in 0..300 {
        env.loader = None;
        let source = format!("{i}:{{{{ x }}}}");
        env.loader = Some(map_loader(map(&[("page", &source)])));
        let ast = env.load_named_ast("page").unwrap();
        if let Some(prev) = previous.take() {
            assert!(!Arc::ptr_eq(&prev, &ast));
        }
        assert_eq!(
            env.render_template("page", json!({"x": "!"})).unwrap(),
            format!("{i}:!")
        );
        // Dropping the previous AST every other iteration preserves allocator reuse checks.
        if i % 2 == 0 {
            previous = Some(ast);
        }
    }
    env.loader = Some(map_loader(HashMap::new()));
    assert!(env.load_named_ast("page").is_err());
}

#[test]
fn custom_sources_distinguish_missing_templates_errors_and_cache_flags() {
    let current: Arc<Mutex<Option<TemplateSource>>> = Arc::new(Mutex::new(Some(TemplateSource {
        src: "{{ x }}".into(),
        path: Some("virtual/page".into()),
        no_cache: false,
    })));
    let state = current.clone();
    let loader = Arc::new(SourceLoader::new(move |name: &str| {
        if name == "error" {
            return Err(RunjucksError::new("custom loader failure"));
        }
        if name == "virtual/child" {
            return Ok(Some(TemplateSource {
                src: "CHILD".into(),
                ..TemplateSource::default()
            }));
        }
        Ok(state.lock().unwrap().clone())
    }));
    let mut env = Environment::default();
    env.loader = Some(loader.clone());

    let a = env.load_named_ast("page").unwrap();
    assert!(Arc::ptr_eq(&a, &env.load_named_ast("page").unwrap()));
    current.lock().unwrap().as_mut().unwrap().no_cache = true;
    let a = env.load_named_ast("page").unwrap();
    let b = env.load_named_ast("page").unwrap();
    assert!(loader.cache_key("page").is_none());
    assert!(!Arc::ptr_eq(&a, &b));

    current.lock().unwrap().as_mut().unwrap().src = "{% include \"./child\" %}".into();
    assert_eq!(env.render_template("page", json!({})).unwrap(), "CHILD");

    *current.lock().unwrap() = None;
    assert!(env
        .load_named_ast("page")
        .unwrap_err()
        .to_string()
        .contains("template not found: page"));
    assert!(loader.resolved_path("page").is_none());
    assert!(env
        .load_named_ast("error")
        .unwrap_err()
        .to_string()
        .contains("custom loader failure"));
    assert_eq!(
        env.render_string("{% include \"page\" ignore missing %}".into(), json!({}))
            .unwrap(),
        ""
    );
}

#[cfg(unix)]
#[test]
fn posix_backslashes_remain_literal_filename_characters() {
    let f = Fixture::new();
    f.write("a/literal\\name", "literal");
    f.write("a/sub/name", "nested");
    let loader = FileSystemLoader::new(f.p("a")).unwrap();
    assert_eq!(loader.load("literal\\name").unwrap(), "literal");
    assert!(loader.load("sub\\name").is_err());
}
