//! Follow assigned fuel from the solved machines to the factory boundary.
//! A supply budget meters what was bought, even when less is burnt.
use super::*;
use metatorio_core::FusionReactorMechanic;

fn joint(min: f64, other: impl IntoIterator<Item = Measure>) -> Budget {
    let mut metric = linear(Measure::Supply(item(CARBON)), 1.);
    let Indicator::Linear(def) = &mut metric else {
        unreachable!()
    };
    def.id = "meter:boundary".into();
    def.terms
        .extend(other.into_iter().map(|measure| LinearTerm {
            measure,
            factor: 1.,
            location: None,
        }));
    Budget {
        metric,
        min: Some(min),
        max: None,
        penalty: None,
    }
}

fn audit(
    store: PrototypeStore,
    factory: FactoryDocument,
    usages: &[f64],
    draws: Option<&[(u64, f64)]>,
    consumption: &[(&str, f64)],
) -> Result<(), String> {
    let rt = runtime(store, vec![factory]);
    let snap = rt.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
    let result = metatorio_runtime::solve_snapshot(&snap).unwrap();
    check(&result, usages);
    let SolveStatus::Solved { mechanics, .. } = &result.status else {
        unreachable!()
    };
    let actual = mechanics.iter().find_map(|row| row.fuel_draws.as_ref());
    assert_eq!(actual.map(Vec::len), draws.map(|list| list.len()));
    if let (Some(actual), Some(draws)) = (actual, draws) {
        for &(id, watts) in draws {
            near(
                actual
                    .iter()
                    .find(|d| d.source == MechanicId(id))
                    .unwrap()
                    .watts,
                watts,
            );
        }
    }

    let answer = snap.delivery(&result)?;
    for &(name, burned) in consumption {
        let key = item(name);
        let purchased = snap
            .frame()
            .budgets
            .iter()
            .zip(usages)
            .find_map(|(budget, &amount)| match &budget.metric {
                Indicator::Supply(resource) if resource.flow == key => Some(amount),
                _ => None,
            })
            .expect("fuel purchase budget");
        let port = answer.settlement.get(&key).expect("metered fuel");
        near(-port.solved.unwrap_or_default(), burned);
        near(port.exchange.purchase, purchased);
        near(port.exchange.surplus, purchased - burned);
        near(port.exchange.open_input, 0.);
        near(port.exchange.disposal, 0.);
    }
    Ok(())
}

#[test]
fn multiple_draws_do_not_repeat_the_machine_or_its_energy_input() {
    let mut data = raw();
    data["item"]["wood"]["fuel_emissions_multiplier"] = json!(0.5);
    let mut f = anonymous(2, 0.3, true);
    // 1/3 carbon, 2/3 wood. 0.010 purchases + 0.30 emissions + 1 machine + 0.075 MW.
    f.budgets.push(joint(
        1.385,
        [
            Measure::NetOutput(air()),
            Measure::Machine(MACHINE.into()),
            Measure::NetInput(demand()),
        ],
    ));
    audit(
        PrototypeStore::load(&data).unwrap(),
        f,
        &[0.3, 0.01, 0.025, 1.385],
        Some(&[(26, 25_000.), (27, 50_000.)]),
        &[(CARBON, 0.01), ("wood", 0.025)],
    )
    .unwrap();
}

#[test]
fn only_a_live_converter_can_cover_the_combined_draws_and_still_export_fuel() {
    let mut f = anonymous(2, 1., false);
    f.targets.push(FlowTarget {
        id: TargetId(30),
        flow: supply(),
        amount: 25_000.,
    });
    let rt = runtime(fixture(), vec![f]);
    let snap = rt.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
    let mut result = metatorio_runtime::solve_snapshot(&snap).unwrap();
    // 0.04 carbon/s at 2.5 MJ supplies the burner and a separate 25 kW order.
    check(&result, &[0.7, 0.04]);
    let converter = MechanicId(26);
    let answer = snap.delivery(&result).unwrap();
    let burner = answer
        .activities
        .iter()
        .find(|a| a.row.fuel_draws.is_some())
        .unwrap();
    let draws = burner.row.fuel_draws.as_ref().unwrap();
    assert_eq!(draws.len(), 1);
    assert_eq!(draws[0].source, converter);
    near(draws[0].watts, 75_000.);
    near(
        answer.settlement.get(&supply()).unwrap().goal.unwrap(),
        25_000.,
    );

    // Change only the receipt. The factory, balances and World stamp still agree.
    let reject = |edit: &dyn Fn(&mut Vec<metatorio_runtime::solve::FuelDraw>)| {
        let mut changed = result.clone();
        let SolveStatus::Solved { mechanics, .. } = &mut changed.status else {
            unreachable!()
        };
        edit(
            mechanics
                .iter_mut()
                .find_map(|m| m.fuel_draws.as_mut())
                .unwrap(),
        );
        assert!(snap.delivery(&changed).is_err());
    };
    reject(&|d| d[0].source = MechanicId(999));
    reject(&|d| d[0].source = burner.row.mechanic);
    // The source supplies 100 kW, but the burner needs only 75 kW.
    reject(&|d| d[0].watts = 90_000.);
    reject(&|d| d[0].watts = 0.);
    reject(&|d| d[0].watts = -1.);
    reject(&|d| d[0].watts = f64::NAN);
    reject(&|d| d[0].emission_delta[0].1 = f64::INFINITY);
    reject(&|d| d.push(d[0].clone())); // Each draw fits. Together they exceed 100 kW.

    let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
        unreachable!()
    };
    mechanics
        .iter_mut()
        .find(|m| m.mechanic == converter)
        .unwrap()
        .amount = 0.;
    assert!(snap.delivery(&result).is_err());
}

