//! A budget can force *two* cargoes on the same route. Both planets
//! have the same recipe, machine and purchasable item. Only A has a launch
//! service, and the platform cannot do pressure-dependent manufacturing.

use super::*;
use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_core::{
    LocalActivity, Location, RecipeMechanic,
    process::{orbital_drop, orbital_export},
};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::FactoryId;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: FactoryId = FactoryId(2);

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn fixture() -> (PrototypeStore, AppDocument) {
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "planet":{"a":{"surface_properties":{"pressure":1}},
                  "b":{"surface_properties":{"pressure":1}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{"ore":{"weight":2000,"stack_size":1},"gear":{"weight":1000,"stack_size":1}},
        "module":{"fast":{"category":"speed","tier":1,"effect":{"speed":1},
                          "weight":1000,"stack_size":1}},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "module_slots":1,"allowed_effects":["speed"],
            "energy_usage":"0W","energy_source":{"type":"void"},
            "surface_conditions":[{"property":"pressure","min":1}]
        }},
        "recipe":{"stamp":{"enabled":true,"energy_required":1,"allow_speed":true,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"gear","amount":1}]}}
    }))
    .unwrap();

    let ore = DualVar::item(id("ore"));
    let located = |site: &str, flow| Resource::new(Location::planet(site), flow);
    let doc: AppDocument = serde_json::from_value(json!({
        "projects":[{"id":P,"context_id":"test",
            "settings":{"all_accessible":true,"solver":LpSolver::Highs,
                "orbital_transport_costs":{"rocket_export_per_kg":1,"orbital_drop_per_stack":1}},
            "planning":{"enumerate_modules":[id("fast")],"preserve_existing_mechanics":false,
                        "ignore_surface_conditions":false},
            "universes":[{"id":U,"strict_source":true,"strict_sink":true,
                "budgets":[
                    {"max":5,"metric":{"linear":{
                        "version":1,"id":"stamp:capacity","label":"Press capacity","unit":"points",
                        "assumptions":[],"terms":[
                            {"location":Location::planet("a"),"measure":{"machine":id("press")},"factor":2},
                            {"location":Location::planet("b"),"measure":{"recipe":id("stamp")},"factor":1}
                        ]
                    }}},
                    {"max":1,"metric":{"supply":{"location":Location::planet("b"),"flow":ore}}}
                ],
                "targets":[{"id":3,"flow":located("b",DualVar::item(id("gear"))),"amount":6}],
                "external_inputs":[
                    {"id":4,"flow":located("a",ore.clone()),"penalty":1},
                    {"id":5,"flow":located("b",ore.clone()),"penalty":5},
                    {"id":6,"flow":located("a",DualVar::rocket_weight()),"penalty":0.001}
                ]
            }]
        }]
    })).unwrap();
    (store, doc)
}

fn near(value: f64, expected: f64) {
    assert!((value - expected).abs() < 1e-7, "{value} != {expected}");
}

#[test]
fn limited_imports_force_two_priced_cargoes_and_both_local_loadouts() {
    let (store, doc) = fixture();
    let runtime = || {
        let mut runtime = Runtime::from_document(doc.clone()).unwrap();
        runtime
            .install_context("test".into(), store.clone())
            .unwrap();
        runtime
    };

    // For x gears made at A, even the fastest presses need
    // 2*x/2 + (6-x)/2 <= 5, hence x <= 4. Delivered ore costs
    // 1 + 2 (2 kg at 1/kg) + 2 (2000 g of capacity) + 1 (drop/stack) = 6.
    // A delivered gear costs 1 + 1 + 1 + 1 = 4 before press time.
    // If z ore/s travel from A, B's purchase is 6-x-z <= 1. Total
    // cost is at least 3 presses + 4x + 6z + 5(6-x-z) = 33-x+z.
    // Only x=4, z=1 attains 30. A buys 5 ore and 6000 g/s of capacity.
    let press = |site: &str| {
        PlanColumn::placed(
            LocalActivity::recipe(RecipeMechanic {
                machine: id("press"),
                recipe: id("stamp"),
                fuel: None,
                module_config: ModuleConfig {
                    modules: vec![id("fast")],
                    ..Default::default()
                },
            }),
            Some(Location::planet(site)),
        )
    };
    // Mechanism, operating amount, column cost (purchases are separate).
    let expected = [
        (press("a"), 2., 1.),
        (press("b"), 1., 1.),
        (
            route::shipment(orbital_export(), Location::planet("a"), id("gear")),
            4.,
            1.,
        ),
        (
            route::shipment(orbital_drop(), Location::planet("b"), id("gear")),
            4.,
            1.,
        ),
        (
            route::shipment(orbital_export(), Location::planet("a"), id("ore")),
            1.,
            2.,
        ),
        (
            route::shipment(orbital_drop(), Location::planet("b"), id("ore")),
            1.,
            1.,
        ),
    ];

    let run = |mode: PlanMode| {
        let mut rt = runtime();
        mode.install(&mut rt);
        let plan = rt.auto_plan(P, U).unwrap();
        assert_eq!(rt.state().revision(), 1);
        let rows = rt.state().read_scope(P, U).unwrap();
        assert_eq!(
            rows.budgets(),
            doc.projects[0]
                .factories()
                .last()
                .unwrap()
                .budgets
                .as_slice()
        );
        assert_eq!(rows.len(), expected.len());
        assert_eq!(
            plan.report.plan.as_ref().unwrap().candidates_used,
            expected.len()
        );
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = &plan.status
        else {
            panic!("{plan:?}")
        };
        near(*cost, 30.);
        assert_eq!(plan.report.budgets.len(), 2);
        near(plan.report.budgets[0].value, 5.);
        near(plan.report.budgets[1].value, 1.);
        assert_eq!(mechanics.len(), expected.len());
        let published: Vec<_> = (0..rows.len())
            .map(|i| rows.factory_entry(i).unwrap())
            .collect();
        for (kind, amount, unit_cost) in &expected {
            let row = published
                .iter()
                .find(|e| e.enabled && e.mechanic == *kind)
                .unwrap_or_else(|| panic!("missing {kind:?}"));
            let solved = mechanics.iter().find(|m| m.mechanic == row.id).unwrap();
            assert_eq!(solved.location.as_ref(), kind.location());
            near(solved.amount, *amount);
            near(solved.cost, *unit_cost);
        }
    };
    run(PlanMode::Physical);
    run(PlanMode::Optimized);
}
fn installed(store: &PrototypeStore, doc: &AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(doc.clone()).unwrap();
    rt.install_context("test".into(), store.clone()).unwrap();
    rt
}

#[test]
fn a_soft_import_cap_changes_the_route_without_relaxing_press_capacity() {
    let (store, mut doc) = fixture();
    doc.projects[0].factories_mut().last().unwrap().budgets[1].penalty = Some(0.5);
    // Same x <= 4 and cost 33 - x + z as the hard case above.
    // Adding 0.5 * max(0,5 - x - z) makes x=4,z=0 uniquely optimal.
    // Local ore now beats shipping ore, but the gear route is required.
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = installed(&store, &doc);
        mode.install(&mut rt);
        let plan = rt.auto_plan(P, U).unwrap();
        for result in [plan, rt.solve(P, U).unwrap()] {
            near(result.report.budgets[0].value, 5.);
            near(result.report.budgets[1].value, 2.);
            near(result.report.budgets[1].charge, 0.5);
            let SolveStatus::Solved { cost, .. } = result.status else {
                panic!("{result:?}")
            };
            near(cost, 29.5);
        }
    }
}
