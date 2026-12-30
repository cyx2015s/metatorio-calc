//! A conversion is a receipt for one LP column. Its heat is an additional
//! output of that column, not a separately adjustable product.
use super::{MechanicId, Order, ProductionDemand, item};
use metatorio_core::{DualVar, Fuel, LocalActivity, RecipeMechanic, Temperature};
use serde_json::{Value, json};

fn oil(bounds: [f64; 2]) -> DualVar {
    DualVar::Fluid {
        name: "oil".into(),
        temperature: Temperature::range(bounds).unwrap(),
    }
}

fn heat(filter: &str) -> DualVar {
    DualVar::FluidHeat {
        filter: filter.into(),
    }
}

fn data() -> Value {
    json!({
        "quality":{"normal":{"level":0}},
        "fluid":{"oil":{"default_temperature":15, "max_temperature":100,
                        "heat_capacity":"1kJ", "fuel_value":"60kJ"}}
    })
}

fn orders(inlet: DualVar, watts: f64, filter: &str) -> Value {
    json!({
        "strict_source":true, "strict_sink":true,
        "targets":[{"id":10, "flow":oil([100.; 2]), "amount":-1},
                   {"id":11, "flow":inlet, "amount":1},
                   {"id":12, "flow":heat(filter), "amount":watts}]
    })
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-10 * expected.abs().max(1.),
        "{actual} != {expected}"
    );
}

#[test]
fn chemical_inlet_consumes_the_full_mass_and_both_endpoint_columns_release_heat() {
    let mut raw = data();
    raw["item"] = json!({"wire":{"stack_size":100}});
    raw["assembling-machine"] = json!({"press":{
        "crafting_categories":["crafting"],"crafting_speed":1,
        "collision_box":[[-0.5,-0.5],[0.5,0.5]],"energy_usage":"60kW",
        "energy_source":{"type":"fluid","burns_fluid":true,
             "scale_fluid_usage":true, "fluid_usage_per_tick":1,
             "fluid_box":{"filter":"oil","production_type":"input",
                          "pipe_connections":[{"direction":0,"position":[0,0]}]},
             "minimum_input_temperature":34.2,"maximum_input_temperature":35.9}
    }});
    raw["recipe"] = json!({"wire":{"category":"crafting","energy_required":1,
        "ingredients":[], "results":[{"type":"item","name":"wire","amount":1}] }});
    let machine = LocalActivity::recipe(RecipeMechanic {
        recipe: "wire".into(),
        machine: "press".into(),
        fuel: Some(Fuel::Fluid {
            fluid: "oil".into(),
            temperature: None,
        }),
        ..Default::default()
    });
    let mut factory = orders(item("wire"), 64_250., "oil");
    factory["mechanics"] = json!([{"id":3,"enabled":true,"mechanic":machine}]);
    let order = Order::from_dump(factory, raw);
    let demand =
        ProductionDemand::from_snapshot(&order.snapshot, &order.result, &order.ports, &order.game)
            .unwrap();
    close(demand.unplaced_heat.unwrap(), 64_250.);
    let cut = demand.boundary([MechanicId(3)]).unwrap();
    let cold = oil([34.2, 35.9]);
    let port = cut.flows.iter().find(|p| p.flow == cold).unwrap();
    close(port.input, 1.);
    close(port.output, 0.);
    close(port.solved.unwrap(), 0.);
    let mut edges = cut.transfers.unwrap();
    assert_eq!(edges.len(), 2);
    edges.sort_by(|a, b| a.amount.total_cmp(&b.amount));
    // Independent solution of x+y=1, 65.8x+64.1y=64.25 (kW).
    for (e, mass, yield_j) in [
        (&edges[0], 3. / 34., 65_800.),
        (&edges[1], 31. / 34., 64_100.),
    ] {
        assert_eq!(e.from, oil([100.; 2]));
        assert_eq!(e.to, cold);
        close(e.amount, mass);
        close(e.released_heat_watts, yield_j * mass);
    }
}

#[test]
fn a_mixed_outlet_cannot_be_passed_off_as_a_single_column() {
    let mut order = Order::from_dump(orders(oil([34.2, 35.9]), 64_250., "oil"), data());
    assert_eq!(order.cut(&[]).unwrap().transfers.unwrap().len(), 2);
    let edges = order.result.report.transfers.clone();
    order.result.report.transfers =
        serde_json::from_slice(&serde_json::to_vec(&edges).unwrap()).unwrap();
    order.result.report.transfers.reverse();
    order.cut(&[]).unwrap();

    // Totals are unchanged, but neither edge now attests a legal column.
    order.result.report.transfers[0].released_heat_watts += 1.;
    order.result.report.transfers[1].released_heat_watts -= 1.;
    assert!(order.cut(&[]).is_err());
    order.result.report.transfers.truncate(1);
    order.result.report.transfers[0].amount = 1.;
    order.result.report.transfers[0].released_heat_watts = 64_250.;
    assert!(order.cut(&[]).is_err());

    // Pin total heat and match the per-unit enthalpy of a real endpoint.
    // The fabricated quantity still cannot satisfy the mass balance.
    let one = &mut order.result.report.transfers[0];
    one.amount = 64_250. / 65_800.;
    one.released_heat_watts = one.amount * 65_800.;
    assert!(order.cut(&[]).unwrap_err().contains("物理展开"));

    // Correct per-edge yields and total mass cannot excuse missing heat.
    order.result.report.transfers = edges;
    for edge in &mut order.result.report.transfers {
        // Preserve the native binary coefficient, including the last
        // bit lost by rounding (100 - 35.9) * 1000 to decimal 64100.
        let endpoint = if edge.amount < 0.5 { 34.2 } else { 35.9 };
        edge.released_heat_watts = 1000. * (100. - endpoint) * 0.5;
        edge.amount = 0.5;
    }
    assert!(order.cut(&[]).unwrap_err().contains("换热"));
}

