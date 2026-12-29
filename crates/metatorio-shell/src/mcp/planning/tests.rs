//! Index counts and differential checks for the component-shaped MCP payload.
//! The reference serializes every row before trimming.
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

#[test]
fn indexes_count_both_kinds_and_leave_target_rows_to_the_selected_scope() {
    let mut doc = example(5).read_snapshot().export_document();
    let project = &mut doc.projects[0];
    let factory = &mut project.factories[0];
    let mut extra = factory.targets[0].clone();
    for i in 0..2_048 {
        extra.id.0 = 100 + i;
        extra.amount = (i + 2) as f64;
        factory.targets.push(extra.clone());
    }
    // The two scopes share a numeric ID. Their ordering and content differ.
    let universe = &mut project.universes[0];
    universe.id.0 = 2;
    universe.strict_source = true;
    universe.target_expressions = serde_json::from_value(json!([{
        "id":30, "constant":7.0, "terms":[
            {"id":31,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"coefficient":1.0}
        ]
    }]))
    .unwrap();
    project
        .factories
        .push(serde_json::from_value(json!({"id":3})).unwrap());
    let mut only_universe = project.clone();
    only_universe.id.0 = 9;
    only_universe.factories.clear();
    doc.projects.push(only_universe);
    let view = RuntimeState::new(doc).unwrap().read_snapshot();
    let first = Page {
        offset: 0,
        limit: 1,
    };
    let second = Page {
        offset: 1,
        limit: 1,
    };
    let mut report = PageReport::default();
    let all = document_index(&view, first, &mut report);
    let mixed = &all["projects"][0];
    assert_eq!(report.totals["projects"], 2);
    assert_eq!(mixed["factories"], 2);
    assert_eq!(mixed["universes"], 1);
    assert_eq!(mixed["mechanics"], 7); // includes disabled rows in both scopes
    assert_eq!(mixed["targets"], 2_050);
    assert_eq!(mixed["target_expressions"], 2);
    assert_eq!(mixed["external_inputs"], 1);
    assert_eq!(mixed["budgets"], 2);
    let other = document_index(&view, second, &mut PageReport::default());
    let other = &other["projects"][0];
    assert_eq!(other["id"], 9);
    assert_eq!(other["mechanics"], 2);
    assert_eq!(other["targets"], 1);
    assert_eq!(other["target_expressions"], 1);

    let mut report = PageReport::default();
    let index = project_index(&view, ProjectId(1), first, &mut report).unwrap();
    let f = &index["factories"][0];
    let u = &index["universes"][0];
    assert_eq!(index["factories"].as_array().unwrap().len(), 1);
    assert_eq!(report.totals["factories"], 2);
    assert_eq!(report.totals["universes"], 1);
    assert_eq!(report.truncated, ["factories"]);
    assert_eq!(f["target"], json!({"factory":2}));
    assert_eq!(u["target"], json!({"universe":2}));
    assert!(f.get("planet").is_some() && u.get("planet").is_none());
    assert_eq!(f["strict_sink"], true);
    assert_eq!(u["strict_source"], true);
    assert_eq!(f["mechanics"], 5);
    assert_eq!(u["mechanics"], 2);
    assert_eq!(f["targets"], 2_049);
    assert_eq!(u["targets"], 1);
    for summary in [f, u] {
        assert_eq!(summary["id"], 2);
        assert_eq!(summary["budgets"], 1);
        assert_eq!(summary["target_expressions"], 1);
        let target = serde_json::from_value(summary["target"].clone()).unwrap();
        let scope = view.scope(ProjectId(1), target).unwrap();
        let rows = scope_page(scope, first, &mut PageReport::default()).unwrap();
        assert_eq!(rows["targets"].as_array().unwrap().len(), 1);
        let flow = &rows["targets"][0]["flow"];
        if target == AnalysisScope::Factory(FactoryId(2)) {
            assert_eq!(flow, "Electricity");
            let end = Page {
                offset: 2_048,
                limit: 1,
            };
            let last = scope_page(scope, end, &mut PageReport::default()).unwrap();
            assert_eq!(last["targets"][0]["amount"], 2_049.0);
        } else {
            assert_eq!(
                flow,
                &json!({"location":{"kind":"space"},"flow":"Electricity"})
            );
        }
    }
    let tail = project_index(&view, ProjectId(1), second, &mut PageReport::default()).unwrap();
    assert_eq!(tail["factories"][0]["id"], 3);
    assert_eq!(tail["factories"][0]["targets"], 0);
    assert_eq!(tail["universes"], json!([]));
}

