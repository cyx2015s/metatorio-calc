//! Translate the router's material-balance witness into changes of continuous
//! duty. Receiver counts alone would round away the constraints being checked.
use crate::{FactoryPlan, LayoutReport};
use metatorio_core::IdWithQuality;
use metatorio_runtime::analysis::{EquipmentDelta, SolvedLoads};
use metatorio_solver::CompensatedSum;

pub(crate) fn check(
    demand: &crate::ProductionDemand<'_>,
    loads: &SolvedLoads<'_>,
    plan: &FactoryPlan,
    layout: &LayoutReport,
) -> Result<(), String> {
    let audits = &layout.beacon_adjustments;
    let mut changes = Vec::with_capacity(audits.len());
    for change in audits {
        let mut original = CompensatedSum::default();
        let mut revised = CompensatedSum::default();
        let mut identity = None;
        for load in &change.receivers {
            let bank = plan.branches.get(load.branch).ok_or("缺少接收机器")?;
            let keys = (&bank.machine, &bank.machine_quality, &bank.recipe_quality);
            if bank.recipe != change.recipe || identity.replace(keys).is_some_and(|old| old != keys)
            {
                return Err("负载记录的机器、配方或品质不同".into());
            }
            original.add(load.utilization * load.relative_capacity);
            revised.add(load.utilization);
        }
        let Some((machine, quality, recipe_quality)) = identity else {
            return Err("缺少设备负载记录".into());
        };
        if !original.value().is_finite()
            || !revised.value().is_finite()
            || (original.value() - change.required).abs() > 1e-8 * change.required.abs()
        {
            return Err("无法核对已分配的生产负载".into());
        }
        changes.push(EquipmentDelta {
            machine: IdWithQuality::new(machine, quality),
            recipe: IdWithQuality::new(&change.recipe, recipe_quality),
            amount: revised.value() - change.required,
        });
    }
    plan.check_loads(demand, loads, &changes)
}

#[cfg(all(test, feature = "highs"))]
mod limits;

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;
    use crate::{LayoutOptions, build_factory_blueprint, decode_blueprint_string};
    use metatorio_core::{BeaconConfig, DualVar, Mechanic};
    use metatorio_runtime::{
        AppDocument, ExternalInput, ExternalInputId, FactoryId, FlowTarget, ProjectDocument,
        ProjectId, Runtime, TargetId,
        analysis::{Budget, Indicator, LinearIndicator, LinearTerm, Measure},
        solve::make_game_state,
    };

    #[test]
    fn four_to_one_beacon_keeps_materials_but_can_break_a_workload_limit() {
        let (store, ports) = &*crate::dense::demand::tests::DATA;
        let id = |s: &str| IdWithQuality::new(s, "normal");
        let machine = "assembling-machine-2";
        let (mut doc, _) =
            crate::dense::demand::tests::scenario(machine, &[("iron-gear-wheel", 0.4)]);
        doc.id = FactoryId(2);
        doc.strict_source = true;
        doc.targets.push(FlowTarget {
            id: TargetId(3),
            flow: DualVar::Item(id("iron-gear-wheel")),
            amount: 2.4,
        });
        for (i, flow) in [DualVar::Item(id("iron-plate")), DualVar::Electricity]
            .into_iter()
            .enumerate()
        {
            doc.external_inputs.push(ExternalInput {
                id: ExternalInputId(i as u64 + 4),
                flow,
                penalty: 0.,
            });
        }
        let Mechanic::Recipe(recipe) = &mut doc.mechanics[0].mechanic else {
            unreachable!()
        };
        recipe.module_config.beacons.push(BeaconConfig {
            beacon: id("beacon"),
            count: 4,
            share: 2.,
            modules: vec![(id("speed-module-3"), 8)],
        });
        doc.budgets.push(Budget {
            metric: Indicator::Linear(Box::new(LinearIndicator {
                version: 1,
                id: "test:load".into(),
                label: "机器当量".into(),
                unit: "台".into(),
                assumptions: vec![],
                terms: vec![LinearTerm {
                    location: None,
                    measure: Measure::Machine(id(machine)),
                    factor: 1.,
                }],
            })),
            min: None,
            max: Some(0.5),
            penalty: None,
        });
        let mut project = ProjectDocument {
            id: ProjectId(1),
            context_id: Some("gear".into()),
            factories: vec![doc.clone()],
            ..Default::default()
        };
        project.settings.all_accessible = true;
        project.settings.solver = metatorio_solver::LpSolver::Highs;
        let game = make_game_state(store, &project);
        let mut runtime = Runtime::from_document(AppDocument {
            projects: vec![project],
            ..Default::default()
        })
        .unwrap();
        runtime.install_context("gear".into(), store.clone());
        let solved = runtime.solve_factory(ProjectId(1), doc.id).unwrap();
        assert!((solved.report.budgets[0].value - 0.4).abs() < 1e-9);
        let build = |doc, opts| {
            build_factory_blueprint(doc, &solved.status, store, ports, &game, opts).unwrap()
        };
        let opts = LayoutOptions::default();
        let strict = build(&doc, &opts);
        assert!(strict.verification.passed, "{:?}", strict.verification);
        let duty = |bp: &crate::GeneratedBlueprint| {
            bp.plan
                .branches
                .iter()
                .map(|b| b.exact_machines)
                .sum::<f64>()
        };
        assert!(duty(&strict) <= 0.5 + 1e-9);

        let mut loose = doc.clone();
        loose.budgets[0].max = Some(0.7);
        let compact = build(&loose, &opts);
        assert!(compact.verification.passed);
        assert!((duty(&compact) - 0.64).abs() < 1e-9);
        assert!(compact.layout_report.area() < strict.layout_report.area());
        let (w, h) = compact.layout_report.dimensions();
        let mut site = LayoutOptions::default();
        site.search.max_width = Some(w);
        site.search.max_height = Some(h);
        let partial = build(&doc, &site);
        assert!(!partial.verification.passed);
        assert!(partial.verification.routing_passed());
        let blueprint = decode_blueprint_string(&partial.blueprint_string).unwrap();
        let note = blueprint.description.unwrap();
        assert!(note.contains("预算 1") && note.contains("超限"), "{note}");
        let checked = crate::verify_generated(
            &partial.blueprint,
            &site,
            &partial.plan,
            &partial.layout_report,
            store,
            ports,
        );
        assert!(!checked.passed);
        assert_eq!(checked.unverified, partial.verification.unverified);
    }
}
