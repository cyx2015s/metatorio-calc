//! Small, hand-solvable models. Run both planners on the same project, including
//! writeback and a fresh solve. No environment changes outside BENCH_LOCK.

use super::*;
use metatorio_core::{LocatedDualVar, Location};
use metatorio_runtime::ScopeAction;
use metatorio_runtime::document::{LocatedExternalInput, LocatedTarget, UniverseDocument};
use metatorio_runtime::{SolveStatus, UniverseId};
use serde_json::{Value, json};

fn item(quality: &str) -> DualVar {
    DualVar::Item(IdWithQuality::new("sample", quality))
}

fn sample_store(energy_source: Value, effect: Value, ingredients: Value) -> PrototypeStore {
    PrototypeStore::load(&sample_data(energy_source, effect, ingredients)).unwrap()
}

fn sample_data(energy_source: Value, effect: Value, ingredients: Value) -> Value {
    json!({
        "quality": {
            "normal": {"level": 0, "order": "a", "next": "rare", "next_probability": 1.0},
            "rare": {"level": 2, "order": "b"}
        },
        "item": {"sample": {"stack_size": 50, "weight": 1000}},
        "planet": {"nauvis": {}},
        "module": {"upgrade": {"category":"boost", "tier":1, "effect":effect,
                               "stack_size":50, "weight":1000}},
        "assembling-machine": {"machine":{
            "crafting_categories":["test"], "crafting_speed":1, "module_slots":1,
            "energy_usage":"60kW", "energy_source":energy_source,
            "allowed_effects":["consumption","quality","pollution","speed","productivity"],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe": {"recipe":{
            "category":"test", "enabled":true, "energy_required":1,
            "allow_productivity":true, "maximum_productivity":1, "allow_quality":true, "allow_consumption":true, "allow_speed":true,
            "ingredients":ingredients, "results":[{"type":"item","name":"sample","amount":1}]
        }}
    })
}

fn check(
    energy_source: Value,
    effect: Value,
    ingredients: Value,
    target: DualVar,
    source: Option<(DualVar, f64)>,
    expected: f64,
) {
    let store = sample_store(energy_source, effect, ingredients);
    check_model(store, target, source, expected);
}

fn check_model(
    store: PrototypeStore,
    target: DualVar,
    source: Option<(DualVar, f64)>,
    expected: f64,
) {
    check_writeback(model_project(target, source), store, expected);
}

fn model_project(target: DualVar, source: Option<(DualVar, f64)>) -> AppDocument {
    let mut doc = make_nauvis_project("sample", "normal", "rare", 1.0, vec![]);
    let project = &mut doc.projects[0];
    project.settings.major_quality = "normal".to_owned();
    project.planning.enumerate_modules = vec![IdWithQuality::new("upgrade", "normal")];
    let local = project.factories_mut().next().unwrap();
    local.targets[0].flow = target.clone();
    local.external_inputs = source
        .clone()
        .into_iter()
        .map(|(flow, penalty)| ExternalInput {
            id: ExternalInputId(1),
            flow,
            penalty,
        })
        .collect();
    let here = |v| LocatedDualVar::new(Location::planet("nauvis"), v);
    let sibling = UniverseDocument {
        id: UniverseId(3),
        strict_source: true,
        targets: vec![LocatedTarget {
            id: TargetId(2),
            flow: here(target),
            amount: 1.0,
        }],
        external_inputs: source
            .into_iter()
            .map(|(flow, penalty)| LocatedExternalInput {
                id: ExternalInputId(2),
                flow: here(flow),
                penalty,
            })
            .collect(),
        ..Default::default()
    };
    project.scopes.push(sibling.into());

    doc
}