#[test]
fn extra_imports_cannot_be_credited_as_nominal_emissions() {
    let mut data = raw();
    data["item"][CARBON]["fuel_emissions_multiplier"] = json!(0.);
    let mut f = anonymous(2, 0., false);
    // The LP discards 0.01 of the 0.04 it bought. Only 0.03 is burnt.
    // Charging nominal emissions of 0.2/s would hide the extra purchase.
    f.budgets.push(joint(0.04, [Measure::NetOutput(air())]));
    audit(
        PrototypeStore::load(&data).unwrap(),
        f,
        &[0., 0.04, 0.04],
        Some(&[(26, 75_000.)]),
        &[(CARBON, 0.03)],
    )
    .unwrap();
}

#[test]
fn explicit_and_fully_neutral_loads_preserve_their_own_rates() {
    let mut explicit = line(2, 1., false, true);
    explicit
        .budgets
        .push(joint(0.73, [Measure::NetOutput(air())]));
    audit(
        fixture(),
        explicit,
        &[0.7, 0.03, 0.73],
        None,
        &[(CARBON, 0.03)],
    )
    .unwrap();

    let mut neutral = anonymous(2, 0.2, true);
    neutral.budgets[1].max = Some(0.);
    neutral
        .budgets
        .push(joint(0.2, [Measure::NetOutput(air())]));
    audit(
        fixture(),
        neutral,
        &[0.2, 0., 0.0375, 0.2],
        Some(&[]),
        &[(CARBON, 0.), ("wood", 0.0375)],
    )
    .unwrap();
}

#[test]
fn fusion_gross_emissions_split_by_draw_and_recover_a_cancelled_pollutant() {
    let mut data = raw();
    data["airborne-pollutant"]["trace"] = json!({});
    data["fluid"] = json!({
        "cold": {"default_temperature":15, "max_temperature":15},
        "plasma": {"default_temperature":1000000, "max_temperature":1000000, "heat_capacity":"1J"}
    });
    data["fusion-reactor"] = json!({"r":{
        "max_fluid_usage":1.0/60.0,"power_input":"10kW",
        "burner":{"fuel_categories":["biomass"],"effectivity":1,"fuel_inventory_size":1,
                  "emissions_per_minute":{"pollution":60,"trace":60}},
        "energy_source":{"type":"electric","usage_priority":"primary-input",
                         "emissions_per_minute":{"pollution":-120,"trace":-60}},
        "input_fluid_box":{"filter":"cold"},"output_fluid_box":{"filter":"plasma"}
    }});
    let mut f = anonymous(2, 0.5, true);
    f.mechanics[0].mechanic = LocalActivity::fusion_reactor(FusionReactorMechanic {
        reactor: "r".into(),
        neighbours: Some(0),
        fuel: None,
    });
    f.external_inputs[0].flow = DualVar::Fluid {
        name: "cold".into(),
        temperature: [15.into(); 2],
    };
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(24),
        flow: DualVar::Electricity,
        penalty: 0.,
    });
    f.targets[0].flow = DualVar::Fluid {
        name: "plasma".into(),
        temperature: [1_000_000.into(); 2],
    };
    f.targets[0].amount = 2.;
    // 2 x 1 MW, split equally. A dirty MW emits +1.5 and a neutral MW
    // removes 1. Their signed net is 0.5, but gross output + input is 2.5.
    // The second pollutant cancels at 1x and contributes another 2.5 at 3.5x.
    f.budgets.push(joint(
        5.4,
        [
            Measure::NetOutput(air()),
            Measure::NetInput(air()),
            Measure::NetOutput(DualVar::Pollution {
                name: "trace".into(),
            }),
        ],
    ));
    audit(
        PrototypeStore::load(&data).unwrap(),
        f,
        &[0.5, 0.4, 0.5, 5.4],
        Some(&[(26, 1_000_000.)]),
        &[(CARBON, 0.4), ("wood", 0.5)],
    )
    .unwrap();
}
