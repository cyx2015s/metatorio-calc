//! Side prices beyond ordinary material demand. Cross-check each
//! independent physical optimum with the fully enumerated model.
use super::*;

#[test]
fn cost_floor_needs_an_expensive_loadout_even_with_no_material_price() {
    // Free order, no plate demand, no paid route and at most one press.
    // Cost per empty press is 1 + 1/s. A speed module raises it to
    // 1 + 2/s. The paid output movement is essential to feasibility.
    let (mut data, mut doc) = inputs(
        Budget {
            metric: Indicator::Cost,
            min: Some(3.),
            max: Some(3.),
            penalty: None,
        },
        "0W",
        true,
    );
    data["module"]["test"]["effect"] = json!({"speed":1.});
    let p = &mut doc.projects[0];
    p.settings.orbital_transport_costs = document::OrbitalTransportCosts {
        item_flow_penalty_per_sec: 1.,
        rocket_export_per_kg: 0.,
        orbital_drop_per_stack: 0.,
        orbital_drop_spoil_penalty: 0.,
    };
    let (f, u) = crate::planner::paired(p);
    f.budgets.push(Budget {
        metric: Indicator::Machines,
        ..cap(1., None)
    });
    u.budgets.clone_from(&f.budgets);
    compare(install(data, doc), 3., 3., 0., Some(Phase::Feasibility));
}

#[test]
fn cost_floor_can_require_a_rare_drop_when_both_suppliers_are_free() {
    // One per second from the free local or orbital source. Only the
    // rare orbital drop costs 8 / 4 + 200 / (100 * 2) = 3. No lift.
    // With no residue outlet, strict sink rules out buying extra packs
    // just to run a spoilage activity to meet the spend floor.
    let rare = DualVar::Item(metatorio_core::IdWithQuality::new("pack", "rare"));
    let ground = LocatedDualVar::new(Location::planet("nauvis"), rare.clone());
    let orbit = LocatedDualVar::new(Location::Space, rare);
    let data = json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2,"spoil_ticks_multiplier":2}},
        "planet":{"nauvis":{}},
        "item":{"pack":{"stack_size":4, "weight":1000,"spoil_ticks":100,"spoil_result":"residue"},
                "residue":{"stack_size":10,"weight":1000}}
    });
    let doc: AppDocument = serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"bench",
        "settings":{"all_accessible":true,"solver":"highs","quality_limit":"rare",
           "orbital_transport_costs":{"orbital_drop_per_stack":8,"orbital_drop_spoil_penalty":200,
                                      "rocket_export_per_kg":0,"item_flow_penalty_per_sec":0}},
        "planning":{"preserve_existing_mechanics":false},
        "universes":[{"id":U, "strict_source":true, "strict_sink":true,
            "targets":[{"id":4,"flow":ground,"amount":1}],
            "external_inputs":[{"id":5,"flow":ground,"penalty":0},
                               {"id":6,"flow":orbit,"penalty":0}],
            "budgets":[{"metric":"cost","min":1.5},{"metric":"cost","max":1.75}]
        }]
    }]}))
    .unwrap();
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(data.clone(), doc.clone());
        mode.install(&mut rt);
        let solution = rt.auto_plan(P, U).unwrap().into_result();
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = &solution.status
        else {
            panic!("{solution:?}")
        };
        near(*cost, 1.5);
        let [drop] = mechanics.as_slice() else {
            panic!("{solution:?}")
        };
        assert_eq!(drop.cost, 3., "{mode:?} {solution:?}");
        near(drop.amount, 0.5);
        assert_eq!(solution.report.supplies.len(), 2);
        for entry in &solution.report.supplies {
            near(entry.amount, 0.5);
            assert_eq!(entry.resource.flow, ground.flow);
        }
        let plan = solution.report.plan.unwrap();
        near(plan.objective, 1.5);
        match mode {
            PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
            PlanMode::Optimized => assert!(
                matches!(plan.method,PlanMethod::ColumnGeneration{phase1_rounds,added_columns,..} if phase1_rounds>0 && added_columns>0),
                "{plan:?}"
            ),
        }
    }
}

fn mist() -> DualVar {
    DualVar::Pollution {
        name: "mist".into(),
    }
}

fn presses(budget: Budget) -> (serde_json::Value, AppDocument) {
    let (mut data, mut doc) = inputs(budget, "0W", false);
    let machines = &mut data["assembling-machine"];
    machines["scrubber"] = machines["press"].clone();
    for (name, rate) in [("press", 60.), ("scrubber", -60.)] {
        machines[name]["energy_source"]["emissions_per_minute"] = json!({"mist":rate});
    }
    doc.projects[0].planning.alternative_count = Some(2);
    (data, doc)
}