fn check_writeback(doc: AppDocument, store: PrototypeStore, expected: f64) {
    column_generation_session(|| {
        let run = |mode: PlanMode| {
            let mut rt = Runtime::from_document(doc.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let local =
                rt.auto_plan(ProjectId(1), FactoryId(2))
                    .map(|s| match s.into_result().status {
                        SolveStatus::Solved { cost, .. } => cost,
                        other => panic!("factory writeback: {other:?}"),
                    });
            let located =
                rt.auto_plan(ProjectId(1), UniverseId(3))
                    .map(|s| match s.into_result().status {
                        SolveStatus::Solved { cost, .. } => cost,
                        other => panic!("universe writeback: {other:?}"),
                    });
            [local, located]
        };
        let full = run(PlanMode::Physical);
        let cg = run(PlanMode::Optimized);
        assert!(
            full.iter().chain(&cg).all(|cost| cost
                .as_ref()
                .is_ok_and(|cost| (cost - expected).abs() < 1e-7)),
            "expected {expected} in factory and universe, full {full:?}, CG {cg:?}"
        );
    });
}

#[test]
fn a_nonuniform_quality_chain_keeps_the_only_reachable_rare_route() {
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"quality":1.}),
        json!([{"type":"item","name":"raw","amount":1}]),
    );
    data["quality"]["normal"]["next"] = json!("uncommon");
    data["quality"]["normal"]["chain_probability"] = json!(0);
    data["quality"]["uncommon"] =
        json!({"level":1,"next":"rare","next_probability":1,"chain_probability":1});
    data["item"]["raw"] = json!({"stack_size":50,"weight":1000});
    // Only normal raw material is available. A single quality roll
    // reaches uncommon, whose continuation to rare is certain.
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("rare"),
        Some((DualVar::Item("raw".into()), 1.)),
        2.,
    );
}

#[test]
fn a_drill_can_reach_the_target_only_by_combining_a_roll_and_an_offset() {
    let mut data = sample_data(json!({"type":"void"}), json!({"quality":1.}), json!([]));
    data["quality"]["normal"]["next"] = json!("uncommon");
    data["quality"]["uncommon"] = json!({"level":1,"next":"rare","chain_probability":0});
    data["recipe"] = json!({});
    data["resource"] = json!({"vein":{"minable":{"mining_time":1,"results":[
        {"type":"item","name":"sample","amount":2,"probability":0.5,
            "affected_by_quality":false,"quality_change":1}
    ]}}});
    data["mining-drill"] = json!({"drill":{
        "resource_categories":["basic-solid"],"mining_speed":1,"module_slots":1,
        "energy_source":{"type":"void"},"allowed_effects":["quality"],
        "collision_box":[[-0.5,-0.5],[0.5,0.5]]
    }});
    // One tile drilling once per second, consuming one unit of ore at price 1.
    // No roll would give only uncommon. A second roll is impossible.
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("rare"),
        Some((DualVar::Entity("vein".into()), 1.)),
        2.,
    );
}

#[test]
fn a_productivity_cycle_returns_only_the_eligible_part_of_a_fluid_range() {
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"productivity":1.}),
        json!([]),
    );
    data["fluid"] = json!({"juice":{"default_temperature":25,"max_temperature":100}});
    data["assembling-machine"]["machine"]["fluid_boxes"] =
        json!([{"production_type":"output","volume":200,"pipe_connections":[]}]);
    data["recipe"]["recipe"]["results"] = json!([{
        "type":"fluid","name":"juice","amount_min":90,"amount_max":100,
        "ignored_by_productivity":10
    }]);
    let target = DualVar::Fluid {
        name: "juice".into(),
        temperature: [25.into(); 2],
    };
    let mut doc = model_project(target, None);
    let project = &mut doc.projects[0];
    project.settings.quality_limit = Some("normal".into());
    // One ordinary and one productivity output per second. These bounds
    // were observed independently in tests/factorio/products.py.
    let (local, universe) = crate::planner::paired(project);
    local.targets[0].amount = 180.;
    universe.targets[0].amount = 180.;
    check_writeback(doc, PrototypeStore::load(&data).unwrap(), 1.);
}

#[test]
fn zero_net_seed_can_upgrade_returned_ingredients() {
    // A normal sample cancels itself in the seed. With the module the same
    // column needs 0.25 normal and produces 0.25 rare. Four machines + one input.
    check(
        json!({"type":"void"}),
        json!({"quality":0.25}),
        json!([{"type":"item","name":"sample","amount":1}]),
        item("rare"),
        Some((item("normal"), 3.0)),
        7.0,
    );
}

