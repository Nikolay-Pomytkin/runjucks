//! Deterministic stress and regression tests for parser/lexer hardening.
//!
//! * Deeply nested templates must render (or fail with an ordinary error) instead of overflowing
//!   the stack, on both the sync and async renderers, including on small thread stacks.
//! * A seeded generator produces thousands of pseudo-random templates; lexing, parsing, and
//!   rendering must never panic, and sync and async rendering must agree.
//! * Lexer regressions found by differential fuzzing against Nunjucks 3.2.4.

use runjucks_core::lexer::{tokenize, tokenize_with_options, LexerOptions};
use runjucks_core::parser::parse;
use runjucks_core::Environment;
use serde_json::json;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const ATOMS: &[&str] = &[
    "x",
    "y",
    "s",
    "n",
    "arr",
    "obj",
    "true",
    "false",
    "none",
    "null",
    "1",
    "0",
    "2.5",
    "-3",
    "\"abc\"",
    "'de'",
    "\"\"",
    "loop.index",
    "range(3)",
    "[1, 2]",
    "{a: 1}",
];
const BINOPS: &[&str] = &[
    "+", "-", "*", "/", "//", "%", "**", "~", "==", "!=", "===", "<", ">=", "and", "or", "in",
    "not in",
];
const POSTFIX: &[&str] = &["[0]", ".a", "[1:2]", "[:]", "[::-1]", "()", "(1)", "(a=1)"];
const FILTERS: &[&str] = &[
    "| upper",
    "| length",
    "| first",
    "| list",
    "| string",
    "| default('d')",
    "| join(',')",
    "| reverse",
    "| abs",
    "| int",
];

fn gen_expr(rng: &mut Rng, depth: u32) -> String {
    let mut e = if depth == 0 || rng.chance(35) {
        rng.pick(ATOMS).to_string()
    } else {
        match rng.below(6) {
            0 => format!(
                "{} {} {}",
                gen_expr(rng, depth - 1),
                rng.pick(BINOPS),
                gen_expr(rng, depth - 1)
            ),
            1 => format!(
                "{}{}",
                rng.pick(&["not ", "-", "+"]),
                gen_expr(rng, depth - 1)
            ),
            2 => format!("({})", gen_expr(rng, depth - 1)),
            3 => format!(
                "[{}, {}]",
                gen_expr(rng, depth - 1),
                gen_expr(rng, depth - 1)
            ),
            4 => format!(
                "{} if {} else {}",
                gen_expr(rng, depth - 1),
                gen_expr(rng, depth - 1),
                gen_expr(rng, depth - 1)
            ),
            _ => format!("{{a: {}}}", gen_expr(rng, depth - 1)),
        }
    };
    if rng.chance(20) {
        e.push_str(rng.pick(POSTFIX));
    }
    if rng.chance(15) {
        e.push_str(rng.pick(FILTERS));
    }
    e
}

const TEXT: &[&str] = &[
    "a",
    " ",
    "\n",
    "\n  ",
    "hello ",
    "\t",
    "\r\n",
    "\u{e9}",
    "\u{1f600}",
    "\u{feff}",
    "{",
    "}",
    "%",
    "#",
];

fn gen_template(rng: &mut Rng, depth: u32) -> String {
    let pieces = 1 + rng.below(6);
    let mut out = String::new();
    for _ in 0..pieces {
        match rng.below(10) {
            0..=2 => out.push_str(rng.pick(TEXT)),
            3..=5 => {
                out.push_str(rng.pick(&["{{", "{{-", "{{ "]));
                out.push_str(&gen_expr(rng, 3));
                out.push_str(rng.pick(&["}}", "-}}", " }}"]));
            }
            6 => out.push_str(rng.pick(&["{# c #}", "{#- c #}", "{# c -#}", "{#- c -#}", "{# #}"])),
            _ => {
                let stmt = match rng.below(16) {
                    0 => format!("if {}", gen_expr(rng, 2)),
                    1 => "else".to_string(),
                    2 => "endif".to_string(),
                    3 => format!(
                        "for {} in {}",
                        rng.pick(&["i", "k, v", "a"]),
                        gen_expr(rng, 1)
                    ),
                    4 => "endfor".to_string(),
                    5 => format!("set {} = {}", rng.pick(&["q", "a, b"]), gen_expr(rng, 1)),
                    6 => "set cap".to_string(),
                    7 => "endset".to_string(),
                    8 => format!("macro m({})", rng.pick(&["", "a", "a, b=1"])),
                    9 => "endmacro".to_string(),
                    10 => format!("block {}", rng.pick(&["b", "c"])),
                    11 => "endblock".to_string(),
                    12 => rng
                        .pick(&["raw", "endraw", "filter upper", "endfilter"])
                        .to_string(),
                    13 => format!("call m({})", gen_expr(rng, 1)),
                    14 => "endcall".to_string(),
                    _ => format!("switch {}", gen_expr(rng, 1)),
                };
                out.push_str(rng.pick(&["{%", "{%-", "{% "]));
                out.push_str(&stmt);
                out.push_str(rng.pick(&["%}", "-%}", " %}"]));
            }
        }
    }
    if depth > 0 && rng.chance(25) {
        let inner = gen_template(rng, depth - 1);
        out = match rng.below(3) {
            0 => format!("{{% if {} %}}{}{{% endif %}}", gen_expr(rng, 1), inner),
            1 => format!("{{% for i in arr %}}{}{{% endfor %}}", inner),
            _ => format!("{{% raw %}}{}{{% endraw %}}", inner),
        };
    }
    out
}

