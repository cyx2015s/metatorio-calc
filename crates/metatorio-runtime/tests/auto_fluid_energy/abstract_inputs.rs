use super::*;

fn abstract_oil() -> DualVar {
    DualVar::FluidFuel {
        filter: "oil".into(),
    }
}

#[test]
fn abstract_supply_cannot_bypass_a_flow_cap_and_the_mismatch_is_explained() {
    let mut rt = make_runtime(&data(), abstract_oil(), &[(product(), 1.)]);
    let before = rt.state().read_snapshot().export_document();
    let revision = rt.state().revision();
    for error in [
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan(P, U).unwrap_err(),
    ] {
        let message = error.to_string();
        assert!(
            message.contains("抽象外供") && message.contains("plant"),
            "{message}"
        );
    }
    assert_eq!(before, rt.state().read_snapshot().export_document());
    assert_eq!(revision, rt.state().revision());
    another_source(&mut rt, fluid("oil", 15));
    let f = rt.auto_plan(P, F).unwrap().into_result();
    let u = rt.auto_plan(P, U).unwrap().into_result();
    for report in [f.report, u.report] {
        assert_eq!(report.planning_notices.len(), 1);
        assert!(report.planning_notices[0].contains("plant"));
    }
    let SolveStatus::Solved { cost, .. } = f.status else {
        panic!()
    };
    close(cost, 10.);
    let SolveStatus::Solved { cost, .. } = u.status else {
        panic!()
    };
    close(cost, 10.);
}

#[test]
fn scoped_candidate_notices_match_planning_without_blaming_the_current_solution() {
    use metatorio_runtime::analysis::{AnalysisQuery, Indicator};

    // Old projects could save a multi-row automatic layout. Keep it available
    // to edit but do not silently lose it when previewing candidate prices.
    let local = |slot| {
        let mut plans = vec![AutoBeaconPlan::default(); slot];
        let stale = plans.last_mut().unwrap();
        stale.strategy = BeaconLayoutStrategy::SingleColumnDense;
        stale.module_config.beacons = vec![
            metatorio_core::BeaconConfig {
                beacon: IdWithQuality::new("old-tower", "normal"),
                ..Default::default()
            };
            2
        ];
        serde_json::from_value(json!([{"field": "enumerate_beacons", "value": plans}])).unwrap()
    };
    let mut project = energy_project(abstract_oil(), &[(product(), 1.)]);
    let (factory, universe) = crate::planner::paired(&mut project);
    factory.overrides = local(1);
    universe.overrides = local(2);
    let mut rt = install(&data(), project);
    another_source(&mut rt, fluid("oil", 15));
    let f = rt
        .auto_plan(P, F)
        .unwrap()
        .into_result()
        .report
        .planning_notices;
    let u = rt
        .auto_plan(P, U)
        .unwrap()
        .into_result()
        .report
        .planning_notices;
    let frontier = AnalysisQuery::Frontier {
        x: Indicator::Machines,
        y: Indicator::Cost,
        budgets: vec![],
        budget: 8,
        tolerance: 1e-6,
    };
    for (scope, slot, expected) in [
        (AnalysisScope::Factory(F), 1, f),
        (AnalysisScope::Universe(U), 2, u),
    ] {
        assert_eq!(expected.len(), 2, "{expected:?}");
        assert!(expected[0].contains("抽象外供"));
        assert!(expected[1].contains(&format!("插件塔方案 {slot} 未参与规划")));
        let snapshot = || rt.analysis_snapshot(P, scope).unwrap();
        for query in [&frontier, &AnalysisQuery::RecipeLoss] {
            let analyze = |candidates| snapshot().analyze(candidates, query, |_, _| {}).unwrap();
            assert!(analyze(false).planning_notices.is_empty());
            assert_eq!(analyze(true).planning_notices, expected);
        }
        let book = snapshot().candidate_recipe_prices(|_, _| {}).unwrap();
        assert_eq!(book.page(0, 1, None).unwrap().planning_notices, expected);

        // Additional recipe quotes do not enumerate a new energy supply chain.
        let eager = snapshot()
            .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
            .unwrap();
        let quotes = snapshot().recipe_quotes(|_, _| {}).unwrap();
        assert_eq!(eager.planning_notices, expected[1..]);
        assert_eq!(
            quotes.page(0, 1, None).unwrap().planning_notices,
            expected[1..]
        );
    }
}

