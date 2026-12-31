//! The typed API can supply values that no valid JSON file can express.
use super::{AppDocument, ProjectId, Runtime, fs, sample, write_document_file};
use metatorio_core::{
    BeaconConfig, BoilerMechanic, DualVar, LocalActivity, LocatedMechanic, Location,
    RecipeMechanic, dual_var::HeatTemperature,
};
use metatorio_runtime::{
    AppMessage, BudgetEdit, FactoryId, MechanicEntry, MechanicId, MechanicKind, ProjectImport,
    ScopeAction, StoredScope, UniverseId, UniverseMechanicEntry,
    analysis::{AnalysisScope, Budget, Indicator, Resource},
};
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
        .push(MechanicEntry {
            id: MechanicId(8),
            enabled: false,
            mechanic: LocalActivity::recipe(recipe),
        });
    let mut row = UniverseMechanicEntry {
        id: MechanicId(9),
        enabled: false,
        ..Default::default()
    };
    let LocatedMechanic::Local(m) = &mut row.mechanic else {
        unreachable!()
    };
    m.mechanic = LocalActivity::boiler(BoilerMechanic {
        heat_temperature: Some(250.5),
        ..Default::default()
    });
    p.universes_mut().next().unwrap().mechanics.push(row);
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
        ProjectImport::read(&path).unwrap().into_document().unwrap(),
        d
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
        let [StoredScope::Factory(f), StoredScope::Universe(u)] =
            d.projects[0].scopes.as_mut_slice()
        else {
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
                let m = &mut f.mechanics[0].mechanic;
                assert_eq!(m.kind(), MechanicKind::Recipe);
                m.modules_mut().unwrap().beacons[0].share = f64::NAN;
            }
            7 => {
                let LocatedMechanic::Local(local) = &mut u.mechanics[0].mechanic else {
                    unreachable!()
                };
                assert_eq!(local.mechanic.kind(), MechanicKind::Boiler);
                *local.mechanic.components_mut().heat.unwrap() = Some(f64::NAN);
            }
            8 => u.external_inputs[0].penalty = f64::NAN,
            9 => f.targets[0].flow = DualVar::private::<()>(1),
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
        (AnalysisScope::Factory(FactoryId(2)), None),
        (
            AnalysisScope::Universe(UniverseId(3)),
            Some(Location::space()),
        ),
    ] {
        let edit = BudgetEdit {
            expected: None,
            budgets: vec![Budget {
                metric: Indicator::Supply(Resource {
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
    use metatorio_runtime::{
        HistoryAction,
        analysis::{LinearIndicator, LinearTerm, Measure},
    };
    let local = AnalysisScope::Factory(FactoryId(2));
    let orbital = AnalysisScope::Universe(UniverseId(3));
    let quote = |location, flow| Indicator::Supply(Resource { location, flow });
    let line = |site| {
        Indicator::Linear(Box::new(LinearIndicator {
            id: "mod:draw".into(),
            version: 1,
            label: "Power".into(),
            unit: "MW".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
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
    let mut saved = draft();
    // A legacy draft can still be opened and repaired even if it does
    // not have a location. New edits must be independently meaningful.
    saved.projects[0].universes_mut().next().unwrap().budgets[0].metric =
        quote(None, DualVar::electricity());
    let mut rt = Runtime::from_document(saved.clone()).unwrap();
    let before = rt.state().read_snapshot();
    for (target, metric) in [
        (
            local,
            quote(Some(Location::space()), DualVar::electricity()),
        ),
        (orbital, quote(None, DualVar::electricity())),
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
    let metered = quote(custom.clone(), DualVar::item("mod-stock".into()));
    for metric in [metered, line(custom)] {
        rt.dispatch(change(orbital, metric.clone())).unwrap();
        let after = rt.state().read_snapshot().export_document();
        assert_eq!(
            after.projects[0].universes().next().unwrap().budgets[0].metric,
            metric
        );
        assert!(Runtime::from_document(after).is_ok());
    }
    for _ in 0..2 {
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    }
    assert_eq!(rt.state().read_snapshot().export_document(), saved);
}
