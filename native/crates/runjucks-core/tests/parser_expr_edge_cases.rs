//! Parser edge cases and Nunjucks `tests/parser.js`-inspired cases (expression subset).

use runjucks_core::ast::{BinOp, CompareOp, Expr, Node, UnaryOp};
use runjucks_core::lexer::tokenize;
use runjucks_core::parser::parse;
use serde_json::{json, Value};

fn evar(s: &str) -> Expr {
    Expr::Variable(s.into())
}

fn elit(v: Value) -> Expr {
    Expr::Literal(v)
}

#[test]
fn single_quoted_string_literal() {
    let tokens = tokenize("{{ 'foo' }}").unwrap();
    let ast = parse(&tokens).unwrap();
    assert_eq!(
        ast,
        Node::Root(vec![Node::Output(vec![elit(json!("foo"))])])
    );
}

#[test]
fn internal_whitespace_preserved_in_meaning() {
    let tokens = tokenize("{{  2   +   3  }}").unwrap();
    let ast = parse(&tokens).unwrap();
    assert!(
        matches!(
            ast,
            Node::Root(ref o) if matches!(
                o.as_slice(),
                [Node::Output(exprs)] if matches!(
                    exprs.as_slice(),
                    [Expr::Binary { op: BinOp::Add, .. }]
                )
            )
        ),
        "unexpected {ast:?}"
    );
}

#[test]
fn null_keyword_is_literal() {
    let tokens = tokenize("{{ null }}").unwrap();
    let ast = parse(&tokens).unwrap();
    assert_eq!(ast, Node::Root(vec![Node::Output(vec![elit(Value::Null)])]));
}

#[test]
fn or_and_not_precedence() {
    let tokens = tokenize("{{ true or false and false }}").unwrap();
    let ast = parse(&tokens).unwrap();
    // Nunjucks: `or` looser than `and` → true or (false and false) → true
    match ast {
        Node::Root(ref ch) if ch.len() == 1 => match &ch[0] {
            Node::Output(exprs) if exprs.len() == 1 => match &exprs[0] {
                Expr::Binary {
                    op: BinOp::Or,
                    left,
                    right,
                } => {
                    assert!(matches!(&**left, Expr::Literal(v) if *v == json!(true)));
                    assert!(matches!(&**right, Expr::Binary { op: BinOp::And, .. }));
                }
                _ => panic!("unexpected {:?}", exprs[0]),
            },
            _ => panic!("unexpected {:?}", ch[0]),
        },
        _ => panic!("unexpected {:?}", ast),
    }
}

#[test]
fn not_in_membership() {
    let tokens = tokenize("{{ 1 not in [1, 2] }}").unwrap();
    let ast = parse(&tokens).unwrap();
    let Node::Root(ref ch) = ast else {
        panic!("expected root");
    };
    let Node::Output(exprs) = &ch[0] else {
        panic!("expected output");
    };
    assert!(matches!(
        &exprs[0],
        Expr::Unary {
            op: UnaryOp::Not,
            expr
        } if matches!(
            expr.as_ref(),
            Expr::Binary {
                op: BinOp::In,
                ..
            }
        )
    ));
}

#[test]
fn parenthesis_override_precedence() {
    let tokens = tokenize("{{ (2 + 3) * 4 }}").unwrap();
    let ast = parse(&tokens).unwrap();
    match ast {
        Node::Root(ref ch) if ch.len() == 1 => match &ch[0] {
            Node::Output(exprs) if exprs.len() == 1 => match &exprs[0] {
                Expr::Binary {
                    op: BinOp::Mul,
                    left,
                    right,
                } => {
                    // Parenthesized `+`/`-` chains keep a `Group` marker (Nunjucks `~` reassociation).
                    assert!(matches!(
                        &**left,
                        Expr::Unary {
                            op: runjucks_core::ast::UnaryOp::Group,
                            expr,
                        } if matches!(&**expr, Expr::Binary { op: BinOp::Add, .. })
                    ));
                    assert!(matches!(&**right, Expr::Literal(_)));
                }
                _ => panic!("unexpected {:?}", exprs[0]),
            },
            _ => panic!("unexpected {:?}", ch[0]),
        },
        _ => panic!("unexpected {:?}", ast),
    }
}

