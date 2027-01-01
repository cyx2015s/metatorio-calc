//! A controlled slice of the real technology graph. Keep the entire derived
//! store (including real machines, fuel, temperatures and script restrictions).
//! Project milestones exclude unrelated recipes and machines. This tests the
//! selected production line, not the feasibility of bootstrapping the mod pack.
use super::*;
use metatorio_core::Accessible;
use metatorio_core::mechanic::MechanicKind;
use metatorio_data::store::PrototypeGroup;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, ProjectId, TargetId,
};
use metatorio_factorio_project::{AppDocument, FactoryDocument, Milestone, ProjectDocument};
use metatorio_runtime::Runtime;

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-7 * expected.abs().max(1e-3),
        "LP: {actual} vs {expected}"
    );
}

pub(super) fn check(store: PrototypeStore, case: &str) {
    let mut purchases = vec![
        (item("charged-auog"), 800.),
        (item("earth-generic-sample"), 0.),
        (item("automation-science-pack"), 0.),
        (item("auog-codex"), 0.),
    ];
    // One incubator, one data array and, on path 2, one slaughterhouse.
    // Supply the actual inlets, never an abstract fuel or electricity.
    let (incubator, product, rate) = match case {
        "path2" => {
            purchases.extend([
                (item("bio-container"), 0.),
                (item("native-flora"), 0.),
                (fluid("pressured-air", [15; 2]), 0.),
                (fluid("pressured-water", [10; 2]), 0.),
                (item("fish"), 0.),
                (item("laser-turret"), 30_000.),
            ]);
            ("bio-sample-icd", item("bio-sample"), 1.5 / 10.)
        }
        "path3" => {
            purchases.extend([
                (item("petri-dish"), 0.),
                (item("wood"), 0.),
                (fluid("pressured-air", [15; 2]), 0.),
            ]);
            (
                "zogna-bacteria-darkness",
                fluid("zogna-bacteria", [10; 2]),
                20. / 8.,
            )
        }
        _ => {
            purchases.extend([
                (item("petri-dish"), 0.),
                (item("agar"), 0.),
                (item("manure"), 0.),
            ]);
            let (name, amount) = if case == "path1" {
                purchases.push((fluid("fish-hydrolysate", [10; 2]), 0.));
                ("manure-bacteria-fish", 150.)
            } else {
                ("manure-bacteria", 100.)
            };
            (name, fluid("manure-bacteria", [10; 2]), amount / 8.)
        }
    };
    let (sample_rate, watts) = match case {
        "path1" => (1.1 / 300., 25_240_000. + 620_000.),
        "path2" => (1. / 300., 1_240_000. + 620_000. + 310_000.),
        "path3" => (1.3 / 300., 880_000. + 620_000.),
        _ => (1. / 300., 1_240_000. + 620_000.),
    };
    let (wheel, power, efficiency) = if case == "path1" {
        ("generator-1-turd", 111_000_000., 2.)
    } else {
        ("generator-1", 22_000_000., 1.)
    };
    let mut recipes = vec![incubator, SAMPLE];
    let mut machines = vec![INCUBATOR, "data-array", wheel];
    let mut goals = vec![(product, rate), (item(SAMPLE), sample_rate)];
    if case == "path2" {
        recipes.push("full-render-fish-laser");
        machines.push(SLAUGHTER);
        goals.push((item("bones"), 4. / 30.));
    }

    let factory = FactoryDocument {
        id: FactoryId(2),
        strict_source: true,
        targets: goals
            .into_iter()
            .enumerate()
            .map(|(i, (flow, amount))| FlowTarget {
                id: TargetId(i as u64 + 10),
                flow: flow.into(),
                amount,
            })
            .collect(),
        external_inputs: purchases
            .into_iter()
            .enumerate()
            .map(|(i, (flow, penalty))| ExternalInput {
                id: ExternalInputId(i as u64 + 20),
                flow: flow.into(),
                penalty,
            })
            .collect(),
        ..Default::default()
    };
    let mut project = ProjectDocument {
        scopes: vec![factory],
        id: ProjectId(1),
        context_id: Some(case.into()),
        ..Default::default()
    };
    project.settings.ignore_productivity = true;
    // Unlock placement items rather than forcing the replacement entity.
    // The player's generator-1 item must build the right machine for this force.
    let roots = &mut project.settings.milestones;
    for r in store.group(PrototypeGroup::Entity) {
        if !machines.contains(&r.name.as_str()) {
            roots.push(Milestone {
                node: Accessible::entity(r.name.clone()),
                unlocked: false,
            });
        }
    }
    for r in store.group(PrototypeGroup::Recipe) {
        roots.push(Milestone {
            node: Accessible::recipe(r.name.clone()),
            unlocked: recipes.contains(&r.name.as_str()),
        });
    }
    for name in machines {
        let placement = if name == wheel { "generator-1" } else { name };
        roots.push(Milestone {
            node: Accessible::item(placement.into()),
            unlocked: true,
        });
    }
    // The non-TURD sample route is unlocked by the auog technology.
    roots.push(Milestone {
        node: Accessible::technology("auog".into()),
        unlocked: true,
    });
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime.install_context(case.into(), store).unwrap();
    let initial = runtime.state().clone();
    let mut run = |mode: PlanMode| {
        runtime.replace_workspace(initial.clone()).unwrap();
        mode.install(&mut runtime);
        let reply = runtime
            .auto_plan(ProjectId(1), FactoryId(2))
            .unwrap()
            .into_result();
        // Identify the pricing path directly. A master may have no external sources.
        assert_eq!(
            matches!(
                reply.report.plan.as_ref().unwrap().method,
                metatorio_factorio_engine::PlanMethod::ColumnGeneration { .. }
            ),
            mode == PlanMode::Optimized,
            "{case} {mode:?}: {:?}",
            reply.report
        );
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = reply.status
        else {
            panic!("{case}: {:?}", reply.status)
        };
        let factory = runtime
            .state()
            .read_scope(ProjectId(1), FactoryId(2))
            .unwrap();
        assert_eq!(factory.len(), recipes.len() + 2);
        let cells = watts / efficiency / 800_000_000.;
        let generators = watts / power;
        // Area from the collision boxes plus paid cells. A returned laser
        // turret costs 30_000 × (1 - .999) / 30 = 1 per second, not 1000.
        let extra = if case == "path2" { 121. + 1. } else { 0. };
        let expected = 49. + 100. + 49. * generators + 800. * cells + extra;
        near(cost, expected);
        for row in factory.rows() {
            let amount = mechanics
                .iter()
                .find(|x| x.mechanic == row.id)
                .unwrap()
                .amount;
            let m = row.content;
            match m.kind {
                MechanicKind::Recipe => {
                    let recipe = m.recipe.unwrap();
                    let config = m.modules.unwrap();
                    assert!(recipes.contains(&recipe.id.as_str()));
                    assert_eq!(recipe.quality, "normal");
                    assert!(config.modules.is_empty() && config.beacons.is_empty());
                    near(amount, 1.);
                }
                MechanicKind::Generator => {
                    assert_eq!(m.machine.unwrap(), &IdWithQuality::from(wheel));
                    assert!(m.fluid.unwrap().is_empty() && m.input.unwrap().is_none());
                    near(amount, generators);
                }
                MechanicKind::ItemFuel => {
                    assert_eq!(m.item.unwrap(), &IdWithQuality::from("charged-auog"));
                    near(amount, cells);
                }
                other => panic!("{case}: {other:?}"),
            }
        }
        eprintln!(
            "{case} {mode:?}: total={} considered={} cost={cost} vs {expected}, {cells} charged-auog/s",
            reply.report.plan.as_ref().unwrap().model.columns.total,
            reply.report.plan.as_ref().unwrap().candidates
        );
        cost
    };
    let optimized = run(PlanMode::Optimized);
    near(run(PlanMode::Physical), optimized);
}
