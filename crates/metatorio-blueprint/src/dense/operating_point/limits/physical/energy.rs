//! Same carrier, same temperature, different jobs and different boxes.
use super::*;
use crate::{FluidPortRegistry, FluidPower, build_with_planner};
use metatorio_core::mechanic::FluidFuelMechanic;
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn catalog() -> Value {
    json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "oil":{"default_temperature":15,"max_temperature":15,"heat_capacity":"1J","fuel_value":"75J"},
            "steam":{"default_temperature":15,"max_temperature":165,"heat_capacity":"1J"}
        },
        "boiler":{"heater":{
            "collision_box":[[-1.4,-1.4],[1.4,1.4]],
            "mode":"output-to-separate-pipe","target_temperature":165,"energy_consumption":"150W",
            "fluid_box":{"production_type":"input","filter":"oil","pipe_connections":[{"position":[-1,0],"direction":12}]},
            "output_fluid_box":{"production_type":"output","filter":"steam","pipe_connections":[{"position":[0,-1],"direction":0}]},
            "energy_source":{"type":"fluid","burns_fluid":true,
                "fluid_box":{"production_type":"input","filter":"oil","pipe_connections":[{"position":[1,0],"direction":4}]}}
        }}
    })
}

fn heater(explicit: bool) -> FactoryDocument {
    let mut f = site(
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("heater"),
            fluid: "oil".into(),
            temperature: Some(15.into()),
            fuel: explicit.then(|| Fuel::Fluid {
                fluid: "oil".into(),
                temperature: Some(15.into()),
            }),
            ..Default::default()
        }),
        fluid("steam", 165),
        0.5,
    );
    if !explicit {
        f.mechanics.push(MechanicEntry {
            id: MechanicId(6),
            enabled: true,
            mechanic: LocalActivity::fluid_fuel(FluidFuelMechanic {
                fluid: "oil".into(),
            }),
        });
    }
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: fluid("oil", 15),
        penalty: 1.,
    });
    f
}

#[test]
fn one_trade_requires_two_oil_inlets_even_when_their_temperatures_are_identical() {
    for explicit in [true, false] {
        let raw = catalog();
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        let store = PrototypeStore::load(&raw).unwrap();
        let (game, result, snapshot) = solve_using(&heater(explicit), &store);
        let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
        let oil = fluid("oil", 15);
        // 0.5 * 150 J/s buys 0.5 oil/s in the boiler and burns 1 oil/s.
        let row = d
            .activities()
            .find(|r| r.sol.mechanic == MechanicId(5))
            .unwrap();
        let mut rates = row
            .ports()
            .filter_map(|(k, q)| (k == &oil).then_some(q))
            .collect::<Vec<_>>();
        rates.sort_by(f64::total_cmp);
        assert_eq!(rates, [-1., -0.5]);
        assert_eq!(d.fuel_assignments().len(), usize::from(!explicit));
        let out = build_with_planner(&d, &LayoutOptions::default(), &FluidPower).unwrap();
        let input = out.boundary.flows.iter().find(|f| f.flow == oil).unwrap();
        assert_eq!(input.input, 1.5);
        let mut boxes = out
            .plan
            .circuits
            .iter()
            .filter(|c| c.flow == oil)
            .map(|c| (c.access.as_ref().unwrap().direction, c.rate))
            .collect::<Vec<_>>();
        boxes.sort_by_key(|c| c.0);
        assert_eq!(boxes, [(4, -1.), (12, -0.5)]);
        assert!(out.verification.routing_passed(), "{:?}", out.verification);
    }
}

#[test]
fn missing_energy_nozzle_does_not_cancel_the_demand_or_allow_the_body_to_carry_both_loads() {
    let mut raw = catalog();
    raw["boiler"]["heater"]["energy_source"]["fluid_box"]["pipe_connections"] = json!([]);
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let store = PrototypeStore::load(&raw).unwrap();
    let (game, result, snapshot) = solve_using(&heater(true), &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    assert!(build_with_planner(&d, &LayoutOptions::default(), &FluidPower).is_err());
}

#[test]
fn the_same_temperature_change_only_has_two_working_boxes_in_separate_pipe_mode() {
    let mut raw = catalog();
    raw["boiler"]["heater"]["fluid_box"]["filter"] = json!("steam");
    let mut f = heater(true);
    *f.mechanics[0].mechanic.components_mut().fluid.unwrap() = "steam".into();
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(8),
        flow: fluid("steam", 15),
        penalty: 1.,
    });
    let opts = LayoutOptions::default();
    let original = FluidPortRegistry::from_raw_dump(&raw);
    let store = PrototypeStore::load(&raw).unwrap();
    let (game, solved, snapshot) = solve_using(&f, &store);
    let demand = ProductionDemand::from_snapshot(&snapshot, &solved, &original, &game).unwrap();
    let independent = build_with_planner(&demand, &opts, &FluidPower).unwrap();
    assert_eq!(independent.plan.circuits.len(), 3); // steam in, steam out, oil in
    let saved = decode_blueprint_string(&independent.blueprint_string).unwrap();

    // The output box is mandatory in the prototype, even when ignored.
    // Both modes have the very same LP result and gross material ports.
    for mode in [Some("heat-fluid-inside"), None] {
        if let Some(mode) = mode {
            raw["boiler"]["heater"]["mode"] = json!(mode);
        } else {
            raw["boiler"]["heater"]
                .as_object_mut()
                .unwrap()
                .remove("mode");
        }
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        assert_eq!(ports.device_boxes("heater").unwrap().len(), 2);
        let store = PrototypeStore::load(&raw).unwrap();
        let (game, solved, snapshot) = solve_using(&f, &store);
        let d = ProductionDemand::from_snapshot(&snapshot, &solved, &ports, &game).unwrap();
        assert_eq!(
            d.boundary([MechanicId(5)]).unwrap().flows,
            independent.boundary.flows
        );
        let error = build_with_planner(&d, &opts, &FluidPower).err().unwrap();
        assert!(error.contains("同一流体箱"), "{error}");
        // Replay against the new installation, even with the old pipe registry.
        let report = verify_generated(
            &saved,
            &opts,
            &independent.plan,
            &independent.layout_report,
            &store,
            &original,
        );
        assert!(
            report.site_errors.iter().any(|s| s.contains("同一流体箱")),
            "{report:?}"
        );
    }
}

