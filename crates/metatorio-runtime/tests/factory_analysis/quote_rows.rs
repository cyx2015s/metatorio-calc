//! Cross-check frozen book windows against the eager physical model.
use super::*;
use metatorio_runtime::document::OrbitalTransportCosts;

fn model() -> Runtime {
    let mut items = fixture_items();
    for item in items.as_object_mut().unwrap().values_mut() {
        *item = json!({"stack_size":100,"weight":1000});
    }
    let mut rt = fixture_with_budgets(
        items.clone(),
        vec![Budget {
            metric: Indicator::Machines,
            min: None,
            max: Some(0.5),
            penalty: Some(2.),
        }],
    );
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
        "item":items,
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}},
        "assembling-machine":{"assembler":machine("clean",0.),"furnace":machine("hot",60.)},
        "recipe":{"cheap":recipe("clean",1),"lean":recipe("clean",3),"smoke":recipe("hot",2)}
    }))
    .unwrap();
    rt.install_context("ctx".into(), store);
    for action in [
        ProjectAction::SetSolver {
            solver: LpSolver::Highs,
        },
        ProjectAction::SetOrbitalTransportCosts {
            costs: OrbitalTransportCosts {
                item_flow_penalty_per_sec: 0.5,
                ..Default::default()
            },
        },
    ] {
        rt.dispatch(AppMessage::Project {
            project: PROJECT,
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
fn a_bad_price_in_an_editable_snapshot_fails_before_a_book_is_exposed() {
    let rt = model();
    for scope in SCOPES {
        for candidates in [false, true] {
            let mut s = rt.analysis_snapshot(PROJECT, scope).unwrap();
            match &mut s {
                AnalysisSnapshot::Factory(f) => {
                    let rows = &mut f.factory_doc.external_inputs;
                    rows.push(ExternalInput {
                        id: ExternalInputId(999),
                        ..rows[0].clone()
                    });
                }
                AnalysisSnapshot::Universe(u) => {
                    let rows = &mut u.universe_doc.external_inputs;
                    rows.push(LocatedExternalInput {
                        id: ExternalInputId(999),
                        ..rows[0].clone()
                    });
                }
            }
            let err = if candidates {
                s.candidate_recipe_prices(|_, _| {})
            } else {
                s.recipe_quotes(|_, _| {})
            }
            .err()
            .expect("duplicated price");
            assert!(err.to_string().contains("重复"), "{err}");
        }
    }
}

/// Compare release runs before and after the change. Only initial opening
/// needs the steam conversion graph. The page always contains one recipe.
#[test]
#[ignore = "manual timing of small recipe windows over a large heat graph"]
fn measure_thermal_quote_windows() {
    use std::time::Instant;
    let rt = model();
    for scope in SCOPES {
        for n in [0_i32, 192] {
            let mut s = rt.analysis_snapshot(PROJECT, scope).unwrap();
            for i in 0..n {
                let flow = DualVar::Fluid {
                    name: "steam".into(),
                    temperature: [15 + i; 2],
                };
                let id = ExternalInputId(10_000 + i as u64);
                match &mut s {
                    AnalysisSnapshot::Factory(f) => {
                        f.factory_doc.external_inputs.push(ExternalInput {
                            id,
                            flow,
                            penalty: 1.,
                        })
                    }
                    AnalysisSnapshot::Universe(u) => {
                        u.universe_doc.external_inputs.push(LocatedExternalInput {
                            id,
                            flow: LocatedDualVar::new(Location::planet("nauvis"), flow),
                            penalty: 1.,
                        })
                    }
                }
            }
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
                "{scope:?} grades={n} cooling_pairs={} open={open:?} one_row={:?}",
                n * (n - 1) / 2,
                start.elapsed() / 12
            );
        }
    }
}
