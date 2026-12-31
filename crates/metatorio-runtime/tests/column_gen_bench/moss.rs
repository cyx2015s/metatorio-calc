//! Py moss farms have a raw -100% speed effect, a -99.99% receiver floor
//! and 15/30/45/60 slots. With mk04 modules a full mk04 makes
//! 8 × (1/15) × (1 - 1 + 60 × 4) / 100 = 1.28 moss/s. The next best
//! machine makes 0.96/s, and a 24-module fill only makes 0.512/s.

use super::*;
use metatorio_core::{Accessible, LocalActivity};
use metatorio_data::store::PrototypeGroup;
use metatorio_runtime::analysis::{Budget, Indicator};
use metatorio_runtime::{MechanicKind, Milestone};
use serde_json::json;

const FARMS: [&str; 4] = [
    "moss-farm-mk01",
    "moss-farm-mk02",
    "moss-farm-mk03",
    "moss-farm-mk04",
];
const BEST: &str = FARMS[3];

fn project(store: &PrototypeStore, recipe: &str, second_module: bool) -> AppDocument {
    let mut doc = make_nauvis_project("moss", "normal", "normal", 1.28, vec![]);
    let p = &mut doc.projects[0];
    p.planning.alternative_count = Some(3);
    p.planning.enumerate_modules = vec!["moss-mk04".into()];
    if second_module {
        // Isolate the slot search from ranking by explicitly preferring mk04.
        p.planning.machine_preferences.push(BEST.into());
        p.planning.enumerate_modules.push("moss".into());
    }
    // Isolate this line by milestones, leaving the actual prototypes intact.
    p.settings.ignore_productivity = true;
    p.settings.all_accessible = false;
    for r in store.group(PrototypeGroup::Entity) {
        p.settings.milestones.push(Milestone {
            node: Accessible::Entity(r.name.clone()),
            unlocked: FARMS.contains(&r.name.as_str()),
        });
    }
    for r in store.group(PrototypeGroup::Recipe) {
        p.settings.milestones.push(Milestone {
            node: Accessible::Recipe(r.name.clone()),
            unlocked: r.name == recipe,
        });
    }
    let f = p.factories_mut().next().unwrap();
    let mut sources = vec![
        DualVar::Electricity,
        DualVar::Fluid {
            name: "carbon-dioxide".into(),
            temperature: [15.into(); 2],
        },
    ];
    if recipe == "Moss-1" {
        sources.push(DualVar::Fluid {
            name: "muddy-sludge".into(),
            temperature: [10.into(); 2],
        });
    }
    f.external_inputs = sources
        .into_iter()
        .enumerate()
        .map(|(i, flow)| ExternalInput {
            id: ExternalInputId(i as u64 + 10),
            flow,
            penalty: 0.,
        })
        .collect();
    f.budgets.push(Budget {
        metric: Indicator::Machines,
        max: Some(1.),
        min: None,
        penalty: None,
    });
    doc
}

fn check(store: PrototypeStore, recipe: &str, second_module: bool) {
    let doc = project(&store, recipe, second_module);
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context("bench".into(), store).unwrap();
    let initial = runtime.state().clone();
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        runtime.replace_workspace(initial.clone()).unwrap();
        mode.install(&mut runtime);
        let reply = runtime
            .auto_plan(ProjectId(1), FactoryId(2))
            .unwrap()
            .into_result();
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = reply.status
        else {
            panic!("{recipe}: {:?}", reply.status);
        };
        assert!((cost - 36.).abs() < 1e-8, "{recipe}: {cost}");
        let expected = vec![IdWithQuality::from("moss-mk04"); 60];
        let row = bench_factory(&runtime)
            .rows()
            .find(|row| {
                let m = row.local().unwrap();
                row.enabled
                    && m.kind == MechanicKind::Recipe
                    && m.recipe.unwrap().id == recipe
                    && m.machine.unwrap().id == BEST
                    && m.modules.unwrap().modules == expected
                    && m.modules.unwrap().beacons.is_empty()
            })
            .expect("one fully populated mk04");
        let units = mechanics
            .iter()
            .find(|x| x.mechanic == row.id)
            .unwrap()
            .amount;
        assert!((units - 1.).abs() < 1e-9, "{recipe}: {units}");

        // The machine preference limit is independent of physical slots.
        let notes = reply.report.planning_notices.join("\n");
        assert!(notes.contains("3/4") && notes.contains(FARMS[0]), "{notes}");
        assert_eq!(reply.report.planning_notices.len(), 1);
    }
}