#[test]
fn site_local_positive_parts_do_not_cancel_when_global_emissions_vanish() {
    // Two locations, each needing exactly one plate. Press emits one mist
    // per MW, scrubber absorbs one. The weighted gross meter therefore
    // reads 3 * draw(home) + 2 * draw(remote), minimum 2.5. Globally
    // emissions are zero, regardless of whether both presses are efficient.
    for penalty in [None, Some(2.)] {
        let (mut data, mut doc) = presses(cap(1., None));
        data["planet"]["remote"] = json!({"surface_properties":{"pressure":2}});
        let machines = &mut data["assembling-machine"];
        machines["press"]["surface_conditions"][0]["max"] = json!(1);
        machines["scrubber"]["surface_conditions"][0]["min"] = json!(2);
        let home = Location::planet("nauvis");
        let remote = Location::planet("remote");
        let u = doc.projects[0].universes_mut().next().unwrap();
        u.targets.push(LocatedTarget {
            id: TargetId(10),
            flow: LocatedDualVar::new(remote.clone(), DualVar::Item("plate".into())),
            amount: 1.,
        });
        u.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(11),
            flow: LocatedDualVar::new(remote.clone(), DualVar::Electricity),
            penalty: 0.,
        });
        let mut metric = linear([
            (Measure::NetOutput(mist()), 2.),
            (Measure::NetInput(mist()), -17.),
            (Measure::NetInput(DualVar::Electricity), 1.),
            (Measure::NetInput(mist()), 3.),
            (Measure::NetOutput(mist()), -19.),
            (Measure::NetInput(DualVar::Electricity), -1.),
        ]);
        let Indicator::Linear(m) = &mut metric else {
            unreachable!()
        };
        for (index, t) in m.terms.iter_mut().enumerate() {
            t.location = Some(if index < 3 {
                home.clone()
            } else {
                remote.clone()
            });
        }
        u.budgets = vec![
            Budget {
                metric,
                ..cap(2.5, penalty)
            },
            Budget {
                metric: Indicator::Pollution("mist".into()),
                min: Some(0.),
                ..cap(0., None)
            },
        ];
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = install(data.clone(), doc.clone());
            mode.install(&mut rt);
            let r = rt.auto_plan(P, U).unwrap().into_result();
            let SolveStatus::Solved {
                cost, mechanics, ..
            } = &r.status
            else {
                panic!("{r:?}")
            };
            near(*cost, 4.);
            near(r.report.budgets[0].value, 2.5);
            near(r.report.budgets[1].value, 0.);
            assert_eq!(mechanics.len(), 2);
            for press in mechanics {
                near(press.amount, 2.);
            }
            let plan = r.report.plan.unwrap();
            near(plan.objective, 4.);
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(plan.method,PlanMethod::ColumnGeneration{added_columns,..} if added_columns>=2),
                    "{plan:?} {:?}",
                    r.report.planning_notices
                ),
            }
        }
    }
}

#[test]
fn opposite_directions_at_one_site_can_share_only_a_signed_price() {
    // At least 0.5 presses. A 0.125 gross cap forces exactly 0.5 slow
    // presses, making 0.25 plates. The remaining 0.75 need 0.75 bare
    // scrubbers. A signed cap instead allows a 50:50 bare split.
    for signed in [false, true] {
        let mut terms = vec![(Measure::NetOutput(mist()), 1.)];
        if signed {
            terms.push((Measure::NetInput(mist()), -1.));
        }
        let (data, mut doc) = presses(Budget {
            metric: linear(terms),
            ..cap(0.125, None)
        });
        let floor = Budget {
            metric: Indicator::Machine("press".into()),
            min: Some(0.5),
            max: None,
            penalty: None,
        };
        let p = &mut doc.projects[0];
        let (local, universe) = crate::planner::paired(p);
        local.budgets.push(floor.clone());
        universe.budgets.push(floor);
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = install(data.clone(), doc.clone());
            mode.install(&mut rt);
            if !signed && mode == PlanMode::Optimized {
                rejected_before_master(&rt, "分向计量");
            }
            for report in [
                rt.auto_plan(P, F).unwrap().into_result().report,
                rt.auto_plan(P, U).unwrap().into_result().report,
            ] {
                let plan = report.plan.unwrap();
                near(plan.objective, if signed { 1. } else { 1.25 });
                if !signed {
                    near(report.budgets[0].value, 0.125);
                    near(report.budgets[1].value, 0.5);
                }
                assert_eq!(
                    matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
                    mode == PlanMode::Optimized && signed,
                    "{plan:?} {:?}",
                    report.planning_notices
                );
                if !signed && mode == PlanMode::Optimized {
                    assert!(
                        report
                            .planning_notices
                            .iter()
                            .any(|s| s.contains("分向计量"))
                    );
                }
            }
        }
    }
}

#[test]
fn gross_pollutant_meter_keeps_the_actual_load_on_a_non_neutral_fuel() {
    // 1 MW uses one cell per second. A cell doubles the nominal mist
    // coefficient. The bare press would fit the cap at 1x but fails at
    // 2x. Two slow presses use half a cell and emit exactly 1 mist/s.
    for sign in [1., -1.] {
        let direction = if sign > 0. {
            Measure::NetOutput(mist())
        } else {
            Measure::NetInput(mist())
        };
        let (mut data, mut doc) = inputs(
            Budget {
                metric: linear([(direction, 1.)]),
                ..cap(1., None)
            },
            "0W",
            false,
        );
        data["item"]["cell"] = json!({"fuel_categories":["cell"],"fuel_value":"1MJ","fuel_emissions_multiplier":2,"stack_size":1});
        data["assembling-machine"]["press"]["energy_source"] = json!({
            "type":"burner","effectivity":1,"fuel_categories":["cell"],"fuel_inventory_size":1,
            "emissions_per_minute":{"mist":60.*sign}
        });
        let cell = DualVar::Item("cell".into());
        let p = &mut doc.projects[0];
        let (local, universe) = crate::planner::paired(p);
        local.external_inputs[0].flow = cell.clone();
        universe.external_inputs[0].flow.flow = cell;
        compare(install(data, doc), 2., 1., 0., None);
    }
}
