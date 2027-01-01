//! An alternative is a machine with at least one available configuration.
//! The host knows which physical rows are disabled at a site. The third-party
//! ranker sees only eligible machines and cannot recover a discarded family.
use super::*;
use metatorio_core::PlanColumn;
use metatorio_core::RecipeMechanic;
use metatorio_core::Resource;
use metatorio_factorio_engine::PlanMethod;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::ExternalInput;
use metatorio_factorio_model::ProductionEntry;
use metatorio_factorio_project::FactoryDocument;

fn ranked(blocked: &str, pinned: bool, modules: bool) -> Runtime {
    let mut rt = fixture(custom(Arc::new(First::default())), false, pinned);
    let mut doc = rt.state().read_snapshot().export_document();
    let p = &mut doc.projects[0];
    p.planning.preserve_existing_mechanics = true;
    if !modules {
        p.planning.enumerate_modules.clear();
    }
    let mechanic = LocalActivity::recipe(RecipeMechanic {
        machine: blocked.into(),
        recipe: "press".into(),
        ..Default::default()
    });
    let (local, universe) = crate::planner::paired(p);
    local.mechanics.push(ProductionEntry {
        id: MechanicId(9),
        enabled: false,
        mechanic: mechanic.clone().into(),
    });
    universe.mechanics.push(ProductionEntry {
        id: MechanicId(9),
        enabled: false,
        mechanic: PlanColumn::placed(mechanic, Some(Location::planet("nauvis"))),
    });
    rt.replace_workspace(RuntimeState::new(doc).unwrap())
        .unwrap();
    rt
}

fn check_method(method: &PlanMethod, mode: PlanMode) {
    match mode {
        PlanMode::Physical => assert_eq!(method, &PlanMethod::Enumerated),
        PlanMode::Optimized => assert!(matches!(method, PlanMethod::ColumnGeneration { .. })),
    }
}

#[test]
fn disabled_family_frees_the_one_machine_slot_in_both_solvers() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        // A pinned machine also needs a buildable configuration to count.
        for (blocked, pinned, cost) in [("compact", false, 6.), ("line", true, 12.)] {
            let mut rt = ranked(blocked, pinned, false);
            mode.install(&mut rt);
            let result = rt.auto_plan(P, F).unwrap().into_result();
            check_method(&result.report.plan.unwrap().method, mode);
            assert!(matches!(result.status, SolveStatus::Solved {cost: c,..} if c == cost));
            let result = rt.auto_plan(P, U).unwrap().into_result();
            check_method(&result.report.plan.unwrap().method, mode);
            assert!(matches!(result.status, SolveStatus::Solved {cost: c,..} if c == cost));
            for scope in [F, U] {
                let live = rt.state().read_scope(P, scope).unwrap();
                let original = live.rows().find(|r| r.id == MechanicId(9)).unwrap();
                assert!(!original.enabled);
                assert_eq!(original.content.machine.unwrap().id, blocked);
            }
        }
    }
}

#[test]
fn quotes_and_candidate_prices_see_the_replacement_only_at_the_blocked_site() {
    let mut rt = ranked("compact", false, false);
    let mut doc = rt.state().read_snapshot().export_document();
    // A physical purchase keeps the base factory feasible when asking for
    // *additional* quotes; it must not beat a line press in candidate mode.
    let p = &mut doc.projects[0];
    let (local, universe) = crate::planner::paired(p);
    local.external_inputs.push(ExternalInput {
        id: ExternalInputId(11),
        flow: DualVar::item("plate".into()).into(),
        penalty: 9.,
    });
    universe.external_inputs.push(ExternalInput {
        id: ExternalInputId(11),
        flow: Resource::new(Location::planet("nauvis"), DualVar::item("plate".into())),
        penalty: 9.,
    });
    rt.replace_workspace(RuntimeState::new(doc).unwrap())
        .unwrap();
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
            let home = Some(Location::planet("nauvis"));
            let machines = |site| {
                result
                    .recipes
                    .iter()
                    .filter(|r| r.location == site)
                    .map(|r| r.machine.id.as_str())
                    .collect::<Vec<_>>()
            };
            assert_eq!(machines(home), ["line"]);
            if scope == U {
                assert_eq!(machines(Some(Location::space())), ["compact"]);
            }
            assert_eq!(result.cost, if candidates { 6. } else { 108. });
        }
    }
}

#[test]
fn disabled_empty_layout_does_not_admit_an_extra_machine_when_slots_remain() {
    // At full speed compact costs 4. Admitting line as well would cost only 2.
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = ranked("compact", false, true);
        mode.install(&mut rt);
        let rows = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
        let count = rows
            .iter()
            .map(|m| m.components())
            .filter(|m| m.kind == MechanicKind::Recipe)
            .map(|r| {
                assert_eq!(r.machine.unwrap().id, "compact");
                r.modules.unwrap().modules.len()
            })
            .collect::<Vec<_>>();
        assert_eq!(count, [1, 2]);
        assert!(matches!(rt.auto_plan(P, F).unwrap().status,
            SolveStatus::Solved {cost,..} if cost == 4.));
        assert!(matches!(rt.auto_plan(P, U).unwrap().status,
            SolveStatus::Solved {cost,..} if cost == 4.));
    }
}

