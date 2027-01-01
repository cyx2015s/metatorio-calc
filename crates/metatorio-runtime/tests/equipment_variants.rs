//! Two independent candidate extensions, consumed through public registration
//! and a real World. No access to the pricing group's private representation.
#![cfg(feature = "highs")]

use metatorio_core::Resource;
use metatorio_core::mechanic::MechanicKind;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId, RuntimeError, TargetId,
};
use metatorio_factorio_project::{AppDocument, FactoryDocument, Milestone, ProjectDocument};
use metatorio_solver::LpSolver;
#[path = "support/planner.rs"]
mod planner;

use ecs_app::App;
use metatorio_core::{DualVar, LocalActivity, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_candidates::equipment::{Equipment, Variants};
use metatorio_factorio_engine::PlanMethod;
use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult};
use metatorio_factorio_engine::column_gen::{Algorithm, Decision, Pricing, Round, Scan};
use metatorio_games::{Capability, Games, Preference, Provider};
use metatorio_runtime::solve::factory_candidates;
use metatorio_runtime::*;
use planner::PlanMode;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

fn prototypes() -> serde_json::Value {
    json!({
        "planet":{"home":{"surface_properties":{"solar-power":100,"day-night-cycle":25200}}},
        "quality":{
            "normal":{"level":0,"next":"rare"},
            "rare":{"level":2,"default_multiplier":1.5,"accumulator_capacity_multiplier":3,
                "crafting_machine_speed_multiplier":2,"crafting_machine_module_slots_bonus":1}
        },
        "item":{"plate":{"stack_size":20}},
        "module":{"speed":{"stack_size":50,"tier":1,"category":"boost","effect":{"speed":1}}},
        "assembling-machine":{
            "press":{"crafting_speed":1,"crafting_categories":["stamping"],
                "module_slots":1,"quality_affects_module_slots":true,
                "allowed_effects":["speed"],"allowed_module_categories":["boost"],
                "energy_source":{"type":"void"},"collision_box":[[0,0],[1,1]]},
            // Even with no compatible recipe, this inlet triggers thermal
            // grade discovery before the final candidate pass.
            "heater":{"crafting_speed":1,"crafting_categories":["other"],
                "energy_usage":"1kW","energy_source":{
                    "type":"fluid","fluid_box":{"filter":"steam"},"scale_fluid_usage":true}}
        },
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}},
        "recipe":{"stamp":{"enabled":true,"category":"stamping","energy_required":1,
            "ingredients":[],"results":[{"type":"item","name":"plate","amount":1}]}},
        "solar-panel":{"panel":{"production":"60kW","collision_box":[[0,0],[3,3]]}},
        "accumulator":{"cell":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"},
            "collision_box":[[0,0],[2,2]]}}
    })
}

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&prototypes()).unwrap()
}

fn project() -> ProjectDocument {
    let mut f = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    let mut u = FactoryDocument {
        discover_sites: true,
        id: U,
        strict_source: true,
        ..Default::default()
    };
    f.settings.planet = Some("home".into());
    for (i, flow, amount) in [
        (4, DualVar::item("plate".into()), 12.),
        (5, DualVar::electricity(), 63_000.),
    ] {
        f.targets.push(FlowTarget {
            id: TargetId(i),
            flow: flow.clone().into(),
            amount,
        });
        u.targets.push(FlowTarget {
            id: TargetId(i + 2),
            flow: Resource::new(Location::planet("home"), flow),
            amount,
        });
    }
    let mut p = ProjectDocument {
        scopes: vec![f, u],
        id: P,
        context_id: Some("press".into()),
        ..Default::default()
    };
    p.settings.all_accessible = true;
    p.settings.solver = LpSolver::Highs;
    p.settings.quality_limit = Some("rare".into());
    p.settings.major_quality = "normal".into();
    p.planning.alternative_count = Some(1);
    p.planning.enumerate_modules = vec!["speed".into()];
    p.planning.preserve_existing_mechanics = false;
    p
}

fn runtime(games: Games) -> Runtime {
    setup(games, project(), catalog())
}

fn setup(games: Games, p: ProjectDocument, store: PrototypeStore) -> Runtime {
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("press".into(), store).unwrap();
    rt.install_games(games).unwrap();
    rt
}