#[test]
fn empty_restricted_master_can_gain_its_first_column_in_phase_one() {
    // A steady-state catalyst loop has no net input. Startup stock is outside
    // this LP. The seed disappears completely, but productivity yields 0.5/s.
    check(
        json!({"type":"void"}),
        json!({"productivity":0.5}),
        json!([{"type":"item","name":"sample","amount":1}]),
        item("normal"),
        None,
        2.0,
    );
}

#[test]
fn phase_one_must_price_the_only_source_of_rare_output() {
    // One craft per million seconds and a 1% chance of upgrading. The only
    // feasible column has reduced cost -1e-8 against the artificial variable.
    let mut data = sample_data(json!({"type":"void"}), json!({"quality":0.01}), json!([]));
    data["recipe"]["recipe"]["energy_required"] = json!(1_000_000);
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("rare"),
        None,
        1e8,
    );
}

#[test]
fn phase_two_must_retain_speed_savings_between_large_dual_prices() {
    // Both recipes consume exactly one raw per sample. A signed target
    // supplies all but 2^-20 of it, which costs 2^24 per unit, hence 16.
    // The upgrade doubles speed, saving half a machine. Its reduced cost
    // is 1 + 2 * 2^24 - 2 * (2^24 + 1) = -1, even though the dual prices
    // are much larger than the entire objective.
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"speed":1}),
        json!([{"type":"item","name":"raw","amount":1}]),
    );
    data["item"]["raw"] = json!({"stack_size":50,"weight":1000});
    let raw = DualVar::Item(IdWithQuality::new("raw", "normal"));
    let mut doc = model_project(item("normal"), Some((raw.clone(), 2f64.powi(24))));
    let project = &mut doc.projects[0];
    project.settings.quality_limit = Some("normal".into());
    let amount = -1. + 2f64.powi(-20);
    let (local, universe) = crate::planner::paired(project);
    local.targets.push(FlowTarget {
        id: TargetId(3),
        flow: raw.clone(),
        amount,
    });
    universe.targets.push(LocatedTarget {
        id: TargetId(3),
        flow: LocatedDualVar::new(Location::planet("nauvis"), raw),
        amount,
    });
    check_writeback(doc, PrototypeStore::load(&data).unwrap(), 16.5);
}

#[test]
fn small_net_return_is_not_hidden_by_the_gross_catalyst_flow() {
    // 60,000 circulate per second; only one is productivity-eligible.
    // Matching the target takes 256 machines. Gross normalization would
    // incorrectly suppress a real negative reduced cost in Phase I.
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"productivity":1./256.}),
        json!([{"type":"item","name":"sample","amount":60000}]),
    );
    data["recipe"]["recipe"]["results"][0] = json!({
        "type":"item","name":"sample","amount":60000,"ignored_by_productivity":59999
    });
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("normal"),
        None,
        256.,
    );
    data["assembling-machine"]["machine"]["energy_source"] = json!({"type":"electric"});
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("normal"),
        Some((DualVar::Electricity, 0.)),
        256.,
    );
}

