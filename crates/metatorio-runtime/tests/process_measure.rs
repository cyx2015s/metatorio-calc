//! Assignment cannot be identified from machine and recipe totals alone.
//! Each row consumes one unit of the matching pair per full-load equivalent.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic,
    Location, ModuleConfig, RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{analysis::*, solve::PlanMethod, *};
use serde_json::json;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
const UNIVERSE: UniverseId = UniverseId(3);
const SCOPES: [AnalysisScope; 2] = [
    AnalysisScope::Factory(FACTORY),
    AnalysisScope::Universe(UNIVERSE),
];

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn process(machine: IdWithQuality, recipe: IdWithQuality) -> Measure {
    Measure::Process { machine, recipe }
}

fn cap(metric: Indicator, max: f64) -> Budget {
    Budget {
        metric,
        min: None,
        max: Some(max),
        penalty: None,
    }
}

fn limit(measure: Measure) -> LinearIndicator {
    LinearIndicator {
        version: 1,
        id: "test:line".into(),
        label: "Line capacity".into(),
        unit: "points".into(),
        assumptions: vec![],
        terms: vec![LinearTerm {
            location: None,
            measure,
            factor: 2.,
        }],
    }
}

// Each machine needs two seconds per cycle. The first pricing round starts
// with empty slots. Only the delayed fast variants can meet both targets
// within one machine of each type.
fn fixture(pairs: &[(&str, &str)], budgets: Vec<Budget>, buy_x: bool) -> Runtime {
    let press = json!({
        "crafting_categories":["crafting"],"crafting_speed":1,
        "collision_box":[[-0.5,-0.5],[0.5,0.5]],
        "module_slots":1,"allowed_effects":["speed"],
        "energy_usage":"0W","energy_source":{"type":"void"},
        "surface_conditions":[{"property":"pressure","min":1}]
    });
    let recipe = |item: &str| {
        json!({
            "enabled":true,"energy_required":2,"allow_speed":true,"ingredients":[],
            "results":[{"type":"item","name":item,"amount":1}]
        })
    };
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{"surface_properties":{"pressure":1}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "quality":{"normal":{"level":0,"next":"uncommon"},"uncommon":{"level":1}},
        "item":{"x":{"stack_size":1,"weight":1000},"y":{"stack_size":1,"weight":1000}},
        "module":{"fast":{"category":"speed","tier":1,"effect":{"speed":1},"stack_size":1}},
        "assembling-machine":{"m1":press,"m2":press},
        "recipe":{"r1":recipe("x"),"r2":recipe("y")}
    }))
    .unwrap();
    let site = Location::planet("nauvis");
    let mut factory = FactoryDocument {
        id: FACTORY,
        settings: FactorySettings {
            planet: Some("nauvis".into()),
            ..Default::default()
        },
        strict_source: true,
        strict_sink: true,
        budgets,
        ..Default::default()
    };
    let mut universe = UniverseDocument {
        id: UNIVERSE,
        strict_source: true,
        strict_sink: true,
        budgets: factory.budgets.clone(),
        ..Default::default()
    };
    for budget in &mut universe.budgets {
        if let Indicator::Linear(metric) = &mut budget.metric {
            for term in &mut metric.terms {
                term.location = Some(site.clone());
            }
            // The same pair in space must not set the weight on Nauvis.
            metric.terms.push(LinearTerm {
                location: Some(Location::space()),
                measure: metric.terms[0].measure.clone(),
                factor: 19.,
            });
        }
    }
    for (i, &(machine, recipe)) in pairs.iter().enumerate() {
        let mechanic = LocalActivity::recipe(RecipeMechanic {
            machine: id(machine),
            recipe: id(recipe),
            module_config: ModuleConfig {
                modules: vec![id("fast")],
                ..Default::default()
            },
            fuel: None,
        });
        factory.mechanics.push(MechanicEntry {
            id: MechanicId(10 + i as u64),
            enabled: true,
            mechanic: mechanic.clone(),
        });
        universe.mechanics.push(UniverseMechanicEntry {
            id: MechanicId(20 + i as u64),
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: site.clone(),
                mechanic,
            }),
        });
    }
    for (i, name) in ["x", "y"].into_iter().enumerate() {
        let flow = DualVar::item(id(name));
        factory.targets.push(FlowTarget {
            id: TargetId(30 + i as u64),
            flow: flow.clone(),
            amount: 1.,
        });
        universe.targets.push(LocatedTarget {
            id: TargetId(40 + i as u64),
            flow: LocatedDualVar::new(site.clone(), flow),
            amount: 1.,
        });
    }
    if buy_x {
        let flow = DualVar::item(id("x"));
        factory.external_inputs.push(ExternalInput {
            id: ExternalInputId(50),
            flow: flow.clone(),
            penalty: 7.,
        });
        universe.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(51),
            flow: LocatedDualVar::new(site, flow),
            penalty: 7.,
        });
    }
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![factory.into(), universe.into()],
            id: PROJECT,
            context_id: Some("press".into()),
            settings: ProjectSettings {
                all_accessible: true,
                quality_limit: Some("normal".into()),
                solver: LpSolver::Highs,
                ..Default::default()
            },
            planning: PlanningPreferences {
                enumerate_modules: vec![id("fast")],
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    runtime.install_context("press".into(), store).unwrap();
    runtime
}