fn moss_store() -> PrototypeStore {
    let farm = |slots, power: &str| {
        json!({
            "crafting_speed":1. / 15., "crafting_categories":["moss"], "module_slots":slots,
            "energy_usage":power,"energy_source":{"type":"electric"},
            "collision_box":[[-2.9,-2.9],[2.9,2.9]],
            "effect_receiver":{"base_effect":{"speed":-1},"speed_limits":{"low":-0.9999}},
            "allowed_effects":["speed","pollution"], "allowed_module_categories":["moss"],
            "fluid_boxes":[{"production_type":"input"}]
        })
    };
    PrototypeStore::load(&json!({
        "planet":{"nauvis":{}},
        "quality":{"normal":{"level":0}},
        "fluid":{"carbon-dioxide":{"default_temperature":15}},
        "module":{
            "moss":{"tier":1,"category":"moss","effect":{"speed":1,"pollution":1}},
            "moss-mk04":{"tier":4,"category":"moss","effect":{"speed":4,"pollution":1}}
        },
        "assembling-machine":{
            (FARMS[0]):farm(15,"100kW"), (FARMS[1]):farm(30,"2MW"),
            (FARMS[2]):farm(45,"3MW"), (BEST):farm(60,"4MW")
        },
        "recipe":{"grow":{"enabled":true,"category":"moss","energy_required":100,
            "ingredients":[{"type":"fluid","name":"carbon-dioxide","amount":100}],
            "results":[{"type":"item","name":"moss","amount":8}]}}
    }))
    .unwrap()
}

#[test]
fn moss_shortlist_and_full_fills_survive_the_machine_budget() {
    column_generation_session(|| {
        let store = moss_store();
        check(store.clone(), "grow", false);
        check(store, "grow", true);
    });
}

#[test]
fn a_power_cap_can_need_the_omitted_machine_and_a_preference_restores_it() {
    use metatorio_runtime::analysis::{AnalysisQuery, AnalysisResult};
    use metatorio_runtime::{AppMessage, PlanningAction, RuntimeError, SettingAction, settings};

    column_generation_session(|| {
        let store = moss_store();
        let mut doc = project(&store, "grow", false);
        let f = doc.projects[0].factories_mut().next().unwrap();
        f.targets[0].amount = 0.32;
        // mk01 uses 0.10333 MW for 0.32 moss/s. Even the best fill of any
        // higher tier uses at least 1.0333 MW for that same output.
        f.budgets[0].metric = Indicator::Power;
        f.budgets[0].max = Some(0.11);
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = Runtime::from_document(doc.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let prices = |rt: &Runtime| {
                rt.analysis_snapshot(ProjectId(1), FactoryId(2).into())
                    .unwrap()
                    .analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})
            };
            assert_infeasible_plan(&mut rt, ProjectId(1), FactoryId(2));
            let before = rt.state().checkpoint();
            assert!(matches!(prices(&rt), Err(RuntimeError::InvalidValue(_))));
            assert_eq!(rt.state().checkpoint(), before);

            for action in [
                SettingAction::replace::<settings::fields::AlternativeCount>(Some(1)),
                SettingAction::Planning(PlanningAction::AddMachinePreference {
                    machine: FARMS[0].into(),
                }),
            ] {
                rt.dispatch(AppMessage::Settings {
                    project: ProjectId(1),
                    target: None,
                    action,
                })
                .unwrap();
            }
            let analysis = prices(&rt).unwrap();
            let AnalysisResult::RecipeLoss(priced) = analysis.result else {
                panic!("expected candidate prices");
            };
            assert!((priced.cost - 36.).abs() < 1e-8);
            let used = priced
                .recipes
                .iter()
                .find(|r| (r.amount - 1.).abs() < 1e-8)
                .expect("a single full-load farm");
            assert_eq!(used.machine.id, FARMS[0]);
            assert_eq!(used.modules.modules.len(), 15);
            let reply = rt
                .auto_plan(ProjectId(1), FactoryId(2))
                .unwrap()
                .into_result();
            let SolveStatus::Solved {
                cost, mechanics, ..
            } = reply.status
            else {
                panic!("{mode:?}: {:?}", reply.status);
            };
            assert!((cost - priced.cost).abs() < 1e-8);
            // 100 kW plus the crafting machine's 1/30 idle drain, in MW.
            assert!((reply.report.budgets[0].value - 0.1 * 31. / 30.).abs() < 1e-8);
            let row = bench_factory(&rt)
                .rows()
                .find(|r| {
                    let fields = r.local().unwrap();
                    r.enabled
                        && fields.machine == Some(&used.machine)
                        && fields.modules == Some(&used.modules)
                })
                .unwrap();
            assert!(
                mechanics
                    .iter()
                    .any(|m| m.mechanic == row.id && (m.amount - used.amount).abs() < 1e-8)
            );
            assert_eq!(reply.report.planning_notices.len(), 1);
            assert_eq!(reply.report.planning_notices, analysis.planning_notices);
        }
    });
}

