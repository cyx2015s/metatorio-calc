//! A high-throughput but physically impossible machine must not displace
//! the only device that can actually handle this fluid recipe.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;

use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, LocatedDualVar, Location, expand::expand_components,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{analysis::AnalysisScope, solve::factory_candidates_with_coverage, *};
use planner::PlanMode;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn fixture(machine: &str) -> Runtime {
    let mut dump = json!({
        "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
        "fluid":{"a":{"default_temperature":15},"b":{"default_temperature":15},"waste":{"default_temperature":15}},
        "item":{"part":{"stack_size":1}},
        "recipe":{"wash":{"enabled":true,"energy_required":1,
            "ingredients":[
                {"type":"fluid","name":"a","amount":1},
                {"type":"fluid","name":"b","amount":1,"fluidbox_index":2}
            ],
            "results":[
                {"type":"fluid","name":"waste","amount":1},
                {"type":"item","name":"part","amount":1}
            ]
        }}
    });
    let input = json!({"production_type":"input"});
    let output = json!({"production_type":"output"});
    for (name, speed, boxes) in [
        ("short", 100, json!([input, output])),
        ("sealed", 10, json!([input, input])),
        ("works", 1, json!([input, output, input])),
    ] {
        dump["assembling-machine"][name] = json!({
            "crafting_speed":speed,"crafting_categories":["crafting"],"fluid_boxes":boxes,
            "collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"}
        });
    }
    let fluid = |name: &str| DualVar::Fluid {
        name: name.into(),
        temperature: [15.into(); 2],
    };
    let here = |flow| LocatedDualVar::new(Location::planet("nauvis"), flow);
    let part = DualVar::Item("part".into());
    let row = json!({"type":"recipe","machine":IdWithQuality::from(machine),"recipe":IdWithQuality::from("wash")});
    let doc = serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"wash","settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "planning":{"alternative_count":1,"machine_preferences":[IdWithQuality::from("short")],"preserve_existing_mechanics":false},
        "factories":[{"id":F,"strict_source":true,"settings":{"planet":"nauvis"},
            "targets":[{"id":6,"flow":part,"amount":3}],
            "external_inputs":[{"id":8,"flow":fluid("a"),"penalty":0},{"id":9,"flow":fluid("b"),"penalty":0}],
            "mechanics":[{"id":4,"enabled":true,"mechanic":row}]}],
        "universes":[{"id":U,"strict_source":true,"targets":[{"id":7,"flow":here(part),"amount":3}],
            "external_inputs":[{"id":10,"flow":here(fluid("a")),"penalty":0},{"id":11,"flow":here(fluid("b")),"penalty":0}],
            "mechanics":[{"id":5,"enabled":true,"mechanic":{"type":"local","location":Location::planet("nauvis"),"mechanic":row}}]}]
    }]})).unwrap();
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("wash".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    rt
}

#[test]
fn both_planners_skip_incomplete_machines_before_ranking() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = fixture("works");
        mode.install(&mut rt);
        let set =
            factory_candidates_with_coverage(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        let machines: Vec<_> = set
            .mechanics
            .iter()
            .filter_map(|m| {
                let fields = m.components();
                fields.recipe?;
                Some(fields.machine.unwrap().id.as_str())
            })
            .collect();
        assert_eq!(machines, ["works"]);
        assert!(set.coverage.notices().is_empty());
        for report in [
            rt.auto_plan(P, F).unwrap().report,
            rt.auto_plan_universe(P, U).unwrap().report,
        ] {
            assert_eq!(report.plan.unwrap().objective, 3.);
        }
    }
}

#[test]
fn imported_rows_and_atomic_edits_use_the_same_slot_check() {
    for machine in ["short", "sealed"] {
        let rt = fixture(machine);
        let fields = rt
            .state()
            .read_scope(P, F.into())
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        let game = GameState::default();
        let ctx = Context::new(rt.context_store_by_id("wash").unwrap(), &game);
        assert!(expand_components([((), fields)], &ctx).variables.is_empty());
        for error in [
            rt.solve_factory(P, F).unwrap_err(),
            rt.solve_universe(P, U).unwrap_err(),
        ] {
            assert!(error.to_string().contains("流体"), "{error}");
        }
        let mut rt = fixture("works");
        let before = rt.state().read_snapshot();
        for (scope, mechanic) in [
            (AnalysisScope::Factory(F), MechanicId(4)),
            (AnalysisScope::Universe(U), MechanicId(5)),
        ] {
            let result = rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::Mechanic {
                    mechanic,
                    action: MechanicAction::Select(SelectionEdit::Machine(machine.into())),
                },
            ));
            assert!(result.unwrap_err().to_string().contains("流体"));
            assert!(before.is_current(rt.state()));
        }
    }
}
