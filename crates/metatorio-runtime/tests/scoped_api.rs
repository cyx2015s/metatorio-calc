//! Public calculations use one immutable World capture for the rows, catalog,
//! and effective settings. Later edits must never reinterpret that capture.
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;
#[cfg(feature = "highs")]
use planner::PlanMode;

use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
#[cfg(feature = "highs")]
use metatorio_core::{LocatedMechanic, Mechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppMessage, FactoryAction, FactoryId, ProjectId, ProjectImport, RecipeProductivity, Runtime,
    SettingAction, SolveStatus, TableAction, TargetAction, TargetId, UniverseAction, UniverseId,
    UniverseSolveResult, UniverseSolveStatus, analysis::AnalysisScope,
    cluster::extract_factory_graph, settings::fields, solve::UniverseSnapshot,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn setup() -> Runtime {
    setup_with(|_, _| {})
}

fn setup_with(edit: impl FnOnce(&mut serde_json::Value, &mut serde_json::Value)) -> Runtime {
    let mut dump = json!({
        "quality": {
            "normal": {"level":0, "next":"rare", "next_probability":1.0},
            "rare": {"level":2}
        },
        "item":{"part":{"stack_size":50}},
        "module":{"upgrade":{"category":"quality","tier":1,"effect":{"quality":0.25}}},
        "assembling-machine":{"machine":{
            "crafting_categories":["test"],"crafting_speed":1,"module_slots":1,
            "energy_source":{"type":"void"},"allowed_effects":["quality","productivity"],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe":{"part":{"category":"test","enabled":true,"energy_required":1,
            "allow_productivity":true,"maximum_productivity":3,"allow_quality":true,
            "ingredients":[],"results":[{"type":"item","name":"part","amount":1}]}}
    });
    let row = json!({"type":"recipe","recipe":IdWithQuality::from("part"),
        "machine":IdWithQuality::from("machine")});
    let part = json!({"Item":IdWithQuality::from("part")});
    let space = json!({"kind":"space"});
    let bonus =
        json!({"field":"recipe_productivity","value":[{"recipe":"part","productivity":1.0}]});
    let mut raw = json!({"schema_version":3,"projects":[{"id":P,"context_id":"game",
        "factories":[{"id":F,"strict_source":true,"overrides":[bonus],
            "mechanics":[{"id":20,"enabled":true,"mechanic":row}],
            "targets":[{"id":21,"amount":1.0,"flow":part}]}],
        "universes":[{"id":U,"strict_source":true,"overrides":[bonus],
            "mechanics":[{"id":30,"enabled":true,"mechanic":{"type":"local","location":space,"mechanic":row}}],
            "targets":[{"id":31,"amount":1.0,"flow":{"location":space,"flow":part}}]}]
    }]});
    edit(&mut dump, &mut raw);
    let store = PrototypeStore::load(&dump).unwrap();
    let doc = ProjectImport::parse(&raw.to_string())
        .unwrap()
        .into_document()
        .unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("game".into(), store).unwrap();
    runtime
}

fn load(result: UniverseSolveResult) -> f64 {
    let UniverseSolveStatus::Solved { mechanics, .. } = result.status else {
        panic!("unexpected solution {result:?}");
    };
    mechanics[0].amount
}

fn local(runtime: &mut Runtime, target: AnalysisScope, action: SettingAction) {
    let change = runtime
        .dispatch(AppMessage::Settings {
            project: P,
            target: Some(target),
            action,
        })
        .unwrap();
    assert!(change.changed);
}

fn boost(runtime: &mut Runtime, target: AnalysisScope) {
    local(
        runtime,
        target,
        SettingAction::SetRecipeProductivity {
            productivity: RecipeProductivity {
                recipe: "part".into(),
                productivity: 3.,
            },
        },
    );
}

fn output(snapshot: &UniverseSnapshot, quality: &str) -> f64 {
    let preview = snapshot.preview();
    let m = &preview.mechanics[0];
    assert!(m.error.is_none(), "{m:?}");
    let item = DualVar::Item(IdWithQuality::new("part", quality));
    m.flows
        .iter()
        .filter(|f| f.flow.flow == item)
        .map(|f| f.amount)
        .sum()
}

#[test]
fn solve_and_preview_use_their_own_bonus_even_when_a_scope_id_is_reused() {
    let runtime = setup();
    let original = runtime.universe_snapshot_inputs(P, U).unwrap();
    let check = |snapshot: &UniverseSnapshot, rate: f64| {
        let preview = snapshot.preview();
        assert_eq!(load(snapshot.solve().unwrap()), 1. / rate);
        assert_eq!(output(snapshot, "normal"), rate);
        assert_eq!(preview, snapshot.clone().preview());
    };
    assert_eq!(load(runtime.solve_universe(P, U).unwrap()), 0.5);
    check(&original, 2.);
    for id in [U, UniverseId(9)] {
        let mut other = setup_with(|_, raw| raw["projects"][0]["universes"][0]["id"] = json!(id));
        assert!(!original.current(&other));
        boost(&mut other, AnalysisScope::Universe(id));
        let snapshot = other.universe_snapshot_inputs(P, id).unwrap();
        assert_eq!(snapshot.frame().id, id);
        assert_eq!(load(other.solve_universe(P, id).unwrap()), 0.25);
        check(&snapshot, 4.);
        check(&original, 2.);
    }
    assert!(original.current(&runtime));
}

#[test]
fn a_scope_owns_its_research_even_for_target_only_jobs_and_late_replay() {
    // Both frames have identical revision, project, prototype and epoch. Only
    // the universe can research the technology that doubles output. A foreign
    // reachability set used to produce the *other* load with all stamps intact.
    let tech = metatorio_core::Accessible::Tech("double".into());
    let mut rt = setup_with(|dump, raw| {
        dump["technology"]["double"] = json!({"enabled":true, "prerequisites":[],
            "unit":{"count":1, "time":1, "ingredients":[]},
            "effects":[{"type":"change-recipe-productivity","recipe":"part","change":1.0}]
        });
        let p = &mut raw["projects"][0];
        p["settings"] = json!({"milestones":[{"node":tech, "unlocked":false}]});
        p["factories"][0]["overrides"] = json!([]);
        p["universes"][0]["overrides"] = json!([{"field":"all_accessible","value":true}]);
    });
    let factory = rt.solve_snapshot_inputs(P, F).unwrap();
    let universe = rt.universe_snapshot_inputs(P, U).unwrap();
    assert_eq!(factory.revision, universe.revision);
    assert_eq!(factory.accessibility_epoch, universe.accessibility_epoch);
    assert_eq!(factory.context_generation, universe.context_generation);
    let amount = |result: metatorio_runtime::SolveResult| {
        let SolveStatus::Solved { mechanics, .. } = result.status else {
            panic!("factory failed")
        };
        mechanics[0].amount
    };

    let (solution, game) = factory.solve_with_environment().unwrap();
    assert_eq!(amount(solution), 1.);
    assert!(!game.recipe_productivity.contains_key("part"));
    assert_eq!(load(universe.solve().unwrap()), 0.5);
    assert_eq!(output(&universe, "normal"), 2.);
    assert!(factory.has_cached_accessibility() && universe.has_cached_accessibility());
    assert!(!factory.resolve_accessibility().is_accessible(&tech));
    assert!(universe.resolve_accessibility().is_accessible(&tech));
    assert!(rt.cache_accessibility_if_current(&factory));
    assert!(rt.cache_accessibility_if_current(&universe));

    // Retain jobs built against the two prepared matrices, then swap the
    // scopes' settings. The replacement jobs must recheck production rules.
    let local_job = rt.factory_calculation(P, F).unwrap().resolve().unwrap();
    let remote_job = rt.universe_calculation(P, U).unwrap().resolve().unwrap();
    assert!(local_job.has_cached_accessibility() && remote_job.has_cached_accessibility());
    for (scope, all) in [
        (AnalysisScope::Factory(F), true),
        (AnalysisScope::Universe(U), false),
    ] {
        local(
            &mut rt,
            scope,
            SettingAction::replace::<fields::AllAccessible>(all),
        );
    }
    assert_eq!(amount(rt.solve_factory(P, F).unwrap()), 0.5);
    assert_eq!(load(rt.solve_universe(P, U).unwrap()), 1.);
    let late_local = local_job.solve().unwrap();
    let late_remote = remote_job.solve().unwrap();
    assert_eq!(late_local.revision, factory.revision);
    assert_eq!(late_remote.revision, universe.revision);
    assert_eq!(amount(late_local), 1.);
    assert_eq!(load(late_remote), 0.5);
    assert!(!rt.cache_accessibility_if_current(&local_job));
    assert!(!rt.cache_accessibility_if_current(&remote_job));
    assert_eq!(
        amount(metatorio_runtime::solve_snapshot(&factory).unwrap()),
        1.
    );
    assert_eq!(load(universe.solve().unwrap()), 0.5);
}

#[test]
fn cancelled_cold_jobs_never_build_a_reachability_graph() {
    let rt = setup();
    let factory = rt.solve_snapshot_inputs(P, F).unwrap();
    let universe = rt.universe_snapshot_inputs(P, U).unwrap();
    let local = rt.factory_calculation(P, F).unwrap().resolve().unwrap();
    let remote = rt.universe_calculation(P, U).unwrap().resolve().unwrap();
    assert!(!factory.graph.is_initialized());
    let token = metatorio_tasks::CancellationToken::default();
    token.cancel();
    token.scope(|| {
        assert!(metatorio_runtime::solve_snapshot(&factory).is_err());
        assert!(factory.solve_with_environment().is_err());
        assert!(universe.solve().unwrap_err().contains("取消"));
        assert!(local.solve().is_err());
        assert!(remote.solve().unwrap_err().contains("取消"));
    });
    assert!(!factory.graph.is_initialized());
    assert!(!factory.has_cached_accessibility() && !universe.has_cached_accessibility());
    assert!(!local.has_cached_accessibility() && !remote.has_cached_accessibility());
    let clone = local.clone();
    assert!(local.solve().is_ok());
    assert!(clone.has_cached_accessibility());
    assert!(std::ptr::eq(
        local.resolve_accessibility().accessible(),
        clone.resolve_accessibility().accessible()
    ));
}

#[test]
fn factory_graph_does_not_invent_an_external_source_for_local_productivity() {
    let mut runtime = setup();
    let original = runtime.solve_snapshot_inputs(P, F).unwrap();
    boost(&mut runtime, AnalysisScope::Factory(F));
    assert!(!original.current(&runtime));
    let changed = runtime.solve_snapshot_inputs(P, F).unwrap();
    for (snap, expected) in [(&original, 0.5), (&changed, 0.25)] {
        let (solved, game) = snap.solve_with_environment().unwrap();
        let SolveStatus::Solved { mechanics, .. } = &solved.status else {
            panic!("{solved:?}")
        };
        assert_eq!(mechanics[0].amount, expected);
        let graph = extract_factory_graph(snap, &solved, &game, 45.).unwrap();
        assert_eq!(graph.edges.len(), 1, "{:?}", graph.edges);
        assert_eq!(graph.edges[0].rate, 1.);
        assert_eq!(
            graph.nodes[graph.edges[0].from].mechanic_id,
            Some(snap.frame().mechanics[0].id)
        );
    }
}

#[test]
fn snapshot_quality_uses_its_own_rows_and_only_shared_siblings() {
    let mut r = setup_with(|_, raw| {
        let u = &mut raw["projects"][0]["universes"][0];
        u["overrides"] = json!([]);
        u["mechanics"][0]["mechanic"]["mechanic"]["module_config"] =
            json!({"modules":[IdWithQuality::from("upgrade")]});
    });
    let rare = DualVar::Item(IdWithQuality::new("part", "rare"));
    let local_target = AppMessage::Universe {
        project: P,
        universe: U,
        action: UniverseAction::Table(TableAction::Target(TargetAction::SetFlow {
            target: TargetId(31),
            flow: LocatedDualVar::new(Location::Space, rare.clone()),
        })),
    };
    let current = |r: &Runtime| r.universe_snapshot_inputs(P, U).unwrap();
    r.dispatch(local_target.clone()).unwrap();
    let previous = current(&r);
    r.undo().unwrap();
    // The rare target belongs to the previous frame, not to this one.
    assert_eq!(output(&previous, "rare"), 0.25);
    assert_eq!(output(&current(&r), "rare"), 0.);
    r.dispatch(AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Table(TableAction::Target(TargetAction::SetFlow {
            target: TargetId(21),
            flow: rare,
        })),
    })
    .unwrap();
    assert_eq!(output(&current(&r), "rare"), 0.25);
    local(
        &mut r,
        AnalysisScope::Universe(U),
        SettingAction::replace::<fields::QualityLimit>(None),
    );
    assert_eq!(output(&current(&r), "rare"), 0.);
    r.dispatch(local_target).unwrap();
    assert_eq!(output(&current(&r), "rare"), 0.25);
}

