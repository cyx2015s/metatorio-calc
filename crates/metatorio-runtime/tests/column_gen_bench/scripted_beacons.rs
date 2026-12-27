use super::*;
use metatorio_core::{AccessibilityOptions, Mechanic, compute_accessibility};
use metatorio_data::profile;
use metatorio_runtime::{auto_plan::best_modules, solve::factory_candidates};
use serde_json::json;

#[test]
fn scripted_beacon_changes_the_machine_shortlist_without_using_a_slot() {
    column_generation_session(|| {
        let machine = |speed| {
            json!({
                "crafting_categories":["crafting"], "crafting_speed":speed, "module_slots":1,
                "allowed_effects":["speed"], "energy_usage":"120kW",
                "energy_source":{"type":"electric"}, "collision_box":[[-0.5,-0.5],[0.5,0.5]]
            })
        };
        let raw = serde_json::to_vec(&json!({
            "planet":{"nauvis":{}},
            "quality":{"normal":{"level":0}},
            "item":{"batch":{},"restricted":{}},
            "assembling-machine":{"craft":machine(1.),"rival":machine(1.125)},
            "module":{
                "ordinary":{"category":"speed","tier":1,"effect":{"speed":0.25}},
                "bonus":{"category":"speed","tier":9,"hidden":true,"effect":{"speed":0.5}}
            },
            "beacon":{"invisible":{
                "hidden":true, "distribution_effectivity":1, "module_slots":1,
                "energy_source":{"type":"void"},"energy_usage":"1W","allowed_effects":["speed"]
            }},
            "recipe":{
                "batch":{"enabled":true,"energy_required":1,
                    "results":[{"type":"item","name":"batch","amount":1}]},
                "restricted":{"enabled":true,"energy_required":1,"allow_speed":false,
                    "results":[{"type":"item","name":"restricted","amount":1}]}
            }
        }))
        .unwrap();
        let rules = json!({
            "version":2, "base_context":profile::context_id(&raw), "save":"test",
            "force":"one", "revision":"1",
            "selections":[{"source":"test","choice":"upgrade",
                "reserved_modules":["bonus"], "reserved_beacons":["invisible"],
                "scripted_beacons":[{"machine":"craft","beacon":"invisible","module":"bonus"}]
            }]
        });
        let store = profile::prepare(&raw, &rules.to_string()).unwrap().store;
        let access = compute_accessibility(
            &store,
            &AccessibilityOptions {
                all_accessible: true,
                ..Default::default()
            },
        );
        assert_eq!(
            best_modules(&store, &access, "normal"),
            [IdWithQuality::from("ordinary")]
        );

        // At most one machine per recipe. Without the force upgrade the rival
        // wins the ranking. Only batch allows a speed effect, leaving room
        // for the player's own +25% module next to the scripted +50%.
        for (target, rate, expected, slots) in [
            ("batch", 1.75, "craft", 1),
            ("restricted", 1.125, "rival", 0),
        ] {
            let mut doc = make_nauvis_project(target, "normal", "normal", rate, vec![]);
            let p = &mut doc.projects[0];
            p.planning.alternative_count = 1;
            p.planning.enumerate_modules = vec!["ordinary".into()];
            p.factories[0].external_inputs = vec![ExternalInput {
                id: ExternalInputId(3),
                flow: DualVar::Electricity,
                penalty: 0.,
            }];
            let run = || {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                rt.install_context("bench".into(), store.clone());
                let project = ProjectId(1);
                let factory = FactoryId(2);
                let snapshot = rt.solve_snapshot_inputs(project, factory).unwrap();
                let candidates = factory_candidates(&snapshot).unwrap();
                let matching = candidates
                    .iter()
                    .filter_map(|m| match m {
                        Mechanic::Recipe(r) if r.recipe.id == target => Some(r),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(matching.len(), 1 + slots);
                assert!(matching.iter().all(|r| r.machine.id == expected));
                let reply = rt.auto_plan(project, factory).unwrap();
                let SolveStatus::Solved { cost, .. } = reply.status else {
                    panic!("unexpected plan: {:?}", reply.status);
                };
                assert!(
                    (cost - 1.).abs() < 1e-10,
                    "expected one machine, got {cost}"
                );
                let saved = rt.document_for_save(project).unwrap();
                let entries = &saved.projects[0].factories[0].mechanics;
                assert!(entries.iter().any(|entry| matches!(
                    &entry.mechanic, Mechanic::Recipe(r)
                    if entry.enabled && r.recipe.id == target && r.machine.id == expected
                        && r.module_config.modules == vec![IdWithQuality::from("ordinary"); slots]
                        && r.module_config.beacons.is_empty()
                )));
            };
            with_full_enumeration(run);
            run();
        }
    });
}
