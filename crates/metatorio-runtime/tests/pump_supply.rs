//! Differential plans use the SE pump (50 kW at 1200 water/s, four tiles).
//! The water column must require power in fixed, generated and full plans.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
#[path = "pump_supply/sparse.rs"]
mod sparse;
use metatorio_runtime::SelectionEdit;
use planner::PlanMode;

use metatorio_core::{
    DualVar, LocalActivity, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    analysis::{AnalysisScope, Budget, Indicator},
    *,
};
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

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

fn document(grid: bool, cap: Option<f64>) -> AppDocument {
    let here = Location::planet("nauvis");
    let water = DualVar::Fluid {
        name: "water".into(),
        temperature: [15.into(); 2],
    };
    let prices = |id: u64, flow: Value| {
        if grid {
            json!([{"id":id,"flow":flow,"penalty":0.0003}])
        } else {
            json!([])
        }
    };
    let budgets = cap
        .map(|limit| Budget {
            metric: Indicator::Pollution("pollution".into()),
            min: None,
            max: Some(limit),
            penalty: None,
        })
        .into_iter()
        .collect::<Vec<_>>();
    let pump = LocalActivity::from(metatorio_core::process::offshore::Choice {
        tile: "deepwater".into(),
        machine: "pump".into(),
    });
    let remote = LocatedMechanic::Local(LocalLocatedMechanic {
        location: here.clone(),
        mechanic: pump.clone(),
    });
    serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"se","settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "planning":{"preserve_existing_mechanics":false,"alternative_count":1},
        "factories":[{"id":F,"settings":{"planet":"nauvis"},"strict_source":true,
            "mechanics":[{"id":6,"enabled":true,"mechanic":pump}],"budgets":budgets,
            "external_inputs":prices(8,json!(DualVar::Electricity)),
            "targets":[{"id":4,"flow":water,"amount":1200}]}],
        "universes":[{"id":U,"strict_source":true,
            "mechanics":[{"id":7,"enabled":true,"mechanic":remote}],"budgets":budgets,
            "external_inputs":prices(9,json!(LocatedDualVar::new(here.clone(),DualVar::Electricity))),
            "targets":[{"id":5,"flow":LocatedDualVar::new(here,water),"amount":1200}]}]
    }]})).unwrap()
}

fn scenario(d: &Value, grid: bool, cap: Option<f64>) -> Runtime {
    let mut rt = Runtime::from_document(document(grid, cap)).unwrap();
    rt.install_context("se".into(), PrototypeStore::load(d).unwrap())
        .unwrap();
    rt
}

fn fixed(rt: &mut Runtime) -> (SolveStatus, UniverseSolveStatus) {
    (
        rt.solve_factory(P, F).unwrap().status,
        rt.solve_universe(P, U).unwrap().status,
    )
}

fn paid((f, u): (SolveStatus, UniverseSolveStatus)) {
    let SolveStatus::Solved { cost, flows, .. } = f else {
        panic!("{f:?}")
    };
    let UniverseSolveStatus::Solved {
        cost: other,
        flows: remote,
        ..
    } = u
    else {
        panic!("{u:?}")
    };
    // 4 tiles + 0.0003 * 50,000 W (no implicit drain).
    for c in [cost, other] {
        assert!((c - 19.).abs() < 1e-8, "{c}");
    }
    let here = Location::planet("nauvis");
    for load in [
        flows
            .iter()
            .find(|f| f.flow == DualVar::Electricity)
            .unwrap()
            .amount,
        remote
            .iter()
            .find(|f| f.flow.location == here && f.flow.flow == DualVar::Electricity)
            .unwrap()
            .amount,
    ] {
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
        assert!(matches!(u, UniverseSolveStatus::NotSolved { .. }), "{u:?}");
        assert!(disconnected.auto_plan(P, F).is_err());
        assert!(disconnected.auto_plan_universe(P, U).is_err());

        let mut rt = scenario(&data(), true, None);
        mode.install(&mut rt);
        paid(fixed(&mut rt));
        let f = rt.auto_plan(P, F).unwrap();
        let u = rt.auto_plan_universe(P, U).unwrap();
        paid((f.status, u.status));
        paid(fixed(&mut rt));
    }
}