#[cfg(feature = "highs")]
#[test]
fn public_column_generation_uses_the_captured_scopes_reachability() {
    use metatorio_core::Accessible;
    use metatorio_runtime::column_gen::solve_universe_autoplan_column_gen;
    // No external Accessibility can bypass the bound graph. Use an enabled
    // recipe blocked by a milestone. An orphan with enabled=false cannot
    // become usable even with all_accessible, as it has no live grant.
    let recipe = Accessible::Recipe("part".into());
    let check = |snapshot: &UniverseSnapshot, all: bool, cost: f64| {
        assert_eq!(snapshot.selected.settings.all_accessible, all);
        assert_eq!(snapshot.resolve_accessibility().is_accessible(&recipe), all);
        let plan = solve_universe_autoplan_column_gen(snapshot, |_, _| {});
        if all {
            assert_eq!(plan.unwrap().1, cost);
        } else {
            assert!(plan.is_err());
        }
    };
    for (inherited, bonus) in [(false, true), (true, false), (true, true)] {
        let mut runtime = setup_with(|_, raw| {
            raw["projects"][0]["settings"] = json!({
                "all_accessible":inherited,
                "milestones":[{"node":recipe,"unlocked":false}]
            });
            let u = &mut raw["projects"][0]["universes"][0];
            u["mechanics"] = json!([]);
            if !bonus {
                u["overrides"] = json!([]);
            }
        });
        let cost = if bonus { 0.5 } else { 1. };
        let before = runtime.universe_snapshot_inputs(P, U).unwrap();
        check(&before, inherited, cost);
        local(
            &mut runtime,
            AnalysisScope::Universe(U),
            SettingAction::replace::<fields::AllAccessible>(!inherited),
        );
        check(
            &runtime.universe_snapshot_inputs(P, U).unwrap(),
            !inherited,
            cost,
        );
        check(&before, inherited, cost);
    }
}

