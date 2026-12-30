//! Nunjucks 3.2.4 parity fixes: `~` vs `+`/`-` chains, negative subscripts, whole-number
//! float literals, `{% default %}` before `{% case %}`, and macro defaults that reference
//! earlier parameters. Checks the `fix_*` conformance vectors with the sync renderer and,
//! with the `async` feature, the async renderer.

use runjucks_core::Environment;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct Case {
    id: String,
    template: String,
    #[serde(default)]
    context: Value,
    expected: String,
}

fn fix_cases() -> Vec<Case> {
    let mut out: Vec<Case> = serde_json::from_str(include_str!(
        "../../../fixtures/conformance/render_cases.json"
    ))
    .expect("parse render_cases.json");
    let tags: Vec<Case> = serde_json::from_str(include_str!(
        "../../../fixtures/conformance/tag_parity_cases.json"
    ))
    .expect("parse tag_parity_cases.json");
    out.extend(tags);
    out.retain(|c| c.id.starts_with("fix_"));
    assert!(out.len() >= 12, "expected the fix_* conformance vectors");
    out
}

#[test]
fn expr_switch_macro_fixes_match_nunjucks_sync() {
    let env = Environment::default();
    for case in fix_cases() {
        let out = env
            .render_string(case.template.clone(), case.context.clone())
            .unwrap_or_else(|e| panic!("case {}: {e}", case.id));
        assert_eq!(out, case.expected, "case {}", case.id);
    }
}

#[cfg(feature = "async")]
#[tokio::test]
async fn expr_switch_macro_fixes_match_nunjucks_async() {
    let env = Environment::default();
    for case in fix_cases() {
        let out = env
            .render_string_async(case.template.clone(), case.context.clone())
            .await
            .unwrap_or_else(|e| panic!("case {}: {e}", case.id));
        assert_eq!(out, case.expected, "case {}", case.id);
    }
}
