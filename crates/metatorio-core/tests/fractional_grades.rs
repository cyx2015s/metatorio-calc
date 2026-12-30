//! Declared Celsius grades must agree before and after netting, in cached
//! recipe terms, at equipment ports and in a real projected Py catalogue.
use metatorio_core::{
    BoilerMechanic, Context, DualVar, FluidHeatMechanic, GameState, GeneratorMechanic,
    LocalActivity, MiningMechanic, RecipeMechanic, Temperature,
    expand::{RecipeTerms, expand, recipe_port_flows},
};
use metatorio_data::{
    RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::Ingredient,
};
use serde_json::{Value, json};

fn degrees(t: f64) -> Temperature {
    Temperature::new(t).unwrap()
}

fn fluid(name: &str, lo: f64, hi: f64) -> DualVar {
    DualVar::Fluid {
        name: name.into(),
        temperature: [degrees(lo), degrees(hi)],
    }
}

fn point(t: f64) -> DualVar {
    fluid("f", t, t)
}

fn data() -> Value {
    json!({
        "fluid": {"f":{"default_temperature":-0.25,"max_temperature":1,"heat_capacity":"1kJ"}},
        "assembling-machine": {"press":{"crafting_speed":1,"energy_source":{"type":"void"},
            "fluid_boxes":[{"production_type":"input"},{"production_type":"output"}]}},
        "recipe": {"cycle":{"energy_required":1,
            "ingredients":[{"type":"fluid","name":"f","amount":1,"temperature":0.875}],
            "results":[{"type":"fluid","name":"f","amount":1,"temperature":0.125},
                {"type":"item","name":"p","amount":1}]}}
    })
}

fn cycle() -> RecipeMechanic {
    RecipeMechanic {
        recipe: "cycle".into(),
        machine: "press".into(),
        ..Default::default()
    }
}

#[test]
fn only_a_return_at_the_same_grade_cancels_a_material_input() {
    let game = GameState::default();
    let m = cycle();
    for returned in [0.125, 0.875, 0.8750000000000001] {
        let mut d = data();
        d["recipe"]["cycle"]["results"][0]["temperature"] = json!(returned);
        let store = PrototypeStore::load(&d).unwrap();
        let ctx = Context::new(&store, &game);
        let (gross_in, gross_out) = recipe_port_flows(&m, &ctx).unwrap();
        assert_eq!(gross_in[&point(0.875)], -1.);
        assert_eq!(gross_out[&point(returned)], 1.);
        let column = expand([((), &LocalActivity::recipe(m.clone()))], &ctx);
        let net = &column.variables[0].flow;
        assert_eq!(net[&DualVar::Item("p".into())], 1.);
        if returned == 0.875 {
            assert!(!net.contains_key(&point(0.875)));
        } else {
            assert_eq!(net[&point(0.875)], -1.);
            assert_eq!(net[&point(returned)], 1.);
        }
        let stored = serde_json::to_vec(&point(returned)).unwrap();
        assert_eq!(
            serde_json::from_slice::<DualVar>(&stored).unwrap(),
            point(returned)
        );
    }
}

#[test]
fn negative_default_is_not_a_zero_degree_source_of_free_heat() {
    let game = GameState::default();
    for explicit in [true, false] {
        let mut d = data();
        d["recipe"]["cycle"]["ingredients"] = json!([]);
        let product = &mut d["recipe"]["cycle"]["results"][0];
        if explicit {
            product["temperature"] = json!(-0.25);
        } else {
            product.as_object_mut().unwrap().remove("temperature");
        }
        let store = PrototypeStore::load(&d).unwrap();
        let ctx = Context::new(&store, &game);
        let net = expand([((), &LocalActivity::recipe(cycle()))], &ctx);
        assert_eq!(net.variables[0].flow[&point(-0.25)], 1.);
        assert!(!net.variables[0].flow.contains_key(&point(0.)));
        for (t, watts) in [(-0.25, None), (-0.125, Some(125.)), (-0., Some(250.))] {
            let heat = LocalActivity::fluid_heat(FluidHeatMechanic {
                fluid: "f".into(),
                temperature: Some(degrees(t)),
            });
            let column = expand([((), &heat)], &ctx);
            if let Some(expected) = watts {
                let flow = &column.variables[0].flow;
                assert_eq!(flow[&point(t)], -1.);
                assert_eq!(flow[&DualVar::FluidHeat { filter: "f".into() }], expected);
            } else {
                assert!(column.variables.is_empty());
            }
        }
    }
}

