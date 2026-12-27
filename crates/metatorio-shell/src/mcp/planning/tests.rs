//! Differential checks for the file-shaped MCP payload. The reference
//! serializes every row before trimming, as older clients expected.
use super::*;
use metatorio_runtime::{
    AppDocument, RuntimeState,
    analysis::{Budget, Indicator},
};

fn example(n: usize) -> RuntimeState {
    let mut doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":1, "name":"planner",
        "factories":[{
            "id":2, "name":"local", "strict_sink":true,
            "mechanics":[{"id":10,"mechanic":{"type":"solar"}}],
            "targets":[{"id":4,"flow":"Electricity","amount":1.0}],
            "external_inputs":[{"id":5,"flow":"Heat","penalty":10.0}],
            "target_expressions":[{"id":6,"constant":3,"terms":[
                {"id":7,"flow":"Electricity","coefficient":2.0},
                {"id":8,"flow":"Heat","coefficient":3.0}
            ]}],
            "overrides":[{"field":"ignore_productivity","value":false}]
        }],
        "universes":[{
            "id":3, "mechanics":[
                {"id":10,"enabled":false,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"boiler"}}},
                {"id":11,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}
            ],
            "targets":[{"id":12,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"amount":2.0}]
        }]
    }]})).unwrap();
    let project = &mut doc.projects[0];
    let factory = &mut project.factories[0];
    let mut row = factory.mechanics[0].clone();
    for i in 1..n {
        row.id.0 = 10 + i as u64;
        row.enabled = i % 2 == 0;
        factory.mechanics.push(row.clone());
    }
    let budget = Budget {
        metric: Indicator::Machines,
        min: None,
        max: Some(3.),
        penalty: None,
    };
    factory.budgets.push(budget.clone());
    project.universes[0].budgets.push(budget);
    RuntimeState::new(doc).unwrap()
}

fn legacy(mut value: Value, ordinary: bool, page: Page) -> (Value, Value) {
    let fields = value.as_object_mut().unwrap();
    let mut report = PageReport::default();
    let prefix = if ordinary {
        "factory_document"
    } else {
        "universe"
    };
    page_overrides(fields, prefix, &mut report, page);
    for key in [
        "mechanics",
        "targets",
        "target_expressions",
        "external_inputs",
        "budgets",
    ] {
        if !ordinary && key == "budgets" {
            continue;
        }
        let Some(rows) = fields.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        let (kept, total) = page.slice(rows);
        let returned = kept.len();
        *rows = kept;
        if returned < total {
            fields.insert(
                format!("{key}_hint"),
                json!(super::super::truncation_hint(total, returned)),
            );
        }
        let path = if ordinary {
            key.to_string()
        } else {
            format!("universe.{key}")
        };
        report.record(&path, total, returned);
    }
    (value, report.value(page))
}

#[test]
fn all_scope_windows_match_the_full_reference_including_metadata() {
    let state = example(5);
    let view = state.read_snapshot();
    let project = view.project(ProjectId(1)).unwrap();
    let saved = view.export_project(ProjectId(1)).unwrap();
    for (scope, document, ordinary) in [
        (
            project.factories().next().unwrap().1,
            json!(saved.factories[0]),
            true,
        ),
        (
            project.universes().next().unwrap().1,
            json!(saved.universes[0]),
            false,
        ),
    ] {
        for offset in [0, 1, 2, 4, 5, 15, usize::MAX] {
            for limit in [1, 2, 20] {
                let page = Page { offset, limit };
                let mut report = PageReport::default();
                let actual = scope_page(scope, page, &mut report).unwrap();
                assert_eq!(
                    (actual, report.value(page)),
                    legacy(document.clone(), ordinary, page),
                    "{ordinary} {page:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "manual comparison of ten-thousand-row MCP reads"]
fn planning_page_10k() {
    use std::time::{Duration, Instant};
    let state = example(10_000);
    let view = state.read_snapshot();
    let scope = view
        .project(ProjectId(1))
        .unwrap()
        .factories()
        .next()
        .unwrap()
        .1;
    let doc = view.export_project(ProjectId(1)).unwrap();
    let (mut before, mut after) = (Duration::ZERO, Duration::ZERO);
    for offset in [0, 2500, 5000, 7500, 9950, 10_000] {
        let page = Page { offset, limit: 50 };
        let now = Instant::now();
        let reference = legacy(json!(doc.factories[0]), true, page);
        before += now.elapsed();
        let now = Instant::now();
        let mut report = PageReport::default();
        let value = scope_page(scope, page, &mut report).unwrap();
        let actual = (value, report.value(page));
        after += now.elapsed();
        assert_eq!(actual, reference);
    }
    eprintln!("MCP 10k x 6 pages, full cached table {before:?}, World windows {after:?}");
}
