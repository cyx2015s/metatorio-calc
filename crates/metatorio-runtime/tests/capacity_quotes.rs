//! Two equal per-second outputs can finance different whole rocket batches.
#![cfg(feature = "highs")]

#[path = "../../../tests/support/order.rs"]
mod order;

use metatorio_core::{
    DualVar, ItemLaunchMechanic, LaunchChoice, LocalActivity, Location, RecipeMechanic,
};
use metatorio_factorio_output::SolvedActivity;
use metatorio_runtime::{
    analysis::{AnalysisQuery, AnalysisResult, AnalysisScope, PriceReport, RecipeStatus},
    *,
};
use order::{F, P, U};
use serde_json::json;

fn workshop(disabled_alternative: bool) -> Runtime {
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
    let data = json!({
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
    });
    let item = |id: &str| DualVar::Item(id.into());
    let mut p = order::project(
        "silos",
        [
            ([4, 8].map(TargetId), item("science"), 1.),
            ([5, 9].map(TargetId), DualVar::RocketWeightCapacity, 500.),
        ],
        [
            ([6, 10].map(ExternalInputId), item("ore"), 2.),
            ([7, 11].map(ExternalInputId), item("payload"), 1.),
        ],
    );
    p.settings.solver = LpSolver::Highs;
    p.planning.preserve_existing_mechanics = true;
    p.planning.ignore_surface_conditions = false;
    let craft = |recipe: &str, machine: &str| {
        LocalActivity::recipe(RecipeMechanic {
            recipe: recipe.into(),
            machine: machine.into(),
            ..Default::default()
        })
    };
    let launch = LocalActivity::item_launch(ItemLaunchMechanic {
        item: "payload".into(),
        launch: LaunchChoice::Silo("large".into()),
    });
    let mut add = |ids: [u64; 2], row, enabled| {
        order::add_local(&mut p, ids.map(MechanicId), row, enabled);
    };
    add([29, 41], craft("light", "small"), true);
    if disabled_alternative {
        add([80, 81], craft("extra", "alternative"), false);
    }
    add([13, 0], craft("heavy", "large"), true);
    add([22, 17], launch, true);
    order::install(&data, p)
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
    let rt = workshop(false);
    for (scope, site) in [
        (AnalysisScope::Factory(F), None),
        (AnalysisScope::Universe(U), Some(Location::planet("nauvis"))),
    ] {
        for (candidates, query) in [
            (false, AnalysisQuery::RecipeLoss),
            (false, AnalysisQuery::RecipeQuotes),
            (true, AnalysisQuery::RecipeLoss),
        ] {
            let snapshot = rt.analysis_snapshot(P, scope).unwrap();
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

#[test]
fn sparse_manual_ids_survive_a_disabled_silo_in_delivery_and_prices() {
    // Direct project documents allow zero. The disabled alternative between
    // the silos must never claim a load or the next recipe's price.
    let rt = workshop(true);
    let factory = rt.solve_snapshot_inputs(P, F).unwrap();
    let universe = rt.universe_snapshot_inputs(P, U).unwrap();
    let f = solve_snapshot(&factory).unwrap();
    let u = universe.solve().unwrap();
    let local = factory.delivery(&f).unwrap();
    let remote = universe.delivery(&u).unwrap();

    fn delivered<D, K: flow::FlowKey>(rows: &[SolvedActivity<'_, D, K>]) -> [MechanicId; 3] {
        let [small, large, launch] = rows else {
            panic!("expected two silos and one launch");
        };
        for (activity, amount, grams) in
            [(small, 1., 500.), (large, 2., 1000.), (launch, 1., -1000.)]
        {
            near(activity.row.amount, amount);
            let weight = activity
                .ports
                .iter()
                .filter(|(key, _)| key.flow() == &DualVar::RocketWeightCapacity)
                .map(|(_, rate)| rate)
                .sum();
            near(weight, grams);
        }
        [small, large, launch].map(|a| a.row.mechanic)
    }
    let here = delivered(&local.activities);
    let there = delivered(&remote.activities);
    assert_eq!(here, [29, 13, 22].map(MechanicId));
    assert_eq!(there, [41, 0, 17].map(MechanicId));
    for (scope, [small, large, _]) in [
        (AnalysisScope::Factory(F), here),
        (AnalysisScope::Universe(U), there),
    ] {
        let report = rt
            .analysis_snapshot(P, scope)
            .unwrap()
            .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = report.result else {
            panic!()
        };
        let site = matches!(scope, AnalysisScope::Universe(_)).then(|| Location::planet("nauvis"));
        verify(&prices, site.as_ref(), false);
        assert_eq!(prices.recipes.len(), 2);
        for (id, recipe) in [(small, "light"), (large, "heavy")] {
            let quote = prices.recipes.iter().find(|r| r.id == id).unwrap();
            assert_eq!(quote.recipe.id, recipe);
        }
    }
}
