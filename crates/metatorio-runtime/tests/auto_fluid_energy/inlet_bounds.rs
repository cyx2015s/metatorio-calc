//! Inlet endpoints may fall between integer degrees. A productive
//! burner still needs to draw oil within its declared interval.
use super::*;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::ProductionEntry;

fn source(kind: &str, lower: f64, upper: f64) -> (Value, DualVar, f64) {
    let mut d = data();
    let inlet = match kind {
        "plant" => &mut d["assembling-machine"]["plant"]["energy_source"],
        "generator" => {
            d["generator"]["motor"] = json!({
                "fluid_box":{"filter":"oil"},"burns_fluid":true,"fluid_usage_per_tick":0.01,
                "effectivity":1,"collision_box":[[0,0],[1,1]]
            });
            &mut d["generator"]["motor"]
        }
        "fusion-generator" => {
            d["fusion-generator"]["motor"] = json!({
                "input_fluid_box":{"filter":"oil"},"output_fluid_box":{"filter":"used"},
                "burns_fluid":true,"max_fluid_usage":0.01,"effectivity":1,
                "energy_source":{"type":"electric","output_flow_limit":"60W"},
                "collision_box":[[0,0],[1,1]]
            });
            &mut d["fusion-generator"]["motor"]
        }
        _ => unreachable!(),
    };
    inlet["minimum_input_temperature"] = json!(lower);
    inlet["maximum_input_temperature"] = json!(upper);
    if kind == "plant" {
        (d, product(), 1.)
    } else {
        (d, DualVar::electricity(), 60.)
    }
}

fn check_oil(kind: &str, temperature: f64, inlet: [f64; 2], f: ScopedSolution, u: ScopedSolution) {
    // Oil provides 100 J/unit. Making one product/s needs 600 W, and
    // either generator delivers the requested 60 W at unit efficiency.
    let (amount, cost) = if kind == "plant" {
        (6., 10.)
    } else {
        (0.6, 1.)
    };
    let (f, u) = (f.into_result(), u.into_result());
    expect_cost(f.status, u.status, cost);
    let source = fluid("oil", temperature);
    let destination = DualVar::fluid("oil".into(), inlet.map(at));
    let site = Some(Location::planet("nauvis"));
    for report in [&f.report, &u.report] {
        let [purchase] = report.supplies.as_slice() else {
            panic!("{kind}: {:?}", report.supplies)
        };
        assert_eq!(purchase.resource.flow, source);
        assert_eq!(purchase.resource.location, site);
        close(purchase.amount, amount);
        let transfer = report
            .transfers
            .iter()
            .find(|step| step.from.flow == source && step.to.flow == destination)
            .unwrap_or_else(|| panic!("{kind} {temperature} → {inlet:?}: {:?}", report.transfers));
        assert_eq!(transfer.from, purchase.resource);
        assert_eq!(transfer.to.location, site);
        close(transfer.amount, amount);
    }
}

fn expect_infeasible(rt: &mut Runtime) {
    let before = rt.state().read_snapshot();
    for error in [
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan(P, U).unwrap_err(),
    ] {
        let diagnostic = Diagnostic::from(error);
        assert_eq!(
            diagnostic.reason,
            Some(metatorio_solver::FailureReason::Infeasible),
            "{diagnostic:?}"
        );
    }
    assert!(before.is_current(rt.state()));
}

#[test]
fn fractional_limits_must_not_admit_a_colder_supply() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 16.9);
        let mut rt = make_runtime(&d, fluid("oil", 15), &[(key.clone(), demand)]);
        expect_infeasible(&mut rt);
        let mut rt = make_runtime(&d, fluid("oil", 16), &[(key, demand)]);
        let name = if kind == "plant" { "plant" } else { "motor" };
        let candidates = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
        assert_eq!(
            candidates
                .iter()
                .filter(|m| m
                    .components()
                    .references()
                    .machine
                    .is_some_and(|id| id.id == name))
                .count(),
            1,
            "the burner needs one interval candidate"
        );
        check_oil(
            kind,
            16.,
            [15.5, 16.9],
            rt.auto_plan(P, F).unwrap(),
            rt.auto_plan(P, U).unwrap(),
        );
    }
}

#[test]
fn burning_inlets_can_be_negative_or_zero() {
    for (lo, hi, expected) in [(-16.9, -15.5, -16.), (-0.75, 0.25, 0.)] {
        for kind in ["plant", "generator", "fusion-generator"] {
            let (mut d, key, demand) = source(kind, lo, hi);
            d["fluid"]["oil"]["default_temperature"] = json!(-20);
            let mut rt = make_runtime(&d, fluid("oil", expected), &[(key, demand)]);
            check_oil(
                kind,
                expected,
                [lo, hi],
                rt.auto_plan(P, F).unwrap(),
                rt.auto_plan(P, U).unwrap(),
            );
        }
    }
}