#[test]
fn signed_expression_and_zero_member_match_in_both_scopes() {
    use metatorio_runtime::document::{TargetExpression, TargetTerm};
    use metatorio_runtime::id::TargetTermId;
    // The upgraded steady-state column consumes 0.25 normal and produces
    // 0.25 rare. Thus (-2 normal + rare) = 3 needs four machines.
    // A zero coefficient leaves the grid closed. Only an explicit free
    // supply can recover the same cost as a void machine.
    for sign in [1., -1.] {
        for electricity in [true, false] {
            let store = sample_store(
                if electricity {
                    json!({"type":"electric"})
                } else {
                    json!({"type":"void"})
                },
                json!({"quality":0.25}),
                json!([{"type":"item","name":"sample","amount":1}]),
            );
            let mut doc = make_nauvis_project("sample", "normal", "rare", 1., vec![]);
            let project = &mut doc.projects[0];
            project.settings.major_quality = "normal".into();
            project.planning.enumerate_modules = vec![IdWithQuality::new("upgrade", "normal")];
            let mut terms = vec![(item("normal"), -2. * sign), (item("rare"), sign)];
            if electricity {
                terms.push((DualVar::Electricity, 0.));
            }
            let factory = project.factories_mut().next().unwrap();
            factory.targets.clear();
            factory.external_inputs.clear();
            factory.target_expressions = vec![TargetExpression {
                constant: 3. * sign,
                terms: terms
                    .iter()
                    .enumerate()
                    .map(|(i, (flow, coefficient))| TargetTerm {
                        id: TargetTermId(i as u64 + 1),
                        flow: flow.clone(),
                        coefficient: *coefficient,
                    })
                    .collect(),
                ..Default::default()
            }];
            let sibling = UniverseDocument {
                id: UniverseId(3),
                strict_source: true,
                target_expressions: vec![TargetExpression {
                    constant: 3. * sign,
                    terms: terms
                        .into_iter()
                        .enumerate()
                        .map(|(i, (flow, coefficient))| TargetTerm {
                            id: TargetTermId(i as u64 + 1),
                            flow: LocatedDualVar::new(Location::planet("nauvis"), flow),
                            coefficient,
                        })
                        .collect(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            project.scopes.push(sibling.into());
            if electricity {
                column_generation_session(|| {
                    for mode in [PlanMode::Physical, PlanMode::Optimized] {
                        let mut rt = Runtime::from_document(doc.clone()).unwrap();
                        mode.install(&mut rt);
                        rt.install_context("bench".into(), store.clone()).unwrap();
                        assert_infeasible_plan(&mut rt, ProjectId(1), FactoryId(2));
                        assert_infeasible_plan(&mut rt, ProjectId(1), UniverseId(3));
                    }
                });
                let p = &mut doc.projects[0];
                let (local, universe) = crate::planner::paired(p);
                local.external_inputs.push(ExternalInput {
                    id: ExternalInputId(12),
                    flow: DualVar::Electricity,
                    penalty: 0.,
                });
                universe.external_inputs.push(LocatedExternalInput {
                    id: ExternalInputId(13),
                    flow: LocatedDualVar::new(Location::planet("nauvis"), DualVar::Electricity),
                    penalty: 0.,
                });
            }
            check_writeback(doc, store, 4.);
        }
    }
}

#[test]
fn delayed_heat_demand_participates_in_temperature_conversions() {
    // At 1000 J/tick, the empty machine requires 501 °C, the upgrade 500.5 °C.
    // Only the latter can run, and only through the 500.75 -> 500.5 conversion.
    check(
        json!({"type":"heat","min_working_temperature":500, "max_temperature":1000,
               "specific_heat":"1kJ","max_transfer":"1MW"}),
        json!({"consumption":-0.5}),
        json!([]),
        item("normal"),
        Some((DualVar::heat_at(500.75), 1e-4)),
        4.0,
    );
}

#[test]
fn explicit_pollution_target_prices_electric_modules() {
    // One emission per second, doubled by the module. Surplus items are allowed.
    check(
        json!({"type":"electric","emissions_per_minute":{"pollution":60}}),
        json!({"pollution":1}),
        json!([]),
        DualVar::Pollution {
            name: "pollution".into(),
        },
        Some((DualVar::Electricity, 0.0)),
        0.5,
    );
}

#[test]
fn costly_upgrades_do_not_force_filled_slots() {
    // Empty: 1 + 60 kW * 0.0001 = 7. Filled: (1 + 240 kW * 0.0001) / 2 = 12.5.
    check(
        json!({"type":"electric","drain":"0W"}),
        json!({"speed":1,"consumption":3}),
        json!([]),
        item("normal"),
        Some((DualVar::Electricity, 1e-4)),
        7.0,
    );
}

fn six_modules(slots: usize) -> (AppDocument, PrototypeStore) {
    let mut doc = model_project(item("normal"), None);
    let mut data = sample_data(json!({"type":"void"}), json!({"speed":1}), json!([]));
    data["assembling-machine"]["machine"]["module_slots"] = json!(slots);
    for (index, effect) in [
        json!({"productivity":1}),
        json!({"speed":0.01}),
        json!({"speed":0.02}),
        json!({"speed":0.03}),
        json!({"speed":0.04}),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("option-{index}");
        let mut module = data["module"]["upgrade"].clone();
        module["effect"] = effect;
        data["module"][&name] = module;
        doc.projects[0]
            .planning
            .enumerate_modules
            .push(IdWithQuality::new(name, "normal"));
    }
    (doc, PrototypeStore::load(&data).unwrap())
}

#[test]
fn six_compatible_modules_keep_the_mixed_optimum() {
    // One speed + one productivity gives 2 * 2 = 4 per second.
    // Pure fills achieve at most 3 (speed) or 2 (productivity cap).
    let (doc, store) = six_modules(2);
    check_writeback(doc, store, 0.25);
}

fn mixed_fixture(types: usize, slots: usize) -> (AppDocument, Value) {
    let mut doc = model_project(item("normal"), None);
    let mut data = sample_data(json!({"type":"void"}), json!({"speed":1}), json!([]));
    data["assembling-machine"]["machine"]["module_slots"] = json!(slots);
    for n in 1..types {
        let name = format!("option-{n}");
        let effect = if n == 1 {
            json!({"productivity":1})
        } else {
            json!({"speed":0.125})
        };
        data["module"][&name] =
            json!({"tier":1, "category":"boost", "effect":effect,"stack_size":50,"weight":1000});
        doc.projects[0]
            .planning
            .enumerate_modules
            .push(IdWithQuality::from(name));
    }
    (doc, data)
}

fn mixed_loadout(types: usize, slots: usize) {
    let (doc, data) = mixed_fixture(types, slots);
    // One productivity module reaches the 100% cap, so every
    // remaining position must be filled with the fastest module.
    check_writeback(
        doc,
        PrototypeStore::load(&data).unwrap(),
        1. / (2. * slots as f64),
    );
}

#[test]
fn seventeenth_slot_can_require_a_mix() {
    mixed_loadout(3, 17);
}

#[test]
fn both_quality_bonuses_count_in_a_beaconed_mix() {
    let (mut doc, mut data) = mixed_fixture(3, 16);
    data["assembling-machine"]["machine"]["quality_affects_module_slots"] = json!(true);
    data["quality"]["normal"]["crafting_machine_module_slots_bonus"] = json!(1);
    data["quality"]["normal"]["beacon_module_slots_bonus"] = json!(1);
    data["beacon"]["tower"] = json!({
        "module_slots":24,"quality_affects_module_slots":true,"distribution_effectivity":1,
        "energy_source":{"type":"void"},"energy_usage":"0W","allowed_effects":["speed"],
        "collision_box":[[-0.5,-0.5],[0.5,0.5]]
    });
    doc.projects[0]
        .planning
        .enumerate_beacons
        .push(AutoBeaconPlan {
            module_config: ModuleConfig {
                beacons: vec![BeaconConfig {
                    beacon: "tower".into(),
                    modules: vec![("upgrade".into(), 25)],
                    count: 1,
                    share: 1.,
                }],
                ..Default::default()
            },
            ..Default::default()
        });
    // Machine and tower each cost 1. One productivity and sixteen speed
    // modules plus 25 in the tower give (1+16+25)*2=84 items/s.
    check_writeback(doc, PrototypeStore::load(&data).unwrap(), 1. / 42.);
}

#[test]
fn twenty_fifth_slot_can_require_a_mix() {
    mixed_loadout(2, 25);
}

#[test]
fn six_module_catalogue_can_require_a_seven_slot_mix() {
    mixed_loadout(6, 7);
}

#[test]
#[ignore = "prices 1,947,792 loadouts per scan without constructing a full model"]
fn millions_of_loadouts_use_the_best_mixed_machine_in_both_scopes() {
    column_generation_session(|| {
        let (doc, store) = six_modules(30);
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("bench".into(), store).unwrap();
        let local = rt
            .auto_plan(ProjectId(1), FactoryId(2))
            .unwrap()
            .into_result();
        let located = rt
            .auto_plan(ProjectId(1), UniverseId(3))
            .unwrap()
            .into_result();
        assert!(matches!(local.status, SolveStatus::Solved {cost,..} if (cost-1./60.).abs()<1e-8));
        assert!(
            matches!(located.status, SolveStatus::Solved {cost,..} if (cost-1./60.).abs()<1e-8)
        );
        for report in [local.report, located.report] {
            assert_eq!(report.plan.as_ref().unwrap().candidates_used, 1);
            assert!(matches!(
                report.plan.as_ref().unwrap().method,
                metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
            ));
            assert!(report.plan.as_ref().unwrap().candidates < 100);
            assert!(report.planning_notices.is_empty());
        }
    });
}

#[test]
fn leaving_four_of_thirty_two_slots_empty_is_strictly_better() {
    let doc = model_project(item("normal"), None);
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"speed":-1./64., "productivity":1./8.}),
        json!([]),
    );
    data["assembling-machine"]["machine"]["module_slots"] = json!(32);
    data["recipe"]["recipe"]["maximum_productivity"] = json!(8);
    // (1 - x/64) * (1 + x/8) has its unique maximum 81/32 at x = 28.
    // Both 24 modules and a full machine yield only 5/2 per second.
    check_writeback(doc, PrototypeStore::load(&data).unwrap(), 32. / 81.);
}

#[test]
fn large_module_catalogue_is_complete_in_both_scopes_and_queries() {
    use metatorio_runtime::analysis::{AnalysisQuery, AnalysisScope};

    column_generation_session(|| {
        let (doc, store) = six_modules(7);
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = Runtime::from_document(doc.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let local = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            let located = rt.auto_plan(ProjectId(1), UniverseId(3)).unwrap();
            assert!(
                matches!(local.status, SolveStatus::Solved {cost,..} if (cost-1./14.).abs()<1e-8)
            );
            assert!(
                matches!(located.status, SolveStatus::Solved {cost,..} if (cost-1./14.).abs()<1e-8)
            );
            assert!(local.report.planning_notices.is_empty());
            assert!(located.report.planning_notices.is_empty());
            for scope in [
                AnalysisScope::Factory(FactoryId(2)),
                AnalysisScope::Universe(UniverseId(3)),
            ] {
                let snap = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
                let current = snap
                    .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                    .unwrap();
                assert!(current.planning_notices.is_empty());
                let metatorio_runtime::analysis::AnalysisResult::RecipeLoss(baseline) =
                    current.result
                else {
                    panic!("expected recipe prices")
                };
                assert_eq!(baseline.recipes.len(), 1);
                for (candidates, query) in [
                    (true, AnalysisQuery::RecipeLoss),
                    (false, AnalysisQuery::RecipeQuotes),
                ] {
                    let report = snap.analyze(candidates, &query, |_, _| {}).unwrap();
                    assert!(report.planning_notices.is_empty());
                    let metatorio_runtime::analysis::AnalysisResult::RecipeLoss(prices) =
                        report.result
                    else {
                        panic!("expected recipe prices")
                    };
                    // Six allowed modules in seven slots have C(13,6)
                    // distinct physical assignments for one normal recipe.
                    // Additional quotes exclude the installed configuration.
                    let mut seen = std::collections::HashSet::new();
                    let installed = baseline.recipes.iter().filter(|_| prices.quotes);
                    for row in prices.recipes.iter().chain(installed) {
                        if row.recipe.quality != "normal"
                            || row
                                .location
                                .as_ref()
                                .is_some_and(|l| *l != Location::planet("nauvis"))
                        {
                            continue;
                        }
                        let mut load = row
                            .modules
                            .modules
                            .iter()
                            .map(|i| &i.id)
                            .collect::<Vec<_>>();
                        load.sort_unstable();
                        assert!(seen.insert(load), "duplicate physical choice");
                    }
                    assert_eq!(seen.len(), 1716);
                    assert_eq!(prices.quotes, !candidates);
                    assert!((prices.cost - 1. / 14.).abs() < 1e-8);
                }
            }
        }
    });
}

#[test]
fn correcting_an_unavailable_quality_restores_the_seven_slot_mix() {
    use metatorio_runtime::{AppMessage, TargetAction};

    column_generation_session(|| {
        let (doc, store) = six_modules(7);
        let project = doc.projects[0].id;
        let factory = doc.projects[0].factories().next().unwrap();
        let universe = doc.projects[0].universes().next().unwrap();
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = Runtime::from_document(doc.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            // No module improves quality. Both orders become feasible again
            // when the user undoes the target edits without touching the slots.
            rt.dispatch(AppMessage::edit(
                project,
                factory.id,
                ScopeAction::Target(TargetAction::SetFlow {
                    target: factory.targets[0].id,
                    resource: item("rare").into(),
                }),
            ))
            .unwrap();
            rt.dispatch(AppMessage::edit(
                project,
                universe.id,
                ScopeAction::Target(TargetAction::SetFlow {
                    target: universe.targets[0].id,
                    resource: LocatedDualVar::new(Location::planet("nauvis"), item("rare")).into(),
                }),
            ))
            .unwrap();
            assert_infeasible_plan(&mut rt, project, factory.id);
            assert_infeasible_plan(&mut rt, project, universe.id);
            rt.undo().unwrap();
            rt.undo().unwrap();
            assert_eq!(rt.state().read_snapshot().export_document(), doc);

            // Six speed modules and one productivity module give 14 items/s.
            let local = rt.auto_plan(project, factory.id).unwrap().into_result();
            let located = rt.auto_plan(project, universe.id).unwrap().into_result();
            assert!(
                matches!(local.status, SolveStatus::Solved { cost, flows, .. }
                if (cost - 1. / 14.).abs() < 1e-8 && flows.iter().any(|f|
                    f.resource.is_balance(&factory.targets[0].flow) && (f.amount - 1.).abs() < 1e-8))
            );
            assert!(
                matches!(located.status, SolveStatus::Solved { cost, flows, .. }
                if (cost - 1. / 14.).abs() < 1e-8 && flows.iter().any(|f|
                    f.resource.is_balance(&universe.targets[0].flow) && (f.amount - 1.).abs() < 1e-8))
            );
        }
    });
}

fn check_transport(
    with_local_recipe: bool,
    target: LocatedDualVar,
    amount: f64,
    expression: bool,
    source: Option<(LocatedDualVar, f64)>,
    expected: f64,
) {
    use metatorio_runtime::document::{LocatedTargetExpression, TargetTerm};
    column_generation_session(|| {
        let store = if with_local_recipe {
            sample_store(
                json!({"type":"void"}),
                json!({}),
                json!([{"type":"item","name":"sample","amount":1}]),
            )
        } else {
            PrototypeStore::load(&json!({
                "quality":{"normal":{"level":0}}, "planet":{"nauvis":{}},
                "item":{"sample":{"stack_size":50,"weight":1000}}
            }))
            .unwrap()
        };
        let mut doc = make_nauvis_project("sample", "normal", "normal", 1.0, vec![]);
        let project = &mut doc.projects[0];
        project.planning.enumerate_modules.clear();
        project
            .settings
            .orbital_transport_costs
            .orbital_drop_per_stack = 50.0;
        project
            .settings
            .orbital_transport_costs
            .rocket_export_per_kg = 3.0;
        let mut universe = UniverseDocument {
            id: UniverseId(3),
            strict_source: true,
            external_inputs: source
                .into_iter()
                .map(|(flow, penalty)| LocatedExternalInput {
                    id: ExternalInputId(3),
                    flow,
                    penalty,
                })
                .collect(),
            ..Default::default()
        };
        if expression {
            universe.target_expressions.push(LocatedTargetExpression {
                constant: -2.0 * amount,
                terms: vec![TargetTerm {
                    flow: target,
                    coefficient: -2.0,
                    ..Default::default()
                }],
                ..Default::default()
            });
        } else {
            universe.targets.push(LocatedTarget {
                id: TargetId(3),
                flow: target,
                amount,
            });
        }
        let sibling = universe;
        project.scopes.push(sibling.into());
        let run = |mode: PlanMode| {
            let mut rt = Runtime::from_document(doc.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            rt.auto_plan(ProjectId(1), UniverseId(3))
                .map(|s| match s.into_result().status {
                    SolveStatus::Solved { cost, .. } => cost,
                    other => panic!("universe writeback: {other:?}"),
                })
        };
        let full = run(PlanMode::Physical);
        let cg = run(PlanMode::Optimized);
        assert!(
            [&full, &cg].iter().all(|cost| cost
                .as_ref()
                .is_ok_and(|cost| (cost - expected).abs() < 1e-7)),
            "expected {expected}, full {full:?}, CG {cg:?}"
        );
    });
}

#[test]
fn cargo_only_seed_without_local_machines() {
    check_transport(
        false,
        LocatedDualVar::new(Location::planet("nauvis"), item("normal")),
        1.,
        false,
        Some((LocatedDualVar::new(Location::Space, item("normal")), 3.)),
        4.,
    );
}

#[test]
fn signed_space_targets_can_force_a_drop_into_surplus() {
    for expression in [false, true] {
        check_transport(
            true,
            LocatedDualVar::new(Location::Space, item("normal")),
            -1.,
            expression,
            None,
            1.,
        );
    }
}

#[test]
fn signed_planet_targets_can_force_export_into_surplus() {
    let here = |flow| LocatedDualVar::new(Location::planet("nauvis"), flow);
    check_transport(
        true,
        here(item("normal")),
        -1.,
        false,
        Some((here(DualVar::RocketWeightCapacity), 0.002)),
        5.,
    );
}

#[test]
fn signed_weight_capacity_target_prices_unmentioned_cargo() {
    let here = |flow| LocatedDualVar::new(Location::planet("nauvis"), flow);
    // An external sample at 0.5 is cheaper than dropping one back for 1.
    check_transport(
        true,
        here(DualVar::RocketWeightCapacity),
        -1000.,
        false,
        Some((here(item("normal")), 0.5)),
        3.5,
    );
}

#[test]
fn preserving_disabled_mechanic_excludes_it_from_pricing() {
    use metatorio_core::{LocalActivity, RecipeMechanic};
    use metatorio_runtime::document::MechanicEntry;
    use metatorio_runtime::id::MechanicId;

    column_generation_session(|| {
        let mut data = sample_data(json!({"type":"void"}), json!({"speed":1}), json!([]));
        data["module"]["equivalent"] = data["module"]["upgrade"].clone();
        let store = PrototypeStore::load(&data).unwrap();
        let mut doc = make_nauvis_project("sample", "normal", "normal", 1., vec![]);
        let project = &mut doc.projects[0];
        project.planning.preserve_existing_mechanics = true;
        project.planning.enumerate_modules = vec![IdWithQuality::new("upgrade", "normal")];
        let config = ModuleConfig {
            modules: project.planning.enumerate_modules.clone(),
            ..Default::default()
        };
        let ground = project.factories_mut().next().unwrap();
        ground.external_inputs.clear();
        ground.mechanics = vec![MechanicEntry {
            id: MechanicId(8),
            enabled: false,
            mechanic: LocalActivity::recipe(RecipeMechanic {
                recipe: IdWithQuality::new("recipe", "normal"),
                machine: IdWithQuality::new("machine", "normal"),
                module_config: config,
                fuel: None,
            }),
        }]
        .into();
        for expected in [1., 0.5] {
            let run = |mode: PlanMode| {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let result = rt.auto_plan(ProjectId(1), FactoryId(2));
                let factory = bench_factory(&rt);
                let original = &doc.projects[0].factories().next().unwrap().mechanics[0];
                let config = original.mechanic.components();
                assert!(
                    factory.rows().any(|e| e.id == original.id
                        && e.enabled == original.enabled
                        && e.local() == Some(config)),
                    "disabled entry was modified"
                );
                assert!(
                    factory
                        .rows()
                        .all(|e| !e.enabled || e.local() != Some(config)),
                    "disabled configuration was regenerated"
                );
                result.map(|s| match s.into_result().status {
                    SolveStatus::Solved { cost, .. } => cost,
                    other => panic!("factory writeback: {other:?}"),
                })
            };
            let full = run(PlanMode::Physical);
            let cg = run(PlanMode::Optimized);
            assert!(
                [&full, &cg].iter().all(|cost| cost
                    .as_ref()
                    .is_ok_and(|cost| (cost - expected).abs() < 1e-7)),
                "expected {expected}, full {full:?}, CG {cg:?}"
            );
            // 'upgrade' occurs first in the one-slot enumeration. An equally
            // effective, allowed alternative must survive effect deduplication.
            doc.projects[0]
                .planning
                .enumerate_modules
                .insert(0, IdWithQuality::new("equivalent", "normal"));
        }
    });
}
