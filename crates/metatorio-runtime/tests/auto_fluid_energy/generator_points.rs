use super::*;
use metatorio_core::{FusionGeneratorMechanic, GeneratorMechanic, LocalLocatedMechanic};

fn turbine(fusion: bool) -> Value {
    let mut d = json!({
        "planet": {"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"},
            "used":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"}
        }
    });
    if fusion {
        d["fusion-generator"] = json!({"engine": {
            "input_fluid_box":{"filter":"steam"},"output_fluid_box":{"filter":"used"},
            "max_fluid_usage":1./60., "effectivity":1,
            "energy_source":{"type":"electric","output_flow_limit":"1kW"},
            "collision_box":[[0,0],[1,1]]
        }});
    } else {
        d["generator"] = json!({"engine": {
            "fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":1./60.,
            "maximum_temperature":500, "effectivity":1,
            "energy_source":{"type":"electric","usage_priority":"secondary-output"},
            "collision_box":[[0,0],[1,1]]
        }});
    }
    d
}

fn unit(fusion: bool, t: i32) -> Mechanic {
    if fusion {
        Mechanic::FusionGenerator(FusionGeneratorMechanic {
            generator: "engine".into(),
            temperature: Some(t),
        })
    } else {
        Mechanic::Generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: "steam".into(),
            temperature: Some(t),
        })
    }
}

#[test]
fn thermal_generators_can_use_a_local_grade_absent_from_the_dump() {
    for fusion in [false, true] {
        let d = turbine(fusion);
        // 1/s at 1 J/K, using a 15°C reference for the regular turbine only.
        let want = if fusion { 120. } else { 105. };
        let p = energy_project(fluid("steam", 120), &[(DualVar::Electricity, want)]);
        let mut manual = p.clone();
        let expected = unit(fusion, 120);
        manual.factories[0].mechanics.push(MechanicEntry {
            id: MechanicId(62),
            enabled: true,
            mechanic: expected.clone(),
        });
        manual.universes[0].mechanics.push(UniverseMechanicEntry {
            id: MechanicId(68),
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet("nauvis"),
                mechanic: expected.clone(),
            }),
        });
        let mut rt = install(&d, manual);
        let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.);
        let UniverseSolveStatus::Solved { cost, .. } = rt.solve_universe(P, U).unwrap().status
        else {
            panic!()
        };
        close(cost, 1.);

        let mut rt = install(&d, p);
        let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(candidates.iter().filter(|m| **m == expected).count(), 1);
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        close(cost, 1.);
        let UniverseSolveStatus::Solved { cost, .. } = rt.auto_plan_universe(P, U).unwrap().status
        else {
            panic!()
        };
        close(cost, 1.);
        let p = &rt.state.document().projects[0];
        assert_eq!(p.factories[0].mechanics[0].mechanic, expected);
        assert!(
            matches!(&p.universes[0].mechanics[0].mechanic, LocatedMechanic::Local(m) if m.mechanic==expected)
        );
    }
}

#[test]
fn supplied_grades_neither_duplicate_catalog_points_nor_bypass_inlet_limits() {
    for fusion in [false, true] {
        let mut d = turbine(fusion);
        let kind = if fusion {
            "fusion-generator"
        } else {
            "generator"
        };
        d[kind]["engine"]["minimum_input_temperature"] = json!(120.1);
        d[kind]["engine"]["maximum_input_temperature"] = json!(300);
        for (temp, expected) in [(120, 0), (300, 1), (301, 0)] {
            let rt = make_runtime(&d, fluid("steam", temp), &[]);
            let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
            assert_eq!(
                candidates
                    .iter()
                    .filter(|m| **m == unit(fusion, temp))
                    .count(),
                expected
            );
        }
    }
}
