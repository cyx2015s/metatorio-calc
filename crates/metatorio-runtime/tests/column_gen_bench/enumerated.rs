//! Exercise the complete LP outside the delayed pricing path. Keep an
//! independent physical comparison small enough to run without a Py dump.
use super::*;
#[path = "enumerated/candidate_prices.rs"]
mod candidate_prices;
use metatorio_core::{LocalActivity, LocatedDualVar, LocatedMechanic, Location, RecipeMechanic};
use metatorio_runtime::{
    MechanicEntry, MechanicId, MechanicKind, UniverseId,
    analysis::{AnalysisQuery, AnalysisResult, AnalysisScope, Budget, Indicator, PlanColumn},
    document::{LocatedExternalInput, LocatedTarget, UniverseDocument},
};
use serde_json::json;

/// Exercise the assembled LP with exact effect compression. An upper
/// bound on cost no longer forces this path, so pin it independently.
pub(super) fn disable_pricing(rt: &mut Runtime) {
    let mut games = rt.games().clone();
    games
        .set_preference("factorio", "pricing", metatorio_games::Preference::Disabled)
        .unwrap();
    rt.install_games(games).unwrap();
}

pub(super) fn with_cap_and_universe(doc: &mut AppDocument, cap: f64) {
    let p = &mut doc.projects[0];
    let f = p.factories_mut().next().unwrap();
    f.budgets = vec![Budget {
        metric: Indicator::Cost,
        min: None,
        max: Some(cap),
        penalty: None,
    }];
    let located = |v: &DualVar| LocatedDualVar::new(Location::planet("nauvis"), v.clone());
    let sibling = UniverseDocument {
        id: UniverseId(3),
        strict_source: true,
        budgets: f.budgets.clone(),
        targets: f
            .targets
            .iter()
            .map(|t| LocatedTarget {
                id: t.id,
                flow: located(&t.flow),
                amount: t.amount,
            })
            .collect(),
        external_inputs: f
            .external_inputs
            .iter()
            .map(|i| LocatedExternalInput {
                id: i.id,
                flow: located(&i.flow),
                penalty: i.penalty,
            })
            .collect(),
        ..Default::default()
    };
    p.scopes.push(sibling.into());
}

pub(super) fn frontier(rt: &Runtime, scope: AnalysisScope, expected: f64, slots: usize) {
    let snap = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
    let q = AnalysisQuery::Frontier {
        x: Indicator::Cost,
        y: Indicator::Machines,
        budgets: Vec::new(),
        budget: 5,
        tolerance: 1e-6,
    };
    let result = snap.analyze(true, &q, |_, _| {}).unwrap();
    let AnalysisResult::Frontier(f) = result.result else {
        panic!()
    };
    assert!(!f.points.is_empty());
    for point in f.points {
        assert!((point.cost - expected).abs() < 1e-7, "{point:?}");
        let row = point
            .mechanics
            .iter()
            .find_map(|usage| match &usage.column {
                PlanColumn::Factory(row) => Some(row),
                PlanColumn::Universe(LocatedMechanic::Local(local)) => Some(&local.mechanic),
                _ => None,
            })
            .unwrap();
        let m = row.references().modules.unwrap();
        assert_eq!(m.modules.len(), slots);
    }
}

fn press(slots: usize) -> serde_json::Value {
    json!({
        "planet":{"nauvis":{}},
        "item":{"sample":{"stack_size":50,"weight":1000}},
        "quality":{"normal":{"level":0}},
        "module": {
            "a":{"category":"alias","stack_size":50,"weight":1000,"tier":1,"effect":{"speed":1}},
            "b":{"category":"alias","stack_size":50,"weight":1000,"tier":2,"effect":{"speed":1}}
        },
        "assembling-machine":{"press":{
            "crafting_speed":1,"crafting_categories":["pressing"],
            "module_slots":slots,"allowed_effects":["speed"],"allowed_module_categories":["alias"],
            "energy_usage":"0W","energy_source":{"type":"void"},
            "collision_box":[[-0.4,-0.4],[0.4,0.4]]
        }},
        "recipe":{"stamp":{"enabled":true,"category":"pressing","energy_required":1,
            "ingredients":[],"results":[{"type":"item","name":"sample","amount":1}]}}
    })
}

