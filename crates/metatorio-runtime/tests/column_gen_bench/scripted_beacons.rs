use super::*;
use metatorio_core::Resource;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{AccessibilityOptions, compute_accessibility};
use metatorio_data::profile;
use metatorio_factorio_candidates::best_modules;
use metatorio_factorio_model::ExternalInput;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::FlowTarget;
use metatorio_factorio_project::FactoryDocument;
use metatorio_factorio_project::settings::fields::EnumerateBeacons;
use metatorio_runtime::solve::factory_candidates;
use serde_json::json;

#[test]
fn scripted_beacon_changes_the_machine_shortlist_without_using_a_slot() {
    column_generation_session(|| {
        let machine = |speed| {
            json!({
                "crafting_categories":["crafting"], "crafting_speed":speed, "module_slots":1,
                "allowed_effects":["speed"], "energy_usage":"120kW",
                "energy_source":{"type":"electric"}, "collision_box":[[-0.5,-0.5],[0.5,0.5]]
            })
        };
        let raw = serde_json::to_vec(&json!({
            "planet":{"nauvis":{}},
            "quality":{"normal":{"level":0}},
            "item":{"batch":{},"restricted":{}},
            "assembling-machine":{"craft":machine(1.),"rival":machine(1.125)},
            "module":{
                "ordinary":{"category":"speed","tier":1,"effect":{"speed":0.25}},
                "bonus":{"category":"speed","tier":9,"hidden":true,"effect":{"speed":0.5}}
            },
            "beacon":{"invisible":{
                "hidden":true, "distribution_effectivity":1, "module_slots":1,
                "energy_source":{"type":"void"},"energy_usage":"1W","allowed_effects":["speed"]
            }},
            "recipe":{
                "batch":{"enabled":true,"energy_required":1,
                    "results":[{"type":"item","name":"batch","amount":1}]},
                "restricted":{"enabled":true,"energy_required":1,"allow_speed":false,
                    "results":[{"type":"item","name":"restricted","amount":1}]}
            }
        }))
        .unwrap();
        let rules = json!({
            "version":2, "base_context":profile::context_id(&raw), "save":"test",
            "force":"one", "revision":"1",
            "selections":[{"source":"test","choice":"upgrade",
                "reserved_modules":["bonus"], "reserved_beacons":["invisible"],
                "scripted_beacons":[{"machine":"craft","beacon":"invisible","module":"bonus"}]
            }]
        });
        let store = profile::prepare(&raw, &rules.to_string()).unwrap().store;
        let access = compute_accessibility(
            &store,
            &AccessibilityOptions {
                all_accessible: true,
                ..Default::default()
            },
        );
        assert_eq!(
            best_modules(&store, &access, "normal"),
            [IdWithQuality::from("ordinary")]
        );

        // At most one machine per recipe. Without the force upgrade the rival
        // wins the ranking. Only batch allows a speed effect, leaving room
        // for the player's own +25% module next to the scripted +50%.
        for (target, rate, expected, slots) in [
            ("batch", 1.75, "craft", 1),
            ("restricted", 1.125, "rival", 0),
        ] {
            let mut doc = make_nauvis_project(target, "normal", "normal", rate, vec![]);
            let p = &mut doc.projects[0];
            p.planning.alternative_count = Some(1);
            p.planning.enumerate_modules = vec!["ordinary".into()];
            p.factories_mut().next().unwrap().external_inputs = vec![ExternalInput {
                id: ExternalInputId(3),
                flow: DualVar::electricity().into(),
                penalty: 0.,
            }];
            for mode in [PlanMode::Physical, PlanMode::Optimized] {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let project = ProjectId(1);
                let factory = FactoryId(2);
                let snapshot = rt.factory_snapshot(project, factory).unwrap();
                let candidates = factory_candidates(&snapshot).unwrap();
                let matching = candidates
                    .iter()
                    .map(|m| m.components())
                    .filter(|m| m.recipe.is_some_and(|r| r.id == target))
                    .collect::<Vec<_>>();
                assert_eq!(matching.len(), 1 + slots);
                assert!(matching.iter().all(|r| r.machine.unwrap().id == expected));
                let reply = rt.auto_plan(project, factory).unwrap();
                let SolveStatus::Solved { cost, .. } = reply.status else {
                    panic!("unexpected plan: {:?}", reply.status);
                };
                assert!(
                    (cost - 1.).abs() < 1e-10,
                    "expected one machine, got {cost}"
                );
                assert!(bench_factory(&rt).rows().any(|row| {
                    let recipe = row.content;
                    row.enabled
                        && recipe.kind == MechanicKind::Recipe
                        && recipe.recipe.is_some_and(|r| r.id == target)
                        && recipe.machine.is_some_and(|m| m.id == expected)
                        && recipe.modules.is_some_and(|cfg| {
                            cfg.modules == vec![IdWithQuality::from("ordinary"); slots]
                                && cfg.beacons.is_empty()
                        })
                }));
            }
        }
    });
}

