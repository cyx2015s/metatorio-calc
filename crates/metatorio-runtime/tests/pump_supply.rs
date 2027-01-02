//! Differential plans use the SE pump (50 kW at 1200 water/s, four tiles).
//! The water column must require power in fixed, generated and full plans.
#![cfg(feature = "highs")]

#[path = "../../../tests/support/order.rs"]
mod order;
#[path = "support/planner.rs"]
mod planner;
#[path = "pump_supply/sparse.rs"]
mod sparse;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{ExternalInputId, FactoryId, FlowTarget, MechanicId, TargetId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ExternalInputAction, ProjectDocument, ScopeAction,
};
use metatorio_solver::LpSolver;
use planner::PlanMode;

use metatorio_core::{DualVar, LocalActivity, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_model::budget::{Budget, Indicator};
use metatorio_runtime::*;
use order::{F, P, U};
use serde_json::{Value, json};

fn data() -> Value {
    json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"pollutant_type":"pollution","map_gen_settings":{
            "autoplace_settings":{"tile":{"settings":{"deepwater":{}}}}
        }}},
        "airborne-pollutant":{"pollution":{}},
        "tile":{"deepwater":{"fluid":"water"}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":100}},
        "offshore-pump":{"pump":{
            "pumping_speed":20,"collision_box":[[-0.6,-1.05],[0.6,0.3]],
            "energy_usage":"50kW","energy_source":{"type":"electric","usage_priority":"secondary-input"}
        }}
    })
}

fn pump_order(grid: bool, cap: Option<f64>) -> ProjectDocument {
    let water = DualVar::fluid("water".into(), [15.into(); 2]);
    let mut p = order::project(
        "se",
        [([4, 5].map(TargetId), water, 1200.)],
        grid.then_some(([8, 9].map(ExternalInputId), DualVar::electricity(), 0.0003)),
    );
    p.settings.solver = LpSolver::Highs;
    p.planning.alternative_count = Some(1);
    p.planning.preserve_existing_mechanics = false;
    if let Some(limit) = cap {
        let budget = Budget {
            metric: Indicator::Pollution("pollution".into()),
            min: None,
            max: Some(limit),
            penalty: None,
        };
        let (local, universe) = crate::planner::paired(&mut p);
        local.budgets.push(budget.clone());
        universe.budgets.push(budget);
    }
    let pump = LocalActivity::from(metatorio_core::process::offshore::Choice {
        tile: "deepwater".into(),
        machine: "pump".into(),
    });
    order::add_local(&mut p, [6, 7].map(MechanicId), pump, true);
    p
}

fn document(grid: bool, cap: Option<f64>) -> AppDocument {
    AppDocument::from_projects(vec![pump_order(grid, cap)])
}

fn scenario(d: &Value, grid: bool, cap: Option<f64>) -> Runtime {
    order::install(d, pump_order(grid, cap))
}

fn fixed(rt: &mut Runtime) -> (SolveStatus, SolveStatus) {
    (
        rt.solve(P, F).unwrap().into_result().status,
        rt.solve(P, U).unwrap().into_result().status,
    )
}

fn paid((f, u): (SolveStatus, SolveStatus)) {
    let grid = metatorio_core::Resource::new(Location::planet("nauvis"), DualVar::electricity());
    for status in [f, u] {
        let SolveStatus::Solved { cost, flows, .. } = status else {
            panic!("{status:?}")
        };
        // 4 tiles + 0.0003 * 50,000 W (no implicit drain).
        assert!((cost - 19.).abs() < 1e-8, "{cost}");
        let load = flows.iter().find(|f| f.resource == grid).unwrap().amount;
        assert!((load + 50_000.).abs() < 1e-7, "{load}");
    }
}

#[test]
fn the_grid_is_required_and_charged_after_writeback_in_both_scopes() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut disconnected = scenario(&data(), false, None);
        mode.install(&mut disconnected);
        let (f, u) = fixed(&mut disconnected);
        assert!(matches!(f, SolveStatus::NotSolved { .. }), "{f:?}");
        assert!(matches!(u, SolveStatus::NotSolved { .. }), "{u:?}");
        assert!(disconnected.auto_plan(P, F).is_err());
        assert!(disconnected.auto_plan(P, U).is_err());

        let mut rt = scenario(&data(), true, None);
        mode.install(&mut rt);
        paid(fixed(&mut rt));
        let f = rt.auto_plan(P, F).unwrap().into_result();
        let u = rt.auto_plan(P, U).unwrap().into_result();
        paid((f.status, u.status));
        paid(fixed(&mut rt));
    }
}