fn saved(id: u64, enabled: bool, recipe: &str, n: usize) -> MechanicEntry {
    MechanicEntry {
        id: MechanicId(id),
        enabled,
        mechanic: LocalActivity::recipe(RecipeMechanic {
            recipe: recipe.into(),
            machine: "press".into(),
            fuel: None,
            module_config: ModuleConfig {
                modules: vec!["b".into(); n],
                beacons: vec![],
            },
        }),
    }
}

#[test]
fn exact_aliases_survive_disabled_rows_budgets_and_frontier_witnesses() {
    column_generation_session(|| {
        // 8,646 physical choices, 131 effects. The first fastest physical
        // choice is disabled. Another load with the same effect is required.
        const S: usize = 130;
        let store = PrototypeStore::load(&press(S)).unwrap();
        let mut d = make_nauvis_project("sample", "normal", "normal", 131., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = vec!["a".into(), "b".into()];
        p.planning.preserve_existing_mechanics = true;
        let ground = p.factories_mut().next().unwrap();
        ground.external_inputs.clear();
        ground.mechanics = vec![saved(79, false, "stamp", S)].into();
        with_cap_and_universe(&mut d, 1.01);
        let factory = |mode: PlanMode| {
            let mut rt = Runtime::from_document(d.clone()).unwrap();
            mode.install(&mut rt);
            disable_pricing(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            let SolveStatus::Solved { cost, .. } = result.status else {
                panic!("{:?}", result.status)
            };
            let scope = bench_factory(&rt);
            assert!(!scope.row(scope.index(MechanicId(79)).unwrap()).enabled);
            let row = scope.rows().find(|r| r.enabled).unwrap();
            let m = row.local().unwrap().modules.unwrap();
            assert_eq!(m.modules.len(), S);
            assert!(m.modules.iter().any(|v| v.id == "a"));
            let plan = result.report.plan.as_ref().unwrap();
            use metatorio_runtime::solve::PlanMethod;
            assert_eq!(
                plan.method,
                match mode {
                    PlanMode::Optimized => PlanMethod::Compact,
                    PlanMode::Physical => PlanMethod::Enumerated,
                }
            );
            (cost, plan.candidates)
        };
        let (cost, compressed) = factory(PlanMode::Optimized);
        let (raw, physical) = factory(PlanMode::Physical);
        assert!((cost - 1.).abs() < 1e-8 && (raw - cost).abs() < 1e-8);
        assert_eq!(physical - compressed, (S + 1) * (S + 2) / 2 - 1 - (S + 1));

        let mut rt = Runtime::from_document(d).unwrap();
        disable_pricing(&mut rt);
        rt.install_context("bench".into(), store).unwrap();
        frontier(&rt, AnalysisScope::Factory(FactoryId(2)), 1., S);
        frontier(&rt, AnalysisScope::Universe(UniverseId(3)), 1., S);
        let result = rt.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
        let metatorio_runtime::universe::UniverseSolveStatus::Solved { cost, .. } = result.status
        else {
            panic!()
        };
        assert!((cost - 1.).abs() < 1e-8);
        let universe = rt
            .state()
            .read_scope(ProjectId(1), AnalysisScope::Universe(UniverseId(3)))
            .unwrap();
        assert!(universe.rows().any(|r| {
            r.location == Some(&Location::planet("nauvis"))
                && r.local()
                    .is_some_and(|m| m.modules.unwrap().modules.len() == S)
        }));
    });
}

// One kind has no duplicate effect pair. A physical list repeats 720,600
// module IDs. The exact LP still needs every intermediate count, including
// the single eligible row between the two disabled fills.
#[test]
fn lazy_ranges_keep_the_interior_optimum_and_manual_ids() {
    column_generation_session(|| {
        let mut data = press(1200);
        data["module"]["b"]["effect"] = json!({"speed":-1./2048., "productivity":1./1024.});
        data["assembling-machine"]["press"]["allowed_effects"] = json!(["speed", "productivity"]);
        data["recipe"]["stamp"]["maximum_productivity"] = json!(8);
        data["recipe"]["stamp"]["allow_productivity"] = json!(true);
        // (1-x/2048)*(1+x/1024) peaks at x=512, with output 9/8.
        let mut d = make_nauvis_project("sample", "normal", "normal", 9. / 8., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = vec!["b".into()];
        p.planning.preserve_existing_mechanics = true;
        let factory = p.factories_mut().next().unwrap();
        factory.external_inputs.clear();
        factory.mechanics = vec![
            saved(61, false, "stamp", 0),
            saved(62, true, "stamp", 100),
            saved(63, false, "stamp", 511),
            saved(64, false, "stamp", 513),
            // A press awaiting a recipe keeps its ID without taking an LP column.
            saved(65, true, "", 0),
        ]
        .into();
        with_cap_and_universe(&mut d, 1.01);
        let mut rt = Runtime::from_document(d).unwrap();
        disable_pricing(&mut rt);
        rt.install_context("bench".into(), PrototypeStore::load(&data).unwrap())
            .unwrap();
        let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("{:?}", result.status)
        };
        assert!((cost - 1.).abs() < 1e-8);
        assert_eq!(result.report.plan.as_ref().unwrap().candidates, 1201 - 3);
        candidate_prices::interior(
            rt.analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
                .unwrap(),
        );
        let scope = bench_factory(&rt);
        assert_eq!(
            scope.factory_entry(scope.index(MechanicId(65)).unwrap()),
            Some(saved(65, true, "", 0))
        );
        let manual = saved(62, true, "stamp", 100);
        assert_eq!(
            scope.factory_entry(scope.index(manual.id).unwrap()),
            Some(manual)
        );
        assert!(scope.rows().any(|row| {
            row.enabled && row.local().unwrap().modules.unwrap().modules.len() == 512
        }));
    });
}

#[test]
fn only_a_required_steam_producer_gets_a_real_module_loadout_after_apply() {
    column_generation_session(|| {
        let mut data = press(130);
        data["fluid"] = json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
        data["assembling-machine"]["press"]["fluid_boxes"] =
            json!([{"production_type":"output","volume":100,"pipe_connections":[]}]);
        data["recipe"]["witness"] = json!({"category":"pressing","energy_required":1,"enabled":true,
        "ingredients":[], "results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]});
        let steam = |temperature: [i32; 2]| DualVar::Fluid {
            name: "steam".into(),
            temperature: temperature.map(Into::into),
        };
        let mut d = make_nauvis_project("sample", "normal", "normal", 131., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = vec!["a".into(), "b".into()];
        p.planning.preserve_existing_mechanics = true;
        let f = p.factories_mut().next().unwrap();
        f.targets.push(FlowTarget {
            id: TargetId(2),
            flow: steam([120, 200]),
            amount: 1.,
        });
        f.external_inputs = vec![ExternalInput {
            id: ExternalInputId(8),
            flow: steam([500, 500]),
            penalty: 0.,
        }];
        // A hot supply can serve the interval directly. A colder one needs
        // the actual recipe, whose empty configuration and standalone heat
        // extractor are both explicitly disabled.
        f.mechanics = vec![
            saved(81, false, "witness", 0),
            MechanicEntry {
                id: MechanicId(82),
                enabled: false,
                mechanic: LocalActivity::fluid_heat(metatorio_core::mechanic::FluidHeatMechanic {
                    fluid: "steam".into(),
                    temperature: Some(165.into()),
                }),
            },
        ]
        .into();
        with_cap_and_universe(&mut d, 1.01);
        let store = PrototypeStore::load(&data).unwrap();
        for cold in [false, true] {
            if cold {
                d.projects[0]
                    .factories_mut()
                    .next()
                    .unwrap()
                    .external_inputs[0]
                    .flow = steam([100, 100]);
            }
            for apply in [false, true] {
                let mut rt = Runtime::from_document(d.clone()).unwrap();
                rt.install_context("bench".into(), store.clone()).unwrap();
                if apply {
                    let scope = AnalysisScope::Factory(FactoryId(2));
                    let snap = rt
                        .analysis_task(ProjectId(1), scope)
                        .unwrap()
                        .resolve()
                        .unwrap();
                    let q = AnalysisQuery::Frontier {
                        x: Indicator::Cost,
                        y: Indicator::Machines,
                        budgets: vec![],
                        budget: 5,
                        tolerance: 1e-6,
                    };
                    let run = snap.analyze_run(true, q, |_, _| {}).unwrap();
                    let report = run.report();
                    let AnalysisResult::Frontier(points) = &report.result else {
                        panic!()
                    };
                    let active = &points.points[0].mechanics;
                    assert_eq!(active.len(), 1 + usize::from(cold));
                    assert!(active.iter().all(|row| row.amount > 0.));
                    let witness = active.iter().find(|row| {
                        matches!(&row.column, PlanColumn::Factory(m)
                            if m.components().recipe.is_some_and(|r| r.id == "witness"))
                    });
                    assert_eq!(witness.is_some(), cold);
                    if let Some(row) = witness {
                        assert_eq!(
                            row.column.local().unwrap().modules.unwrap().modules.len(),
                            130
                        );
                        assert!((row.amount - 1. / 131.).abs() < 1e-8);
                    }
                    run.apply(&mut rt, 0).unwrap();
                } else {
                    disable_pricing(&mut rt);
                    let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
                    assert_eq!(result.report.conversion_witnesses, None);
                }
                let scope = bench_factory(&rt);
                assert_eq!(
                    cold,
                    scope.rows().any(|row| {
                        let m = row.local().unwrap();
                        row.enabled
                            && m.kind == MechanicKind::Recipe
                            && m.recipe.unwrap().id == "witness"
                            && m.modules.unwrap().modules.len() == 130
                    }),
                    "apply={apply} {:?}",
                    scope
                        .rows()
                        .map(|r| (r.enabled, r.local()))
                        .collect::<Vec<_>>()
                );
            }
        }
    });
}

// C(220,20) exceeds u64. Even a wide physical rank cannot distinguish the
// many later loads, but there are only 201 exact effects. Disabling the
// first full fill forces a different physical witness at the same optimum.
#[test]
fn more_than_usize_loads_can_still_have_a_small_exact_solution() {
    column_generation_session(|| {
        let mut data = press(200);
        let names: Vec<String> = (0..20).map(|i| format!("m{i:02}")).collect();
        let template = data["module"]["b"].clone();
        data["module"] = serde_json::Value::Object(
            names
                .iter()
                .map(|s| (s.clone(), template.clone()))
                .collect(),
        );
        // A second family cannot supply its named outlet. Proving that from
        // the physical product would never finish even though costs compress.
        data["fluid"] = json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
        data["assembling-machine"]["press"]["fluid_boxes"] = json!([
        {"production_type":"input","volume":100,"pipe_connections":[]},
        {"production_type":"output","volume":100,"pipe_connections":[]}]);
        data["recipe"]["catalyst"] = json!({"category":"pressing","energy_required":1,"enabled":true,
        "ingredients":[{"type":"fluid","name":"steam","temperature":165,"amount":1}],
        "results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]});
        // Also force the fuel-binding pass to inspect possible temperatures.
        data["assembling-machine"]["thermal-inlet"] = json!({
        "crafting_speed":1,"crafting_categories":["other"],"energy_usage":"1kW",
        "energy_source":{"type":"fluid","burns_fluid":false,
            "fluid_box":{"filter":"steam"},"effectivity":1,"maximum_temperature":500}});
        let store = PrototypeStore::load(&data).unwrap();
        let mut d = make_nauvis_project("sample", "normal", "normal", 201., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = names
            .iter()
            .map(|name| IdWithQuality::new(name, "normal"))
            .collect();
        p.planning.preserve_existing_mechanics = true;
        let factory = p.factories_mut().next().unwrap();
        factory.external_inputs.clear();
        let mut disabled = saved(70, false, "stamp", 200);
        disabled.mechanic.components_mut().modules.unwrap().modules = vec!["m19".into(); 200];
        factory.mechanics = vec![disabled].into();
        with_cap_and_universe(&mut d, 1.01);
        {
            let mut rt = Runtime::from_document(d.clone()).unwrap();
            PlanMode::Physical.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let before = rt.state().read_snapshot().export_document();
            let err = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap_err();
            assert!(err.to_string().contains("物理候选列表"), "{err}");
            assert_eq!(rt.state().read_snapshot().export_document(), before);
        }
        for budget in [false, true] {
            let mut doc = d.clone();
            if !budget {
                let (factory, remote) = crate::planner::paired(&mut doc.projects[0]);
                factory.budgets.clear();
                remote.budgets.clear();
            }
            let mut rt = Runtime::from_document(doc).unwrap();
            if budget {
                disable_pricing(&mut rt);
            }
            rt.install_context("bench".into(), store.clone()).unwrap();
            let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            assert!(matches!(result.status,SolveStatus::Solved{cost,..} if (cost-1.).abs()<1e-8));
            let row = bench_factory(&rt).rows().find(|r| r.enabled).unwrap();
            let m = row.local().unwrap().modules.unwrap();
            assert_eq!(m.modules.len(), 200);
            assert!(m.modules.iter().any(|i| i.id != "m19"));
            // Exact costing is representable. A distinct ID per physical
            // configuration is not. Never walk the catalyst product on the
            // way to reporting this limitation.
            let snap = rt
                .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
                .unwrap();
            let Err(error) = snap.recipe_quotes(|_, _| {}) else {
                panic!("expected overflow")
            };
            assert!(error.to_string().contains("可编号范围"), "{error}");
            let snap = rt
                .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
                .unwrap();
            let Err(error) = snap.candidate_recipe_prices(|_, _| {}) else {
                panic!("expected price index overflow")
            };
            assert!(error.to_string().contains("可编号范围"), "{error}");
            let result = rt.auto_plan_universe(ProjectId(1), UniverseId(3)).unwrap();
            assert!(
                matches!(result.status,metatorio_runtime::universe::UniverseSolveStatus::Solved{cost,..}
            if (cost-1.).abs()<1e-8)
            );
        }
    });
}

#[test]
fn a_cold_mine_cannot_exhaust_the_thermal_recipe_quote_index() {
    column_generation_session(|| {
        let mut data = press(0);
        data["fluid"] = json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
        data["assembling-machine"]["thermal"] = json!({
        "crafting_speed":1,"crafting_categories":["pressing"],"energy_usage":"1kW",
        "energy_source":{"type":"fluid","burns_fluid":false,
            "fluid_box":{"filter":"steam"},"effectivity":1,"maximum_temperature":500}});
        data["resource"] = json!({"ore":{"category":"basic-solid","minable":{"mining_time":1,
        "results":[{"type":"item","name":"sample","amount":1}]}}});
        data["mining-drill"] = json!({"wide-drill":{"resource_categories":["basic-solid"],
        "mining_speed":1,"energy_source":{"type":"void"},"module_slots":200,
        "allowed_effects":["speed","productivity","consumption","pollution"],
        "allowed_module_categories":["alias"]}});
        // More than usize physical ranks and C(204,4) distinct raw effects.
        // This family has no fluid output, so neither table is needed to quote.
        let effects = ["speed", "productivity", "consumption", "pollution"];
        let names: Vec<_> = (0..20).map(|i| format!("mine-{i}")).collect();
        for (i, name) in names.iter().enumerate() {
            let mut module = data["module"]["a"].clone();
            module["effect"] = json!({ (effects[i % effects.len()]): 0.25 });
            data["module"][name.as_str()] = module;
        }
        let mut d = make_nauvis_project("sample", "normal", "normal", 1., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = names.into_iter().map(IdWithQuality::from).collect();
        let f = p.factories_mut().next().unwrap();
        f.external_inputs.clear();
        f.mechanics = vec![saved(71, true, "stamp", 0)].into();
        let mut rt = Runtime::from_document(d).unwrap();
        rt.install_context("bench".into(), PrototypeStore::load(&data).unwrap())
            .unwrap();
        // Confirm that the huge mining family really is available.
        let project = ProjectId(1);
        let factory = FactoryId(2);
        PlanMode::Physical.install(&mut rt);
        let error = rt.auto_plan(project, factory).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("wide-drill") && message.contains("物理候选列表"),
            "{message}"
        );

        let book = rt
            .analysis_snapshot(project, AnalysisScope::Factory(factory))
            .unwrap()
            .recipe_quotes(|_, _| {})
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = book.page(0, 1, None).unwrap().result else {
            panic!()
        };
        assert_eq!(prices.quote_window.unwrap().total, 1);
        assert!(matches!(
            prices.recipes[0].fuel,
            Some(metatorio_core::Fuel::Fluid {
                temperature:Some(grade),
                ..
            }) if grade.degrees()==500.
        ));
    });
}

#[test]
fn quote_index_can_jump_to_the_last_physical_fill_without_pricing_the_prefix() {
    column_generation_session(|| {
        let mut data = press(200);
        data["module"]["c"] = data["module"]["a"].clone();
        data["module"]["d"] = data["module"]["a"].clone();
        let store = PrototypeStore::load(&data).unwrap();
        let mut d = make_nauvis_project("sample", "normal", "normal", 1., vec![]);
        let p = &mut d.projects[0];
        p.planning.enumerate_modules = ["a", "b", "c", "d"].map(Into::into).into();
        p.planning.preserve_existing_mechanics = true;
        let f = p.factories_mut().next().unwrap();
        f.external_inputs.clear();
        f.mechanics = vec![saved(71, true, "stamp", 0), saved(73, false, "stamp", 2)].into();
        let mut rt = Runtime::from_document(d).unwrap();
        rt.install_context("bench".into(), store).unwrap();
        let book = rt
            .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
            .unwrap()
            .recipe_quotes(|_, _| {})
            .unwrap();
        // C(204, 4) less the installed empty machine and the disabled 2-b fill.
        const TOTAL: usize = 70_058_751 - 2;
        // The host refuses an oversized response in the first batch. It can
        // still read the end without rerunning the optimum or visiting its prefix.
        let mut inspected = 0;
        assert!(book.suggested_rows(32 * 1024 * 1024) < 4096);
        let error = book
            .try_page(0, usize::MAX, None, |block| {
                inspected += block.len();
                Err(metatorio_runtime::RuntimeError::InvalidOperation(
                    "response too large",
                ))
            })
            .unwrap_err();
        assert!(error.to_string().contains("response too large"));
        assert!((1..=512).contains(&inspected));
        let page = book.page(TOTAL - 1, 32, Some("stamp")).unwrap();
        let AnalysisResult::RecipeLoss(last) = page.result else {
            panic!()
        };
        let w = last.quote_window.unwrap();
        assert_eq!((w.offset, w.total), (TOTAL - 1, TOTAL));
        assert_eq!(last.recipes.len(), 1);
        let row = &last.recipes[0];
        assert_eq!(row.id, MechanicId(TOTAL as u64));
        assert_eq!(row.modules.modules.len(), 200);
        assert!(
            row.modules
                .modules
                .iter()
                .all(|m| m == &row.modules.modules[0])
        );
        assert!(row.reduced_cost.unwrap() < 0.);
        let AnalysisResult::RecipeLoss(first) = book.page(0, 1, None).unwrap().result else {
            panic!()
        };
        assert_eq!(first.recipes[0].id, MechanicId(1));
        assert_eq!(first.recipes[0].modules.modules.len(), 1);
        let AnalysisResult::RecipeLoss(past) = book.page(usize::MAX, 1, None).unwrap().result
        else {
            panic!()
        };
        assert!(past.recipes.is_empty());
        assert_eq!(past.quote_window.unwrap().total, TOTAL);

        // Optimizing all candidates still includes the installed row. Only the
        // disabled fill is missing. The identical last fill now has zero loss.
        let full = rt
            .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap();
        let AnalysisResult::RecipeLoss(first) = full.page(0, 1, None).unwrap().result else {
            panic!()
        };
        assert_eq!(first.quote_window.unwrap().total, TOTAL + 1);
        assert!(!first.quotes);
        assert_eq!(first.recipes[0].id, MechanicId(0));
        assert_eq!(first.recipes[0].amount, 0.);
        let AnalysisResult::RecipeLoss(last) = full.page(TOTAL, 1, None).unwrap().result else {
            panic!()
        };
        assert_eq!(last.recipes[0].id, row.id);
        assert_eq!(last.recipes[0].modules, row.modules);
        assert!(last.recipes[0].reduced_cost.unwrap().abs() < 1e-8);
        assert_eq!(last.recipes[0].amount, 0.);
        assert!((last.cost - 1. / 201.).abs() < 1e-8);
    });
}

#[test]
fn mixed_front_and_tail_match_unpaged_quotes() {
    use metatorio_core::{Fuel, LocalLocatedMechanic};
    use metatorio_runtime::document::UniverseMechanicEntry;
    column_generation_session(|| {
        let mut data = press(7);
        data["planet"]["cold"] = json!({});
        data["quality"] = json!({"normal":{"level":0,"next":"rare"},"rare":{"level":2}});
        data["item"]["blank"] = json!({"stack_size":50,"weight":1000});
        data["fluid"] = json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
        data["recipe"]["stamp"]["ingredients"] = json!([{"type":"item","name":"blank","amount":1}]);
        data["recipe"]["second"] = data["recipe"]["stamp"].clone();
        data["recipe"]["second"]["energy_required"] = json!(2);
        data["assembling-machine"]["thermal"] = data["assembling-machine"]["press"].clone();
        data["assembling-machine"]["thermal"]["energy_usage"] = json!("60kW");
        data["assembling-machine"]["thermal"]["energy_source"] = json!({"type":"fluid","burns_fluid":false,
        "fluid_box":{"filter":"steam"},"scale_fluid_usage":true,"effectivity":1,"maximum_temperature":500});
        data["beacon"] = json!({"tower":{"distribution_effectivity":1,"module_slots":1,"energy_usage":"0W",
        "energy_source":{"type":"void"},"allowed_effects":["speed"],"allowed_module_categories":["alias"]}});
        let store = PrototypeStore::load(&data).unwrap();
        let tower = BeaconConfig {
            beacon: "tower".into(),
            count: 1,
            share: 1.,
            modules: vec![("a".into(), 1)],
        };
        let plan = AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: Vec::new(),
                beacons: vec![tower.clone()],
            },
        };
        for preserve in [false, true] {
            let mut d = make_nauvis_project(
                "sample",
                "normal",
                "rare",
                1.,
                vec![plan.clone(), plan.clone()],
            );
            let p = &mut d.projects[0];
            p.planning.enumerate_modules = vec!["a".into(), "b".into()];
            p.planning.preserve_existing_mechanics = preserve;
            p.settings.major_quality = "normal".into();
            let f = p.factories_mut().next().unwrap();
            f.external_inputs = vec![
                ExternalInput {
                    id: ExternalInputId(1),
                    flow: DualVar::Item("blank".into()),
                    penalty: 0.2,
                },
                ExternalInput {
                    id: ExternalInputId(2),
                    flow: DualVar::Fluid {
                        name: "steam".into(),
                        temperature: [165.into(); 2],
                    },
                    penalty: 0.1,
                },
            ];
            let mut heated = saved(8, false, "second", 7);
            assert_eq!(heated.mechanic.kind(), MechanicKind::Recipe);
            let m = heated.mechanic.components_mut();
            *m.machine.unwrap() = "thermal".into();
            m.recipe.unwrap().quality = "rare".into();
            *m.fuel.unwrap() = Some(Fuel::Fluid {
                fluid: "steam".into(),
                temperature: Some(165.into()),
            });
            let modules = m.modules.unwrap();
            modules.beacons.push(tower.clone());
            modules.modules = vec!["a".into(); 7];
            let mut first = heated.clone();
            first.id = MechanicId(9);
            first.enabled = true;
            let m = first.mechanic.components_mut();
            *m.recipe.unwrap() = "stamp".into();
            m.modules.unwrap().modules = vec!["a".into(), "b".into()];
            let mut unsorted = saved(11, true, "stamp", 2);
            unsorted.mechanic.components_mut().modules.unwrap().modules =
                vec!["b".into(), "a".into()];
            f.mechanics = vec![
                saved(4, true, "stamp", 0),
                saved(5, false, "stamp", 0),
                saved(6, false, "stamp", 1),
                saved(7, true, "second", 2),
                heated,
                first,
                unsorted,
            ]
            .into();
            let mut rows = f.mechanics.clone();
            with_cap_and_universe(&mut d, 1000.);
            let p = &mut d.projects[0];
            let (f, u) = crate::planner::paired(p);
            u.mechanics = rows
                .drain(..)
                .map(|r| UniverseMechanicEntry {
                    id: r.id,
                    enabled: r.enabled,
                    mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                        location: Location::planet("nauvis"),
                        mechanic: r.mechanic,
                    }),
                })
                .collect();
            u.mechanics.push(UniverseMechanicEntry {
                id: MechanicId(19),
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: Location::planet("cold"),
                    mechanic: saved(19, true, "second", 2).mechanic,
                }),
            });
            for budgets in [&mut f.budgets, &mut u.budgets] {
                budgets.push(Budget {
                    metric: Indicator::Machines,
                    min: None,
                    max: Some(0.01),
                    penalty: Some(0.1),
                });
            }
            let mut rt = Runtime::from_document(d).unwrap();
            rt.install_context("bench".into(), store.clone()).unwrap();
            for scope in [
                AnalysisScope::Factory(FactoryId(2)),
                AnalysisScope::Universe(UniverseId(3)),
            ] {
                let snap = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
                candidate_prices::compare_ordinary_layout(
                    rt.analysis_snapshot(ProjectId(1), scope).unwrap(),
                );
                let baseline = snap
                    .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
                    .unwrap();
                let AnalysisResult::RecipeLoss(old) = baseline.result else {
                    panic!()
                };
                assert!(old.recipes.iter().any(|r| r.budget_cost.abs() > 0.01));
                assert!(old.recipes.iter().any(|r| !r.modules.beacons.is_empty()));
                assert!(old.recipes.iter().any(|r| r.recipe.quality == "rare"));
                assert!(old.recipes.iter().any(|r| matches!(
                    r.fuel,
                    Some(Fuel::Fluid {
                        temperature:Some(grade),
                        ..
                    }) if grade.degrees()==165.
                )));
                assert!(old.recipes.iter().any(|r| matches!(
                    r.fuel,
                    Some(Fuel::Fluid {
                        temperature:Some(grade),
                        ..
                    }) if grade.degrees()==500.
                )));
                assert!(old.recipes.len() > 512);
                // 36 fills × 2 qualities × 2 tower states × 2 recipes ×
                // (one press + two inlet temperatures). Subtract three installed
                // rows, plus two disabled rows at the preserved site in either scope.
                // The other planet and orbit have only the 500 °C inlet.
                assert_eq!(
                    old.recipes.len(),
                    match scope {
                        AnalysisScope::Factory(_) if preserve => 859,
                        AnalysisScope::Factory(_) => 861,
                        AnalysisScope::Universe(_) if preserve => 2010,
                        AnalysisScope::Universe(_) => 2012,
                    }
                );
                let mut used = std::collections::HashSet::new();
                assert!(old.recipes.iter().all(|r| used.insert(r.id)));
                eprintln!(
                    "scope={scope:?} preserve={preserve} physical={}",
                    old.recipes.len()
                );
                let page = snap.recipe_quotes(|_, _| {}).unwrap();
                for keep in [None, Some("tam"), Some("econ"), Some("absent")] {
                    let rows = old
                        .recipes
                        .iter()
                        .filter(|r| keep.is_none_or(|k| r.recipe.id.contains(k)))
                        .collect::<Vec<_>>();
                    let total = rows.len();
                    let cuts = [
                        (0, total),
                        (0, 0),
                        (0, 1),
                        (1, 39),
                        (7, 513),
                        (511, 25),
                        (512, 8),
                        (total.saturating_sub(6), usize::MAX),
                        (total, 5),
                        (usize::MAX, 0),
                    ];
                    for (offset, limit) in cuts {
                        let report = page.page(offset, limit, keep).unwrap();
                        let AnalysisResult::RecipeLoss(got) = report.result else {
                            panic!()
                        };
                        assert_eq!(got.quote_window.unwrap().total, total);
                        let expected =
                            &rows[offset.min(total)..offset.saturating_add(limit).min(total)];
                        assert_eq!(got.recipes.len(), expected.len());
                        for (i, (a, b)) in expected.iter().zip(&got.recipes).enumerate() {
                            assert_eq!(
                                serde_json::to_value(a).unwrap(),
                                serde_json::to_value(b).unwrap(),
                                "index={i} {scope:?} {preserve:?} {keep:?} @{offset}/{limit}"
                            );
                        }
                    }
                }
            }
        }
    });
}