#[test]
fn containment_and_cooling_share_an_inlet_clamped_to_the_real_fluid() {
    // The full-temperature endpoint can discharge without a drop. 15 °C
    // is the coldest realizable point, even on this wider order.
    let mut order = Order::from_dump(orders(oil([0., 120.]), 42_500., "oil"), data());
    let mut edges = order.cut(&[]).unwrap().transfers.unwrap();
    assert_eq!(edges.len(), 2);
    edges.sort_by(|a, b| a.released_heat_watts.total_cmp(&b.released_heat_watts));
    close(edges[0].amount, 0.5);
    close(edges[0].released_heat_watts, 0.);
    close(edges[1].amount, 0.5);
    close(edges[1].released_heat_watts, 42_500.);

    // Cooling to the order's raw lower bound would require only 0.425/s
    // and satisfy both gross balances, but would be physically impossible.
    edges[0].amount = 0.575;
    edges[1].amount = 0.425;
    edges[1].released_heat_watts = 42_500.;
    order.result.report.transfers = edges;
    assert!(order.cut(&[]).is_err());
}

#[test]
fn a_wildcard_heat_delivery_requires_the_actual_named_heat_transfer() {
    let mut order = Order::from_dump(orders(oil([35.75; 2]), 64_250., ""), data());
    let cut = order.cut(&[]).unwrap();
    assert_eq!(cut.transfers.unwrap().len(), 2);
    let transfer = order
        .result
        .report
        .transfers
        .iter_mut()
        .find(|e| e.from == heat("oil"))
        .unwrap();
    assert_eq!(transfer.to, heat(""));
    close(transfer.amount, 64_250.);
    transfer.amount += 1.;
    assert!(order.cut(&[]).unwrap_err().contains("换热"));
    order
        .result
        .report
        .transfers
        .retain(|e| matches!(e.from, DualVar::Fluid { .. }));
    assert!(order.cut(&[]).unwrap_err().contains("换热"));
}

#[test]
fn a_zero_net_intermediate_grade_cannot_be_invented_or_bypassed() {
    // The weighted average is a legitimate temperature only if that
    // grade actually exists in this solve. A forged two-step detour has
    // exactly the right mass, heat, source and final destination.
    let cold = oil([34.2, 35.9]);
    let mut order = Order::from_dump(orders(cold.clone(), 64_250., "oil"), data());
    let edges = &mut order.result.report.transfers;
    edges[0].to = oil([35.75; 2]);
    edges[0].amount = 1.;
    edges[0].released_heat_watts = 64_250.;
    edges[1].from = oil([35.75; 2]);
    edges[1].amount = 1.;
    edges[1].released_heat_watts = 0.;
    assert!(order.cut(&[]).is_err());

    let mut factory = orders(cold.clone(), 65_800., "oil");
    factory["targets"].as_array_mut().unwrap().push(json!({
        "id":13,"flow":oil([80.;2]), "amount":0
    }));
    let mut order = Order::from_dump(factory, data());
    let edges = order.cut(&[]).unwrap().transfers.unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e.from == oil([80.; 2]) && e.to == cold)
    );
    let mut shortcut = edges
        .into_iter()
        .find(|e| e.from == oil([100.; 2]))
        .unwrap();
    shortcut.to = cold;
    shortcut.amount = 1.;
    shortcut.released_heat_watts = 65_800.;
    order.result.report.transfers = vec![shortcut];
    assert!(order.cut(&[]).is_err());
}

#[test]
fn cooling_a_zero_capacity_fluid_has_no_recoverable_heat() {
    let mut raw = data();
    raw["fluid"]["oil"]["heat_capacity"] = json!("0J");
    let mut order = Order::from_dump(orders(oil([34.2, 35.9]), 0., "oil"), raw);
    let demand =
        ProductionDemand::from_snapshot(&order.snapshot, &order.result, &order.ports, &order.game)
            .unwrap();
    assert!(demand.unplaced_heat.is_none());
    drop(demand);
    let [edge] = &mut order.result.report.transfers[..] else {
        panic!()
    };
    close(edge.amount, 1.);
    edge.released_heat_watts = 1e-12;
    assert!(order.cut(&[]).is_err());
}