fn near(value: f64, expected: f64) {
    assert!((value - expected).abs() < 1e-7, "{value} != {expected}");
}

#[test]
fn the_pair_breaks_equal_marginals_for_manual_physical_and_delayed_columns() {
    let pairs = [("m1", "r1"), ("m1", "r2"), ("m2", "r1"), ("m2", "r2")];
    // Blocking the other first-recipe pair reverses the *entire* solution.
    // All four marginal machine/recipe totals stay at one in both solves.
    for blocked in ["m1", "m2"] {
        let budgets = vec![
            cap(Indicator::Machine(id("m1")), 1.),
            cap(Indicator::Machine(id("m2")), 1.),
            cap(
                Indicator::Linear(Box::new(limit(process(id(blocked), id("r1"))))),
                0.,
            ),
        ];
        for mode in [None, Some(PlanMode::Physical), Some(PlanMode::Optimized)] {
            let mut rt = fixture(&pairs, budgets.clone(), false);
            if let Some(mode) = mode {
                mode.install(&mut rt);
            }
            for scope in SCOPES {
                let report = match scope {
                    AnalysisScope::Factory(f) => {
                        let result = if mode.is_some() {
                            rt.auto_plan(PROJECT, f)
                        } else {
                            rt.solve(PROJECT, f)
                        }
                        .unwrap()
                        .into_result();
                        assert!(
                            matches!(result.status, SolveStatus::Solved { .. }),
                            "{result:?}"
                        );
                        result.report
                    }
                    AnalysisScope::Universe(u) => {
                        let result = if mode.is_some() {
                            rt.auto_plan(PROJECT, u)
                        } else {
                            rt.solve(PROJECT, u)
                        }
                        .unwrap()
                        .into_result();
                        assert!(
                            matches!(result.status, SolveStatus::Solved { .. }),
                            "{result:?}"
                        );
                        result.report
                    }
                };
                assert_eq!(report.budgets.len(), 3);
                for (b, value) in report.budgets.iter().zip([1., 1., 0.]) {
                    near(b.value, value);
                }
                match (mode, report.plan.map(|p| p.method)) {
                    (None, None) | (Some(PlanMode::Physical), Some(PlanMethod::Enumerated)) => {}
                    (
                        Some(PlanMode::Optimized),
                        Some(PlanMethod::ColumnGeneration {
                            phase1_rounds,
                            added_columns,
                            ..
                        }),
                    ) => {
                        assert!(phase1_rounds > 0 && added_columns >= 2);
                    }
                    other => panic!("{other:?}"),
                }
                let result = rt
                    .analysis_snapshot(PROJECT, scope)
                    .unwrap()
                    .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                    .unwrap();
                let AnalysisResult::RecipeLoss(book) = result.result else {
                    panic!()
                };
                near(book.cost, 2.);
                assert_eq!(book.recipes.len(), if mode.is_some() { 2 } else { 4 });
                for (m, r) in pairs {
                    let amount = book
                        .recipes
                        .iter()
                        .filter(|row| row.machine == id(m) && row.recipe == id(r))
                        .map(|row| row.amount)
                        .sum();
                    near(amount, f64::from((m == blocked) == (r == "r2")));
                }
            }
        }
    }
}

