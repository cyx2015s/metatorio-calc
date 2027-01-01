//! The typed API can supply values that no valid JSON file can express.
use super::{AppDocument, ProjectId, Runtime, fs, sample, write_document_file};
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    BeaconConfig, BoilerMechanic, DualVar, LocalActivity, Location, RecipeMechanic,
    dual_var::HeatTemperature,
};
use metatorio_factorio_model::{
    FactoryId, MechanicId, ProductionEntry,
    budget::{Budget, Indicator},
};
use metatorio_factorio_project::{AppMessage, BudgetEdit, ProjectImport, ScopeAction};
use serde_json::json;

fn draft() -> AppDocument {
    // Keep unresolved targets, disabled rows, explicit zeroes and an unknown
    // inspector without requiring a game installation or a plugin registry.
    let mut d: AppDocument = serde_json::from_value(json!({
      "schema_version":{"game":"factorio","requires":["extension-records"]},"projects":[{
        "id":1, "inspection_settings":{"missing.lab@1":" [ 9007199254740993, 0.1 ] "},
        "factories":[{"id":2,
            "targets":[{"id":4, "amount":-1.0}],
            "budgets":[{"metric":"machines","min":0.0,"max":4.0,"penalty":0.125}]
        }],
        "universes":[{"id":3,
            "budgets":[{"metric":"machines"}],
            "external_inputs":[{"id":5,"flow":{"flow":"Electricity"},"penalty":0.0}],
            "target_expressions":[{"id":6,"constant":0.0,"terms":[
                {"id":7,"flow":{"flow":{"Custom":{"name":"Internal(1)"}}},"coefficient":-0.5}
            ]}]
        }]
    }]}))
    .unwrap();
    let p = &mut d.projects[0];
    let mut recipe = RecipeMechanic::default();
    recipe.module_config.beacons.push(BeaconConfig::default());
    p.factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(8),
            enabled: false,
            mechanic: LocalActivity::recipe(recipe).into(),
        });
    p.scopes[1].mechanics.push(ProductionEntry {
        id: MechanicId(9),
        enabled: false,
        mechanic: PlanColumn::placed(
            LocalActivity::boiler(BoilerMechanic {
                heat_temperature: Some(250.5),
                ..Default::default()
            }),
            Some(Location::space()),
        ),
    });
    d
}

#[test]
fn persisted_values_survive_a_world_file_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("offline.metatorio");
    let d = draft();
    let mut runtime = Runtime::from_document(d.clone()).unwrap();
    runtime.save_document_file(ProjectId(1), &path).unwrap();
    assert_eq!(
        ProjectImport::read(&path)
            .unwrap()
            .into_document()
            .unwrap()
            .projects,
        d.projects
    );
}