#[cfg(feature = "highs")]
#[test]
fn universe_pricing_and_full_search_do_not_reinterpret_snapshot_overrides() {
    use metatorio_runtime::column_gen::solve_universe_autoplan_column_gen;

    let mut runtime = setup_with(|dump, raw| {
        raw["projects"][0]["settings"] = json!({"all_accessible": true});
        dump["recipe"]["alternate"] = json!({
            "category":"test", "enabled":true, "energy_required":0.4, "ingredients":[],
            "results":[{"type":"item","name":"part","amount":1}]
        });
    });
    PlanMode::Physical.install(&mut runtime);
    let physical = runtime.universe_snapshot_inputs(P, U).unwrap();
    PlanMode::Optimized.install(&mut runtime);
    let snap = runtime.universe_snapshot_inputs(P, U).unwrap();
    assert_eq!(
        snap.selected.settings.solver,
        metatorio_runtime::LpSolver::Highs
    );
    let recipe = |selected: &[LocatedMechanic]| {
        let [LocatedMechanic::Local(local)] = selected else {
            panic!("expected one machine: {selected:?}");
        };
        let Mechanic::Recipe(row) = &local.mechanic else {
            panic!("expected a recipe: {local:?}");
        };
        row.recipe.id.clone()
    };

    // The original 1 second cycle produces two units (+100%). An alternate
    // machine at 0.4 seconds per unit beats its cost of 0.5 per unit.
    assert_eq!(load(runtime.solve_universe(P, U).unwrap()), 0.5);
    let check = |priced: &metatorio_runtime::solve::UniverseSnapshot,
                 physical: &metatorio_runtime::solve::UniverseSnapshot| {
        let priced = priced.plan(|_| {}).unwrap().0;
        let physical = physical.plan(|_| {}).unwrap().0;
        assert_eq!(recipe(&physical), "alternate");
        assert_eq!(priced, physical);
    };
    assert!(snap.current(&runtime));
    check(&snap, &physical);

    // A new World edit invalidates publication without reinterpreting the
    // effective settings held by either captured planning provider.
    boost(&mut runtime, AnalysisScope::Universe(U));
    assert!(!snap.current(&runtime));
    check(&snap, &physical);
    assert_eq!(load(snap.solve().unwrap()), 0.5);
    let part = DualVar::Item(IdWithQuality::from("part"));
    let preview = snap.preview();
    assert_eq!(
        preview.mechanics[0]
            .flows
            .iter()
            .find(|f| f.flow.flow == part)
            .unwrap()
            .amount,
        2.
    );

    // A new capture sees a cheaper recipe: four units per second at 0.25 each.
    let current = runtime.universe_snapshot_inputs(P, U).unwrap();
    let (planned, cost, _) = solve_universe_autoplan_column_gen(&current, |_, _| {}).unwrap();
    assert_eq!(recipe(&planned), "part");
    assert_eq!(cost, 0.25);
    assert_eq!(output(&current, "normal"), 4.);
    assert_eq!(load(runtime.solve_universe(P, U).unwrap()), 0.25);

    runtime.undo().unwrap();
    assert!(!current.current(&runtime));
    let committed = runtime.auto_plan_universe(P, U).unwrap();
    assert!((load(committed) - 0.4).abs() < 1e-8);
}