fn context() -> serde_json::Value {
    json!({
        "x": 3, "y": "abc", "s": "Hello World", "n": -2,
        "arr": [1, 2, 3], "obj": {"a": 1, "b": [true, null]},
    })
}

#[test]
fn seeded_random_templates_never_panic_and_sync_matches_async() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut env = Environment::default();
    env.autoescape = false;
    let mut rendered_ok = 0usize;
    let total = 4000;
    #[cfg(feature = "async")]
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for i in 0..total {
        let tpl = gen_template(&mut rng, 2);
        // Lexing/parsing must return a result rather than panicking.
        if let Ok(tokens) = tokenize(&tpl) {
            let _ = parse(&tokens);
        }
        let sync = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            env.render_string(tpl.clone(), context())
                .map_err(|e| e.to_string())
        }));
        let sync = sync.unwrap_or_else(|_| panic!("sync render panicked on case {i}: {tpl:?}"));
        if sync.is_ok() {
            rendered_ok += 1;
        }
        #[cfg(feature = "async")]
        {
            let async_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rt.block_on(env.render_string_async(tpl.clone(), context()))
            }));
            let async_res = async_res
                .unwrap_or_else(|_| panic!("async render panicked on case {i}: {tpl:?}"))
                .map_err(|e| e.to_string());
            assert_eq!(sync, async_res, "sync/async mismatch on case {i}: {tpl:?}");
        }
    }
    // Sanity: the generator produces a healthy mix of renderable templates.
    assert!(
        rendered_ok > total / 10,
        "only {rendered_ok} of {total} templates rendered"
    );
}

type Gen = fn(usize) -> String;

fn deep_cases() -> Vec<(&'static str, Gen, usize)> {
    vec![
        (
            "parens",
            |n| format!("{{{{ {}1{} }}}}", "(".repeat(n), ")".repeat(n)),
            3000,
        ),
        (
            "lists",
            |n| format!("{{{{ {}1{} }}}}", "[".repeat(n), "]".repeat(n)),
            3000,
        ),
        (
            "not",
            |n| format!("{{{{ {}true }}}}", "not ".repeat(n)),
            3000,
        ),
        ("neg", |n| format!("{{{{ {}1 }}}}", "-".repeat(n)), 3000),
        (
            "ifs",
            |n| format!("{}x{}", "{% if true %}".repeat(n), "{% endif %}".repeat(n)),
            3000,
        ),
        (
            "fors",
            |n| {
                format!(
                    "{}x{}",
                    "{% for i in [1] %}".repeat(n),
                    "{% endfor %}".repeat(n)
                )
            },
            3000,
        ),
        (
            "filters",
            |n| format!("{{{{ 1 {} }}}}", "| int ".repeat(n)),
            3000,
        ),
        (
            "postfix",
            |n| format!("{{{{ arr{} }}}}", "[0]".repeat(n)),
            3000,
        ),
        (
            "attrs",
            |n| format!("{{{{ obj{} }}}}", ".a".repeat(n)),
            3000,
        ),
        ("adds", |n| format!("{{{{ {}1 }}}}", "1 + ".repeat(n)), 3000),
        (
            "concats",
            |n| format!("{{{{ {}1 }}}}", "'a' ~ ".repeat(n)),
            3000,
        ),
        (
            "pows",
            |n| format!("{{{{ {}2 }}}}", "1 ** ".repeat(n)),
            2000,
        ),
        (
            "ands",
            |n| format!("{{{{ {}true }}}}", "true and ".repeat(n)),
            3000,
        ),
        // Nested block bodies are shared (`Arc<[Node]>`), so deep nesting stays linear in memory.
        (
            "blocks",
            |n| {
                format!(
                    "{}x{}",
                    "{% block b %}".repeat(n),
                    "{% endblock %}".repeat(n)
                )
            },
            4000,
        ),
        (
            "blocks_unique_names",
            |n| {
                let open: String = (0..n).map(|i| format!("{{% block b{i} %}}")).collect();
                format!("{}x{}", open, "{% endblock %}".repeat(n))
            },
            4000,
        ),
        (
            "macros",
            |n| {
                format!(
                    "{}x{}",
                    "{% macro m() %}".repeat(n),
                    "{% endmacro %}".repeat(n)
                )
            },
            2000,
        ),
        (
            "setcap",
            |n| format!("{}x{}", "{% set s %}".repeat(n), "{% endset %}".repeat(n)),
            2000,
        ),
        (
            "filterblocks",
            |n| {
                format!(
                    "{}x{}",
                    "{% filter upper %}".repeat(n),
                    "{% endfilter %}".repeat(n)
                )
            },
            2000,
        ),
        ("unclosed", |n| format!("{{{{ {}1", "(".repeat(n)), 3000),
        (
            "calls",
            |n| {
                format!(
                    "{{% macro m(a) %}}{{{{ a }}}}{{% endmacro %}}{{{{ {}1{} }}}}",
                    "m(".repeat(n),
                    ")".repeat(n)
                )
            },
            2000,
        ),
        (
            "dump",
            |n| format!("{{{{ {}1{} | dump }}}}", "[".repeat(n), "]".repeat(n)),
            3000,
        ),
    ]
}