// The stock grade has zero slots. An empty press consumes and returns 1
// unit of 165°C steam. Only the contributed grade can load a productivity
// module. At 2 crafts/s this produces 1 net unit/s, enough for one heater.
fn thermal(games: Games, blocked: bool) -> Runtime {
    use metatorio_core::{IdWithQuality, RecipeMechanic};
    let mut data = prototypes();
    data["assembling-machine"]["press"]["module_slots"] = json!(0);
    data["assembling-machine"]["press"]["allowed_effects"] = json!(["productivity"]);
    data["assembling-machine"]["press"]["fluid_boxes"] = json!([
        {"production_type":"input"},{"production_type":"output"}
    ]);
    data["module"]["boost"] = json!({
        "stack_size":50,"tier":1,"category":"boost","effect":{"productivity":0.5}
    });
    data["recipe"]["finish"] = data["recipe"]["stamp"].clone();
    data["recipe"]["finish"]["category"] = json!("other");
    let steam = json!([{"type":"fluid","name":"steam","amount":1,"temperature":165}]);
    data["recipe"]["stamp"] = json!({
        "category":"stamping","enabled":true,"energy_required":1,
        "ingredients":steam, "results":steam,
        "allow_productivity":true, "maximum_productivity":1
    });
    data["assembling-machine"]["heater"] = json!({
        "crafting_speed":1,"crafting_categories":["other"],
        "collision_box":[[0,0],[1,1]],"energy_usage":"150kW",
        "energy_source":{"type":"fluid","fluid_box":{"filter":"steam"},
            "scale_fluid_usage":true,"minimum_input_temperature":120,"maximum_input_temperature":300}
    });
    let mut p = project();
    let (local, universe) = crate::planner::paired(&mut p);
    local.targets.truncate(1);
    local.targets[0].amount = 1.;
    universe.targets.truncate(1);
    universe.targets[0].amount = 1.;
    p.planning.enumerate_modules = vec!["boost".into()];
    p.planning.preserve_existing_mechanics = true;
    // A disabled default should not suppress the contributed grade.
    // Conversely, a disabled contributor load must not license a fuel.
    for (i, q) in ["normal", "rare"].into_iter().enumerate() {
        if i == 1 && !blocked {
            continue;
        }
        let mut press = RecipeMechanic {
            recipe: "stamp".into(),
            machine: IdWithQuality::new("press", q),
            ..Default::default()
        };
        if i == 1 {
            press.module_config.modules.push("boost".into());
        }
        p.factories_mut()
            .next()
            .unwrap()
            .mechanics
            .push(ProductionEntry {
                id: MechanicId(10 + i as u64),
                enabled: false,
                mechanic: LocalActivity::recipe(press).into(),
            });
    }
    setup(games, p, PrototypeStore::load(&data).unwrap())
}

#[test]
fn only_the_contributed_loaded_grade_unlocks_the_thermal_consumer() {
    use metatorio_core::Fuel;
    let inlet = Fuel::Fluid {
        fluid: "steam".into(),
        temperature: Some(165.into()),
    };
    let check_inlet = |rt: &Runtime| {
        factory_candidates(&rt.factory_snapshot(P, F).unwrap())
            .unwrap()
            .iter()
            .any(|row| {
                let r = row.components().references();
                r.recipe.is_some() && r.machine.unwrap().id == "heater" && r.fuel == Some(&inlet)
            })
    };
    assert!(!check_inlet(&thermal(factorio::bundled(), false)));
    assert!(!check_inlet(&thermal(installed(&Arc::default()), true)));
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let witness = Arc::new(Witness::default());
        let mut rt = thermal(installed(&witness), false);
        mode.install(&mut rt);
        assert!(check_inlet(&rt));
        assert_eq!(witness.home_presses.load(Ordering::SeqCst), 1);
        let factory = rt.auto_plan(P, F).unwrap();
        assert!(
            matches!(factory.status,SolveStatus::Solved {cost,..} if cost==2.),
            "{factory:?}"
        );
        let universe = rt.auto_plan(P, U).unwrap();
        assert!(
            matches!(universe.status,SolveStatus::Solved {cost,..} if cost==2.),
            "{universe:?}"
        );
        assert_eq!(witness.home_presses.load(Ordering::SeqCst), 3);
        for scope in [F, U] {
            let live = rt.state().read_scope(P, scope).unwrap();
            assert!(
                live.rows()
                    .any(|r| { r.content.references().fuel == Some(&inlet) })
            );
            assert!(live.rows().filter(|r| r.enabled).any(|r| {
                let m = r.content;
                m.machine
                    .is_some_and(|device| device.id == "press" && device.quality == "rare")
                    && m.modules.unwrap().modules.len() == 1
            }));
        }
    }
}

