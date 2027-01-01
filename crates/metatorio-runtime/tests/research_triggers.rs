//! A stockpile cannot replace crafting a sample, and the sample's recipe
//! is granted only after a mineral can be extracted with the required acid.
#![cfg(feature = "highs")]

#[path = "../../../tests/support/order.rs"]
mod order;
#[path = "support/planner.rs"]
mod planner;

use metatorio_core::{Accessible, DualVar};
use metatorio_factorio_model::{ExternalInputId, TargetId};
use metatorio_factorio_project::{AppMessage, Milestone, SettingAction};
use metatorio_runtime::*;
use metatorio_solver::LpSolver;
use order::{F, P, U};
use planner::PlanMode;
use serde_json::json;

fn fixture() -> Runtime {
    let data = json!({
        "quality":{"normal":{"level":0}}, "planet":{"nauvis":{}},
        "item":{"stock":{"stack_size":10}, "sample":{"stack_size":10}, "part":{"stack_size":10}},
        "fluid":{"acid":{"default_temperature":15}},
        "resource":{"vein":{"minable":{"mining_time":1,"required_fluid":"acid","fluid_amount":10,"result":"stock"}}},
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["crafting"],
            "collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"}}},
        "technology":{
            "extract":{"research_trigger":{"type":"mine-entity","entities":["vein"]},
                "effects":[{"type":"unlock-recipe","recipe":"prepare"}]},
            "inspect":{"research_trigger":{"type":"craft-item","item":"sample"},
                "effects":[{"type":"unlock-recipe","recipe":"precise"}]}
        },
        "recipe":{
            "prepare":{"enabled":false,"ingredients":[{"type":"item","name":"stock","amount":1}],
                "results":[{"type":"item","name":"sample","amount":1}]},
            "precise":{"enabled":false,"energy_required":1,"ingredients":[{"type":"item","name":"stock","amount":1}],
                "results":[{"type":"item","name":"part","amount":1}]},
            "rough":{"enabled":true,"energy_required":1,"ingredients":[{"type":"item","name":"stock","amount":4}],
                "results":[{"type":"item","name":"part","amount":1}]}
        }
    });
    let mut project = order::project(
        "research",
        [([TargetId(4), TargetId(5)], DualVar::item("part".into()), 1.)],
        [(
            [ExternalInputId(6), ExternalInputId(7)],
            DualVar::item("stock".into()),
            1.,
        )],
    );
    project.settings.solver = LpSolver::Highs;
    project.settings.all_accessible = false;
    project.settings.milestones = [
        Accessible::entity("press".into()),
        Accessible::entity("vein".into()),
        Accessible::item("stock".into()),
        Accessible::item("sample".into()),
        Accessible::fluid("acid".into()),
    ]
    .into_iter()
    .map(|node| Milestone {
        node,
        unlocked: true,
    })
    .collect();
    order::install(&data, project)
}

fn check(rt: &mut Runtime, expected: [f64; 2]) {
    for (scope, amount) in [F, U].into_iter().zip(expected) {
        let solved = rt.auto_plan(P, scope).unwrap();
        let [purchase] = solved.report.supplies.as_slice() else {
            panic!("{solved:?}")
        };
        assert_eq!(purchase.resource.flow, DualVar::item("stock".into()));
        assert_eq!(purchase.amount, amount);
        let rows = rt.state().read_scope(P, scope).unwrap();
        let selected = rows.row(0).content.recipe.unwrap();
        assert_eq!(selected.id, if amount == 1. { "precise" } else { "rough" });
    }
}

#[test]
fn editing_a_local_research_grant_bypasses_the_trigger_only_in_that_factory() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = fixture();
        mode.install(&mut rt);
        let change = |target, action| AppMessage::Settings {
            project: P,
            target,
            action,
        };
        check(&mut rt, [1., 1.]);
        rt.dispatch(change(
            None,
            SettingAction::SetMilestoneUnlocked {
                node: Accessible::fluid("acid".into()),
                unlocked: false,
            },
        ))
        .unwrap();
        check(&mut rt, [4., 4.]);
        // A visible recipe and stocked samples cannot substitute for
        // the missing extraction grant when choosing the cheap process.
        let prepare = Accessible::recipe("prepare".into());
        rt.dispatch(change(
            None,
            SettingAction::AddMilestone {
                node: prepare.clone(),
                unlocked: true,
            },
        ))
        .unwrap();
        assert!(rt.project_accessibility(P).unwrap().is_accessible(&prepare));
        check(&mut rt, [4., 4.]);
        let here = Some(F);
        let node = Accessible::technology("inspect".into());
        rt.dispatch(change(
            here,
            SettingAction::AddMilestone {
                node: node.clone(),
                unlocked: true,
            },
        ))
        .unwrap();
        check(&mut rt, [1., 4.]);
        rt.dispatch(change(here, SettingAction::RemoveMilestone { node }))
            .unwrap();
        check(&mut rt, [4., 4.]);
    }
}