#[test]
fn extraction_preferences_keep_other_grades_and_only_release_a_fully_blocked_name() {
    use metatorio_core::{IdWithQuality, MiningMechanic};
    let mut data = json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "planet":{"nauvis":{"map_gen_settings":{"autoplace_settings":{"tile":{"settings":{"water":{}}}}}}},
        "item":{"ore":{}},
        "resource":{"vein":{"minable":{"mining_time":1,"result":"ore"}}},
        "tile":{"water":{"fluid":"water"}},"fluid":{"water":{"default_temperature":15}}
    });
    for (prefix, speed) in [("preferred", 4), ("backup", 1)] {
        data["mining-drill"][format!("{prefix}-drill")] = json!({
            "mining_speed":speed, "resource_categories":["basic-solid"],
            "energy_usage":"0J","energy_source":{"type":"void"}
        });
        data["offshore-pump"][format!("{prefix}-pump")] =
            json!({"pumping_speed":speed, "energy_source":{"type":"void"}});
    }
    let store = PrototypeStore::load(&data).unwrap();
    for (disabled, prefix, grade) in [
        (&["normal"][..], "preferred", "rare"),
        (&["rare"][..], "preferred", "normal"),
        (&["normal", "rare"][..], "backup", "normal"),
    ] {
        let mut p = ProjectDocument {
            id: P,
            context_id: Some("extraction".into()),
            ..Default::default()
        };
        p.settings.all_accessible = true;
        p.settings.quality_limit = Some("rare".into());
        p.planning.preserve_existing_mechanics = true;
        p.planning.alternative_count = Some(1);
        let mut f = FactoryDocument {
            id: F,
            ..Default::default()
        };
        f.settings.planet = Some("nauvis".into());
        for quality in ["normal", "rare"] {
            let drill = IdWithQuality::new("preferred-drill", quality);
            let pump = IdWithQuality::new("preferred-pump", quality);
            p.planning
                .machine_preferences
                .extend([drill.clone(), pump.clone()]);
            if disabled.contains(&quality) {
                for mechanic in [
                    LocalActivity::mining(MiningMechanic {
                        resource: "vein".into(),
                        machine: drill,
                        ..Default::default()
                    }),
                    LocalActivity::from(metatorio_core::process::offshore::Choice {
                        tile: "water".into(),
                        machine: pump,
                    }),
                ] {
                    let id = MechanicId(20 + f.mechanics.len() as u64);
                    f.mechanics.push(ProductionEntry {
                        id,
                        enabled: false,
                        mechanic: mechanic.into(),
                    });
                }
            }
        }
        p.scopes.push(f);
        let mut rt = Runtime::from_document(AppDocument {
            projects: vec![p],
            ..Default::default()
        })
        .unwrap();
        rt.install_context("extraction".into(), store.clone())
            .unwrap();
        let rows = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
        let mut seen = rows
            .iter()
            .map(|m| m.components())
            .filter_map(|row| {
                let role = match row.kind {
                    MechanicKind::Mining => "drill",
                    MechanicKind::Process
                        if row.process.unwrap().provider
                            == metatorio_core::process::offshore::ID =>
                    {
                        "pump"
                    }
                    _ => return None,
                };
                Some((row.machine.unwrap(), role))
            })
            .collect::<Vec<_>>();
        seen.sort_unstable_by_key(|&(_, kind)| kind);
        assert_eq!(
            seen.iter().map(|p| p.1).collect::<Vec<_>>(),
            ["drill", "pump"]
        );
        for (machine, kind) in seen {
            assert_eq!(
                machine,
                &IdWithQuality::new(format!("{prefix}-{kind}"), grade)
            );
        }
    }
}

#[test]
fn a_bare_exclusion_does_not_materialize_an_unrankable_family() {
    // C(220,20) physical loads cannot even be indexed by usize. One occupied
    // socket already witnesses the family, which still fits in the CG path.
    let mut doc = ranked("compact", false, true)
        .state()
        .read_snapshot()
        .export_document();
    let p = &mut doc.projects[0];
    p.planning.machine_preferences = vec!["compact".into()];
    p.planning.enumerate_modules.clear();
    let mut data = json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "item":{"plate":{"stack_size":20}},
        "assembling-machine":{
            "compact":{"crafting_speed":1, "crafting_categories":["press"], "module_slots":200,
                "allowed_effects":["speed"], "allowed_module_categories":["boost"],
                "energy_source":{"type":"void"}, "collision_box":[[0,0],[1,1]]},
            "line":{"crafting_speed":300, "crafting_categories":["press"],
                "energy_source":{"type":"void"}, "collision_box":[[0,0],[1,1]]}
        },
        "recipe":{"press":{"enabled":true,"category":"press","energy_required":1,"ingredients":[],
            "results":[{"type":"item","name":"plate","amount":1}]}}
    });
    for i in 0..20 {
        let id = format!("module-{i}");
        data["module"][&id] =
            json!({"stack_size":50,"tier":1,"category":"boost","effect":{"speed":1}});
        p.planning.enumerate_modules.push(id.into());
    }
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("press".into(), PrototypeStore::load(&data).unwrap())
        .unwrap();
    let result = rt.auto_plan(P, F).unwrap().into_result();
    check_method(&result.report.plan.unwrap().method, PlanMode::Optimized);
    assert!(matches!(result.status, SolveStatus::Solved{cost,..} if (cost-12./201.).abs()<1e-10));
    let live = rt.state().read_scope(P, F).unwrap();
    let machine = live.rows().find(|m| m.enabled).unwrap().content;
    assert_eq!(machine.machine.unwrap().id, "compact");
    assert_eq!(machine.modules.unwrap().modules.len(), 200);
}