fn run_deep_cases(stack_size: usize) {
    std::thread::Builder::new()
        .stack_size(stack_size)
        .spawn(move || {
            let env = Environment::default();
            #[cfg(feature = "async")]
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            for (name, make, n) in deep_cases() {
                let tpl = make(n);
                let ctx = || json!({"arr": [1], "obj": {"a": 1}});
                let sync = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    env.render_string(tpl.clone(), ctx())
                }));
                let sync =
                    sync.unwrap_or_else(|_| panic!("sync render panicked for deep case {name}"));
                if let Ok(tokens) = tokenize(&tpl) {
                    let parsed = parse(&tokens);
                    // Dropping (and cloning) a deep AST must not overflow either.
                    let cloned = parsed.as_ref().ok().cloned();
                    drop(cloned);
                    drop(parsed);
                }
                #[cfg(feature = "async")]
                {
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        rt.block_on(env.render_string_async(tpl.clone(), ctx()))
                    }));
                    let res = res
                        .unwrap_or_else(|_| panic!("async render panicked for deep case {name}"));
                    match (&sync, &res) {
                        (Ok(s), Ok(a)) => {
                            assert_eq!(s, a, "sync/async differ for deep case {name}")
                        }
                        (Err(_), Err(_)) => {}
                        _ => panic!("sync/async disagree on success for deep case {name}"),
                    }
                }
                #[cfg(not(feature = "async"))]
                let _ = &sync;
            }
        })
        .unwrap()
        .join()
        .expect("deep nesting thread panicked (stack overflow?)");
}

#[test]
fn deeply_nested_templates_do_not_overflow_default_stack() {
    run_deep_cases(2 * 1024 * 1024);
}

#[test]
fn deeply_nested_templates_do_not_overflow_small_stack() {
    run_deep_cases(512 * 1024);
}

fn nested_literal(n: usize, kind: usize) -> String {
    let mut out = String::new();
    let mut close = Vec::with_capacity(n);
    for i in 0..n {
        let dict = kind == 1 || (kind == 2 && i % 2 == 1);
        out.push_str(if dict { "{a: " } else { "[" });
        close.push(if dict { "}" } else { "]" });
    }
    out.push('1');
    while let Some(c) = close.pop() {
        out.push_str(c);
    }
    out
}

