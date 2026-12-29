//! A fuel's chemical energy is temperature independent. Its source grade is
//! still a physical choice, just as it is on a generator's feed port.
use metatorio_core::{
    Context, DualVar, Fuel, GameState, GeneratorMechanic, LocalActivity, RecipeMechanic,
    Temperature,
    expand::{expand, recipe_port_flows},
};
use metatorio_data::store::PrototypeStore;
use serde_json::json;

fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "fluid":{"oil":{"default_temperature":15,"max_temperature":100,
            "heat_capacity":"1kJ","fuel_value":"60kJ"}},
        "recipe":{"press":{"energy_required":1,
            "results":[{"type":"item","name":"plate","amount":1}]}},
        "assembling-machine":{"mill":{"crafting_speed":1,"energy_usage":"60kW",
            "energy_source":{"type":"fluid","fluid_box":{"filter":"oil"},
                "minimum_input_temperature":34.2,"maximum_input_temperature":35.9,
                "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":1}}},
        "generator":{"gen":{"energy_source":{"type":"electric"},"fluid_box":{"filter":"oil"},
            "minimum_input_temperature":34.2,"maximum_input_temperature":35.9,
            "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":1,
            "max_power_output":"60kW"}}
    }))
    .unwrap()
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 4. * f64::EPSILON * expected.abs(),
        "{actual} vs {expected}"
    );
}

fn mill(fluid: &str, temperature: Option<Temperature>) -> RecipeMechanic {
    RecipeMechanic {
        recipe: "press".into(),
        machine: "mill".into(),
        fuel: Some(Fuel::Fluid {
            fluid: fluid.into(),
            temperature,
        }),
        ..Default::default()
    }
}

fn generator(temperature: Option<Temperature>) -> LocalActivity {
    LocalActivity::generator(GeneratorMechanic {
        generator: "gen".into(),
        fluid: "oil".into(),
        temperature,
    })
}

#[test]
fn choosing_a_grade_narrows_the_port_without_changing_fuel_value() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let window = Temperature::range([34.2, 35.9]).unwrap();
    for selected in [
        None,
        Some(35.into()),
        Temperature::new(35.75),
        Some(window[0]),
        Some(window[1]),
    ] {
        let key = DualVar::Fluid {
            name: "oil".into(),
            temperature: selected.map_or(window, Temperature::point),
        };
        let m = mill("oil", selected);
        let (inputs, _) = recipe_port_flows(&m, &ctx).unwrap();
        assert!(inputs.contains_key(&key), "{selected:?} {inputs:?}");
        close(inputs[&key], -1.);
        let rows = expand(
            [(0, &LocalActivity::recipe(m)), (1, &generator(selected))],
            &ctx,
        );
        let [mill, generator] = rows.variables.as_slice() else {
            panic!("{selected:?}")
        };
        assert_eq!(mill.flow[&key], inputs[&key]);
        close(generator.flow[&key], -1.);
        assert_eq!(mill.flow[&DualVar::Item("plate".into())], 1.);
        close(generator.flow[&DualVar::Electricity], 60_000.);
    }
}

#[test]
fn invalid_locks_cannot_be_relaxed_or_replaced_by_anonymous_energy() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    for t in [34.199999999999996, 35.900000000000006] {
        let selected = Some(Temperature::new(t).unwrap());
        let m = mill("oil", selected);
        assert!(recipe_port_flows(&m, &ctx).is_none());
        let rows = expand(
            [(0, &LocalActivity::recipe(m)), (1, &generator(selected))],
            &ctx,
        );
        assert!(rows.variables.is_empty());
    }
    let mut automatic = mill("oil", None);
    automatic.fuel = None;
    let (inputs, _) = recipe_port_flows(&automatic, &ctx).unwrap();
    assert_eq!(inputs.len(), 1);
    close(
        inputs[&DualVar::FluidFuel {
            filter: "oil".into(),
        }],
        -60_000.,
    );
}

#[test]
fn physical_chemical_fuel_grade_is_editable_and_persists() {
    let store = store();
    let mut row = LocalActivity::recipe(mill("oil", None));
    let t = Temperature::new(34.75).unwrap();
    *row.temperature_fields_mut(Some(&store)).fuel.unwrap() = Some(t);
    let row: LocalActivity = serde_json::from_slice(&serde_json::to_vec(&row).unwrap()).unwrap();
    assert_eq!(row.temperature_fields(Some(&store)).fuel, Some(&Some(t)));
    let wrong = LocalActivity::recipe(mill("other", None));
    assert!(wrong.temperature_fields(Some(&store)).fuel.is_none());
}