#[test]
fn settings_windows_keep_defaults_effective_and_local_collections_distinct() {
    let mut doc = example(1).read_snapshot().export_document();
    let project = &mut doc.projects[0];
    project.settings = serde_json::from_value(json!({
        "infinite_levels":[{"tech":"m1","level":5},{"tech":"m2","level":0},{"tech":"m3","level":9}],
        "reactor_neighbours":{"a":1,"b":2,"c":3},
    }))
    .unwrap();
    project.planning.machine_preferences = serde_json::from_value(json!([
        {"id":"first","quality":"normal"}, {"id":"second","quality":"rare"}
    ]))
    .unwrap();
    let factory = &mut project.factories[0];
    factory.overrides = serde_json::from_value(json!([
        {"field":"reactor_neighbours","value":{"x":2,"y":1}},
        {"field":"enumerate_modules","value":[
            {"id":"mod-a","quality":"normal"},{"id":"mod-b","quality":"epic"}
        ]}
    ]))
    .unwrap();
    let universe = &mut project.universes[0];
    universe.overrides = factory.overrides.clone();
    for budgets in [&mut factory.budgets, &mut universe.budgets] {
        budgets.push(Budget {
            max: Some(2.),
            ..budgets[0].clone()
        });
    }
    let view = RuntimeState::new(doc).unwrap().read_snapshot();
    let id = ProjectId(1);
    let page = Page {
        offset: 1,
        limit: 1,
    };
    let mut report = PageReport::default();
    let index = project_index(&view, id, page, &mut report).unwrap();
    assert_eq!(index["factories"], json!([]));
    assert_eq!(
        index["settings"]["infinite_levels"],
        json!([{"tech":"m2","level":0}])
    );
    assert_eq!(index["settings"]["reactor_neighbours"], json!({"b":2}));
    assert_eq!(
        index["planning"]["machine_preferences"],
        json!([{"id":"second","quality":"rare"}])
    );
    assert_eq!(index["planning"]["enumerate_modules"], json!([]));
    assert_eq!(report.totals["planning.enumerate_modules"], 0);
    for (path, total) in [
        ("settings.infinite_levels", 3),
        ("settings.reactor_neighbours", 3),
        ("planning.machine_preferences", 2),
    ] {
        assert_eq!(report.totals[path], total);
        assert!(report.truncated.iter().any(|p| p == path));
    }
    for (target, owner, budgets) in [
        (
            AnalysisScope::Factory(FactoryId(2)),
            "factory_document",
            "budgets",
        ),
        (
            AnalysisScope::Universe(metatorio_runtime::UniverseId(3)),
            "universe",
            "universe.budgets",
        ),
    ] {
        let scope = view.scope(id, target).unwrap();
        let mut report = PageReport::default();
        let settings = view.resolved_settings(id, Some(target)).unwrap();
        let effective = super::super::effective_page(&settings, &mut report, page);
        let rows = scope_page(scope, page, &mut report).unwrap();
        assert_eq!(
            effective["settings"]["infinite_levels"],
            index["settings"]["infinite_levels"]
        );
        assert_eq!(effective["settings"]["reactor_neighbours"], json!({"y":1}));
        assert_eq!(
            effective["settings"]["orbital_transport_costs"],
            json!(settings.settings.orbital_transport_costs)
        );
        let modules = json!([{"id":"mod-b","quality":"epic"}]);
        assert_eq!(effective["planning"]["enumerate_modules"], modules);
        let local = |name: &str| {
            rows["overrides"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["field"] == name)
                .unwrap()["value"]
                .clone()
        };
        assert_eq!(local("enumerate_modules"), modules);
        assert_eq!(local("reactor_neighbours"), json!({"y":1}));
        assert_eq!(rows["budgets"].as_array().unwrap().len(), 1);
        assert_eq!(rows["budgets"][0]["max"], 2.0);
        assert_eq!(report.totals["effective.settings.infinite_levels"], 3);
        for path in [
            budgets.to_string(),
            "effective.settings.reactor_neighbours".into(),
            "effective.planning.enumerate_modules".into(),
            format!("{owner}.overrides.reactor_neighbours"),
            format!("{owner}.overrides.enumerate_modules"),
        ] {
            assert_eq!(report.totals[&path], 2);
            assert!(report.truncated.contains(&path));
        }
    }
}

fn reference(mut value: Value, ordinary: bool, page: Page) -> (Value, Value) {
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
    let editor = view.editor_document();
    let saved = &editor.projects[0];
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
                    reference(document.clone(), ordinary, page),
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
    let editor = view.editor_document();
    let doc = &editor.projects[0];
    let (mut before, mut after) = (Duration::ZERO, Duration::ZERO);
    for offset in [0, 2500, 5000, 7500, 9950, 10_000] {
        let page = Page { offset, limit: 50 };
        let now = Instant::now();
        let reference = reference(json!(doc.factories[0]), true, page);
        before += now.elapsed();
        let now = Instant::now();
        let mut report = PageReport::default();
        let value = scope_page(scope, page, &mut report).unwrap();
        let actual = (value, report.value(page));
        after += now.elapsed();
        assert_eq!(actual, reference);
    }
    eprintln!("MCP 10k x 6 pages, full editor table {before:?}, World windows {after:?}");
}
