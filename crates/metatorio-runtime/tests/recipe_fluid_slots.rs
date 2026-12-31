//! A high-throughput but physically impossible machine must not displace
//! the only device that can actually handle this fluid recipe.
#![cfg(feature = "highs")]

#[path = "../../../tests/support/order.rs"]
mod order;
#[path = "support/planner.rs"]
mod planner;

use metatorio_core::{
    Context, DualVar, GameState, LocalActivity, RecipeMechanic, expand::expand_components,
};
use metatorio_runtime::{analysis::AnalysisScope, solve::factory_candidates_with_coverage, *};
use order::{F, P, U};
use planner::PlanMode;
use serde_json::json;

fn fluid(name: &str) -> DualVar {
    DualVar::Fluid {
        name: name.into(),
        temperature: [15.into(); 2],
    }
}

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
    let mut p = order::project(
        "wash",
        [([6, 7].map(TargetId), DualVar::Item("part".into()), 3.)],
        [
            ([8, 10].map(ExternalInputId), fluid("a"), 0.),
            ([9, 11].map(ExternalInputId), fluid("b"), 0.),
        ],
    );
    p.settings.solver = LpSolver::Highs;
    p.planning.alternative_count = Some(1);
    p.planning.machine_preferences.push("short".into());
    p.planning.preserve_existing_mechanics = false;
    let wash = LocalActivity::recipe(RecipeMechanic {
        machine: machine.into(),
        recipe: "wash".into(),
        ..Default::default()
    });
    order::add_local(&mut p, [4, 5].map(MechanicId), wash, true);
    order::install(&dump, p)
}

fn check_inputs(solved: &ScopedSolution) {
    let (_, scope) = solved.scope_key();
    for flow in [fluid("a"), fluid("b")] {
        let amount = order::purchased(scope, &solved.report, &flow);
        assert!((amount - 3.).abs() < 1e-8, "{flow:?}: {amount}");
    }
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
        for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
            let planned = rt.auto_plan(P, scope).unwrap();
            assert_eq!(planned.report.plan.as_ref().unwrap().objective, 3.);
            check_inputs(&planned);
        }
    }
}

#[test]
fn imported_rows_and_atomic_edits_use_the_same_slot_check() {
    for machine in ["short", "sealed"] {
        let mut rt = fixture(machine);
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
        for (scope, mechanic) in [
            (AnalysisScope::Factory(F), MechanicId(4)),
            (AnalysisScope::Universe(U), MechanicId(5)),
        ] {
            let select = |name: &str| {
                AppMessage::edit(
                    P,
                    scope,
                    ScopeAction::Mechanic {
                        mechanic,
                        action: MechanicAction::Select(SelectionEdit::Machine(name.into())),
                    },
                )
            };
            assert!(matches!(
                rt.solve(P, scope),
                Err(RuntimeError::InvalidValue(_))
            ));
            rt.dispatch(select("works")).unwrap();
            let before = rt.state().read_snapshot();
            assert!(matches!(
                rt.dispatch(select(machine)),
                Err(RuntimeError::InvalidValue(_))
            ));
            assert!(before.is_current(rt.state()));
            check_inputs(&rt.solve(P, scope).unwrap());
        }
    }
}