#[test]
fn compare_chain_structure() {
    let tokens = tokenize("{{ 1 < 2 }}").unwrap();
    let ast = parse(&tokens).unwrap();
    match ast {
        Node::Root(ref ch) if ch.len() == 1 => match &ch[0] {
            Node::Output(exprs) if exprs.len() == 1 => match &exprs[0] {
                Expr::Compare { head: _, rest } => {
                    assert_eq!(rest.len(), 1);
                    assert_eq!(rest[0].0, CompareOp::Lt);
                }
                _ => panic!("unexpected {:?}", exprs[0]),
            },
            _ => panic!("unexpected {:?}", ch[0]),
        },
        _ => panic!("unexpected {:?}", ast),
    }
}

#[test]
fn tokenize_parse_round_trip_mixed_text() {
    let tokens = tokenize("a{{ x }}b").unwrap();
    let ast = parse(&tokens).unwrap();
    assert_eq!(
        ast,
        Node::Root(vec![
            Node::Text("a".into()),
            Node::Output(vec![evar("x")]),
            Node::Text("b".into()),
        ])
    );
}

#[test]
fn regex_literal_parses_with_flags() {
    let tokens = tokenize("{{ r/23/gi }}").unwrap();
    let ast = parse(&tokens).unwrap();
    match ast {
        Node::Root(ref ch) if ch.len() == 1 => match &ch[0] {
            Node::Output(exprs) if exprs.len() == 1 => match &exprs[0] {
                Expr::RegexLiteral { pattern, flags } => {
                    assert_eq!(pattern, "23");
                    assert_eq!(flags, "gi");
                }
                _ => panic!("unexpected {:?}", exprs[0]),
            },
            _ => panic!("unexpected {:?}", ch[0]),
        },
        _ => panic!("unexpected {:?}", ast),
    }
}

#[test]
fn scientific_notation_and_trailing_dot_number_literals() {
    let env = runjucks_core::environment::Environment::default();
    // Nunjucks 3.2.4 does not lex exponent literals: `1e3` is an undefined symbol and
    // `1.5e-2` is a parse error.
    assert_eq!(
        env.render_string(
            "{{ 1e3 }}|{{ 1E3 }}|{{ 2e+4 }}|{{ 1. }}|{{ -1. }}".into(),
            json!({})
        )
        .unwrap(),
        "||NaN|1|-1"
    );
    assert!(env.render_string("{{ 1.5e-2 }}".into(), json!({})).is_err());
    // `1e` is an undefined symbol in Nunjucks, not a malformed number.
    assert_eq!(env.render_string("{{ 1e }}".into(), json!({})).unwrap(), "");
    for bad in ["1e+", "1e-", "1e3.5", "1.toString"] {
        assert!(
            runjucks_core::parser::parse_expr(bad).is_err(),
            "expected parse error for `{bad}`"
        );
    }
}

#[test]
fn subscript_string_with_brackets_and_colons() {
    let env = runjucks_core::environment::Environment::default();
    let out = env
        .render_string(
            r#"{{ obj["a]b"] }}|{{ obj["a:b"] }}|{{ obj['c]d:e'] }}"#.into(),
            json!({ "obj": { "a]b": "br", "a:b": "co", "c]d:e": "both" } }),
        )
        .unwrap();
    assert_eq!(out, "br|co|both");
}

#[test]
fn float_at_2_pow_63_does_not_saturate_to_i64_max() {
    let e1 = runjucks_core::parser::parse_expr("9223372036854775808.").unwrap();
    assert!(
        matches!(e1, Expr::Literal(Value::Number(ref n)) if n.as_i64().is_none() && n.as_f64() == Some(9223372036854775808.0))
    );
    // Nunjucks 3.2.4 rejects exponent syntax: `9.223372036854776e18` is a float followed by a symbol.
    assert!(runjucks_core::parser::parse_expr("9.223372036854776e18").is_err());
}
