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