#[test]
fn replay_must_respect_narrow_inlets_after_changing_the_catalog() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 16.9);
        let mut rt = make_runtime(&d, fluid("oil", 16), &[(key, demand)]);
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan(P, U).unwrap();
        let before = rt.state().read_snapshot().export_document();
        // Loading revised prototype data must not change the user's mechanisms.
        // The revised inlet no longer accepts 16 °C directly. A
        // downward transfer is allowed without a spare exact-grade row.
        let (d, _, _) = source(kind, 15.5, 15.9);
        rt.install_context("energy".into(), PrototypeStore::load(&d).unwrap())
            .unwrap();
        check_oil(
            kind,
            16.,
            [15.5, 15.9],
            rt.solve(P, F).unwrap(),
            rt.solve(P, U).unwrap(),
        );
        assert_eq!(rt.state().read_snapshot().export_document(), before);
        for (lo, hi) in [(15.9, 15.5), (17., 18.)] {
            let (d, _, _) = source(kind, lo, hi);
            rt.install_context("energy".into(), PrototypeStore::load(&d).unwrap())
                .unwrap();
            let f = rt.solve(P, F).unwrap().into_result().status;
            let u = rt.solve(P, U).unwrap().into_result().status;
            assert!(
                matches!(
                    f,
                    SolveStatus::NotSolved {
                        reason: metatorio_solver::FailureReason::Infeasible,
                        ..
                    }
                ),
                "{kind} [{lo}, {hi}]: {f:?}"
            );
            assert!(
                matches!(
                    u,
                    SolveStatus::NotSolved {
                        reason: metatorio_solver::FailureReason::Infeasible,
                        ..
                    }
                ),
                "{kind} [{lo}, {hi}]: {u:?}"
            );
            assert_eq!(rt.state().read_snapshot().export_document(), before);
        }
    }
}

#[test]
fn manual_anonymous_energy_does_not_remove_a_narrow_inlet_from_physical_planning() {
    let (d, key, demand) = source("plant", 15.5, 15.9);
    let anonymous = DualVar::fluid_fuel("oil".into());
    let mut p = energy_project(anonymous.clone(), &[(key, demand)]);
    p.factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(50),
            enabled: true,
            mechanic: LocalActivity::recipe(metatorio_core::RecipeMechanic {
                recipe: IdWithQuality::new("make", "normal"),
                machine: IdWithQuality::new("plant", "normal"),
                fuel: None,
                ..Default::default()
            })
            .into(),
        });
    let mut rt = install(&d, p);
    let manual = rt.solve(P, F).unwrap();
    let SolveStatus::Solved { cost, .. } = manual.status else {
        panic!()
    };
    close(cost, 1.);
    let [purchase] = manual.report.supplies.as_slice() else {
        panic!("{:?}", manual.report.supplies)
    };
    assert_eq!(purchase.resource.flow, anonymous);
    close(purchase.amount, 600.);
    expect_infeasible(&mut rt);

    another_source(&mut rt, fluid("oil", 15.75));
    check_oil(
        "plant",
        15.75,
        [15.5, 15.9],
        rt.auto_plan(P, F).unwrap(),
        rt.auto_plan(P, U).unwrap(),
    );
    check_oil(
        "plant",
        15.75,
        [15.5, 15.9],
        rt.solve(P, F).unwrap(),
        rt.solve(P, U).unwrap(),
    );
}

#[test]
fn narrow_inlets_include_both_endpoints_and_exclude_a_colder_source() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 15.9);
        let targets = [(key, demand)];
        for temp in [15.5, 15.625, 15.9] {
            for mode in [PlanMode::Optimized, PlanMode::Physical] {
                let mut rt = make_runtime(&d, fluid("oil", temp), &targets);
                mode.install(&mut rt);
                check_oil(
                    kind,
                    temp,
                    [15.5, 15.9],
                    rt.auto_plan(P, F).unwrap(),
                    rt.auto_plan(P, U).unwrap(),
                );
                check_oil(
                    kind,
                    temp,
                    [15.5, 15.9],
                    rt.solve(P, F).unwrap(),
                    rt.solve(P, U).unwrap(),
                );
            }
        }
        let mut rt = make_runtime(&d, fluid("oil", 15.4999), &targets);
        expect_infeasible(&mut rt);
    }
}

#[test]
fn chemical_selection_is_an_interval_until_a_temperature_is_set() {
    use metatorio_core::{IdWithQuality, mechanic::MechanicKind};
    use metatorio_factorio_catalog::prototype::DeviceControls;
    for (source_name, kind) in [
        ("generator", MechanicKind::Generator),
        ("fusion-generator", MechanicKind::FusionGenerator),
    ] {
        let (d, ..) = source(source_name, 15.9, 15.5);
        let store = PrototypeStore::load(&d).unwrap();
        let machine = IdWithQuality::from("motor");
        let mut row = kind.defaults().unwrap();
        row.machine = Some(&machine);
        let check = |fields| {
            metatorio_factorio_model::validate::configured_components(
                &store,
                metatorio_factorio_model::MechanicId(7),
                fields,
            )
        };
        assert!(check(row).is_ok());
        let c = DeviceControls::for_row(&store, row);
        assert!(c.working.is_none());
        assert!(
            c.working_error
                .as_deref()
                .is_some_and(|s| s.contains("温区"))
        );
        let chosen = Some(at(15.75));
        row.input = Some(&chosen);
        assert!(check(row).unwrap_err().to_string().contains("温区"));
        let (d, ..) = source(source_name, 15.5, 15.9);
        let store = PrototypeStore::load(&d).unwrap();
        let c = DeviceControls::for_row(&store, row).working.unwrap();
        assert_eq!(c.default_input, None);
        assert_eq!(c.input(None), Some([at(15.5), at(15.9)]));
        assert_eq!(c.input(chosen), Some(at(15.75).point()));
    }
}