#[test]
fn universe_preview_reuses_only_the_matching_planets_solar_environment() {
    use metatorio_core::{LocalLocatedMechanic, Location, SolarMechanic};
    let runtime = setup_with(|dump, raw| {
        dump["planet"] = json!({
            "home":{"surface_properties":{"solar-power":100,"day-night-cycle":25200}},
            "dim":{"surface_properties":{"solar-power":20,"day-night-cycle":10800}}
        });
        dump["solar-panel"] = json!({"panel":{"production":"60kW"}});
        dump["accumulator"] = json!({
            "storage":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}}
        });
        let sites = [
            Location::planet("home"),
            Location::Space,
            Location::planet("dim"),
            Location::planet("home"),
        ];
        let rows = sites
            .into_iter()
            .enumerate()
            .map(|(index, location)| {
                let mechanic = LocatedMechanic::Local(LocalLocatedMechanic {
                    location,
                    mechanic: Mechanic::Solar(SolarMechanic {
                        solar_panel: IdWithQuality::from("panel"),
                        accumulator: IdWithQuality::from("storage"),
                    }),
                });
                json!({"id": 100 + index, "enabled":true, "mechanic":mechanic})
            })
            .collect();
        raw["projects"][0]["universes"][0]["mechanics"] = serde_json::Value::Array(rows);
    });
    let snap = runtime.universe_snapshot_inputs(P, U).unwrap();
    let preview = snap.preview();
    assert_eq!(preview.mechanics.len(), 4);
    for (row, expected) in preview
        .mechanics
        .iter()
        .zip([42_000., 60_000., 8_400., 42_000.])
    {
        let power = row
            .flows
            .iter()
            .find(|f| f.flow.flow == DualVar::Electricity)
            .unwrap();
        assert!((power.amount - expected).abs() < 1e-8, "{row:?}");
        let balance = row.solar_balance.as_ref().unwrap();
        assert_eq!(balance.average_power, power.amount);
    }
}
