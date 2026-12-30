//! Solid burners must never run at full speed after dropping their fuel flow.
use metatorio_core::{
    Context, DualVar, Fuel, GameState, IdWithQuality, LocalActivity,
    energy::{FluidFuelSpec, FuelSpec, ItemFuelSpec, energy_source_as_flow},
    expand::expand,
};
use metatorio_data::{
    store::PrototypeStore,
    types::{EnergyAmount, EnergySource},
};
use serde_json::{Value, json};

fn source() -> Value {
    // The omitted burner category defaults to chemical. This slot cannot
    // hold spent items until explicitly configured below.
    json!({"type":"burner","effectivity":0.5,"emissions_per_minute":{"pollution":60}})
}

fn store() -> PrototypeStore {
    let burner = source();
    PrototypeStore::load(&json!({
        "item":{
            "junk":{},
            "product":{},
            "blend":{"fuel_value":"1200J","fuel_categories":["bio","chemical"],"fuel_emissions_multiplier":0.7},
            "nutrients":{"fuel_value":"600J","fuel_categories":["nutrients"]},
            "wrong":{"fuel_value":"1200J","fuel_categories":["nuclear"]},
            "cell":{"fuel_value":"1200J","fuel_category":"chemical","burnt_result":"ash"}
        },
        "fluid":{"water":{"default_temperature":15,"max_temperature":115,"heat_capacity":"1J"}},
        "recipe":{"smelt":{"energy_required":1,"ingredients":[{"type":"item","name":"junk","amount":1}],"results":[{"type":"item","name":"product","amount":1}]}},
        "furnace":{"kiln":{"source_inventory_size":1,"result_inventory_size":1,"crafting_categories":["crafting"],"crafting_speed":1,"energy_usage":"600W","energy_source":burner}},
        "resource":{"ore":{"category":"basic-solid","minable":{"mining_time":1,"result":"product","count":1}}},
        "mining-drill":{"drill":{"resource_categories":["basic-solid"],"mining_speed":1,"energy_usage":"600W","energy_source":burner}},
        "boiler":{"boiler":{"mode":"heat-fluid-inside","fluid_box":{"filter":"water"},"energy_consumption":"600W","energy_source":burner}}
    })).unwrap()
}

fn key(name: &str) -> DualVar {
    DualVar::Item(IdWithQuality::new(name, "rare"))
}

#[test]
fn a_bad_explicit_choice_reports_zero_fulfillment_at_the_energy_boundary() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let run = |source: &EnergySource, fuel: FuelSpec<'_>| {
        let mut full = 1.0;
        let flow = energy_source_as_flow(
            &ctx,
            source,
            EnergyAmount { amount: 10. },
            &Default::default(),
            Some(&fuel),
            false,
            &mut full,
        );
        (full, flow)
    };
    let mut burner = source();
    let empty = serde_json::from_value(burner.clone()).unwrap();
    let item = |name| {
        FuelSpec::Item(ItemFuelSpec {
            name,
            quality: "rare",
        })
    };
    for bad in [
        item("unknown"),
        item("junk"),
        item("wrong"),
        item("cell"),
        FuelSpec::Fluid(FluidFuelSpec {
            fuel: "water",
            temperature: Some(115.into()),
        }),
    ] {
        let (full, flow) = run(&empty, bad);
        assert_eq!(full, 0., "{bad:?} returned {flow:?}");
        assert!(flow.is_empty());
    }
    burner["burnt_inventory_size"] = json!(1);
    let (full, flow) = run(&serde_json::from_value(burner).unwrap(), item("cell"));
    assert_eq!(full, 1.);
    assert_eq!(flow[&key("cell")], -1.);
    assert_eq!(flow[&key("ash")], 1.);

    // A biochamber's nutrients are a valid item fuel even though its burner
    // usage and category both differ from those of a conventional furnace.
    let bio = serde_json::from_value(json!({
        "type":"burner", "burner_usage":"nutrients", "fuel_categories":["nutrients"]
    }))
    .unwrap();
    let (full, flow) = run(&bio, item("nutrients"));
    assert_eq!(full, 1.);
    assert_eq!(flow[&key("nutrients")], -1.);
}

#[test]
fn recipe_mine_and_boiler_accept_real_mixed_fuels_only_or_request_automatic_supply() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let item = |id| Fuel::Item {
        item: IdWithQuality::new(id, "rare"),
    };
    for mut row in [
        json!({"type":"recipe","machine":{"id":"kiln","quality":"normal"},"recipe":{"id":"smelt","quality":"normal"}}),
        json!({"type":"mining","machine":{"id":"drill","quality":"normal"},"resource":"ore"}),
        json!({"type":"boiler","boiler":{"id":"boiler","quality":"normal"},"fluid":"water","output_temperature":115}),
    ] {
        let make = |raw: &Value| {
            let m: LocalActivity = serde_json::from_value(raw.clone()).unwrap();
            expand([((), &m)], &ctx).variables
        };
        let anonymous = make(&row);
        let watts = DualVar::ItemFuel {
            category: vec!["chemical".into()],
            has_burnt_result: false,
        };
        assert_eq!(anonymous[0].flow[&watts], -1200., "{row}");
        row["fuel"] = json!(item("blend"));
        let explicit = make(&row);
        let flow = &explicit[0].flow;
        assert_eq!(flow[&key("blend")], -1.);
        assert!(!flow.contains_key(&watts));
        assert!(
            (flow[&DualVar::Pollution {
                name: "pollution".into()
            }] - 0.7)
                .abs()
                < 1e-12
        );
        for bad in [
            item("unknown"),
            item("junk"),
            item("wrong"),
            item("cell"),
            Fuel::Fluid {
                fluid: "water".into(),
                temperature: Some(115.into()),
            },
        ] {
            row["fuel"] = json!(bad);
            let vars = make(&row);
            assert!(vars.is_empty(), "{row}: {vars:?}");
        }
    }
}