#[test]
fn equipment_and_recipe_terms_use_the_same_real_bounds_and_disjoint_inputs_fail_closed() {
    let mut d = data();
    // Distinct storage is required for the two inlet temperature ranges.
    d["assembling-machine"]["press"]["fluid_boxes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"production_type":"input"}));
    d["recipe"]["cycle"]["ingredients"] = json!([
        {"type":"fluid","name":"f","amount":1,"minimum_temperature":-1,"maximum_temperature":-0.125},
        {"type":"item","name":"ore","amount":1},
        {"type":"fluid","name":"f","amount":2,"temperature":0.75,"minimum_temperature":1.5,"maximum_temperature":1.75}
    ]);
    d["mining-drill"] = json!({"mine":{"input_fluid_box":{},"mining_speed":1,"energy_source":{"type":"void"},
        "minimum_input_temperature":0.75,"maximum_input_temperature":5}});
    d["resource"] = json!({"deposit":{"minable":{"mining_time":1,"fluid_amount":10,"required_fluid":"f","result":"ore"}}});
    let game = GameState::default();
    let m = cycle();
    let store = PrototypeStore::load(&d).unwrap();
    let ctx = Context::new(&store, &game);
    let terms = RecipeTerms::new(&m, &ctx).unwrap();
    assert_eq!(
        terms.ingredients().next(),
        Some((fluid("f", -0.25, -0.125), 1.))
    );
    assert_eq!(terms.ingredients().nth(2), Some((point(0.75), 2.)));
    assert_eq!(
        store.temperatures("f").unwrap(),
        [-0.25, -0.125, 0.125, 0.75, 1.].map(degrees)
    );
    let mine = LocalActivity::mining(MiningMechanic {
        resource: "deposit".into(),
        machine: "mine".into(),
        ..Default::default()
    });
    let column = expand([((), &mine)], &ctx);
    assert_eq!(column.variables[0].flow[&fluid("f", 0.75, 1.)], -1.);

    d["recipe"]["cycle"]["ingredients"][2]["temperature"] = json!(1.125);
    d["mining-drill"]["mine"]["minimum_input_temperature"] = json!(1.125);
    let store = PrototypeStore::load(&d).unwrap();
    let ctx = Context::new(&store, &game);
    let record = store.get(PrototypeGroup::Recipe, "cycle").unwrap();
    assert!(record.recipe_inlets().unwrap_err().contains("cycle"));
    assert!(RecipeTerms::new(&m, &ctx).is_none());
    assert!(recipe_port_flows(&m, &ctx).is_none());
    assert!(
        expand([(0, &LocalActivity::recipe(m)), (1, &mine)], &ctx)
            .variables
            .is_empty()
    );
}

#[test]
fn subdegree_heater_and_generator_share_a_real_grade() {
    let mut d = data();
    d["boiler"] = json!({"boil":{"mode":"heat-fluid-inside","fluid_box":{"filter":"f"},
        "energy_consumption":"750W","energy_source":{"type":"void"},"maximum_input_temperature":0.5}});
    d["generator"] = json!({"generate":{"fluid_box":{"filter":"f"},"energy_source":{"type":"electric"},
        "minimum_input_temperature":0.25,"maximum_input_temperature":0.5,"maximum_temperature":0.5,
        "fluid_usage_per_tick":1,"max_power_output":"45kW","effectivity":1}});
    let store = PrototypeStore::load(&d).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let boiler = LocalActivity::boiler(BoilerMechanic {
        boiler: "boil".into(),
        fluid: "f".into(),
        ..Default::default()
    });
    let generator = |t| {
        LocalActivity::generator(GeneratorMechanic {
            generator: "generate".into(),
            fluid: "f".into(),
            temperature: Some(degrees(t)),
        })
    };
    let output = expand(
        [
            (0, &boiler),
            (1, &generator(0.5)),
            (2, &generator(0.24999999999999997)),
            (3, &generator(0.5000000000000001)),
        ],
        &ctx,
    );
    assert_eq!(output.variables.len(), 2);
    assert_eq!(output.variables[0].flow[&point(-0.25)], -1.);
    assert_eq!(output.variables[0].flow[&point(0.5)], 1.);
    assert_eq!(output.variables[1].flow[&point(0.5)], -60.);
    assert_eq!(output.variables[1].flow[&DualVar::Electricity], 45_000.);
}

#[test]
#[ignore = "requires METATORIO_TURD_DUMPS from PyAlienLife 3.1.9 force exports"]
fn projected_py_uf6_inlets_keep_subdegree_bounds_without_an_extra_zero_grade() {
    use std::{env, fs, path::PathBuf};
    let root = PathBuf::from(env::var_os("METATORIO_TURD_DUMPS").unwrap());
    for name in ["unselected", "path1"] {
        let bytes = fs::read(root.join(format!("{name}.json"))).unwrap();
        let dump: Value = serde_json::from_slice(&bytes).unwrap();
        drop(bytes);
        let store = PrototypeStore::load(&dump).unwrap();
        drop(dump);
        for name in ["uf6", "puo2"] {
            let temperatures = store.temperatures(name).unwrap();
            assert_eq!(temperatures.first(), Some(&degrees(0.01)));
            assert!(!temperatures.contains(&degrees(0.)));
        }
        let recipe = |name: &str| {
            store
                .get(PrototypeGroup::Recipe, name)
                .unwrap()
                .recipe_inlets()
                .unwrap()
        };
        assert!(recipe("depleted-uf6-0-10").contains(&[degrees(14.), degrees(19.9999)]));
        for salt in ["he-01", "reheat-coke-gas"] {
            assert!(recipe(salt).contains(&[degrees(1000.), degrees(5000.)]));
        }
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        let m = RecipeMechanic {
            recipe: "Depleted-uf6-to-u-oxide".into(),
            machine: "evaporator".into(),
            ..Default::default()
        };
        let (inputs, outputs) = recipe_port_flows(&m, &ctx).unwrap();
        assert_eq!(inputs[&fluid("uf6", 0.01, 10.)], -20.);
        assert_eq!(outputs[&DualVar::Item("u-238".into())], 20.);
        let mut count = 0;
        let mut recipes = 0;
        let mut fractional = 0;
        let mut points = 0;
        for record in store.group(PrototypeGroup::Recipe) {
            let inlets = record.recipe_inlets().unwrap();
            let recipe = record.component_required::<RecipeComponent>();
            let direct = recipe
                .ingredients
                .iter()
                .filter_map(|ingredient| match ingredient {
                    Ingredient::Fluid(f) => Some(store.recipe_fluid_inlet(f).unwrap()),
                    Ingredient::Item(_) => None,
                });
            assert!(inlets.iter().copied().eq(direct), "{}", record.name);
            recipes += usize::from(!inlets.is_empty());
            for &[lo, hi] in inlets {
                count += 1;
                points += usize::from(lo == hi);
                fractional += usize::from(lo.degrees().fract() != 0. || hi.degrees().fract() != 0.);
            }
        }
        let payload_bytes = count * std::mem::size_of::<[Temperature; 2]>();
        eprintln!(
            "{name} {payload_bytes} bytes of interval values, {recipes} recipes, {count} fluid inputs, {points} points, {fractional} fractional intervals"
        );
        assert!(fractional >= 28);
    }
}
