//! Two equal per-second outputs can finance different whole rocket batches.
#![cfg(feature = "highs")]

use metatorio_core::{DualVar, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    analysis::{AnalysisQuery, AnalysisResult, AnalysisScope, PriceReport, RecipeStatus},
    *,
};
use serde_json::json;

fn workshop() -> Runtime {
    let silo = |recipe: &str, lift: u32, parts: u32| {
        json!({
            "launch_to_space_platforms":true, "lift_weight":lift, "rocket_parts_required":parts,
            "crafting_speed":1, "crafting_categories":[recipe], "fixed_recipe":recipe,
            "energy_source":{"type":"void"}, "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "surface_conditions":[{"property":"pressure","min":1}]
        })
    };
    let recipe = |name: &str, ore: u32| {
        json!({
            "category":name, "enabled":true, "energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":ore}],
            "results":[{"type":"item","name":"rocket-part","amount":1}]
        })
    };
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1000}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{
            "ore":{"stack_size":1,"weight":100}, "rocket-part":{"stack_size":1,"weight":100},
            "payload":{"stack_size":1,"weight":800,"rocket_launch_products":[{"name":"science","amount":1}]},
            "science":{"stack_size":1,"weight":100}
        },
        "recipe":{"light":recipe("light",1),"heavy":recipe("heavy",4),"extra":recipe("extra",2)},
        "rocket-silo":{"small":silo("light",500,1),"large":silo("heavy",1000,2),"alternative":silo("extra",500,1)}
    })).unwrap();
    let item = |id: &str| DualVar::Item(id.into());
    let site = Location::planet("nauvis");
    let at = |flow| LocatedDualVar::new(site.clone(), flow);
    let craft = |recipe: &str, machine: &str| {
        json!({
            "type":"recipe","recipe":{"id":recipe,"quality":"normal"},"machine":{"id":machine,"quality":"normal"}
        })
    };
    let rows = [
        craft("light", "small"),
        craft("heavy", "large"),
        json!({"type":"item-launch","item":{"id":"payload","quality":"normal"},"launch":{"silo":"large"}}),
    ];
    let local = rows
        .iter()
        .enumerate()
        .map(|(i, r)| json!({"id":20+i,"enabled":true,"mechanic":r}))
        .collect::<Vec<_>>();
    let located = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            json!({"id":30+i,"enabled":true,
                "mechanic":{"type":"local","location":site,"mechanic":r}
            })
        })
        .collect::<Vec<_>>();
    let project = serde_json::from_value(json!({
        "id":1,"context_id":"silos",
        "settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "planning":{"preserve_existing_mechanics":true,"ignore_surface_conditions":false},
        "factories":[{"id":2,"strict_source":true,"settings":{"planet":"nauvis"},"mechanics":local,
            "targets":[{"id":4,"flow":item("science"),"amount":1},
                       {"id":5,"flow":DualVar::RocketWeightCapacity,"amount":500}],
            "external_inputs":[{"id":6,"flow":item("ore"),"penalty":2},
                               {"id":7,"flow":item("payload"),"penalty":1}]
        }],
        "universes":[{"id":3,"strict_source":true,"mechanics":located,
            "targets":[{"id":8,"flow":at(item("science")),"amount":1},
                       {"id":9,"flow":at(DualVar::RocketWeightCapacity),"amount":500}],
            "external_inputs":[{"id":10,"flow":at(item("ore")),"penalty":2},
                               {"id":11,"flow":at(item("payload")),"penalty":1}]
        }]
    }))
    .unwrap();
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("silos".into(), store).unwrap();
    rt
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

fn verify(report: &PriceReport, site: Option<&Location>, candidates: bool) {
    // 1 small (1 + 2) covers the extra 500. Only a 1000 rocket can lift
    // the 800 payload: two large (1 + 8) plus one payload and a launch.
    near(report.cost, 3. + 2. * 9. + 1. + 16.);
    assert!(report.prices.iter().all(|p| !p.resource.flow.internal()));
    // A free allocation column enforces a nonpositive batch dual. Thus a
    // public-only quote values even the small rocket at least as high as
    // the large one, incorrectly making the 5-cost alternative profitable.
    let public = report
        .prices
        .iter()
        .find(|p| {
            p.resource.flow == DualVar::RocketWeightCapacity && p.resource.location.as_ref() == site
        })
        .unwrap();
    assert!(500. * public.price >= 9. - 1e-8);
    let wire = serde_json::to_value(report).unwrap();
    assert!(wire.get("batches").is_none());
    let check = |id: &str, amount, value, rc| {
        let row = report
            .recipes
            .iter()
            .find(|r| r.recipe.id == id && r.location.as_ref() == site)
            .unwrap();
        near(row.amount, amount);
        assert_eq!(
            row.status,
            if amount == 0. {
                RecipeStatus::Loss
            } else {
                RecipeStatus::Used
            }
        );
        let mut outputs = row.terms.iter().filter(|t| t.amount > 0.);
        let output = outputs.next().unwrap();
        assert!(outputs.next().is_none());
        assert_eq!(output.resource.flow, DualVar::RocketWeightCapacity);
        assert_eq!(output.resource.location.as_ref(), site);
        near(output.amount, 500.);
        near(output.price.unwrap(), value / 500.);
        near(row.outputs, value);
        near(row.reduced_cost.unwrap(), rc);
        near(row.cost + row.inputs - row.outputs, rc);
    };
    if !report.quotes {
        check("light", 1., 3., 0.);
        check("heavy", 2., 9., 0.);
    }
    if report.quotes || candidates {
        // Same batch as light. An extra two units of raw material cost.
        check("extra", 0., 3., 2.);
    }
}

#[test]
fn equal_throughput_does_not_merge_launch_grades_in_prices_or_pages() {
    let rt = workshop();
    for (scope, site) in [
        (AnalysisScope::Factory(FactoryId(2)), None),
        (
            AnalysisScope::Universe(UniverseId(3)),
            Some(Location::planet("nauvis")),
        ),
    ] {
        for (candidates, query) in [
            (false, AnalysisQuery::RecipeLoss),
            (false, AnalysisQuery::RecipeQuotes),
            (true, AnalysisQuery::RecipeLoss),
        ] {
            let snapshot = rt.analysis_snapshot(ProjectId(1), scope).unwrap();
            let AnalysisResult::RecipeLoss(full) = snapshot
                .analyze(candidates, &query, |_, _| {})
                .unwrap()
                .result
            else {
                panic!()
            };
            assert_eq!(full.quotes, matches!(query, AnalysisQuery::RecipeQuotes));
            verify(&full, site.as_ref(), candidates);
            if !candidates && !full.quotes {
                continue;
            }
            let book = if candidates {
                snapshot.candidate_recipe_prices(|_, _| {})
            } else {
                snapshot.recipe_quotes(|_, _| {})
            }
            .unwrap();
            for (i, expected) in full.recipes.iter().enumerate() {
                let AnalysisResult::RecipeLoss(page) = book.page(i, 1, None).unwrap().result else {
                    panic!()
                };
                assert_eq!(page.quote_window.unwrap().total, full.recipes.len());
                assert_eq!(json!(page.recipes), json!([expected]));
                serde_json::to_string(&page).unwrap();
            }
        }
    }
}