#[test]
fn invalid_values_do_not_replace_a_file_or_install_part_of_an_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.metatorio");
    let original = draft();
    write_document_file(&original, &path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let mut runtime = Runtime::from_document(sample()).unwrap();
    let before = runtime.state().read_snapshot();
    for (case, field) in [
        "max",
        "min",
        "penalty",
        "amount",
        "constant",
        "coefficient",
        "share",
        "heat_temperature",
        "external_inputs[0]",
        "targets[0]",
        "terms[0]",
        "有限数",
        "权重",
        "内部平衡行",
    ]
    .into_iter()
    .enumerate()
    {
        let mut d = original.clone();
        let [f, u] = d.projects[0].scopes.as_mut_slice() else {
            panic!()
        };
        match case {
            0 => f.budgets[0].max = Some(f64::NAN),
            1 => f.budgets[0].min = Some(f64::NEG_INFINITY),
            2 => f.budgets[0].penalty = Some(f64::INFINITY),
            3 => f.targets[0].amount = f64::NAN,
            4 => u.target_expressions[0].constant = f64::NAN,
            5 => u.target_expressions[0].terms[0].coefficient = f64::NAN,
            6 => {
                let m = &mut f.mechanics[0].mechanic.activity;
                assert_eq!(m.kind(), MechanicKind::Recipe);
                m.modules_mut().unwrap().beacons[0].share = f64::NAN;
            }
            7 => {
                let local = &mut u.mechanics[0].mechanic.activity;
                assert_eq!(local.kind(), MechanicKind::Boiler);
                *local.components_mut().heat.unwrap() = Some(f64::NAN);
            }
            8 => u.external_inputs[0].penalty = f64::NAN,
            9 => f.targets[0].flow.flow = DualVar::private::<()>(1),
            10 => u.target_expressions[0].terms[0].flow.flow = DualVar::private::<()>(1),
            11 => {
                u.external_inputs[0].flow.flow = DualVar::heat_grade(HeatTemperature(f64::INFINITY))
            }
            12 => {
                f.budgets[0].metric = serde_json::from_value(json!({"linear":{
                    "version":1,"id":"lab:e","label":"net","unit":"MW","assumptions":[],
                    "terms":[{"measure":{"net-input":"Electricity"},"factor":1.0}]
                }}))
                .unwrap();
                let Indicator::Linear(linear) = &mut f.budgets[0].metric else {
                    unreachable!()
                };
                linear.terms[0].factor = f64::NEG_INFINITY;
            }
            13 => {
                u.budgets[0].metric = Indicator::Supply(Resource {
                    dimensions: Default::default(),
                    location: Some(Location::space()),
                    flow: DualVar::private::<()>(2),
                });
            }
            _ => unreachable!(),
        }
        let error = write_document_file(&d, &path).unwrap_err().to_string();
        assert!(error.contains(field), "{field}: {error}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(Runtime::from_document(d.clone()).is_err(), "{field}");
        let mut batch = sample();
        batch.projects.extend(d.projects);
        assert!(runtime.import_projects(batch).is_err(), "{field}");
        assert!(before.is_current(runtime.state()));
        assert_eq!(runtime.state().read_snapshot().export_document(), sample());
        assert!(runtime.state().history_status().workspace.undo.is_none());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn private_balance_rows_cannot_enter_through_offline_supply_budgets() {
    let mut runtime = Runtime::from_document(draft()).unwrap();
    let before = runtime.state().read_snapshot();
    for (scope, location) in [
        (FactoryId(2), None),
        (FactoryId(3), Some(Location::space())),
    ] {
        let edit = BudgetEdit {
            expected: None,
            budgets: vec![Budget {
                metric: Indicator::Supply(Resource {
                    dimensions: Default::default(),
                    location,
                    flow: DualVar::private::<()>(1),
                }),
                min: None,
                max: Some(4.0),
                penalty: None,
            }],
        };
        let err = runtime
            .dispatch(AppMessage::edit(
                ProjectId(1),
                scope,
                ScopeAction::SetBudgets(edit),
            ))
            .unwrap_err()
            .to_string();
        assert!(err.contains("内部平衡行"), "{err}");
        assert!(before.is_current(runtime.state()));
        assert!(runtime.state().history_status().workspace.undo.is_none());
    }
}

#[test]
fn new_budget_keys_have_one_site_even_when_the_catalog_is_offline() {
    use metatorio_factorio_model::budget::{LinearIndicator, LinearTerm, Measure};
    use metatorio_factorio_project::HistoryAction;
    let local = FactoryId(2);
    let orbital = FactoryId(3);
    let quote = |location, flow| {
        Indicator::Supply(Resource {
            dimensions: Default::default(),
            location,
            flow,
        })
    };
    let line = |site| {
        Indicator::Linear(Box::new(LinearIndicator {
            id: "mod:draw".into(),
            version: 1,
            label: "Power".into(),
            unit: "MW".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                dimensions: Default::default(),
                location: site,
                measure: Measure::Supply(DualVar::electricity()),
                factor: 1.,
            }],
        }))
    };
    let change = |scope, metric| {
        AppMessage::edit(
            ProjectId(1),
            scope,
            ScopeAction::SetBudgets(BudgetEdit {
                expected: None,
                budgets: vec![Budget {
                    metric,
                    min: None,
                    max: Some(2.),
                    penalty: None,
                }],
            }),
        )
    };
    let mut rt = Runtime::from_document(draft()).unwrap();
    let before = rt.state().read_snapshot();
    for (target, metric) in [
        (
            orbital,
            quote(Some(Location::planet("")), DualVar::electricity()),
        ),
        (orbital, line(Some(Location::planet("")))),
        (local, quote(None, DualVar::default())),
    ] {
        assert!(rt.dispatch(change(target, metric)).is_err());
        assert!(before.is_current(rt.state()));
        assert!(rt.state().history_status().workspace.undo.is_none());
    }
    let custom = Some(Location::planet("not-yet-installed"));
    for (target, metric) in [
        (
            local,
            quote(Some(Location::space()), DualVar::electricity()),
        ),
        (orbital, quote(None, DualVar::electricity())),
        (
            orbital,
            quote(custom.clone(), DualVar::item("mod-stock".into())),
        ),
        (orbital, line(custom)),
    ] {
        rt.dispatch(change(target, metric.clone())).unwrap();
        let after = rt.state().read_snapshot().export_document();
        let restored = ProjectImport::parse(&serde_json::to_string(&after).unwrap())
            .unwrap()
            .into_document()
            .unwrap();
        assert_eq!(
            restored.projects[0]
                .factories()
                .find(|s| s.id == target)
                .unwrap()
                .budgets[0]
                .metric,
            metric
        );
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert_eq!(
            rt.state().read_snapshot().export_document(),
            before.export_document()
        );
    }
}
