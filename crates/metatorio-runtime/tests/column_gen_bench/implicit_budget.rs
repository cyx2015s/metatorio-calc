//! A planet with an implicit source but no local activity is present in
//! the full problem through its cargo routes. It can affect a spend floor.
use super::*;
use metatorio_core::{LocatedDualVar, Location};
use metatorio_runtime::{
    UniverseId, UniverseSolveStatus,
    analysis::{Budget, Indicator},
    state::read::ReadContent,
};
use serde_json::json;

#[test]
fn an_external_cost_floor_counts_implicit_sources_at_transport_only_sites() {
    column_generation_session(|| {
        let gear = IdWithQuality::from("gear");
        let home = |key| LocatedDualVar::new(Location::planet("nauvis"), key);
        let power = home(DualVar::Electricity);
        let mut doc: AppDocument = serde_json::from_value(json!({
            "projects":[{"id":1, "context_id":"bench",
                "settings":{"all_accessible":true,"solver":"highs",
                    "orbital_transport_costs":{"orbital_drop_per_stack":0}},
                "planning":{"ignore_surface_conditions":false,"preserve_existing_mechanics":false},
                "universes":[{"id":2,"strict_source":true,"strict_sink":false,
                    "targets":[{"id":3,"flow":power,"amount":0},
                               {"id":4,"flow":home(DualVar::Item(gear.clone())),"amount":0}],
                    "target_expressions":[{"id":5,"constant":1,"terms":[{
                        "id":6,"coefficient":-1,
                        "flow":LocatedDualVar::new(Location::Space, DualVar::Item(gear.clone()))
                    }]}],
                    "external_inputs":[{"id":7,"flow":power,"penalty":1}]
                }]
            }]
        }))
        .unwrap();
        doc.projects[0].universes[0].budgets.push(Budget {
            metric: Indicator::ExternalCost,
            min: Some(1.),
            max: None,
            penalty: None,
        });

        for remote_source in [true, false] {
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
            // Orbit must send exactly one gear per second. At home, both the
            // gear and the purchased watt have to be consumed by the assembler.
            // On remote, surplus is permitted. Buying one unit of the implicit
            // entity source satisfies the floor even without a mining drill.
            let (destination, expected) = if remote_source {
                ("remote", 1.)
            } else {
                ("nauvis", 2.)
            };
            let run = |mode: PlanMode| {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let (p, u) = (ProjectId(1), UniverseId(2));
                let plan = rt.auto_plan_universe(p, u).unwrap();
                let UniverseSolveStatus::Solved {
                    cost, mechanics, ..
                } = plan.status
                else {
                    panic!("unsolved: {:?}", plan.status);
                };
                assert!((plan.report.budgets[0].value - 1.).abs() < 1e-9);
                let rows = rt
                    .state()
                    .read_scope(p, AnalysisScope::Universe(u))
                    .unwrap();
                assert!(mechanics.iter().any(|m| {
                    let row = rows.row(rows.index(m.mechanic).unwrap());
                    row.location == Some(&Location::planet(destination))
                        && matches!(row.content, ReadContent::Cargo(metatorio_core::Transport::OrbitalDrop, item) if item == &gear)
                        && (m.amount - 1.).abs() < 1e-9
                }), "remote_source={remote_source}, plan={mechanics:?}");
                cost
            };
            let full = run(PlanMode::Physical);
            assert!(
                (full - expected).abs() < 1e-9,
                "remote_source={remote_source}, full={full}"
            );
            let actual = run(PlanMode::Optimized);
            assert!(
                (actual - full).abs() < 1e-9,
                "remote_source={remote_source}, actual={actual}, full={full}"
            );
        }
    });
}