fn provider(
    id: &str,
    generate: impl Fn(Equipment<'_>) -> Result<Vec<String>, String> + Send + Sync + 'static,
) -> Provider {
    Provider::new::<Variants>(id, id, id, Arc::new(generate))
}

#[derive(Default)]
struct Witness {
    home_presses: AtomicUsize,
    cells: AtomicUsize,
    priced_full_rare_press: AtomicUsize,
}

impl Algorithm for Witness {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        let mut improvements = Vec::new();
        for i in 0..round.family_count() {
            round.scan(i, Scan::Expanded, |offer| {
                let row = offer.mechanic();
                let r = row.components();
                if r.kind == MechanicKind::Recipe
                    && r.machine.unwrap().quality == "rare"
                    && r.modules.unwrap().modules.len() == 2
                {
                    self.priced_full_rare_press.fetch_add(1, Ordering::SeqCst);
                }
                improvements.push(offer);
            })?;
        }
        Ok(if improvements.is_empty() {
            Decision::NoImprovement
        } else {
            Decision::Admit(improvements)
        })
    }
}

fn installed(witness: &Arc<Witness>) -> Games {
    let mut app = App::new().add(factorio::install);
    let presses = witness.clone();
    app.provide::<Provider>(provider("tooling", move |request| {
        if request.operation.name == "stamp" && request.options.planet.as_deref() == Some("home") {
            presses.home_presses.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.device.name, "press");
            assert_eq!(request.qualities, ["normal", "rare"]);
            return Ok(vec!["rare".into(), "normal".into()]);
        }
        Ok(Vec::new())
    }));
    let cells = witness.clone();
    app.provide::<Provider>(provider("storage", move |request| {
        if request.operation.name == "panel" {
            cells.cells.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.device.name, "cell");
            assert!(!request.context.game.solar_continuous_daylight);
            return Ok(vec!["rare".into(), "rare".into()]);
        }
        Ok(Vec::new())
    }));
    app.provide::<Provider>(Provider::new::<Pricing>(
        "audit",
        "audit",
        "audit",
        witness.clone(),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            Pricing::GAME,
            Pricing::ID,
            Preference::Provider("audit".into()),
        )
        .unwrap();
    games
}

// 12/s needs two rare 1x1 presses, each running at 2 * (1 + 2) crafts/s.
// One 3x3 rare panel averages 0.7 * 90kW. During a 420s cycle it must
// store 0.168 * 90kW * 420s, using 2x2 cells with 3 * 5MJ capacity.
const EXPECTED: f64 = 2. + 9. + 4. * (0.168 * 90_000. * 420.) / 15_000_000.;

fn close(cost: f64) {
    assert!((cost - EXPECTED).abs() < 1e-8, "{cost} != {EXPECTED}");
}

fn check_world(rt: &Runtime) {
    for scope in [F, U] {
        let live = rt.state().read_scope(P, scope).unwrap();
        assert_eq!(live.len(), 2);
        for row in live.rows() {
            assert!(row.enabled);
            let local = row.content;
            let device = local.machine.unwrap();
            assert_eq!(device.quality, "rare");
            match device.id.as_str() {
                "press" => assert_eq!(local.modules.unwrap().modules.len(), 2),
                "panel" => assert_eq!(local.accumulator.unwrap().quality, "rare"),
                other => panic!("unexpected device {other}"),
            }
        }
    }
}

#[test]
fn locked_primary_grade_leaves_only_the_contributed_press_and_storage() {
    use metatorio_core::Accessible;
    let mut data = prototypes();
    data["technology"]["permit"] = json!({
        "effects":[{"type":"unlock-quality","quality":"rare"}]
    });
    let mut p = project();
    p.settings.all_accessible = false;
    p.settings.major_quality = "rare".into();
    p.planning.enumerate_modules.clear();
    p.settings.milestones = [
        Accessible::planet("home".into()),
        Accessible::recipe("stamp".into()),
        Accessible::entity("press".into()),
        Accessible::entity("panel".into()),
        Accessible::entity("cell".into()),
        Accessible::technology("permit".into()),
    ]
    .into_iter()
    .map(|node| Milestone {
        unlocked: node
            .name_in(metatorio_data::store::PrototypeGroup::Technology)
            .is_none(),
        node,
    })
    .collect();
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(provider("stock", |request| {
        assert_eq!(request.qualities, ["normal"]);
        Ok(vec!["normal".into()])
    }));
    let games = app.try_finish(Games::assemble).unwrap();
    // 12 bare presses, 1.5 normal panels and 1.5 panels' worth of 5 MJ cells.
    let expected = 12. + 1.5 * (9. + 4. * (0.168 * 60_000. * 420.) / 5_000_000.);
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = setup(
            games.clone(),
            p.clone(),
            PrototypeStore::load(&data).unwrap(),
        );
        mode.install(&mut rt);
        let factory = rt.auto_plan(P, F).unwrap();
        assert!(
            matches!(factory.status, SolveStatus::Solved { cost, .. } if (cost - expected).abs() < 1e-8),
            "{factory:?}"
        );
        let universe = rt.auto_plan(P, U).unwrap();
        assert!(
            matches!(universe.status, SolveStatus::Solved { cost, .. } if (cost - expected).abs() < 1e-8),
            "{universe:?}"
        );
        for scope in [F, U] {
            let live = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(live.len(), 2);
            for row in live.rows() {
                let local = row.content;
                assert_eq!(local.machine.unwrap().quality, "normal");
                if let Some(cell) = local.accumulator {
                    assert_eq!(cell.quality, "normal");
                }
            }
        }
    }
}

