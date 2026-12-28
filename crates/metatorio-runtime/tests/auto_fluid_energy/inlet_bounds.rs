//! Temperature limits in the prototype schema are doubles. A productive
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
                    assert_eq!(temperature, [expected; 2], "{kind} [{lo}, {hi}]");
                }
            }
        }
    }
}

#[test]
fn failed_replay_distinguishes_unrepresentable_inlets_from_invalid_limits() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 16.9);
        let mut rt = make_runtime(&d, fluid("oil", 16), &[(key, demand)]);
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan_universe(P, U).unwrap();
        let before = rt.state().read_snapshot().export_document();
        // Loading revised prototype data must not change the user's mechanisms.
        for (lo, hi, representability) in
            [(15.5, 15.9, true), (15.9, 15.5, false), (17., 18., false)]
        {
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
                assert_eq!(msg.contains("整数温度"), representability, "{kind}: {msg}");
                if representability {
                    assert!(
                        msg.contains("计算器") && msg.contains("15.5") && msg.contains("15.9"),
                        "{msg}"
                    );
                }
            }
            assert_eq!(rt.state().read_snapshot().export_document(), before);
        }
    }
}

#[test]
fn manual_anonymous_energy_remains_abstract_with_an_empty_integer_inlet() {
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
        mechanic: Mechanic::Recipe(metatorio_core::RecipeMechanic {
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
    assert!(
        rt.auto_plan(P, F)
            .unwrap_err()
            .to_string()
            .contains("整数温度")
    );
}

#[test]
fn an_empty_integer_inlet_is_skipped_and_explained() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, key, demand) = source(kind, 15.5, 15.9);
        let mut rt = make_runtime(&d, fluid("oil", 15), &[(key, demand)]);
        let before = rt.state().read_snapshot().export_document();
        let name = if kind == "plant" { "plant" } else { "motor" };
        let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert!(
            candidates
                .iter()
                .all(|m| m.references().machine.is_none_or(|id| id.id != name)),
            "invalid {kind} candidate"
        );
        for err in [
            rt.auto_plan(P, F).unwrap_err(),
            rt.auto_plan_universe(P, U).unwrap_err(),
        ] {
            let msg = err.to_string();
            for expected in [name, "15.5", "15.9", "整数"] {
                assert!(msg.contains(expected), "{kind} {msg}");
            }
        }
        assert_eq!(rt.state().read_snapshot().export_document(), before);
    }
}
