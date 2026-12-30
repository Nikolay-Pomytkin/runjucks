//! Callback import publications and included-template isolation, checked against Nunjucks 3.2.4.

use runjucks_core::loader::map_loader;
use runjucks_core::Environment;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct CaseEnv {
    #[serde(default, rename = "templateMap")]
    template_map: HashMap<String, String>,
}
#[derive(Deserialize)]
struct Case {
    id: String,
    template: String,
    context: serde_json::Value,
    env: Option<CaseEnv>,
    expected: String,
}

fn cases() -> Vec<Case> {
    let all: Vec<Case> = serde_json::from_str(include_str!(
        "../../../fixtures/conformance/tag_parity_cases.json"
    ))
    .unwrap();
    let cases: Vec<Case> = all
        .into_iter()
        .filter(|c| c.id.starts_with("scope_callback_pub_"))
        .collect();
    assert_eq!(cases.len(), 18);
    cases
}

fn env(case: &Case) -> Environment {
    let mut env = Environment::default();
    env.loader = Some(map_loader(case.env.as_ref().unwrap().template_map.clone()));
    env
}

#[test]
fn callback_import_publications_sync() {
    let mut failures = Vec::new();
    for case in cases() {
        let out = env(&case).render_string(case.template.clone(), case.context.clone());
        match out {
            Ok(out) if out == case.expected => {}
            out => failures.push(format!(
                "{}: expected {:?}, got {:?}",
                case.id, case.expected, out
            )),
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[cfg(feature = "async")]
#[tokio::test]
async fn callback_import_publications_async() {
    let mut failures = Vec::new();
    for case in cases() {
        let out = env(&case)
            .render_string_async(case.template.clone(), case.context.clone())
            .await;
        match out {
            Ok(out) if out == case.expected => {}
            out => failures.push(format!(
                "{}: expected {:?}, got {:?}",
                case.id, case.expected, out
            )),
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