#[test]
fn only_the_exact_pair_pays_its_shadow_price_even_in_another_loadout() {
    let mut d = limit(process(id("m1"), id("r1")));
    for measure in [
        process(IdWithQuality::new("m1", "uncommon"), id("r1")),
        process(id("m1"), IdWithQuality::new("r1", "uncommon")),
    ] {
        d.terms.push(LinearTerm {
            location: None,
            measure,
            factor: 11.,
        });
    }
    let rt = fixture(
        &[("m1", "r1"), ("m2", "r2")],
        vec![cap(Indicator::Linear(Box::new(d)), 1.)],
        true,
    );
    for scope in SCOPES {
        let snap = rt.analysis_snapshot(PROJECT, scope).unwrap();
        let quotes = snap.recipe_quotes(|_, _| {}).unwrap();
        let report = quotes.page(0, 100, None).unwrap();
        let AnalysisResult::RecipeLoss(prices) = report.result else {
            panic!()
        };
        // x: half a machine at 1 and half an import at 7; y: one machine.
        // A point buys half a machine, saving (7 - 1) / 2.
        near(prices.cost, 5.);
        near(prices.budgets[0].usage.value, 1.);
        near(prices.budgets[0].max_price.unwrap(), -3.);
        let offer = |m: &str, r: &str, full: bool| {
            prices
                .recipes
                .iter()
                .find(|row| {
                    row.machine == id(m)
                        && row.recipe == id(r)
                        && row.modules.modules.is_empty() != full
                })
                .unwrap()
        };
        near(offer("m1", "r1", false).budget_cost, 6.);
        near(offer("m1", "r2", true).budget_cost, 0.);
        near(offer("m2", "r1", true).budget_cost, 0.);
        near(offer("m2", "r1", true).reduced_cost.unwrap(), -6.);
    }
}

#[test]
fn an_invalid_half_of_a_pair_never_becomes_a_zero_weight() {
    let d = limit(process(id("m1"), id("r1")));
    let mut wire = serde_json::to_value(&d).unwrap();
    assert_eq!(
        wire["terms"][0]["measure"],
        json!({"process":{"machine":id("m1"),"recipe":id("r1")}})
    );
    assert_eq!(LinearIndicator::parse(&wire.to_string()).unwrap(), d);
    wire["terms"][0]["measure"]["process"]["recipe"]["unknown"] = json!(true);
    assert!(LinearIndicator::parse(&wire.to_string()).is_err());
    let mut rt = fixture(&[], vec![], false);
    let before = rt.state().read_snapshot();
    for measure in [
        process(id("r1"), id("r1")),
        process(id("m1"), id("m1")),
        process(IdWithQuality::new("m1", "missing"), id("r1")),
        process(id("m1"), IdWithQuality::new("r1", "missing")),
    ] {
        for scope in SCOPES {
            let mut d = limit(measure.clone());
            if scope == AnalysisScope::Universe(UNIVERSE) {
                d.terms[0].location = Some(Location::planet("nauvis"));
            }
            let budget = cap(Indicator::Linear(Box::new(d)), 1.);
            let edit = ScopeAction::SetBudgets(BudgetEdit {
                budgets: vec![budget],
                expected: None,
            });
            assert!(rt.dispatch(AppMessage::edit(PROJECT, scope, edit)).is_err());
            assert!(before.is_current(rt.state()));
        }
    }
}