#[test]
fn moving_a_planned_pump_rebinds_only_relative_orders_and_natural_sources() {
    let mut dump = data();
    dump["planet"]["colony"] = dump["planet"]["nauvis"].clone();
    dump["planet"]["nauvis"]["map_gen_settings"]["autoplace_controls"] = json!({"ore":{}});
    dump["item"] = json!({"ore":{"stack_size":10}});
    dump["resource"] = json!({"deposit":{"autoplace":{"control":"ore"},"minable":{"mining_time":1,"result":"ore"}}});
    let deposit = DualVar::entity("deposit".into());
    let here = Location::planet("nauvis");
    let mut project = pump_order(true, None);
    for table in project.factories_mut() {
        table.mechanics.clear();
        table.settings.planet = Some("nauvis".into());
        // Both planets have water. Only the original site has a free deposit.
        // Give it the same relative or fixed placement as the water order.
        let mut key = table.targets[0].flow.clone();
        key.flow = deposit.clone();
        table.targets.push(FlowTarget {
            id: TargetId(10),
            flow: key,
            amount: 1.,
        });
    }
    let mut rt = order::install(&dump, project);
    for (scope, authored) in [(F, None), (U, Some(&here))] {
        rt.auto_plan(P, scope).unwrap();
        assert_eq!(
            rt.state().read_scope(P, scope).unwrap().row(0).location,
            authored
        );
    }
    paid(fixed(&mut rt));
    let pending = rt
        .factory_snapshot(P, F)
        .unwrap()
        .prepare_auto_plan(|_| {})
        .unwrap();
    for scope in [F, U] {
        rt.dispatch(AppMessage::edit(
            P,
            scope,
            ScopeAction::Context(metatorio_factorio_model::FactoryEnvironment::at(
                metatorio_core::Location::planet("colony"),
            )),
        ))
        .unwrap();
    }
    let moved = rt.state().read_snapshot();
    assert!(pending.publish(&mut rt).is_err());
    assert!(moved.is_current(rt.state()));
    let (relative, fixed_site) = fixed(&mut rt);
    assert!(matches!(
        relative,
        SolveStatus::NotSolved {
            reason: metatorio_solver::FailureReason::Infeasible,
            ..
        }
    ));
    assert!(matches!(fixed_site, SolveStatus::Solved { cost, .. } if (cost - 19.).abs() < 1e-8));

    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::ExternalInput(ExternalInputAction::add(deposit, 4.)),
    ))
    .unwrap();
    let result = rt.solve(P, F).unwrap();
    let SolveStatus::Solved {
        cost,
        ref mechanics,
        ..
    } = result.status
    else {
        panic!("{result:?}")
    };
    assert!((cost - 23.).abs() < 1e-8);
    let colony = Some(Location::planet("colony"));
    assert_eq!(mechanics[0].location, colony);
    assert!(
        result
            .report
            .supplies
            .iter()
            .all(|p| p.resource.location == colony)
    );
    assert_eq!(result.report.supplies.len(), 2);
}

#[test]
fn pump_pollution_is_a_real_limit() {
    let mut d = data();
    d["offshore-pump"]["pump"]["energy_source"]["emissions_per_minute"] = json!({"pollution":30});
    let mut rt = scenario(&d, true, Some(0.49));
    let (f, u) = fixed(&mut rt);
    assert!(matches!(f, SolveStatus::NotSolved { .. }), "{f:?}");
    assert!(matches!(u, SolveStatus::NotSolved { .. }), "{u:?}");
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());
    let mut rt = scenario(&d, true, Some(0.5));
    let f = rt.auto_plan(P, F).unwrap();
    let u = rt.auto_plan(P, U).unwrap();
    for value in [f.report.budgets[0].value, u.report.budgets[0].value] {
        assert!((value - 0.5).abs() < 1e-8, "{value}");
    }
    paid(fixed(&mut rt));
}

#[test]
fn unsupported_energy_is_explained_and_cannot_take_the_only_machine_slot() {
    let mut d = data();
    d["offshore-pump"]["invalid"] =
        json!({"pumping_speed":100,"energy_usage":"1MW","energy_source":{"type":"burner"}});
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = scenario(&d, true, None);
        mode.install(&mut rt);
        for report in [
            rt.auto_plan(P, F).unwrap().into_result().report,
            rt.auto_plan(P, U).unwrap().into_result().report,
        ] {
            assert!(
                report
                    .planning_notices
                    .iter()
                    .any(|note| note.contains("invalid") && note.contains("海上泵")),
                "{report:?}"
            );
        }
        paid(fixed(&mut rt));
        for scope in [F, U] {
            let rows = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows.rows().next().unwrap().content.machine.unwrap().id,
                "pump"
            );
        }
    }
    d["offshore-pump"] = json!({"pump":d["offshore-pump"]["invalid"]});
    let mut rt = scenario(&d, true, None);
    for err in [
        rt.solve(P, F).unwrap_err(),
        rt.solve(P, U).unwrap_err(),
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan(P, U).unwrap_err(),
    ] {
        let msg = err.to_string();
        assert!(msg.contains("pump") && msg.contains("海上泵"), "{msg}");
    }
}

