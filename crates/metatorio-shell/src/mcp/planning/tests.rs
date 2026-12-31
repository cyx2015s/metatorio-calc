//! Index counts and differential checks for the component-shaped MCP payload.
//! The reference serializes every row before trimming.
use super::*;
use metatorio_runtime::{
    AppDocument, FactoryDocument, FactoryId, ProjectDocument, RuntimeState, StoredScope,
    analysis::{Budget, Indicator},
};

fn example(n: usize) -> RuntimeState {
    let projects = serde_json::from_value(json!([{
        "id":1, "name":"planner",
        "scopes":[{"factory":{
            "id":2, "name":"local", "strict_sink":true,
            "mechanics":[{"id":10,"mechanic":{"type":"solar"}}],
            "targets":[{"id":4,"flow":"Electricity","amount":1.0}],
            "external_inputs":[{"id":5,"flow":"Heat","penalty":10.0}],
            "target_expressions":[{"id":6,"constant":3,"terms":[
                {"id":7,"flow":"Electricity","coefficient":2.0},
                {"id":8,"flow":"Heat","coefficient":3.0}
            ]}],
            "overrides":[{"field":"ignore_productivity","value":false}]
        }}, {"universe":{
            "id":3, "mechanics":[
                {"id":10,"enabled":false,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"boiler"}}},
                {"id":11,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}
            ],
            "targets":[{"id":12,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"amount":2.0}]
        }}]
    }])).unwrap();
    let mut doc = AppDocument::from_projects(projects);
    let project = &mut doc.projects[0];
    let factory = project.factories_mut().next().unwrap();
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
    project.universes_mut().next().unwrap().budgets.push(budget);
    RuntimeState::new(doc).unwrap()
}

#[test]
fn indexes_count_both_kinds_and_leave_target_rows_to_the_selected_scope() {
    let mut doc = example(5).read_snapshot().export_document();
    let project = &mut doc.projects[0];
    let factory = project.factories_mut().next().unwrap();
    let mut extra = factory.targets[0].clone();
    for i in 0..2_048 {
        extra.id.0 = 100 + i;
        extra.amount = (i + 2) as f64;
        factory.targets.push(extra.clone());
    }
    // The two scopes share a numeric ID. Their ordering and content differ.
    let universe = project.universes_mut().next().unwrap();
    universe.id.0 = 2;
    universe.strict_source = true;
    universe.target_expressions = serde_json::from_value(json!([{
        "id":30, "constant":7.0, "terms":[
            {"id":31,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"coefficient":1.0}
        ]
    }]))
    .unwrap();
    let only_universe = ProjectDocument {
        id: ProjectId(9),
        scopes: vec![universe.clone().into()],
        ..Default::default()
    };
    project.scopes.push(
        FactoryDocument {
            id: FactoryId(3),
            ..Default::default()
        }
        .into(),
    );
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
    assert_eq!(mixed["scopes"], 3);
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

    let page = |offset| {
        let mut report = PageReport::default();
        let index =
            project_index(&view, ProjectId(1), Page { offset, limit: 1 }, &mut report).unwrap();
        assert_eq!(report.totals["scopes"], 3);
        assert_eq!(report.truncated, ["scopes"]);
        assert_eq!(index["scopes"].as_array().unwrap().len(), 1);
        index["scopes"][0].clone()
    };
    let [f, u, tail] = [0, 1, 2].map(page);
    assert_eq!(f["id"], json!({"factory":2}));
    assert_eq!(u["id"], json!({"universe":2}));
    assert_eq!(tail["id"], json!({"factory":3}));
    assert_eq!(tail["targets"], 0);
    assert!(f.get("planet").is_some() && u.get("planet").is_none());
    assert_eq!(f["strict_sink"], true);
    assert_eq!(u["strict_source"], true);
    assert_eq!(f["mechanics"], 5);
    assert_eq!(u["mechanics"], 2);
    assert_eq!(f["targets"], 2_049);
    assert_eq!(u["targets"], 1);
    for summary in [f, u] {
        assert_eq!(summary["budgets"], 1);
        assert_eq!(summary["target_expressions"], 1);
        let target = serde_json::from_value(summary["id"].clone()).unwrap();
        let scope = view.scope(ProjectId(1), target).unwrap();
        let rows = scope_page(scope, first, &mut PageReport::default()).unwrap();
        assert_eq!(rows["targets"].as_array().unwrap().len(), 1);
        let row = &rows["targets"][0];
        assert_eq!(row["flow"], "Electricity");
        if target == AnalysisScope::Factory(FactoryId(2)) {
            assert!(row.get("location").is_none());
            let end = Page {
                offset: 2_048,
                limit: 1,
            };
            let last = scope_page(scope, end, &mut PageReport::default()).unwrap();
            assert_eq!(last["targets"][0]["amount"], 2_049.0);
        } else {
            assert_eq!(row["location"], json!({"kind":"space"}));
            let term = &rows["target_expressions"][0]["terms"][0];
            assert_eq!(term["location"], row["location"]);
            assert_eq!(term["flow"], row["flow"]);
        }
    }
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
    let [
        StoredScope::Factory(factory),
        StoredScope::Universe(universe),
    ] = project.scopes.as_mut_slice()
    else {
        panic!("expected local and orbital tables")
    };
    factory.overrides = serde_json::from_value(json!([
        {"field":"reactor_neighbours","value":{"x":2,"y":1}},
        {"field":"enumerate_modules","value":[
            {"id":"mod-a","quality":"normal"},{"id":"mod-b","quality":"epic"}
        ]}
    ]))
    .unwrap();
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
    assert_eq!(index["scopes"][0]["id"], json!({"universe":3}));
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
    for target in [
        AnalysisScope::Factory(FactoryId(2)),
        AnalysisScope::Universe(metatorio_runtime::UniverseId(3)),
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
            "scope.budgets".to_string(),
            "effective.settings.reactor_neighbours".into(),
            "effective.planning.enumerate_modules".into(),
            "scope.overrides.reactor_neighbours".into(),
            "scope.overrides.enumerate_modules".into(),
        ] {
            assert_eq!(report.totals[&path], 2);
            assert!(report.truncated.contains(&path));
        }
    }
}

fn reference(mut value: Value, page: Page) -> (Value, Value) {
    let fields = value.as_object_mut().unwrap();
    let mut report = PageReport::default();
    page_overrides(fields, "scope", &mut report, page);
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
        let path = format!("scope.{key}");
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
    let tables = &editor.projects[0].scopes;
    assert_eq!(tables.len(), 2);
    assert_eq!(project.scopes().len(), tables.len());
    for ((id, scope), table) in project.scopes().zip(tables) {
        assert_eq!(table.id, id);
        let document = json!(table);
        for offset in [0, 1, 2, 4, 5, 15, usize::MAX] {
            for limit in [1, 2, 20] {
                let page = Page { offset, limit };
                let mut report = PageReport::default();
                let actual = scope_page(scope, page, &mut report).unwrap();
                assert_eq!(
                    (actual, report.value(page)),
                    reference(document.clone(), page),
                    "{id:?} {page:?}"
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
    let editor = view.editor_document();
    let table = &editor.projects[0].scopes[0];
    let scope = view.scope(ProjectId(1), table.id).unwrap();
    let (mut before, mut after) = (Duration::ZERO, Duration::ZERO);
    for offset in [0, 2500, 5000, 7500, 9950, 10_000] {
        let page = Page { offset, limit: 50 };
        let now = Instant::now();
        let reference = reference(json!(table), page);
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
