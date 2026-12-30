//! Builtin filter microbenches (Rust-only, no NAPI).
//!
//! Run: `cargo bench --manifest-path native/Cargo.toml -p runjucks_core --bench filter_hotspots`

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use runjucks_core::lexer::tokenize;
use runjucks_core::parser::parse;
use runjucks_core::{filters, Environment};
use serde_json::{json, Value};

fn parsed(src: &str) -> runjucks_core::ast::Node {
    parse(&tokenize(src).unwrap()).unwrap()
}

fn bench_tpl(c: &mut Criterion, name: &str, src: &str, ctx: Value, autoescape: bool) {
    let ast = parsed(src);
    let mut env = Environment::default();
    env.autoescape = autoescape;
    // sanity: make sure the template renders
    env.render_parsed(&ast, ctx.clone()).unwrap();
    c.bench_function(name, |b| {
        b.iter(|| {
            let out = env.render_parsed(black_box(&ast), ctx.clone()).unwrap();
            black_box(out)
        })
    });
}

fn lorem(words: usize) -> String {
    let vocab = [
        "lorem",
        "ipsum",
        "dolor",
        "sit",
        "amet",
        "consectetur",
        "adipiscing",
        "elit",
        "sed",
        "do",
    ];
    (0..words)
        .map(|i| vocab[i % vocab.len()])
        .collect::<Vec<_>>()
        .join(" ")
}

fn benches(c: &mut Criterion) {
    // HTML escaping
    let clean = "The quick brown fox jumps over the lazy dog. ".repeat(40);
    c.bench_function("escape_html_clean_1k8", |b| {
        b.iter(|| black_box(filters::escape_html(black_box(&clean))))
    });
    let dirty = "Tom & Jerry <b>say</b> \"hi\" it's 5 > 3 ".repeat(40);
    c.bench_function("escape_html_dirty_1k6", |b| {
        b.iter(|| black_box(filters::escape_html(black_box(&dirty))))
    });
    bench_tpl(
        c,
        "autoescape_loop_200_mixed",
        "{% for s in items %}{{ s }}{% endfor %}",
        json!({ "items": (0..200).map(|i| if i % 3 == 0 { format!("a<b>&\"{i}") } else { format!("plain text item {i}") }).collect::<Vec<_>>() }),
        true,
    );
    bench_tpl(
        c,
        "filter_escape_clean",
        "{{ s | escape }}",
        json!({ "s": clean }),
        false,
    );
    bench_tpl(
        c,
        "filter_escape_dirty",
        "{{ s | escape }}",
        json!({ "s": dirty }),
        false,
    );

    // String filters
    let para = lorem(300);
    bench_tpl(
        c,
        "filter_title",
        "{{ s | title }}",
        json!({ "s": para }),
        false,
    );
    bench_tpl(
        c,
        "filter_capitalize",
        "{{ s | capitalize }}",
        json!({ "s": para }),
        false,
    );
    bench_tpl(
        c,
        "filter_trim",
        "{{ s | trim }}",
        json!({ "s": format!("   \t{}  \n ", para) }),
        false,
    );
    bench_tpl(
        c,
        "filter_center",
        "{{ s | center(4000) }}",
        json!({ "s": para }),
        false,
    );
    bench_tpl(
        c,
        "filter_truncate",
        "{{ s | truncate(600) }}",
        json!({ "s": para }),
        false,
    );
    bench_tpl(
        c,
        "filter_indent",
        "{{ s | indent(4, true) }}",
        json!({ "s": (0..60).map(|i| format!("line number {i} of text")).collect::<Vec<_>>().join("\n") }),
        false,
    );
    bench_tpl(
        c,
        "filter_replace",
        "{{ s | replace('lorem', 'LOREM!') }}",
        json!({ "s": para }),
        false,
    );
    bench_tpl(
        c,
        "filter_replace_empty",
        "{{ s | replace('', '-') }}",
        json!({ "s": para }),
        false,
    );
    bench_tpl(
        c,
        "filter_nl2br",
        "{{ s | nl2br }}",
        json!({ "s": (0..80).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n") }),
        false,
    );
    let html =
        "<p class=\"x\">Hello <b>world</b> &amp; friends</p>\n<!-- c --> <div>more   text</div> "
            .repeat(30);
    bench_tpl(
        c,
        "filter_striptags",
        "{{ s | striptags }}",
        json!({ "s": html }),
        false,
    );
    bench_tpl(
        c,
        "filter_striptags_preserve",
        "{{ s | striptags(true) }}",
        json!({ "s": html }),
        false,
    );
    bench_tpl(
        c,
        "filter_urlencode_string",
        "{{ s | urlencode }}",
        json!({ "s": "name=John Doe&city=New York/brooklyn?x=1 ".repeat(30) }),
        false,
    );
    bench_tpl(
        c,
        "filter_urlencode_object",
        "{{ o | urlencode }}",
        json!({ "o": (0..40).map(|i| (format!("key {i}"), json!(format!("value/{i} & more")))).collect::<serde_json::Map<_, _>>() }),
        false,
    );
    let links = "see https://example.com/path?a=1, or www.rust-lang.org. mail me@example.co.uk! plain words here ".repeat(20);
    bench_tpl(
        c,
        "filter_urlize",
        "{{ s | urlize }}",
        json!({ "s": links }),
        false,
    );
    bench_tpl(
        c,
        "filter_join",
        "{{ items | join(', ') }}",
        json!({ "items": (0..300).map(|i| format!("item-{i}")).collect::<Vec<_>>() }),
        false,
    );

    // Collection filters
    let objs: Vec<Value> = (0..300).map(|i| json!({ "name": format!("user{:03}", (i * 37) % 300), "group": format!("g{}", i % 7), "active": i % 2 == 0 })).collect();
    bench_tpl(
        c,
        "filter_sort_strings",
        "{{ items | sort }}",
        json!({ "items": (0..300).map(|i| format!("Name{:03}", (i * 37) % 300)).collect::<Vec<_>>() }),
        false,
    );
    bench_tpl(
        c,
        "filter_sort_attr",
        "{{ items | sort(false, false, 'name') }}",
        json!({ "items": objs }),
        false,
    );
    bench_tpl(
        c,
        "filter_groupby",
        "{{ items | groupby('group') }}",
        json!({ "items": objs }),
        false,
    );
    bench_tpl(
        c,
        "filter_batch",
        "{{ items | batch(7, 'x') }}",
        json!({ "items": objs }),
        false,
    );
    bench_tpl(
        c,
        "filter_slice",
        "{{ items | slice(5) }}",
        json!({ "items": objs }),
        false,
    );
    bench_tpl(
        c,
        "filter_selectattr",
        "{{ items | selectattr('active') | list }}",
        json!({ "items": objs }),
        false,
    );
    bench_tpl(
        c,
        "filter_rejectattr",
        "{{ items | rejectattr('active') | list }}",
        json!({ "items": objs }),
        false,
    );
}

criterion_group!(filter_benches, benches);
criterion_main!(filter_benches);