#[test]
fn shortlist_notes_cover_both_scopes_and_quotes_only_when_truncated() {
    use metatorio_core::{LocatedDualVar, Location};
    use metatorio_runtime::UniverseId;
    use metatorio_runtime::analysis::{AnalysisQuery, AnalysisScope};
    use metatorio_runtime::document::{LocatedTarget, UniverseDocument};

    column_generation_session(|| {
        let machine = |category: &str, speed| {
            json!({
                "crafting_categories":[category],"crafting_speed":speed,
                "energy_usage":"0W","energy_source":{"type":"void"}
            })
        };
        let recipe = |category: &str| {
            json!({
                "category":category, "enabled":true, "energy_required":1,
                "ingredients":[],"results":[{"type":"item","name":"sample","amount":1}]
            })
        };
        let store = PrototypeStore::load(&json!({
            "planet":{"nauvis":{}}, "item":{"sample":{"stack_size":50,"weight":1000}},
            "assembling-machine":{
                "fast-a":machine("a",2), "slow-a":machine("a",1),
                "fast-b":machine("b",2), "slow-b":machine("b",1)
            },
            "recipe":{"first":recipe("a"),"same-machines":recipe("a"),"another":recipe("b")}
        }))
        .unwrap();
        let mut doc = make_nauvis_project("sample", "normal", "normal", 1., vec![]);
        let p = &mut doc.projects[0];
        p.planning.enumerate_modules.clear();
        p.factories_mut().next().unwrap().external_inputs.clear();
        let sibling = UniverseDocument {
            id: UniverseId(3),
            strict_source: true,
            targets: vec![LocatedTarget {
                id: TargetId(2),
                flow: LocatedDualVar::new(
                    Location::planet("nauvis"),
                    DualVar::Item("sample".into()),
                ),
                amount: 1.,
            }],
            ..Default::default()
        };
        p.scopes.push(sibling.into());
        for count in [1, 2] {
            doc.projects[0].planning.alternative_count = Some(count);
            for mode in [PlanMode::Physical, PlanMode::Optimized] {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let local = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
                let located = rt.auto_plan(ProjectId(1), UniverseId(3)).unwrap();
                let notes = &local.report.planning_notices;
                assert_eq!(notes, &located.report.planning_notices);
                assert_eq!(notes.len(), usize::from(count == 1));
                if count == 1 {
                    for machine in ["slow-a", "slow-b"] {
                        assert_eq!(notes[0].matches(machine).count(), 1, "{notes:?}");
                    }
                    assert!(notes[0].contains("1/2"));
                }
                for scope in [
                    AnalysisScope::Factory(FactoryId(2)),
                    AnalysisScope::Universe(UniverseId(3)),
                ] {
                    let snap = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
                    let current = snap
                        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                        .unwrap();
                    assert!(current.planning_notices.is_empty());
                    assert!(
                        serde_json::to_value(&current)
                            .unwrap()
                            .get("planning_notices")
                            .is_none()
                    );
                    for (candidates, query) in [
                        (true, AnalysisQuery::RecipeLoss),
                        (false, AnalysisQuery::RecipeQuotes),
                    ] {
                        let report = snap.analyze(candidates, &query, |_, _| {}).unwrap();
                        assert_eq!(&report.planning_notices, notes);
                    }
                }
            }
        }
    });
}

