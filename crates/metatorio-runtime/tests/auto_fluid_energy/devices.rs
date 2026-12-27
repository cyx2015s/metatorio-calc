use super::*;

#[test]
fn a_flow_limited_burner_cannot_operate_at_nameplate_power() {
    // 0.01 unit/tick * 60 tick/s * 100 J/unit = 60 W. Each 600 W
    // machine can complete 0.1 crafts/s, requiring 10 one-tile machines.
    let mut rt = make_runtime(&data(), fluid("oil", 15), &[(product(), 1.)]);
    check_both(
        &mut rt,
        Fuel::Fluid {
            fluid: "oil".into(),
            temperature: None,
        },
        10.,
    );
}

#[test]
fn fuel_emissions_and_spent_output_come_from_the_same_load() {
    let mut rt = make_runtime(
        &data(),
        fluid("oil", 15),
        &[
            (product(), 1.),
            (fluid("used", 35), 1.5),
            (
                DualVar::Pollution {
                    name: "mist".into(),
                },
                20.,
            ),
        ],
    );
    check_both(
        &mut rt,
        Fuel::Fluid {
            fluid: "oil".into(),
            temperature: None,
        },
        10.,
    );
}

#[test]
fn mixing_fuels_does_not_merge_distinct_capacities_or_enable_non_fuels() {
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"]["fluid_box"] = json!({});
    d["fluid"]["kerosene"] = json!({"default_temperature":15,"fuel_value":"1kJ"});
    let mut rt = make_runtime(&d, fluid("oil", 15), &[(product(), 1.)]);
    another_source(&mut rt, fluid("kerosene", 15));
    let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let mut names: Vec<_> = candidates
        .iter()
        .filter_map(|m| match m {
            Mechanic::Recipe(r) => match &r.fuel {
                Some(Fuel::Fluid {
                    fluid,
                    temperature: None,
                }) => Some(fluid.as_str()),
                _ => panic!("unbound or invalid fuel {m:?}"),
            },
            _ => None,
        })
        .collect();
    names.sort();
    assert_eq!(names, ["kerosene", "oil"]);
    check_both(
        &mut rt,
        Fuel::Fluid {
            fluid: "kerosene".into(),
            temperature: None,
        },
        1.,
    );
}

fn oil() -> Fuel {
    Fuel::Fluid {
        fluid: "oil".into(),
        temperature: None,
    }
}

#[test]
fn a_delayed_efficiency_module_raises_production_under_a_hard_fuel_limit() {
    let mut d = data();
    d["assembling-machine"]["plant"]["module_slots"] = json!(1);
    d["assembling-machine"]["plant"]["allowed_effects"] = json!(["consumption"]);
    d["recipe"]["make"]["allow_consumption"] = json!(true);
    d["module"]["save"] =
        json!({"category":"a","tier":1,"stack_size":10,"effect":{"consumption":-0.5}});
    let mut p = energy_project(fluid("oil", 15), &[(product(), 1.)]);
    p.planning.enumerate_modules = vec![IdWithQuality::new("save", "normal")];
    let mut rt = install(&d, p);
    // A 300 W recipe on a 60 W inlet runs at 20%, twice the seed's throughput.
    check_both(&mut rt, oil(), 5.);
    let Mechanic::Recipe(r) = &rt.state.document().projects[0].factories[0].mechanics[0].mechanic
    else {
        panic!()
    };
    assert_eq!(
        r.module_config.modules,
        [IdWithQuality::new("save", "normal")]
    );
}

