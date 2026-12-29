//! Inlet endpoints may fall between integer degrees. A productive
//! burner still needs to draw oil within its declared interval.
use super::*;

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
        (d, DualVar::Electricity, 60.)
    }
}

#[test]
fn fractional_limits_must_not_admit_a_colder_supply() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 16.9);
        let mut rt = make_runtime(&d, fluid("oil", 15), &[(key.clone(), demand)]);
        let before = rt.state().read_snapshot().export_document();
        let f = rt.auto_plan(P, F);
        let u = rt.auto_plan_universe(P, U);
        assert!(
            f.is_err() && u.is_err(),
            "{kind} @15 must be infeasible, {f:?} {u:?}"
        );
        assert_eq!(rt.state().read_snapshot().export_document(), before);
        let mut rt = make_runtime(&d, fluid("oil", 16), &[(key, demand)]);
        let name = if kind == "plant" { "plant" } else { "motor" };
        let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(
            candidates
                .iter()
                .filter(|m| m.references().machine.is_some_and(|id| id.id == name))
                .count(),
            1,
            "the burner needs one interval candidate"
        );
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        let expected = if kind == "plant" { 10. } else { 1. };
        close(cost, expected);
        let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
        else {
            panic!()
        };
        close(cost, expected);
    }
}

#[test]
fn burning_inlets_can_be_negative_or_zero() {
    for (lo, hi, expected) in [(-16.9, -15.5, -16), (-0.75, 0.25, 0)] {
        for kind in ["plant", "generator", "fusion-generator"] {
            let (mut d, key, demand) = source(kind, lo, hi);
            d["fluid"]["oil"]["default_temperature"] = json!(-20);
            let mut rt = make_runtime(&d, fluid("oil", expected), &[(key, demand)]);
            let SolveStatus::Solved { cost, flows, .. } = rt.auto_plan(P, F).unwrap().status else {
                panic!("{kind} inlet [{lo}, {hi}]")
            };
            close(cost, if kind == "plant" { 10. } else { 1. });
            for b in flows {
                if let DualVar::Fluid { name, temperature } = b.flow
                    && name == "oil"
                {
                    assert!(
                        temperature == at(expected).point() || temperature == [at(lo), at(hi)],
                        "{kind} [{lo}, {hi}]: {temperature:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn replay_must_respect_narrow_inlets_after_changing_the_catalog() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 16.9);
        let mut rt = make_runtime(&d, fluid("oil", 16), &[(key, demand)]);
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan_universe(P, U).unwrap();
        let before = rt.state().read_snapshot().export_document();
        // Loading revised prototype data must not change the user's mechanisms.
        // The revised inlet no longer accepts 16 °C directly. A
        // downward transfer is allowed without a spare exact-grade row.
        let (d, _, _) = source(kind, 15.5, 15.9);
        rt.install_context("energy".into(), PrototypeStore::load(&d).unwrap())
            .unwrap();
        let f = rt.solve_factory(P, F).unwrap();
        let u = rt.solve_universe(P, U).unwrap();
        assert!(
            matches!(f.status, SolveStatus::Solved { .. })
                && matches!(u.status, UniverseSolveStatus::Solved { .. }),
            "{kind}"
        );
        for report in [f.report, u.report] {
            assert!(
                report
                    .transfers
                    .iter()
                    .any(|step| step.from == fluid("oil", 16)
                        && step.to
                            == DualVar::Fluid {
                                name: "oil".into(),
                                temperature: [at(15.5), at(15.9)]
                            }
                        && step.amount > 0.),
                "{kind}: {:?}",
                report.transfers
            );
        }
        assert_eq!(rt.state().read_snapshot().export_document(), before);
        for (lo, hi) in [(15.9, 15.5), (17., 18.)] {
            let (d, _, _) = source(kind, lo, hi);
            rt.install_context("energy".into(), PrototypeStore::load(&d).unwrap())
                .unwrap();
            let SolveStatus::NotSolved { description: f, .. } =
                rt.solve_factory(P, F).unwrap().status
            else {
                panic!("{kind} {lo} {hi}")
            };
            let UniverseSolveStatus::NotSolved { description: u, .. } =
                rt.solve_universe(P, U).unwrap().status
            else {
                panic!("{kind} {lo} {hi}")
            };
            for msg in [f, u] {
                assert!(!msg.contains("整数温度"), "{kind}: {msg}");
            }
            assert_eq!(rt.state().read_snapshot().export_document(), before);
        }
    }
}

#[test]
fn manual_anonymous_energy_does_not_remove_a_narrow_inlet_from_physical_planning() {
    let (d, key, demand) = source("plant", 15.5, 15.9);
    let mut p = energy_project(
        DualVar::FluidFuel {
            filter: "oil".into(),
        },
        &[(key, demand)],
    );
    p.factories[0].mechanics.push(MechanicEntry {
        id: MechanicId(50),
        enabled: true,
        mechanic: LocalActivity::recipe(metatorio_core::RecipeMechanic {
            recipe: IdWithQuality::new("make", "normal"),
            machine: IdWithQuality::new("plant", "normal"),
            fuel: None,
            ..Default::default()
        }),
    });
    let mut rt = install(&d, p);
    let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 1.);
    let err = rt.auto_plan(P, F).unwrap_err();
    assert!(!err.to_string().contains("整数温度"), "{err}");
}

#[test]
fn narrow_inlets_include_both_endpoints_and_exclude_a_colder_source() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 15.9);
        let expected = if kind == "plant" { 10. } else { 1. };
        let targets = [(key, demand)];
        for temp in [15.5, 15.625, 15.9] {
            for mode in [PlanMode::Optimized, PlanMode::Physical] {
                let mut rt = make_runtime(&d, fluid("oil", temp), &targets);
                mode.install(&mut rt);
                expect_cost(
                    rt.auto_plan(P, F).unwrap().status,
                    rt.auto_plan_universe(P, U).unwrap().status,
                    expected,
                );
                expect_cost(
                    rt.solve_factory(P, F).unwrap().status,
                    rt.solve_universe(P, U).unwrap().status,
                    expected,
                );
            }
        }
        let mut rt = make_runtime(&d, fluid("oil", 15.4999), &targets);
        let before = rt.state().read_snapshot();
        assert!(
            rt.auto_plan(P, F).is_err() && rt.auto_plan_universe(P, U).is_err(),
            "{kind}"
        );
        assert!(before.is_current(rt.state()));
    }
}

#[test]
fn chemical_selection_is_an_interval_until_a_temperature_is_set() {
    use metatorio_core::{IdWithQuality, mechanic::MechanicKind};
    use metatorio_runtime::prototype::DeviceControls;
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
            metatorio_runtime::validate::configured_components(
                &store,
                metatorio_runtime::MechanicId(7),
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
