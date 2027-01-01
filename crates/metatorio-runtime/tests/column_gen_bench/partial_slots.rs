//! Check legal configurations against hand-derived vanilla gear-wheel rates.
//! A comparison of the two planners alone would miss a shared enumeration bug.

use super::*;
use metatorio_factorio_project::ExternalInput;
use metatorio_factorio_project::FactoryId;
use metatorio_factorio_project::MechanicKind;

#[test]
fn vanilla_gears_can_prefer_partial_modules_or_an_empty_beaconed_machine() {
    column_generation_session(|| {
        let store = load_real_store();
        let id = |name: &str| IdWithQuality::new(name, "normal");
        let tower = AutoBeaconPlan {
            module_config: ModuleConfig {
                beacons: vec![BeaconConfig {
                    beacon: id("beacon"),
                    count: 1,
                    share: 3.,
                    modules: vec![(id("speed-module-2"), 1)],
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        // The assembler makes 2.5 crafts/s without modules, using 2 plates each.
        // With n productivity-3 modules, speed is 1−0.15n and yield is 1+0.1n.
        // At 4/plate, costs for n=0..4 are 11.60, 11.12, 10.95, 11.19, 12.14.
        // With free plates, one shared beacon adds 0.45 speed and 3 area. Leaving
        // every machine slot empty is optimal, even though the beacon is active.
        for (plates, plans, fill, expected) in [
            (4., vec![], 2, (9. + 3.5 * 4.) / 2.1),
            (0., vec![tower], 0, 12. / (2.5 * 1.45)),
        ] {
            let mut doc = make_nauvis_project("iron-gear-wheel", "normal", "normal", 1., plans);
            let p = &mut doc.projects[0];
            p.planning.alternative_count = Some(1);
            p.planning.machine_preferences = vec![id("assembling-machine-3")];
            p.planning.enumerate_modules = vec![id("productivity-module-3")];
            p.factories_mut().next().unwrap().external_inputs = vec![
                ExternalInput {
                    id: ExternalInputId(1),
                    flow: DualVar::item(id("iron-plate")).into(),
                    penalty: plates,
                },
                ExternalInput {
                    id: ExternalInputId(2),
                    flow: DualVar::electricity().into(),
                    penalty: 0.,
                },
            ];
            for mode in [PlanMode::Physical, PlanMode::Optimized] {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
                let SolveStatus::Solved { cost, .. } = result.status else {
                    panic!("gear plan failed: {:?}", result.status);
                };
                assert!((cost - expected).abs() < 1e-8, "{cost} != {expected}");
                assert!(bench_factory(&rt).rows().any(|row| {
                    let recipe = row.content;
                    row.enabled
                        && recipe.kind == MechanicKind::Recipe
                        && recipe.recipe == Some(&id("iron-gear-wheel"))
                        && recipe.machine == Some(&id("assembling-machine-3"))
                        && recipe.modules.is_some_and(|cfg| {
                            cfg.modules == vec![id("productivity-module-3"); fill]
                                && cfg.beacons.len() == usize::from(plates == 0.)
                        })
                }));
            }
        }
    });
}