#[test]
#[ignore = "requires the derived METATORIO_TURD_DUMPS from the real Py force captures"]
fn selected_py_moss_farms_keep_their_full_rate() {
    column_generation_session(|| {
        let dir = std::path::PathBuf::from(std::env::var_os("METATORIO_TURD_DUMPS").unwrap());
        for (case, recipe, second_module) in [
            ("path2", "Moss-1", true),
            ("path3", "Moss-1-without-sludge-for-real", false),
        ] {
            let bytes = std::fs::read(dir.join(format!("{case}.json"))).unwrap();
            let store = PrototypeStore::load(&serde_json::from_slice(&bytes).unwrap()).unwrap();
            assert_eq!(
                store
                    .scripted_beacon_module(BEST)
                    .map(|m| m.effect.pollution),
                if case == "path2" { Some(2.5) } else { None }
            );
            check(store, recipe, second_module);
        }
    });
}

/// Real four-tier enclosure. Keep only this line via the same milestone
/// settings as the moss test, retaining the actual recipe and all module IDs.
#[test]
#[ignore = "requires METATORIO_TURD_DUMPS including the current path2.json"]
fn two_hundred_physical_slots_allow_a_mix_after_disabling_the_fastest_fill() {
    use metatorio_runtime::{document::MechanicEntry, id::MechanicId};
    column_generation_session(|| {
        let store = kmauts_store();
        for disabled in [false, true] {
            // The -100% receiver offsets base speed. Each of 200 mk04 gives
            // +100%, mk03 gives +75%. One kmauts per 150s recipe, 0.068 speed.
            let speed = if disabled { 199.75 } else { 200. };
            let mut d = kmauts_demand(&store, speed * 0.068 / 150.);
            if disabled {
                let p = &mut d.projects[0];
                p.planning.preserve_existing_mechanics = true;
                p.factories_mut()
                    .next()
                    .unwrap()
                    .mechanics
                    .push(MechanicEntry {
                        id: MechanicId(99),
                        enabled: false,
                        mechanic: LocalActivity::recipe(metatorio_core::RecipeMechanic {
                            recipe: "kmauts-1".into(),
                            machine: HOST.into(),
                            fuel: None,
                            module_config: ModuleConfig {
                                modules: vec![IdWithQuality::from("kmauts-mk04"); 200],
                                beacons: vec![],
                            },
                        }),
                    });
            }
            let mut runtime = Runtime::from_document(d).unwrap();
            runtime
                .install_context("bench".into(), store.clone())
                .unwrap();
            let start = Instant::now();
            let solution = runtime
                .auto_plan(ProjectId(1), FactoryId(2))
                .unwrap()
                .into_result();
            eprintln!("kmauts-1 disabled={disabled} elapsed={:?}", start.elapsed());
            let SolveStatus::Solved {
                cost, mechanics, ..
            } = solution.status
            else {
                panic!("{:?}", solution.status)
            };
            assert!(
                (cost - 100.).abs() < 1e-8,
                "expected one 10x10 enclosure, got {cost}"
            );
            let factory = bench_factory(&runtime);
            assert_eq!(
                factory.rows().filter(|r| !r.enabled).count(),
                usize::from(disabled)
            );
            let recipe = factory
                .rows()
                .find(|r| {
                    let m = r.local().unwrap();
                    r.enabled && m.kind == MechanicKind::Recipe && m.machine.unwrap().id == HOST
                })
                .unwrap();
            assert!(
                (mechanics
                    .iter()
                    .find(|m| m.mechanic == recipe.id)
                    .unwrap()
                    .amount
                    - 1.)
                    .abs()
                    < 1e-9
            );
            let config = recipe.local().unwrap().modules.unwrap();
            let fastest = vec![IdWithQuality::from("kmauts-mk04"); 200];
            let mut expected = fastest.clone();
            if disabled {
                expected[0] = "kmauts-mk03".into();
            }
            assert_eq!(config.modules, expected);

            // The LP may merge identical effects. A physical quote must still
            // distinguish all C(204,4) configurations except the claimed ones.
            use metatorio_runtime::analysis::{AnalysisResult, AnalysisScope};
            let now = Instant::now();
            let book = runtime
                .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
                .unwrap()
                .recipe_quotes(|_, _| {})
                .unwrap();
            let total = 70_058_751 - 1 - usize::from(disabled);
            for offset in [0, 199, 398, total - 1] {
                let page = book.page(offset, 3, Some("kmauts-1")).unwrap();
                let AnalysisResult::RecipeLoss(prices) = page.result else {
                    panic!()
                };
                assert_eq!(prices.quote_window.unwrap().total, total);
                assert_eq!(prices.recipes.len(), (total - offset).min(3));
                for quote in prices.recipes {
                    assert_eq!(quote.machine.id, HOST);
                    assert_eq!(quote.recipe.id, "kmauts-1");
                    assert_ne!(quote.modules.modules, expected);
                    assert_ne!(quote.modules.modules, fastest);
                    if offset == total - 1 {
                        assert_eq!(
                            quote.modules.modules,
                            vec![IdWithQuality::from("kmauts"); 200]
                        );
                    }
                }
            }
            eprintln!(
                "kmauts-1 disabled={disabled} indexed {total} additional fills and priced four windows in {:?}",
                now.elapsed()
            );
        }
    });
}