// Independent products fix each boiler's duty. Negative orders fix the
// exact oil and gas inputs without relying on a solver's tie breaking.
fn two_burners(dedicated: bool, oil_burn: f64) -> (Value, FactoryDocument) {
    let mut raw = catalog();
    raw["fluid"]["gas"] = raw["fluid"]["oil"].clone();
    raw["fluid"]["vapour"] = raw["fluid"]["steam"].clone();
    raw["boiler"]["flex"] = raw["boiler"]["heater"].clone();
    raw["boiler"]["flex"]["output_fluid_box"]["filter"] = json!("vapour");
    for name in ["flex", "heater"] {
        if name == "flex" || !dedicated {
            raw["boiler"][name]["energy_source"]["fluid_box"]
                .as_object_mut()
                .unwrap()
                .remove("filter");
        }
    }
    let mut f = heater(false);
    f.external_inputs.clear();
    f.mechanics.push(MechanicEntry {
        id: MechanicId(8),
        enabled: true,
        mechanic: LocalActivity::boiler(BoilerMechanic {
            boiler: id("flex"),
            fluid: "oil".into(),
            temperature: Some(15.into()),
            ..Default::default()
        }),
    });
    f.mechanics.push(MechanicEntry {
        id: MechanicId(9),
        enabled: true,
        mechanic: LocalActivity::fluid_fuel(FluidFuelMechanic {
            fluid: "gas".into(),
        }),
    });
    // The two working inlets together require (oil_burn + 1)/2 oil/s
    // in addition to the oil_burn oil/s and 1 gas/s used as fuel.
    f.targets[0].amount = oil_burn * 0.5;
    f.targets.extend([
        FlowTarget {
            id: TargetId(10),
            flow: fluid("vapour", 165),
            amount: 0.5,
        },
        FlowTarget {
            id: TargetId(11),
            flow: fluid("oil", 15),
            amount: -(1.5 * oil_burn + 0.5),
        },
        FlowTarget {
            id: TargetId(12),
            flow: fluid("gas", 15),
            amount: -1.,
        },
    ]);
    (raw, f)
}

#[test]
fn a_wildcard_inlet_cannot_take_the_dedicated_draw_even_when_it_comes_first() {
    let (raw, f) = two_burners(true, 1.);
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, mut result, snapshot) = solve_using(&f, &store);
    for _ in 0..2 {
        {
            let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
            assert_eq!(d.fuel_assignments().len(), 2);
            for (consumer, source, name) in [(5, 6, "oil"), (8, 9, "gas")] {
                let draw = d
                    .fuel_assignments()
                    .iter()
                    .find(|a| a.consumer == MechanicId(consumer))
                    .unwrap();
                assert_eq!(draw.source, Some(MechanicId(source)));
                assert_eq!(draw.fuel, fluid(name, 15));
                assert_eq!((draw.rate, draw.watts), (1., 75.));
            }
            let out = build_with_planner(&d, &LayoutOptions::default(), &FluidPower).unwrap();
            assert!(out.verification.routing_passed(), "{:?}", out.verification);
            assert_eq!(out.plan.circuits.len(), 6);
        }
        let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
            panic!()
        };
        mechanics.reverse();
    }
    // A plausible, directionally valid transfer with the same total energy
    // must not conceal a mismatch in the named source's own balance.
    let edge = result
        .report
        .transfers
        .iter_mut()
        .find(|e| matches!(&e.from, DualVar::FluidFuel { filter } if filter == "gas"))
        .unwrap();
    assert_eq!(edge.amount, 75.);
    edge.from = DualVar::FluidFuel {
        filter: "oil".into(),
    };
    let error = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game)
        .err()
        .unwrap();
    assert!(error.to_string().contains("燃料转换"), "{error}");
}

#[test]
fn two_wildcard_inlets_need_proof_of_a_unique_working_fluid_per_burner() {
    for oil_burn in [1., 2.] {
        let (raw, mut f) = two_burners(false, oil_burn);
        f.mechanics.reverse();
        let store = PrototypeStore::load(&raw).unwrap();
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        let (game, mut result, snapshot) = solve_using(&f, &store);
        let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
            panic!()
        };
        // Ask the smaller receiving load first. It could use either fuel
        // until the larger load claims the only source with 150 W.
        mechanics.sort_by_key(|m| m.mechanic != MechanicId(8));
        let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game);
        if oil_burn == 1. {
            let error = d.err().unwrap();
            assert!(error.to_string().contains("无法确认唯一归属"), "{error}");
        } else {
            let d = d.unwrap();
            let draw = d
                .fuel_assignments()
                .iter()
                .find(|a| a.consumer == MechanicId(8))
                .unwrap();
            assert_eq!(draw.fuel, fluid("gas", 15));
            assert_eq!(draw.rate, 1.);
        }
    }
}