#[test]
fn fixed_and_delayed_contributions_reach_both_plans_and_survive_without_the_plugins() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let witness = Arc::<Witness>::default();
        let mut rt = runtime(installed(&witness));
        mode.install(&mut rt);
        let factory = rt.auto_plan(P, F).unwrap().into_result();
        let SolveStatus::Solved { cost, .. } = factory.status else {
            panic!("{:?}", factory.status)
        };
        close(cost);
        let universe = rt.auto_plan(P, U).unwrap().into_result();
        let SolveStatus::Solved { cost, .. } = universe.status else {
            panic!("{:?}", universe.status)
        };
        close(cost);
        for report in [factory.report, universe.report] {
            let plan = report.plan.unwrap();
            close(plan.objective);
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(plan.method,PlanMethod::ColumnGeneration{pricing,added_columns,..} if pricing=="audit" && added_columns>0)
                ),
            }
        }
        assert_eq!(witness.home_presses.load(Ordering::SeqCst), 2);
        assert_eq!(witness.cells.load(Ordering::SeqCst), 2);
        assert_eq!(
            witness.priced_full_rare_press.load(Ordering::SeqCst) > 0,
            mode == PlanMode::Optimized
        );
        check_world(&rt);
        rt.undo().unwrap();
        assert!(rt.state().read_scope(P, U).unwrap().is_empty());
        rt.redo().unwrap();
        check_world(&rt);
        let saved = serde_json::to_vec(&rt.document_for_save(P).unwrap()).unwrap();
        let mut reopened = Runtime::from_document(serde_json::from_slice(&saved).unwrap()).unwrap();
        reopened.install_context("press".into(), catalog()).unwrap();
        check_world(&reopened);
        let SolveStatus::Solved { cost, .. } = reopened.solve(P, F).unwrap().status else {
            panic!()
        };
        close(cost);
        let SolveStatus::Solved { cost, .. } = reopened.solve(P, U).unwrap().status else {
            panic!()
        };
        close(cost);
        for scope in [F, U] {
            let snapshot = rt.factory_snapshot(P, scope).unwrap();
            for (candidates, query) in [
                (true, AnalysisQuery::RecipeLoss),
                (false, AnalysisQuery::RecipeQuotes),
            ] {
                let report = snapshot.analyze(candidates, &query, |_, _| {}).unwrap();
                let AnalysisResult::RecipeLoss(result) = report.result else {
                    panic!()
                };
                close(result.cost);
                assert!(result.recipes.iter().any(|r| r.machine.quality == "rare"));
            }
        }
    }
}

#[test]
fn choices_are_pinned_to_the_job_and_duplicate_equipment_does_not_multiply_columns() {
    let initial = installed(&Arc::default());
    let mut rt = runtime(initial.clone());
    let snapshot = rt.factory_snapshot(P, F).unwrap();
    let count = |rows: Vec<metatorio_core::PlanColumn>| {
        let count_kind = |kind| {
            rows.iter()
                .map(|m| m.components())
                .filter(|m| m.kind == kind)
                .count()
        };
        (
            count_kind(MechanicKind::Recipe),
            count_kind(MechanicKind::Solar),
        )
    };
    for (preference, expected) in [
        (Preference::Provider("tooling".into()), (5, 2)),
        (Preference::Provider("storage".into()), (2, 4)),
        (Preference::Disabled, (2, 2)),
    ] {
        let mut games = initial.clone();
        games
            .set_preference(Variants::GAME, Variants::ID, preference)
            .unwrap();
        rt.install_games(games).unwrap();
        assert_eq!(
            count(factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap()),
            expected
        );
        assert_eq!(count(factory_candidates(&snapshot).unwrap()), (5, 4));
    }
}