#[test]
fn pump_pollution_is_a_real_limit() {
    let mut d = data();
    d["offshore-pump"]["pump"]["energy_source"]["emissions_per_minute"] = json!({"pollution":30});
    let mut rt = scenario(&d, true, Some(0.49));
    let (f, u) = fixed(&mut rt);
    assert!(matches!(f, SolveStatus::NotSolved { .. }), "{f:?}");
    assert!(matches!(u, UniverseSolveStatus::NotSolved { .. }), "{u:?}");
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan_universe(P, U).is_err());
    let mut rt = scenario(&d, true, Some(0.5));
    let f = rt.auto_plan(P, F).unwrap();
    let u = rt.auto_plan_universe(P, U).unwrap();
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
            rt.auto_plan(P, F).unwrap().report,
            rt.auto_plan_universe(P, U).unwrap().report,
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
        for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
            let rows = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows.rows()
                    .next()
                    .unwrap()
                    .local()
                    .unwrap()
                    .machine
                    .unwrap()
                    .id,
                "pump"
            );
        }
    }
    d["offshore-pump"] = json!({"pump":d["offshore-pump"]["invalid"]});
    let mut rt = scenario(&d, true, None);
    for err in [
        rt.solve_factory(P, F).unwrap_err(),
        rt.solve_universe(P, U).unwrap_err(),
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan_universe(P, U).unwrap_err(),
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
        let f = rt.auto_plan(P, F).unwrap();
        let u = rt.auto_plan_universe(P, U).unwrap();
        paid((f.status, u.status));
        paid(fixed(&mut rt));
    }
}

/// The host knows neither the provider's ID nor its selection fields.
#[test]
fn a_replacement_intake_keeps_its_own_key_through_edits_and_both_planners() {
    use ecs_app::App;
    use metatorio_core::{Processes, process::offshore};
    use metatorio_data::store::PrototypeCatalog;
    use metatorio_games::{Games, Preference, Provider};
    use metatorio_runtime::factorio::{self, processes};
    #[derive(serde::Serialize, serde::Deserialize, PartialEq)]
    struct Permit {
        site: String,
        grant: u64,
    }
    struct WaterWorks;
    impl processes::Mechanism for WaterWorks {
        type Choice = Permit;
        type Output = offshore::Choice;
        fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<Permit>, String> {
            Ok(vec![Permit {
                site: "deepwater".into(),
                grant: 9_007_199_254_740_993,
            }])
        }
        fn expand(&self, _: &PrototypeCatalog, permit: &Permit) -> Result<Self::Output, String> {
            Ok(offshore::Choice {
                tile: permit.site.clone(),
                machine: "pump".into(),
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
    assert!(key.id.contains("9007199254740993"));
    // Existing stock selections must not silently change providers.
    assert!(rt.solve_factory(P, F).is_err());
    assert!(rt.auto_plan_universe(P, U).is_err());
    let assert_choices = |rt: &Runtime| {
        for scope in [F.into(), U.into()] {
            let rows = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(rows.len(), 1);
            let local = rows.row(0).local().unwrap();
            assert_eq!(local.process, Some(key));
            assert_eq!(local.machine.unwrap().id, "pump");
        }
    };
    for (scope, mechanic) in [(F.into(), MechanicId(6)), (U.into(), MechanicId(7))] {
        let scope: analysis::AnalysisScope = scope;
        rt.dispatch(AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic,
                action: MechanicAction::Select(SelectionEdit::Process(key.clone())),
            },
        ))
        .unwrap();
    }
    paid(fixed(&mut rt));
    rt.undo().unwrap();
    assert!(rt.solve_universe(P, U).is_err());
    rt.redo().unwrap();
    assert_choices(&rt);
    for plan in [PlanMode::Optimized, PlanMode::Physical] {
        plan.install(&mut rt);
        paid((
            rt.auto_plan(P, F).unwrap().status,
            rt.auto_plan_universe(P, U).unwrap().status,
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
    let key = row.components().process.unwrap();
    let choice = metatorio_core::process::offshore::Choice::from_key(key).unwrap();
    assert_eq!(choice.tile, "deepwater");
    assert_eq!(choice.machine.quality, "rare");
    assert_eq!(serde_json::from_value::<LocalActivity>(saved).unwrap(), row);
}