#[test]
fn only_restrictive_input_bounds_invalidate_an_abstract_source() {
    for upper in [14, 99, 100] {
        let mut d = data();
        d["assembling-machine"]["plant"]["energy_source"] = json!({
            "type":"fluid","fluid_box":{"filter":"oil"},"burns_fluid":true,"scale_fluid_usage":true,
            "minimum_input_temperature":15,"maximum_input_temperature":upper
        });
        let mut rt = make_runtime(&d, abstract_oil(), &[(product(), 1.)]);
        assert_eq!(rt.auto_plan(P, F).is_ok(), upper == 100);
        assert_eq!(rt.auto_plan(P, U).is_ok(), upper == 100);
    }
}

#[test]
fn exchangeable_external_energy_and_manual_legacy_mechanics_stay_available() {
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"oil"},"burns_fluid":true,"scale_fluid_usage":true
    });
    let mut rt = make_runtime(&d, abstract_oil(), &[(product(), 1.)]);
    let f = rt.auto_plan(P, F).unwrap();
    let u = rt.auto_plan(P, U).unwrap();
    assert!(f.report.planning_notices.is_empty());
    assert!(u.report.planning_notices.is_empty());
    let factory = factory_scope(&rt);
    let universe = universe_scope(&rt);
    assert_eq!(factory.len(), 1);
    assert_eq!(factory.row(0).local().unwrap().references().fuel, None);
    // An explicit user choice to retain this hand-authored anonymous inlet
    // must preserve its pre-existing abstract semantics even with a rate cap.
    let mut q = energy_project(abstract_oil(), &[(product(), 1.)]);
    let (ground, remote) = crate::planner::paired(&mut q);
    ground.mechanics.push(factory.factory_entry(0).unwrap());
    remote.mechanics = (0..universe.len())
        .map(|i| universe.universe_entry(i).unwrap())
        .collect();
    let mut manual = install(&data(), q);
    let SolveStatus::Solved { cost, .. } = manual.solve(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 1.);
    let SolveStatus::Solved { cost, .. } = manual.solve(P, U).unwrap().status else {
        panic!()
    };
    close(cost, 1.);
    preserve_existing(&mut manual);
    let f = manual.auto_plan(P, F).unwrap().into_result();
    let u = manual.auto_plan(P, U).unwrap().into_result();
    for report in [f.report, u.report] {
        assert!(
            report
                .planning_notices
                .iter()
                .any(|n| n.contains("手工未选流体"))
        );
    }
}

#[test]
fn a_rating_temperature_is_not_an_input_limit_and_a_missing_rate_is_reported() {
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"steam"},"maximum_temperature":100,
        "minimum_input_temperature":120,"maximum_input_temperature":250
    });
    let mut rt = make_runtime(&d, fluid("steam", 165), &[(product(), 1.)]);
    let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let points: Vec<_> = candidates
        .iter()
        .filter_map(|m| match m.references().fuel {
            Some(Fuel::Fluid { fluid, temperature }) if fluid == "steam" => *temperature,
            _ => None,
        })
        .collect();
    assert_eq!(
        points,
        [120, 165, 250].map(metatorio_core::Temperature::from)
    );
    let f = rt.auto_plan(P, F).unwrap().into_result();
    let u = rt.auto_plan(P, U).unwrap().into_result();
    for report in [f.report, u.report] {
        assert!(
            report
                .planning_notices
                .iter()
                .any(|n| n.contains("推导固定流量"))
        );
    }
}

#[test]
fn signed_abstract_balances_are_available_only_to_exchangeable_inlets() {
    let project = signed_project(abstract_oil(), 600., (product(), 1.));
    let mut free = data();
    free["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"oil"},"burns_fluid":true,"scale_fluid_usage":true
    });
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = install(&free, project.clone());
        mode.install(&mut rt);
        expect_unit_cost(
            rt.auto_plan(P, F).unwrap().into_result().status,
            rt.auto_plan(P, U).unwrap().into_result().status,
        );
        expect_unit_cost(
            rt.solve(P, F).unwrap().into_result().status,
            rt.solve(P, U).unwrap().into_result().status,
        );
        for scope in [factory_scope(&rt), universe_scope(&rt)] {
            assert_eq!(scope.len(), 1);
            assert_eq!(scope.row(0).local().unwrap().references().fuel, None);
        }
        let mut restricted = install(&data(), project.clone());
        mode.install(&mut restricted);
        for e in [
            restricted.auto_plan(P, F).unwrap_err(),
            restricted.auto_plan(P, U).unwrap_err(),
        ] {
            let msg = e.to_string();
            assert!(msg.contains("plant") && msg.contains("目标"), "{msg}");
        }
    }
}