const HOST: &str = "kmauts-enclosure-mk04";

fn kmauts_store() -> PrototypeStore {
    let dir = std::path::PathBuf::from(std::env::var_os("METATORIO_TURD_DUMPS").unwrap());
    let bytes = std::fs::read(dir.join("path2.json")).unwrap();
    PrototypeStore::load(&serde_json::from_slice(&bytes).unwrap()).unwrap()
}

fn kmauts_demand(store: &PrototypeStore, rate: f64) -> AppDocument {
    let mut d = make_nauvis_project("kmauts", "normal", "normal", rate, vec![]);
    let p = &mut d.projects[0];
    p.settings.ignore_productivity = true;
    p.settings.all_accessible = false;
    p.planning.enumerate_modules = ["kmauts", "kmauts-mk02", "kmauts-mk03", "kmauts-mk04"]
        .map(IdWithQuality::from)
        .into();
    for r in store.group(PrototypeGroup::Entity) {
        p.settings.milestones.push(Milestone {
            node: Accessible::Entity(r.name.clone()),
            unlocked: r.name == HOST,
        });
    }
    for r in store.group(PrototypeGroup::Recipe) {
        p.settings.milestones.push(Milestone {
            node: Accessible::Recipe(r.name.clone()),
            unlocked: r.name == "kmauts-1",
        });
    }
    p.factories_mut().next().unwrap().external_inputs = [
        DualVar::Electricity,
        DualVar::Item("kmauts-cub".into()),
        DualVar::Item("caged-ulric".into()),
        DualVar::Item("water-barrel".into()),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, flow)| ExternalInput {
        id: ExternalInputId(i as u64 + 10),
        flow,
        penalty: 0.,
    })
    .collect();
    d
}

