//! A free deposit contributes to a volume floor, never to a spend floor.
//! Distinguish it from an explicit quote when pricing deferred routes.
use super::*;
use metatorio_core::Location;
use metatorio_core::Resource;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::budget::{Budget, Indicator};
use serde_json::json;

#[test]
fn a_free_remote_deposit_cannot_pay_a_spending_floor_but_can_meet_a_volume_floor() {
    column_generation_session(|| {
        let gear = IdWithQuality::from("gear");
        let home = |key| Resource::new(Location::planet("nauvis"), key);
        let power = home(DualVar::electricity());
        let mut doc: AppDocument = serde_json::from_value(json!({
            "projects":[{"id":1, "context_id":"bench",
                "settings":{"all_accessible":true,"solver":"highs",
                    "orbital_transport_costs":{"orbital_drop_per_stack":0}},
                "planning":{"ignore_surface_conditions":false,"preserve_existing_mechanics":false},
                "universes":[{"id":2,"strict_source":true,"strict_sink":false,
                    "targets":[{"id":3,"flow":power,"amount":0},
                               {"id":4,"flow":home(DualVar::item(gear.clone())),"amount":0}],
                    "target_expressions":[{"id":5,"constant":1,"terms":[{
                        "id":6,"coefficient":-1,
                        "flow":Resource::new(Location::space(), DualVar::item(gear.clone()))
                    }]}],
                    "external_inputs":[{"id":7,"flow":power,"penalty":1}]
                }]
            }]
        }))
        .unwrap();
        doc.projects[0]
            .factories_mut()
            .last()
            .unwrap()
            .budgets
            .push(Budget {
                metric: Indicator::ExternalCost,
                min: Some(1.),
                max: None,
                penalty: None,
            });

        let patch = Resource::new(
            Location::planet("remote"),
            DualVar::entity(IdWithQuality::from("patch")),
        );
        // The zero demand at home forces incoming cargo to be consumed.
        // Satisfying the spend floor there needs both a watt and a machine.
        // Cargo may instead be discarded on remote if the budget can be
        // met there. Count only the purchase in that case.
        for (remote_source, price, metric, destination, expected) in [
            (false, None, Indicator::ExternalCost, "nauvis", 2.),
            (true, None, Indicator::ExternalCost, "nauvis", 2.),
            (true, Some(0.), Indicator::ExternalCost, "nauvis", 2.),
            (true, Some(3.), Indicator::ExternalCost, "remote", 1.),
            (
                true,
                None,
                Indicator::Supply(patch.clone().into()),
                "remote",
                0.,
            ),
            (
                true,
                Some(3.),
                Indicator::Supply(patch.clone().into()),
                "remote",
                3.,
            ),
        ] {
            let mut doc = doc.clone();
            let table = doc.projects[0].factories_mut().last().unwrap();
            table.budgets[0].metric = metric;
            if let Some(penalty) = price {
                table
                    .external_inputs
                    .push(metatorio_factorio_model::ExternalInput {
                        id: ExternalInputId(8),
                        flow: patch.clone().into(),
                        penalty,
                    });
            }
            let mut data = json!({
                "planet":{"nauvis":{"surface_properties":{"pressure":1000}},
                          "remote":{"surface_properties":{"pressure":0}}},
                "quality":{"normal":{"level":0}},
                "resource":{"patch":{"autoplace":{"control":"patch"},
                    "minable":{"mining_time":1,"result":"gear","count":1}}},
                "item":{"gear":{"stack_size":100,"weight":1000},"surplus":{"stack_size":100,"weight":1000}},
                "recipe":{"consume":{"enabled":true,"energy_required":1,
                    "surface_conditions":[{"property":"pressure","min":1}],
                    "ingredients":[{"type":"item","name":"gear","amount":1}],
                    "results":[{"type":"item","name":"surplus","amount":1}]}},
                "assembling-machine":{"assembler":{"crafting_categories":["crafting"],
                    "crafting_speed":1,"collision_box":[[0,0],[1,1]],"energy_usage":"1W",
                    "energy_source":{"type":"electric","drain":"0W"}}}
            });
            if remote_source {
                data["planet"]["remote"]["map_gen_settings"] =
                    json!({"autoplace_settings":{"entity":{"settings":{"patch":{}}}}});
            }
            let store = PrototypeStore::load(&data).unwrap();
            let run = |mode: PlanMode| {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let (p, u) = (ProjectId(1), FactoryId(2));
                let plan = rt.auto_plan(p, u).unwrap().into_result();
                let SolveStatus::Solved {
                    cost, mechanics, ..
                } = plan.status
                else {
                    panic!("unsolved: {:?}", plan.status);
                };
                assert!((plan.report.budgets[0].value - 1.).abs() < 1e-9);
                let rows = rt.state().read_scope(p, u).unwrap();
                assert!(
                    mechanics.iter().any(|m| {
                        let row = rows.row(rows.index(m.mechanic).unwrap());
                        row.location == Some(&Location::planet(destination))
                            && row.content.process == Some(&metatorio_core::process::orbital_drop())
                            && row.content.item == Some(&gear)
                            && row.content.peer == Some(&metatorio_core::Location::space())
                            && (m.amount - 1.).abs() < 1e-9
                    }),
                    "remote_source={remote_source}, price={price:?}, expected={expected}, plan={mechanics:?}"
                );
                let settled = rt.solve(p, u).unwrap();
                let SolveStatus::Solved { cost: replay, .. } = settled.status else {
                    panic!("committed plan could not be solved");
                };
                assert!((replay - cost).abs() < 1e-9);
                assert!((settled.report.budgets[0].value - 1.).abs() < 1e-9);
                cost
            };
            let full = run(PlanMode::Physical);
            assert!(
                (full - expected).abs() < 1e-9,
                "remote_source={remote_source}, price={price:?}, expected={expected}, full={full}"
            );
            let actual = run(PlanMode::Optimized);
            assert!(
                (actual - full).abs() < 1e-9,
                "remote_source={remote_source}, price={price:?}, expected={expected}, actual={actual}, full={full}"
            );
        }
    });
}