#[test]
fn mines_boilers_and_reactors_pay_for_the_same_physical_fuel() {
    let d = data();
    let source = &d["assembling-machine"]["plant"]["energy_source"];
    let mut base = d.clone();
    base["recipe"] = json!({});
    base["assembling-machine"] = json!({});

    let mut mine = base.clone();
    mine["resource"]["patch"] =
        json!({"category":"basic-solid","minable":{"mining_time":1,"result":"product","count":1}});
    mine["mining-drill"]["drill"] = json!({"resource_categories":["basic-solid"],"mining_speed":1,
        "collision_box":[[0,0],[1,1]],"energy_usage":"600W","energy_source":source});
    // Relaxed sinks admit two equivalent optima: leave spent fluid as
    // surplus, or turn any fraction of it into surplus heat at zero cost.
    let mut rt = make_runtime(&mine, fluid("oil", 15), &[(product(), 1.)]);
    another_source(
        &mut rt,
        DualVar::Entity(IdWithQuality::new("patch", "normal")),
    );
    let f = rt.auto_plan(P, F).unwrap();
    let u = rt.auto_plan_universe(P, U).unwrap();
    let SolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = f.status
    else {
        panic!()
    };
    close(cost, 10.);
    let factory = &rt.state.document().projects[0].factories[0];
    check_spent_balance(
        factory.mechanics.iter().map(|m| {
            (
                &m.mechanic,
                mechanics
                    .iter()
                    .find(|s| s.mechanic == m.id)
                    .unwrap()
                    .amount,
            )
        }),
        flows.into_iter().map(|b| (b.flow, b.amount)),
    );
    let UniverseSolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = u.status
    else {
        panic!()
    };
    close(cost, 10.);
    let universe = &rt.state.document().projects[0].universes[0];
    check_spent_balance(
        universe.mechanics.iter().map(|m| {
            let LocatedMechanic::Local(l) = &m.mechanic else {
                panic!()
            };
            assert_eq!(l.location, Location::planet("nauvis"));
            (
                &l.mechanic,
                mechanics
                    .iter()
                    .find(|s| s.mechanic == m.id)
                    .unwrap()
                    .amount,
            )
        }),
        flows.into_iter().map(|b| (b.flow.flow, b.amount)),
    );

    // A strict sink cannot discard heat either. Spent fluid needs an outlet.
    rt.dispatch(AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::SetStrictSink { strict: true },
    })
    .unwrap();
    rt.dispatch(AppMessage::Universe {
        project: P,
        universe: U,
        action: UniverseAction::SetStrictSink { strict: true },
    })
    .unwrap();
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan_universe(P, U).is_err());

    // Explicit material targets eliminate the zero-cost tie in every case.
    let mut rt = make_runtime(
        &mine,
        fluid("oil", 15),
        &[(product(), 1.), (fluid("used", 35), 1.5)],
    );
    another_source(
        &mut rt,
        DualVar::Entity(IdWithQuality::new("patch", "normal")),
    );
    check_both(&mut rt, oil(), 10.);

    let mut boiler = base.clone();
    boiler["fluid"]["water"] = json!({"default_temperature":15,"heat_capacity":"1J"});
    boiler["boiler"]["boil"] = json!({"mode":"output-to-separate-pipe","target_temperature":165,
        "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
        "collision_box":[[0,0],[1,1]],"energy_consumption":"600W","energy_source":source});
    let mut rt = make_runtime(
        &boiler,
        fluid("oil", 15),
        &[(fluid("steam", 165), 4.), (fluid("used", 35), 1.5)],
    );
    another_source(&mut rt, fluid("water", 15));
    // 4 units/s * 150 K * 1 J/K = 600 W = 10 * 60 W.
    check_both(&mut rt, oil(), 10.);

    let mut reactor = base;
    reactor["reactor"]["react"] = json!({"consumption":"600W","energy_source":source,"neighbour_bonus":1,
        "collision_box":[[0,0],[1,1]],"heat_buffer":{"max_temperature":1000,"specific_heat":"1MJ",
            "max_transfer":"1MW","connections":[{"position":[0,0],"direction":0}]}});
    let mut rt = make_runtime(
        &reactor,
        fluid("oil", 15),
        &[(DualVar::Heat, 600.), (fluid("used", 35), 0.375)],
    );
    // The default three neighbours raise the 60 W of thermal power to 240 W.
    check_both(&mut rt, oil(), 2.5);
}

fn check_spent_balance<'a>(
    rows: impl Iterator<Item = (&'a Mechanic, f64)>,
    flows: impl Iterator<Item = (DualVar, f64)>,
) {
    let mut machines = 0.;
    let mut converted = 0.;
    for (m, amount) in rows {
        match m {
            Mechanic::Mining(m) if m.fuel == Some(oil()) => machines += amount,
            Mechanic::FluidHeat(h) if h.fluid == "used" && h.temperature == Some(35) => {
                converted += amount
            }
            _ => panic!("unexpected process {m:?}"),
        }
    }
    close(machines, 10.);
    assert!((0.0..=1.5 + 1e-7).contains(&converted));
    let mut spent = 0.;
    let mut heat = 0.;
    for (key, value) in flows {
        match key {
            DualVar::FluidHeat { filter } if filter.is_empty() || filter == "used" => heat += value,
            key if key == fluid("used", 35) => spent += value,
            _ => (),
        }
    }
    close(spent + converted, 1.5);
    close(heat, converted * 10.);
}