/// The projected dump is unchanged. Milestones isolate the relevant recipe
/// and machine. Disable pricing to test the assembled LP. Do not use the
/// 70 million physical rows as a baseline here, see the small alias test.
#[test]
#[ignore = "requires METATORIO_TURD_DUMPS including the current path2.json"]
fn kmauts_enumerated_budget_and_frontier() {
    use super::enumerated::{disable_pricing, frontier, with_cap_and_universe};
    use metatorio_runtime::{UniverseId, analysis::AnalysisScope};
    column_generation_session(|| {
        let store = kmauts_store();
        let mut doc = kmauts_demand(&store, 200. * 0.068 / 150.);
        with_cap_and_universe(&mut doc, 110.);
        let mut rt = Runtime::from_document(doc).unwrap();
        disable_pricing(&mut rt);
        rt.install_context("bench".into(), store).unwrap();
        let now = Instant::now();
        let local = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        let SolveStatus::Solved { cost, .. } = local.status else {
            panic!()
        };
        assert!((cost - 100.).abs() < 1e-7);
        eprintln!(
            "Kmauts ordinary LP: {} candidates, cost {cost}, {:?}",
            local.report.plan.as_ref().unwrap().candidates,
            now.elapsed()
        );
        let now = Instant::now();
        frontier(&rt, AnalysisScope::Factory(FactoryId(2)), 100., 200);
        eprintln!("Kmauts frontier: {:?}", now.elapsed());
        let now = Instant::now();
        let located = rt.auto_plan(ProjectId(1), UniverseId(3)).unwrap();
        let metatorio_runtime::SolveStatus::Solved { cost, .. } = located.status else {
            panic!()
        };
        assert!((cost - 100.).abs() < 1e-7);
        eprintln!(
            "Kmauts universe LP: {} candidates, cost {cost}, {:?}",
            located.report.plan.as_ref().unwrap().candidates,
            now.elapsed()
        );
    });
}

#[test]
#[ignore = "requires METATORIO_TURD_DUMPS including the current path2.json"]
fn kmauts_candidate_prices_can_page_seventy_million_fills() {
    use super::enumerated::with_cap_and_universe;
    use metatorio_runtime::{
        UniverseId,
        analysis::{AnalysisResult, AnalysisScope, RecipeStatus},
    };
    column_generation_session(|| {
        let store = kmauts_store();
        let mut doc = kmauts_demand(&store, 200. * 0.068 / 150.);
        with_cap_and_universe(&mut doc, 110.);
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("bench".into(), store).unwrap();
        for scope in [
            AnalysisScope::Factory(FactoryId(2)),
            AnalysisScope::Universe(UniverseId(3)),
        ] {
            let now = Instant::now();
            let book = rt
                .analysis_snapshot(ProjectId(1), scope)
                .unwrap()
                .candidate_recipe_prices(|_, _| {})
                .unwrap();
            let solved = now.elapsed();
            const TOTAL: usize = 70_058_751;
            let report = book.page(200, 1, Some("kmauts-1")).unwrap();
            let AnalysisResult::RecipeLoss(p) = report.result else {
                panic!()
            };
            assert!(!p.quotes);
            assert!(report.strict_source);
            assert!((p.cost - 100.).abs() < 1e-7);
            assert!(report.variables < 100_000);
            let count = p.quote_window.unwrap().total;
            assert!(count >= TOTAL);
            if matches!(scope, AnalysisScope::Factory(_)) {
                assert_eq!(count, TOTAL)
            }
            let row = &p.recipes[0];
            assert_eq!(row.modules.modules.len(), 200);
            assert!(row.modules.modules.iter().all(|m| m.id == "kmauts-mk04"));
            assert_eq!(row.status, RecipeStatus::Used);
            assert!((row.amount - 1.).abs() < 1e-7);
            let AnalysisResult::RecipeLoss(p) =
                book.page(TOTAL - 1, 1, Some("kmauts-1")).unwrap().result
            else {
                panic!()
            };
            let row = &p.recipes[0];
            assert_eq!(row.modules.modules.len(), 200);
            assert!(row.modules.modules.iter().all(|m| m.id == "kmauts"));
            assert_eq!(row.amount, 0.);
            assert!(row.reduced_cost.is_some());
            eprintln!(
                "Kmauts price book {scope:?}, LP {} x {}, physical {count}, solve {solved:?}, two pages {:?}",
                report.variables,
                report.constraints,
                now.elapsed() - solved
            );
        }
    });
}
