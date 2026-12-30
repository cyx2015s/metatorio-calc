//! Cross-check frozen book windows against the eager physical model.
use super::*;
use metatorio_runtime::document::OrbitalTransportCosts;

fn model() -> Runtime {
    let mut rt = fixture_with_budgets(vec![Budget {
        metric: Indicator::Machines,
        min: None,
        max: Some(0.5),
        penalty: Some(2.),
    }]);
    let machine = |category: &str, pollution: f64| {
        json!({
            "crafting_categories":[category],"crafting_speed":1,
            "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "energy_usage":"1MW", "energy_source":{"type":"electric","drain":"0W",
                "emissions_per_minute":{"pollution":pollution}}
        })
    };
    let recipe = |category: &str, ore: usize| {
        json!({
            "category":category,"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":ore}],
            "results":[{"type":"item","name":"gear","amount":1}]
        })
    };
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{}},
        "item":fixture_items(),
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}},
        "assembling-machine":{"assembler":machine("clean",0.),"furnace":machine("hot",60.)},
        "recipe":{"cheap":recipe("clean",1),"lean":recipe("clean",3),"smoke":recipe("hot",2)}
    }))
    .unwrap();
    rt.install_context("ctx".into(), store).unwrap();
    for action in [
        SettingAction::replace::<settings::fields::Solver>(LpSolver::Highs),
        SettingAction::replace::<settings::fields::OrbitalTransportCosts>(OrbitalTransportCosts {
            item_flow_penalty_per_sec: 0.5,
            ..Default::default()
        }),
    ] {
        rt.dispatch(AppMessage::Settings {
            project: PROJECT,
            target: None,
            action,
        })
        .unwrap();
    }
    rt.dispatch(AppMessage::Factory {
        project: PROJECT,
        factory: FACTORY,
        action: FactoryAction::Table(TableAction::ExternalInput(ExternalInputAction::add(
            DualVar::Electricity,
            1e-6,
        ))),
    })
    .unwrap();
    rt.dispatch(AppMessage::Universe {
        project: PROJECT,
        universe: UNIVERSE,
        action: UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::add(
            LocatedDualVar::new(Location::planet("nauvis"), DualVar::Electricity),
            1e-6,
        ))),
    })
    .unwrap();
    rt
}

const SCOPES: [AnalysisScope; 2] = [
    AnalysisScope::Factory(FACTORY),
    AnalysisScope::Universe(UNIVERSE),
];

#[test]
fn a_trace_order_stays_used_in_candidate_prices_and_after_adoption() {
    // Start with empty workshops in the shared gear catalogue. Only "cheap"
    // and "lean" can source their inputs. Each assembler makes one gear/s.
    let amount = 2_f64.powi(-27);
    let (data, mut project) = gear_order(amount, vec![]);
    project.factories[0].mechanics.clear();
    project.universes[0].mechanics.clear();
    let mut rt = order::install(&data, project);
    for scope in SCOPES {
        let check = |report: &AnalysisReport| {
            let AnalysisResult::RecipeLoss(prices) = &report.result else {
                panic!()
            };
            let mut used = prices
                .recipes
                .iter()
                .filter(|r| r.status == RecipeStatus::Used);
            let row = used.next().unwrap();
            assert_eq!(row.recipe, id("cheap"));
            assert_eq!(row.amount, amount);
            assert!(used.next().is_none());
        };
        let book = rt
            .analysis_snapshot(PROJECT, scope)
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap();
        check(&book.page(0, 16, None).unwrap());
        let run = start(&rt, scope, true, frontier(Indicator::Machines, vec![]));
        let AnalysisResult::Frontier(curve) = &run.report().result else {
            panic!()
        };
        let [usage] = curve.points[0].mechanics.as_slice() else {
            panic!()
        };
        assert_eq!(usage.column.local().unwrap().recipe, Some(&id("cheap")));
        assert_eq!(usage.amount, amount);
        assert!(run.apply(&mut rt, 0).unwrap().changed);
        check(start(&rt, scope, false, AnalysisQuery::RecipeLoss).report());
    }
}