fn tower_plan(module: &str) -> AutoBeaconPlan {
    AutoBeaconPlan {
        module_config: ModuleConfig {
            modules: vec![],
            beacons: vec![BeaconConfig {
                beacon: "tower".into(),
                count: 1,
                share: 4.0,
                modules: vec![(module.into(), 1)],
            }],
        },
        ..Default::default()
    }
}

// The snapshot can predate a force selection or a change of mod pack.
// No installed machine contains any of the problem modules.
fn stored_plans(plans: Vec<AutoBeaconPlan>) -> Runtime {
    use metatorio_core::Location;

    let raw = serde_json::to_vec(&json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "item":{"part":{"stack_size":50}},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,"allowed_effects":["speed"],"module_slots":1,
            "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "module":{
            "ordinary":{"category":"speed","effect":{"speed":1.0},"stack_size":50},
            "spare":{"category":"speed","effect":{"speed":0.5},"stack_size":50},
            "bonus":{"category":"speed","effect":{"speed":0.5},"hidden":true,"stack_size":50}
        },
        "beacon":{
            "script-tower":{"hidden":true},
            "tower":{"module_slots":2,"distribution_effectivity":1,"allowed_effects":["speed"],
                "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]}
        },
        "recipe":{"part":{"enabled":true,"energy_required":1,
            "results":[{"type":"item","name":"part","amount":1}]}}
    }))
    .unwrap();
    let rules = json!({
        "version":2,"base_context":profile::context_id(&raw),"save":"test",
        "force":"one","revision":"1",
        "selections":[{"source":"test","choice":"reserve",
            "reserved_modules":["bonus"],"reserved_beacons":["script-tower"]}]
    });
    let store = profile::prepare(&raw, &rules.to_string()).unwrap().store;
    let mut doc = make_nauvis_project("part", "normal", "normal", 1., plans);
    let p = &mut doc.projects[0];
    p.planning.enumerate_modules.clear();
    p.factories_mut().next().unwrap().external_inputs.clear();
    p.scopes.push(
        FactoryDocument {
            discover_sites: true,
            id: FactoryId(3),
            targets: vec![FlowTarget {
                id: TargetId(40),
                flow: Resource::new(Location::planet("nauvis"), DualVar::item("part".into())),
                amount: 1.,
            }],
            strict_source: true,
            ..Default::default()
        }
        .into(),
    );
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("bench".into(), store).unwrap();
    rt
}

#[test]
fn script_only_module_inside_a_buildable_tower_cannot_poison_the_full_model() {
    use metatorio_factorio_engine::SolveStatus;
    column_generation_session(|| {
        for valid_alternative in [false, true] {
            let mut plans = vec![tower_plan("bonus")];
            if valid_alternative {
                plans.push(tower_plan("ordinary"));
            }
            for mode in [PlanMode::Physical, PlanMode::Optimized] {
                let mut rt = stored_plans(plans.clone());
                mode.install(&mut rt);
                let factory = rt
                    .auto_plan(ProjectId(1), FactoryId(2))
                    .unwrap()
                    .into_result();
                let universe = rt
                    .auto_plan(ProjectId(1), FactoryId(3))
                    .unwrap()
                    .into_result();
                let SolveStatus::Solved { cost, .. } = factory.status else {
                    panic!()
                };
                let SolveStatus::Solved { cost: joint, .. } = universe.status else {
                    panic!()
                };
                // Bare press: 1. A valid shared tower doubles the rate and
                // adds 1/4 of a tile of cost: (1 + 1/4) / 2 = 5/8.
                let expected = if valid_alternative { 0.625 } else { 1.0 };
                for answer in [cost, joint] {
                    assert!((answer - expected).abs() < 1e-9, "{answer} != {expected}");
                }
                for report in [factory.report, universe.report] {
                    let notes = report.planning_notices;
                    assert_eq!(notes.len(), 1, "{notes:?}");
                    assert!(notes[0].contains("插件塔方案 1 未参与规划"));
                    assert!(notes[0].contains("bonus") && notes[0].contains("脚本"));
                }
                assert_eq!(
                    rt.state()
                        .setting::<EnumerateBeacons>(ProjectId(1), None)
                        .unwrap(),
                    &plans
                );
            }
        }
    });
}

