use super::*;

fn abstract_oil() -> DualVar {
    DualVar::FluidFuel {
        filter: "oil".into(),
    }
}

#[test]
fn abstract_supply_cannot_bypass_a_flow_cap_and_the_mismatch_is_explained() {
    let mut rt = make_runtime(&data(), abstract_oil(), &[(product(), 1.)]);
    let before = rt.state.read_snapshot().export_document();
    let revision = rt.state.revision;
    for error in [
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan_universe(P, U).unwrap_err(),
    ] {
        let message = error.to_string();
        assert!(
            message.contains("抽象外供") && message.contains("plant"),
            "{message}"
        );
    }
    assert_eq!(before, rt.state.read_snapshot().export_document());
    assert_eq!(revision, rt.state.revision);
    another_source(&mut rt, fluid("oil", 15));
    let f = rt.auto_plan(P, F).unwrap();
    let u = rt.auto_plan_universe(P, U).unwrap();
    for report in [f.report, u.report] {
        assert_eq!(report.planning_notices.len(), 1);
        assert!(report.planning_notices[0].contains("plant"));
    }
    let SolveStatus::Solved { cost, .. } = f.status else {
        panic!()
    };
    close(cost, 10.);
    let UniverseSolveStatus::Solved { cost, .. } = u.status else {
        panic!()
    };
    close(cost, 10.);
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
        assert_eq!(rt.auto_plan_universe(P, U).is_ok(), upper == 100);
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
    let u = rt.auto_plan_universe(P, U).unwrap();
    assert!(f.report.planning_notices.is_empty());
    assert!(u.report.planning_notices.is_empty());
    let factory = factory_scope(&rt);
    let universe = universe_scope(&rt);
    assert_eq!(factory.len(), 1);
    assert_eq!(factory.row(0).local().unwrap().references().fuel, None);
    // An explicit user choice to retain this hand-authored anonymous inlet
    // must preserve its pre-existing abstract semantics even with a rate cap.
    let mut q = energy_project(abstract_oil(), &[(product(), 1.)]);
    q.factories[0]
        .mechanics
        .push(factory.factory_entry(0).unwrap());
    q.universes[0].mechanics = (0..universe.len())
        .map(|i| universe.universe_entry(i).unwrap())
        .collect();
    let mut manual = install(&data(), q);
    let SolveStatus::Solved { cost, .. } = manual.solve_factory(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 1.);
    let UniverseSolveStatus::Solved { cost, .. } = manual.solve_universe(P, U).unwrap().status
    else {
        panic!()
    };
    close(cost, 1.);
    preserve_existing(&mut manual);
    let f = manual.auto_plan(P, F).unwrap();
    let u = manual.auto_plan_universe(P, U).unwrap();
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
    assert_eq!(points, [120, 165, 250]);
    let f = rt.auto_plan(P, F).unwrap();
    let u = rt.auto_plan_universe(P, U).unwrap();
    for report in [f.report, u.report] {
        assert!(
            report
                .planning_notices
                .iter()
                .any(|n| n.contains("推导固定流量"))
        );
    }
}