#[test]
fn pages_keep_local_emissions_budget_values_and_activity_costs() {
    let rt = model();
    for scope in SCOPES {
        for candidates in [false, true] {
            let s = rt.analysis_snapshot(PROJECT, scope).unwrap();
            let query = if candidates {
                AnalysisQuery::RecipeLoss
            } else {
                AnalysisQuery::RecipeQuotes
            };
            let expected = s.analyze(candidates, &query, |_, _| {}).unwrap();
            let AnalysisResult::RecipeLoss(full) = expected.result else {
                panic!()
            };
            let book = if candidates {
                s.candidate_recipe_prices(|_, _| {})
            } else {
                s.recipe_quotes(|_, _| {})
            }
            .unwrap();
            let page = book.page(0, 64, Some("smoke")).unwrap();
            let AnalysisResult::RecipeLoss(p) = page.result else {
                panic!()
            };
            let matching = full
                .recipes
                .iter()
                .filter(|r| r.recipe.id == "smoke")
                .collect::<Vec<_>>();
            assert_eq!(json!(p.recipes), json!(matching));
            assert_eq!(p.quotes, !candidates);
            // One clean machine: area 1, flow penalty 1, ore 3, power 1,
            // and 0.5 of slack at 2. A marginal gear therefore costs 8.
            close(p.cost, 7.);
            let row = p
                .recipes
                .iter()
                .find(|r| r.location != Some(Location::Space))
                .unwrap();
            close(row.cost, 2.5); // area + 0.5*(2 ore + 1 gear)
            close(row.reduced_cost.unwrap(), 3.5); // 2.5 + 6 + 1 + 2 - 8
            if !candidates {
                close(row.budget_cost, 2.);
            }
            for r in &p.recipes {
                let pollution = r.terms.iter().find(|t| {
                    matches!(&t.resource.flow, DualVar::Pollution { name } if name == "pollution")
                }).unwrap();
                assert_eq!(pollution.resource.location, r.location);
                close(pollution.amount, 1.);
                assert!(!pollution.missing);
            }
            if !candidates && matches!(scope, AnalysisScope::Universe(_)) {
                let other = p
                    .recipes
                    .iter()
                    .find(|r| r.location == Some(Location::Space))
                    .unwrap();
                assert_eq!(other.status, RecipeStatus::MissingPrice);
                assert!(
                    other
                        .terms
                        .iter()
                        .any(|t| t.resource.flow == DualVar::Electricity && t.missing)
                );
            }
        }
    }
}

#[test]
fn repeated_price_edits_leave_both_quote_sources_pinned() {
    let mut rt = model();
    let before = rt.state().read_snapshot();
    for (scope, edit) in [
        (
            AnalysisScope::Factory(FACTORY),
            AppMessage::Factory {
                project: PROJECT,
                factory: FACTORY,
                action: FactoryAction::Table(TableAction::ExternalInput(ExternalInputAction::add(
                    DualVar::Electricity,
                    999.,
                ))),
            },
        ),
        (
            AnalysisScope::Universe(UNIVERSE),
            AppMessage::Universe {
                project: PROJECT,
                universe: UNIVERSE,
                action: UniverseAction::Table(TableAction::ExternalInput(
                    ExternalInputAction::add(
                        LocatedDualVar::new(Location::planet("nauvis"), DualVar::Electricity),
                        999.,
                    ),
                )),
            },
        ),
    ] {
        let result = rt.dispatch(edit).unwrap();
        assert!(!result.changed);
        assert_eq!(result.existing_external_input.unwrap().penalty, 1e-6);
        assert!(before.is_current(rt.state()));
        let s = rt.analysis_snapshot(PROJECT, scope).unwrap();
        s.recipe_quotes(|_, _| {}).unwrap();
        rt.analysis_snapshot(PROJECT, scope)
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap();
    }
}

/// Compare release runs before and after the change. Only initial opening
/// needs the steam conversion graph. The page always contains one recipe.
#[test]
#[ignore = "manual timing of small recipe windows over a large heat graph"]
fn measure_thermal_quote_windows() {
    use std::time::Instant;

    for scope in SCOPES {
        for n in [0_i32, 192] {
            let mut rt = model();
            for i in 0..n {
                let flow = DualVar::Fluid {
                    name: "steam".into(),
                    temperature: [(15 + i).into(); 2],
                };
                rt.dispatch(match scope {
                    AnalysisScope::Factory(factory) => AppMessage::Factory {
                        project: PROJECT,
                        factory,
                        action: FactoryAction::Table(TableAction::ExternalInput(
                            ExternalInputAction::add(flow, 1.),
                        )),
                    },
                    AnalysisScope::Universe(universe) => AppMessage::Universe {
                        project: PROJECT,
                        universe,
                        action: UniverseAction::Table(TableAction::ExternalInput(
                            ExternalInputAction::add(
                                LocatedDualVar::new(Location::planet("nauvis"), flow),
                                1.,
                            ),
                        )),
                    },
                })
                .unwrap();
            }
            let s = rt.analysis_snapshot(PROJECT, scope).unwrap();
            let start = Instant::now();
            let book = s.recipe_quotes(|_, _| {}).unwrap();
            let open = start.elapsed();
            let read = || {
                let page = book.page(0, 1, Some("smoke")).unwrap();
                let AnalysisResult::RecipeLoss(p) = page.result else {
                    panic!()
                };
                assert_eq!(p.recipes.len(), 1);
                close(p.cost, 7.);
            };
            read();
            let start = Instant::now();
            for _ in 0..12 {
                read();
            }
            eprintln!(
                "{scope:?} grades={n} cooling_edges={} open={open:?} one_row={:?}",
                (n - 1).max(0),
                start.elapsed() / 12
            );
        }
    }
}