#[test]
fn invalid_or_failed_contributions_abort_without_fallback_or_partial_publication() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for (operation, bad) in [("panel", "mythic"), ("stamp", "unavailable")] {
            let mut extension = App::new();
            extension.provide::<Provider>(provider("fault", move |r| {
                if r.operation.name != operation {
                    return Ok(Vec::new());
                }
                if operation == "stamp" {
                    Err(bad.into())
                } else {
                    Ok(vec!["rare".into(), bad.into()])
                }
            }));
            let games = extension
                .try_finish(|slots| installed(&Arc::default()).extend(slots))
                .unwrap();
            let mut rt = runtime(games);
            mode.install(&mut rt);
            let revision = rt.state().revision();
            for error in [
                rt.auto_plan(P, F).unwrap_err().to_string(),
                rt.auto_plan(P, U).unwrap_err().to_string(),
            ] {
                for needle in [operation, bad, "fault"] {
                    assert!(error.contains(needle), "{error}");
                }
            }
            assert_eq!(rt.state().revision(), revision);
        }
    }
}

#[test]
fn an_independent_shortlist_can_rank_actual_grades_but_not_displace_a_pin() {
    use metatorio_factorio_candidates::equipment::{Candidates, Generator, Machine, Request};
    struct PreferRare;
    impl Generator for PreferRare {
        fn generate(&self, request: Request<'_>, devices: &mut [Machine<'_>]) {
            devices.sort_by_key(|m| !request.grades(m).any(|q| q == "rare"));
        }
    }
    let mut extension = App::new().add(factorio::install);
    extension.provide::<Provider>(Provider::new::<Candidates>(
        "by-grade",
        "by-grade",
        "by-grade",
        Arc::new(PreferRare),
    ));
    extension.provide::<Provider>(provider("extra", |pair| {
        Ok(if pair.device.name == "press" {
            vec!["rare".into()]
        } else {
            Vec::new()
        })
    }));
    let mut games = extension.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            Candidates::GAME,
            Candidates::ID,
            Preference::Provider("by-grade".into()),
        )
        .unwrap();
    let mut data = prototypes();
    data["assembling-machine"]["faster"] = data["assembling-machine"]["press"].clone();
    data["assembling-machine"]["faster"]["crafting_speed"] = json!(10);
    let search = |p| {
        let rt = setup(games.clone(), p, PrototypeStore::load(&data).unwrap());
        factory_candidates(&rt.factory_snapshot(P, F).unwrap())
    };
    for (pinned, expected) in [(None, "press"), (Some("faster"), "faster")] {
        let mut p = project();
        if let Some(name) = pinned {
            p.planning.machine_preferences.push(name.into());
        }
        let rows = search(p).unwrap();
        let machines = rows
            .iter()
            .filter(|m| m.components().kind == MechanicKind::Recipe)
            .map(|m| m.components().machine.unwrap())
            .collect::<Vec<_>>();
        assert_eq!(machines.len(), if pinned.is_some() { 2 } else { 5 });
        assert!(machines.iter().all(|m| m.id == expected));
    }
    let mut restricted = project();
    // Sandbox mode deliberately opens every grade. Turn it off and
    // unlock the operation and device independently of their quality.
    use metatorio_core::Accessible;
    restricted.settings.all_accessible = false;
    restricted.settings.milestones = [
        Accessible::planet("home".into()),
        Accessible::entity("press".into()),
        Accessible::recipe("stamp".into()),
    ]
    .into_iter()
    .map(|node| Milestone {
        node,
        unlocked: true,
    })
    .collect();
    restricted.settings.quality_limit = Some("normal".into());
    let error = search(restricted).unwrap_err().to_string();
    assert!(error.contains("rare") && error.contains("extra"), "{error}");
}

#[test]
fn cancellation_between_contributors_stops_the_bundle_and_keeps_the_world() {
    use metatorio_tasks::CancellationToken;
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let token = CancellationToken::default();
        let cancel = token.clone();
        let mut app = App::new().add(factorio::install);
        app.provide::<Provider>(provider("first", move |_| {
            cancel.cancel();
            Ok(vec!["rare".into()])
        }));
        app.provide::<Provider>(provider("later", |_| panic!("cancelled")));
        let mut rt = runtime(app.try_finish(Games::assemble).unwrap());
        mode.install(&mut rt);
        let revision = rt.state().revision();
        let error = token.scope(|| rt.auto_plan(P, F).unwrap_err());
        assert!(matches!(error, RuntimeError::SolveCancelled), "{error:?}");
        assert_eq!(rt.state().revision(), revision);
    }
}
