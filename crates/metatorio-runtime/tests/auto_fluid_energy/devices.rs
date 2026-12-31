use super::*;
use metatorio_core::dual_var::role as port;

#[test]
fn a_preferred_drill_without_the_required_port_cannot_crowd_out_a_working_one() {
    use metatorio_runtime::solve::PlanMethod;
    let mut d = json!({
        "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
        "item":{"product":{"stack_size":10}},
        "fluid":{"acid":{"default_temperature":15},"brine":{"default_temperature":20}},
        "resource":{"patch":{"minable":{"mining_time":2,"required_fluid":"acid","fluid_amount":10,
            "results":[{"type":"item","name":"product","amount":1},
                {"type":"fluid","name":"brine","amount":2}]}}}
    });
    let drill = json!({
        "resource_categories":["basic-solid"],"mining_speed":0.5,
        "input_fluid_box":{"filter":"acid"},
        "output_fluid_box":{"filter":"brine"},"collision_box":[[0,0],[1,1]],
        "energy_source":{"type":"void"}
    });
    d["mining-drill"]["working"] = drill.clone();
    let mut p = energy_project(
        fluid("acid", 15),
        &[(product(), 1.), (fluid("brine", 20), 2.)],
    );
    p.planning.alternative_count = Some(1);
    for missing in ["input_fluid_box", "output_fluid_box"] {
        let mut faster = drill.clone();
        faster["mining_speed"] = json!(10);
        faster.as_object_mut().unwrap().remove(missing);
        d["mining-drill"][missing] = faster;
        p.planning.machine_preferences.push(missing.into());
    }
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(&d, p.clone());
        another_source(&mut rt, DualVar::entity("patch".into()));
        mode.install(&mut rt);
        let choices = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        let drills: Vec<_> = choices
            .iter()
            .filter_map(|m| m.local())
            .filter(|row| row.resource.is_some())
            .map(|row| row.machine.unwrap().id.as_str())
            .collect();
        assert_eq!(drills, ["working"]);
        let f = rt.auto_plan(P, F).unwrap().into_result();
        let u = rt.auto_plan(P, U).unwrap().into_result();
        for report in [f.report, u.report] {
            let method = report.plan.unwrap().method;
            match mode {
                PlanMode::Physical => assert_eq!(method, PlanMethod::Enumerated),
                PlanMode::Optimized => {
                    assert!(matches!(method, PlanMethod::ColumnGeneration { .. }))
                }
            }
        }
        // 2 s per batch / 0.5 speed = four 1-tile drills for one batch/s.
        expect_cost(f.status, u.status, 4.);
        let doc = rt.state().read_snapshot().export_document();
        let reopened = install(&d, doc.projects.into_iter().next().unwrap());
        for scope in [factory_scope(&reopened), universe_scope(&reopened)] {
            assert_eq!(scope.len(), 1);
            assert_eq!(scope.row(0).local().unwrap().machine.unwrap().id, "working");
        }
        expect_cost(
            reopened.solve(P, F).unwrap().into_result().status,
            reopened.solve(P, U).unwrap().into_result().status,
            4.,
        );
    }
}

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
            (DualVar::pollution("mist".into()), 20.),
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
        .filter(|m| m.local().unwrap().kind == MechanicKind::Recipe)
        .map(|m| match m.local().unwrap().references().fuel {
            Some(Fuel::Fluid {
                fluid,
                temperature: None,
            }) => fluid.as_str(),
            _ => panic!("unbound or invalid fuel {m:?}"),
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
    let recipe = factory_scope(&rt).row(0).local().unwrap();
    assert_eq!(recipe.kind, MechanicKind::Recipe);
    assert_eq!(
        recipe.modules.unwrap().modules,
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
        DualVar::entity(IdWithQuality::new("patch", "normal")),
    );
    let f = rt.auto_plan(P, F).unwrap().into_result();
    let u = rt.auto_plan(P, U).unwrap().into_result();
    let SolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = f.status
    else {
        panic!()
    };
    close(cost, 10.);
    check_spent_balance(
        factory_scope(&rt).rows().map(|m| {
            (
                m.local().unwrap(),
                mechanics
                    .iter()
                    .find(|s| s.mechanic == m.id)
                    .unwrap()
                    .amount,
            )
        }),
        flows.into_iter().map(|b| (b.resource.flow, b.amount)),
    );
    let SolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = u.status
    else {
        panic!()
    };
    close(cost, 10.);
    check_spent_balance(
        universe_scope(&rt).rows().map(|m| {
            assert_eq!(m.location, Some(&Location::planet("nauvis")));
            (
                m.local().unwrap(),
                mechanics
                    .iter()
                    .find(|s| s.mechanic == m.id)
                    .unwrap()
                    .amount,
            )
        }),
        flows.into_iter().map(|b| (b.resource.flow, b.amount)),
    );

    // A strict sink cannot discard heat either. Spent fluid needs an outlet.
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::SetStrictSink { strict: true },
    ))
    .unwrap();
    rt.dispatch(AppMessage::edit(
        P,
        U,
        ScopeAction::SetStrictSink { strict: true },
    ))
    .unwrap();
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());

    // Explicit material targets eliminate the zero-cost tie in every case.
    let mut rt = make_runtime(
        &mine,
        fluid("oil", 15),
        &[(product(), 1.), (fluid("used", 35), 1.5)],
    );
    another_source(
        &mut rt,
        DualVar::entity(IdWithQuality::new("patch", "normal")),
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
        &[(DualVar::heat(), 600.), (fluid("used", 35), 0.375)],
    );
    // The default three neighbours raise the 60 W of thermal power to 240 W.
    check_both(&mut rt, oil(), 2.5);
}

fn check_spent_balance<'a>(
    rows: impl Iterator<Item = (metatorio_core::mechanic::MechanicComponents<'a>, f64)>,
    flows: impl Iterator<Item = (DualVar, f64)>,
) {
    let mut machines = 0.;
    let mut converted = 0.;
    for (m, amount) in rows {
        match m.kind {
            MechanicKind::Mining if m.fuel == Some(&Some(oil())) => machines += amount,
            MechanicKind::FluidHeat
                if m.fluid.is_some_and(|id| id == "used") && m.input == Some(&Some(35.into())) =>
            {
                converted += amount
            }
            _ => panic!("unexpected process {m:?}"),
        }
    }
    close(machines, 10.);
    assert!((0.0..=1.5 + 1e-7).contains(&converted));
    let mut spent = 0.;
    let mut heat = 0.;
    let used = fluid("used", 35);
    for (key, value) in flows {
        if key
            .get::<port::FluidHeat>()
            .is_some_and(|h| h.filter.is_empty() || h.filter == "used")
        {
            heat += value;
        } else if key == used {
            spent += value;
        }
    }
    close(spent + converted, 1.5);
    close(heat, converted * 10.);
}