#[test]
fn deep_literal_values_survive_clone_compare_and_drop() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let env = Environment::default();
            #[cfg(feature = "async")]
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let check = |res: Result<String, runjucks_core::RunjucksError>,
                         n: usize,
                         label: &str| {
                if n <= 128 {
                    res.unwrap_or_else(|e| panic!("supported literal failed ({label}, n={n}): {e}"))
                } else {
                    let err = res.expect_err("literal past the depth limit must fail");
                    assert!(
                        err.to_string()
                            .contains("nesting exceeds the maximum depth"),
                        "{label}, n={n}: {err}"
                    );
                    String::new()
                }
            };
            for kind in 0..3 {
                for n in [1, 128, 129, 500, 3000, 20_000] {
                    let lit = nested_literal(n, kind);
                    let mut templates = vec![format!(
                        "{{% set v = {lit} %}}{{{{ v == v }}}}|{{{{ v | length }}}}"
                    )];
                    if n == 3000 {
                        let dynamic = lit.replacen("1", "(1 | int)", 1);
                        templates = vec![format!("{{% set v = {dynamic} %}}{{{{ v | length }}}}")];
                    }
                    if n <= 500 {
                        templates.push(format!("{{% set v = {lit} %}}{{{{ v | dump | length }}}}"));
                        templates.push(format!("{{% set v = {lit} %}}{{{{ v }}}}"));
                        // A filter forces the async renderer to use its asynchronous evaluator.
                        let dynamic = lit.replacen("1", "(1 | int)", 1);
                        templates.push(format!("{{% set v = {dynamic} %}}{{{{ v | length }}}}"));
                    }
                    for (idx, tpl) in templates.into_iter().enumerate() {
                        let label = format!("sync kind={kind} template={idx}");
                        let out = check(env.render_string(tpl.clone(), json!({})), n, &label);
                        if n <= 128 && idx == 0 {
                            assert_eq!(out, "true|1", "{label}, n={n}");
                        }
                        #[cfg(feature = "async")]
                        {
                            let label = format!("async kind={kind} template={idx}");
                            let a = check(
                                rt.block_on(env.render_string_async(tpl, json!({}))),
                                n,
                                &label,
                            );
                            if n <= 128 {
                                assert_eq!(out, a, "{label}, n={n}");
                            }
                        }
                    }
                }
            }

            // Wrapping an existing context value counts the depth of that value too.
            let mut ctx = json!(1);
            for _ in 0..128 {
                ctx = serde_json::Value::Array(vec![ctx]);
            }
            for tpl in ["{{ [ctx] | length }}", "{{ {a: ctx} | length }}"] {
                let err = env
                    .render_string(tpl.to_string(), json!({"ctx": ctx.clone()}))
                    .expect_err("wrapping a value at the depth limit must fail");
                assert!(err
                    .to_string()
                    .contains("nesting exceeds the maximum depth"));
            }
            assert_eq!(
                env.render_string("{{ ctx | length }}".to_string(), json!({"ctx": ctx}))
                    .unwrap(),
                "1"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

fn render(tpl: &str) -> Result<String, String> {
    let mut env = Environment::default();
    env.autoescape = false;
    env.render_string(tpl.to_string(), json!({"x": 1}))
        .map_err(|e| e.to_string())
}

#[test]
fn stray_comment_end_is_an_error() {
    for tpl in [
        "a #} b",
        "x #}",
        "#}",
        "{# c #}#}",
        "{% raw %}{% endraw %}#}",
        "{{ x }}#}",
    ] {
        let err = render(tpl).expect_err(tpl);
        assert!(err.contains("unexpected end of comment"), "{tpl:?}: {err}");
    }
    // Comment end delimiters inside comments, raw bodies, and code regions are fine.
    assert_eq!(render("{# c #} x").unwrap(), " x");
    assert_eq!(render("{% raw %}a #} b{% endraw %}").unwrap(), "a #} b");
    assert_eq!(render("{% verbatim %}#}{% endverbatim %}").unwrap(), "#}");
    assert_eq!(render("{{ \"#}\" }}").unwrap(), "#}");
    assert_eq!(render("{% if \"#}\" %}y{% endif %}").unwrap(), "y");
}

#[test]
fn wrong_closing_delimiter_does_not_close_tag_or_variable() {
    assert!(render("{% if x }}y{% endif %}").is_err());
    assert!(render("{{ x %}").is_err());
    assert!(render("{% for i in [1] }}{{ i }}{% endfor %}").is_err());
}

#[test]
fn whitespace_control_uses_javascript_whitespace_and_own_close_marker() {
    // U+FEFF is JavaScript whitespace, so `-}}` strips it.
    assert_eq!(render("{{ \"a\" -}}\u{feff}  b").unwrap(), "ab");
    // A comment without `-#}` cancels a `-` inherited from the preceding variable.
    assert_eq!(render("a{{- \"\" -}}{# c #}  b").unwrap(), "a  b");
    // ...and a comment with `-#}` strips even if the preceding tag did not.
    assert_eq!(render("a{{- \"\" }}{# c -#}  b").unwrap(), "ab");
}

#[test]
fn multibyte_text_in_tags_does_not_panic() {
    // Regression: scanning tag bodies byte-wise must not slice inside a multi-byte char.
    for tpl in [
        "{% include \"\u{feff}x.html\" %}",
        "{% for i in arr if \u{feff}i %}{{ i }}{% endfor %}",
        "{% include \"\u{1f600}\" ignore missing %}",
        "{% include \"x.html\" without context %}\u{feff}",
    ] {
        if let Ok(tokens) = tokenize_with_options(tpl, LexerOptions::default()) {
            let _ = parse(&tokens);
        }
        let _ = render(tpl);
    }
}