#[test]
fn a_power_limited_pump_competes_at_its_attainable_throughput() {
    let mut d = data();
    // Faster on paper (3000/s), slower in operation (300/s). If ranked
    // first it takes the sole slot and charging it correctly still costs 22.
    d["offshore-pump"]["throttled"] = json!({
        "pumping_speed":50,"collision_box":[[0,0],[2,2]],"energy_usage":"50kW",
        "energy_source":{"type":"electric","input_flow_limit":"5kW"}
    });
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = scenario(&d, true, None);
        mode.install(&mut rt);
        let f = rt.auto_plan(P, F).unwrap().into_result();
        let u = rt.auto_plan(P, U).unwrap().into_result();
        paid((f.status, u.status));
        paid(fixed(&mut rt));
    }
}

/// The host knows neither the provider's ID nor its selection fields.
#[test]
fn a_replacement_intake_keeps_its_own_key_through_edits_and_both_planners() {
    use ecs_app::App;
    use metatorio_core::Processes;
    use metatorio_data::store::PrototypeCatalog;
    use metatorio_factorio_catalog::processes;
    use metatorio_games::{Games, Preference, Provider};
    use metatorio_runtime::factorio;
    #[derive(serde::Serialize, serde::Deserialize, PartialEq)]
    struct Permit {
        site: String,
        grant: u64,
    }
    struct WaterWorks;
    impl processes::Mechanism for WaterWorks {
        type Choice = Permit;
        fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<Permit>, String> {
            Ok(vec![Permit {
                site: "deepwater".into(),
                grant: 9_007_199_254_740_993,
            }])
        }
        fn expand(
            &self,
            _: &PrototypeCatalog,
            permit: &Permit,
        ) -> Result<processes::Process, String> {
            Ok(processes::Process {
                machine: Some("pump".into()),
                required_tile: Some(permit.site.clone()),
                tile_output: Some(processes::TileOutput::Pumping(1.)),
                ..Default::default()
            })
        }
    }
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::provider(
        "works",
        5,
        "Water",
        "Licensed intakes",
        WaterWorks,
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            "factorio",
            "processes",
            Preference::Contributors(["works".into()].into()),
        )
        .unwrap();
    let open = |doc| {
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_games(games.clone()).unwrap();
        assert!(
            rt.install_context("se".into(), PrototypeStore::load(&data()).unwrap())
                .is_err()
        );
        let store = PrototypeStore::load_with(&data(), |b| rt.catalog_passes().attach(b)).unwrap();
        rt.install_context("se".into(), store).unwrap();
        rt
    };
    let mut rt = open(document(true, None));
    let modes: Vec<_> = Processes::choices(rt.context_store_by_id("se").unwrap()).collect();
    assert_eq!(modes.len(), 1);
    let key = &modes[0].process;
    assert_eq!(key.provider, "works");
    let permit: Permit = serde_json::from_str(&key.id).unwrap();
    assert_eq!(permit.site, "deepwater");
    assert_eq!(permit.grant, 9_007_199_254_740_993);
    // Existing stock selections must not silently change providers.
    assert!(rt.solve(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());
    let assert_choices = |rt: &Runtime| {
        for scope in [F, U] {
            let rows = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(rows.len(), 1);
            let local = rows.row(0).content;
            assert_eq!(local.process, Some(key));
            assert_eq!(local.machine.unwrap().id, "pump");
        }
    };
    for (scope, mechanic) in [(F, MechanicId(6)), (U, MechanicId(7))] {
        let scope: FactoryId = scope;
        rt.dispatch(AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic,
                action: MechanicAction::Select(SelectionEdit::Process(key.clone().into())),
            },
        ))
        .unwrap();
    }
    paid(fixed(&mut rt));
    rt.undo().unwrap();
    assert!(rt.solve(P, U).is_err());
    rt.redo().unwrap();
    assert_choices(&rt);
    for plan in [PlanMode::Optimized, PlanMode::Physical] {
        plan.install(&mut rt);
        paid((
            rt.auto_plan(P, F).unwrap().into_result().status,
            rt.auto_plan(P, U).unwrap().into_result().status,
        ));
        assert_choices(&rt);
        let saved = serde_json::to_vec(&rt.document_for_save(P).unwrap()).unwrap();
        rt = open(serde_json::from_slice(&saved).unwrap());
        assert_choices(&rt);
        paid(fixed(&mut rt));
    }
}

#[test]
fn old_file_tags_migrate_once_with_their_original_quality_and_tile() {
    let old =
        json!({"type":"tile-extract","tile":"deepwater","machine":{"id":"pump","quality":"rare"}});
    let row: LocalActivity = serde_json::from_value(old).unwrap();
    let saved = serde_json::to_value(&row).unwrap();
    assert_eq!(saved["type"], "process");
    let fields = row.components();
    assert_eq!(fields.tile.unwrap(), "deepwater");
    assert_eq!(fields.machine.unwrap().quality, "rare");
    assert_eq!(serde_json::from_value::<LocalActivity>(saved).unwrap(), row);
}