#[test]
fn incomplete_tower_presets_never_turn_into_partial_or_downgraded_candidates() {
    column_generation_session(|| {
        let mut missing = tower_plan("ordinary");
        missing.module_config.beacons[0]
            .modules
            .push(("other-mod".into(), 1));
        let mut wrong_slot = tower_plan("ordinary");
        wrong_slot.module_config.modules.push("ordinary".into());
        let mut unknown_grade = tower_plan("ordinary");
        unknown_grade.module_config.beacons[0].modules[0].0.quality = "absent-grade".into();

        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = stored_plans(vec![
                missing.clone(),
                wrong_slot.clone(),
                unknown_grade.clone(),
            ]);
            mode.install(&mut rt);
            let p = ProjectId(1);
            let f = FactoryId(2);
            let planned = rt.auto_plan(p, f).unwrap().into_result();
            let SolveStatus::Solved { cost, .. } = planned.status else {
                panic!()
            };
            assert!(
                (cost - 1.).abs() < 1e-9,
                "invalid partial tower at cost {cost}"
            );
            let candidates = factory_candidates(&rt.factory_snapshot(p, f).unwrap()).unwrap();
            assert!(
                candidates
                    .iter()
                    .any(|m| m.components().kind == MechanicKind::Recipe)
            );
            assert!(
                candidates
                    .iter()
                    .filter_map(|m| m.components().references().modules)
                    .all(|cfg| cfg.beacons.is_empty())
            );
            let expected = planned.report.planning_notices;
            assert_eq!(expected.len(), 3, "{expected:?}");
            for (i, name) in ["other-mod", "机器插件槽", "absent-grade"]
                .iter()
                .enumerate()
            {
                assert!(expected[i].contains(&format!("插件塔方案 {} 未参与规划", i + 1)));
                assert!(expected[i].contains(*name), "{expected:?}");
            }
            let snapshot = || rt.factory_snapshot(p, f).unwrap();
            let candidates = snapshot().candidate_recipe_prices(|_, _| {}).unwrap();
            let quotes = snapshot().recipe_quotes(|_, _| {}).unwrap();
            for list in [
                candidates.page(0, 1, None).unwrap(),
                quotes.page(0, 1, None).unwrap(),
            ] {
                assert_eq!(list.planning_notices, expected);
            }
        }
    });
}

#[test]
fn explicit_module_locks_apply_to_new_slots_and_complete_towers_only() {
    use metatorio_core::Accessible;
    use metatorio_factorio_engine::{SolveStatus, analysis::AnalysisResult};
    use metatorio_factorio_project::Milestone;

    column_generation_session(|| {
        let (p, f, u) = (ProjectId(1), FactoryId(2), FactoryId(3));
        let mut spare = tower_plan("spare");
        // A zero quantity is an empty socket, not a request for a locked item.
        spare.module_config.beacons[0]
            .modules
            .push(("ordinary".into(), 0));
        let initial = stored_plans(vec![tower_plan("ordinary"), spare]);
        let store = initial.context_store(p).unwrap();
        let mut doc = initial.document_for_save(p).unwrap();
        let project = &mut doc.projects[0];
        project.planning.enumerate_modules = vec!["ordinary".into(), "spare".into()];
        project.settings.all_accessible = false;
        for node in [
            Accessible::entity("press".into()),
            Accessible::entity("tower".into()),
            Accessible::recipe("part".into()),
        ] {
            project.settings.milestones.push(Milestone {
                node,
                unlocked: true,
            });
        }

        // Neither module has a producer in this isolated line. As with Py
        // stock, explicit equipment is still usable until the item is locked.
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            for (lock, bypass, expected, count) in [
                (false, false, 1.25 / 3., 9),
                (true, false, 1.25 / 2., 4),
                (true, true, 1.25 / 3., 9),
            ] {
                let mut input = doc.clone();
                let project = &mut input.projects[0];
                project.settings.all_accessible = bypass;
                if lock {
                    project.settings.milestones.push(Milestone {
                        node: Accessible::item("ordinary".into()),
                        unlocked: false,
                    });
                }
                let mut rt = Runtime::from_document(input).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let snap = rt.factory_snapshot(p, f).unwrap();
                assert_eq!(
                    snap.resolve_accessibility().is_item_accessible("ordinary"),
                    bypass
                );
                let recipes = factory_candidates(&snap)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.components().kind == MechanicKind::Recipe)
                    .count();
                assert_eq!(recipes, count, "lock={lock}, bypass={bypass}");
                let reply = rt.auto_plan(p, f).unwrap().into_result();
                let joint = rt.auto_plan(p, u).unwrap();
                let SolveStatus::Solved { cost, .. } = reply.status else {
                    panic!()
                };
                let SolveStatus::Solved { cost: total, .. } = joint.status else {
                    panic!()
                };
                assert!((cost - expected).abs() < 1e-9, "{cost}");
                assert!((total - expected).abs() < 1e-9, "{total}");
                let notes = reply.report.planning_notices;
                assert_eq!(notes, joint.report.planning_notices);
                assert_eq!(
                    notes.len(),
                    if lock && !bypass { 2 } else { 0 },
                    "{notes:?}"
                );
                assert!(
                    notes
                        .iter()
                        .all(|s| s.contains("里程碑") && s.contains("ordinary"))
                );
                let snapshot = || rt.factory_snapshot(p, f).unwrap();
                for (book, rows) in [
                    (
                        snapshot().candidate_recipe_prices(|_, _| {}).unwrap(),
                        count,
                    ),
                    (snapshot().recipe_quotes(|_, _| {}).unwrap(), count - 1),
                ] {
                    let page = book.page(0, 16, None).unwrap();
                    assert_eq!(page.planning_notices, notes);
                    let AnalysisResult::RecipeLoss(prices) = page.result else {
                        panic!()
                    };
                    assert_eq!(prices.recipes.len(), rows);
                }
            }
        }
    });
}
