use super::*;
use metatorio_core::{IdWithQuality, Location};
use metatorio_factorio_model::{
    TargetExpression, TargetTerm,
    budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure},
};
use serde_json::json;
fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

// A side line with no demand for its product. A slow module halves ore consumption
// per occupied machine, so a binding floor on machines can make it optimal.
fn side(weight: f64, needs_ore: bool) -> Case {
    let mut raw = json!({
        "planet": {"nauvis": {}},
        "quality":{"normal":{"level":0}},
        "item": {"gear": {"stack_size":1}, "ore": {"stack_size":1}, "surplus": {"stack_size":1}},
        "module": {"slow": {"stack_size":1, "category":"speed", "tier":1, "effect":{"speed":-0.5}}},
        "assembling-machine": {
            "main": {"crafting_speed":1, "crafting_categories":["crafting"],
                "energy_usage":"0W","energy_source":{"type":"void"},
                "collision_box":[[-0.5,-0.5],[0.5,0.5]]},
            "side": {"crafting_speed":1, "crafting_categories":["test"],
                "energy_usage":"0W","energy_source":{"type":"void"},
                "collision_box":[[-0.5,-0.5],[0.5,0.5]],
                "module_slots":1,"allowed_effects":["speed"]}
        },
        "recipe": {
            "main": {"enabled":true, "energy_required":1, "ingredients":[],
                "results":[{"type":"item","name":"gear","amount":1}]},
            "side": {"enabled":true, "category":"test", "energy_required":1, "allow_speed":true,
                "ingredients":[{"type":"item","name":"ore","amount":2}],
                "results":[{"type":"item","name":"surplus","amount":1}]}
        }
    });
    if !needs_ore {
        raw["recipe"]["side"]["ingredients"] = json!([]);
    }

    let mut c = Case::new(PrototypeStore::load(&raw).unwrap());
    c.planning.enumerate_modules = vec![id("slow")];
    c.frame.discover_sites = true;
    let home = Location::planet("nauvis");
    let gear = DualVar::item(id("gear"));
    if needs_ore {
        c.demand(Resource::new(home.clone(), gear), 1.);
        c.buy(Resource::new(home.clone(), DualVar::item(id("ore"))), 1.);
    } else {
        let target = Resource::new(Location::space(), gear);
        c.demand(target.clone(), 1.);
        c.buy(target, 0.);
        c.costs.item_flow_penalty_per_sec = 2.;
    }
    c.frame.budgets.push(Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "work:side".into(),
            label: "旁路".into(),
            unit: "台".into(),
            assumptions: vec![],
            terms: [Measure::Machine(id("side")), Measure::Recipe(id("side"))]
                .into_iter()
                .map(|measure| LinearTerm {
                    dimensions: Default::default(),
                    location: Some(home.clone()),
                    measure,
                    factor: weight / 2.,
                })
                .collect(),
        })),
        min: (weight > 0.).then_some(weight),
        max: (weight < 0.).then_some(weight),
        penalty: None,
    });

    c
}

fn cap(c: &mut Case, max: f64, penalty: Option<f64>) {
    let ore = c.frame.external_inputs[0].flow.clone();
    c.frame.budgets.push(Budget {
        metric: Indicator::Supply(ore),
        min: None,
        max: Some(max),
        penalty,
    });
}

#[test]
fn side_work_can_be_required_in_either_phase_with_either_sign() {
    for weight in [1.0_f64, -1., 1e-13, -1e-13, -1e9] {
        let mut c = side(weight, true);
        c.expect_cost(3.);
        cap(&mut c, 1.5, None);
        c.expect_cost(3.);
        c.frame.budgets[1].max = Some(0.75);
        c.expect_infeasible();

        // A purchase on the platform satisfies the material order. Only the
        // budget can give a Nauvis machine non-zero marginal value.
        let mut idle = side(weight, false);
        idle.expect_cost(2.);
        idle.frame.budgets[0].penalty = Some(2.5 / weight.abs());
        idle.expect_cost(2.);
    }
}

#[test]
fn two_sided_soft_requirements_charge_in_physical_units() {
    for weight in [1.0_f64, -1., 1e-13, -1e-13] {
        let mut c = side(weight, true);
        cap(&mut c, 0.5, None);
        for (price, expected) in [(1.5, 2.5), (2.5, 3.25)] {
            let budget = &mut c.frame.budgets[0];
            budget.min = Some(weight);
            budget.max = Some(weight);
            budget.penalty = Some(price / weight.abs());
            c.expect_cost(expected);
        }
    }
}

#[test]
fn independent_machine_floor_is_binding_even_without_orders() {
    let mut c = side(1., true);
    c.frame.targets.clear();
    c.frame.external_inputs.clear();
    c.frame.budgets = vec![Budget {
        metric: Indicator::Machines,
        min: Some(2.),
        max: None,
        penalty: None,
    }];
    c.expect_cost(2.);
    c.frame.strict_sink = true;
    c.expect_infeasible();
}

#[test]
fn a_soft_supply_limit_is_priced_but_a_tiny_route_price_requires_rescaling() {
    let mut c = side(1., true);
    cap(&mut c, 0.5, Some(2.));
    c.expect_cost(4.);
    c.frame.budgets[1].max = Some(1.5);
    c.frame.budgets[1].penalty = None;
    c.costs.orbital_drop_per_stack = 1e-12;
    let err = column_gen::solve_autoplan_column_gen(&c.bind(&c.frame), |_, _| {}).unwrap_err();
    assert_eq!(
        Diagnostic::from(err).reason,
        Some(metatorio_solver::FailureReason::UnsupportedModel)
    );
    c.expect_cost(3.);
}

#[test]
fn a_relative_budget_term_binds_to_home_and_a_missing_origin_is_rejected() {
    let mut c = side(1., true);
    cap(&mut c, 1.5, None);
    let flow = c.frame.targets.pop().unwrap().flow;
    c.frame.target_expressions.push(TargetExpression {
        constant: 1.,
        terms: vec![TargetTerm {
            flow,
            coefficient: 1.,
            ..Default::default()
        }],
        ..Default::default()
    });
    c.expect_cost(3.);
    let set_origin = |f: &mut FactoryFrame, site| {
        let Indicator::Linear(metric) = &mut f.budgets[0].metric else {
            unreachable!()
        };
        metric.terms[0].location = site;
    };
    set_origin(&mut c.frame, Some(Location::planet("missing")));
    assert!(matches!(
        c.plan(&planning::Optimize),
        Err(RuntimeError::InvalidValue(_))
    ));
    set_origin(&mut c.frame, None);
    c.frame.environment.location = Some(metatorio_core::Location::planet("nauvis"));
    c.expect_cost(3.);
}

#[test]
fn free_external_delivery_is_still_metered() {
    let mut c = side(1., true);
    let credit = Resource::new(
        Location::planet("nauvis"),
        DualVar::custom("water-credit".into()),
    );
    c.frame.budgets.clear();
    c.frame.targets.clear();
    c.frame.external_inputs.clear();
    c.buy(credit.clone(), 0.);
    c.demand(credit, 3.);
    c.expect_cost(0.);
    cap(&mut c, 2., None);
    c.expect_infeasible();
    for penalty in [2., 1e-9] {
        c.frame.budgets[0].penalty = Some(penalty);
        for planner in [
            &planning::Optimize as &dyn planning::Planner,
            &planning::Physical,
        ] {
            let (rows, report) = c.plan(planner).unwrap();
            assert!(rows.is_empty());
            assert!((report.plan.objective / penalty - 1.).abs() < 1e-7);
        }
    }
}

#[test]
fn a_free_local_purchase_cannot_replace_a_required_drop() {
    let mut c = side(1., false);
    c.costs.orbital_drop_per_stack = 0.;
    let platform = c.frame.external_inputs[0].flow.clone();
    let local = Resource::new(Location::planet("nauvis"), platform.flow.clone());
    c.frame.targets[0].flow = local.clone();
    c.buy(local, 0.);
    c.frame.strict_sink = true;
    c.frame.budgets = vec![Budget {
        metric: Indicator::Supply(platform),
        min: Some(1.),
        max: None,
        penalty: None,
    }];
    for planner in [
        &planning::Optimize as &dyn planning::Planner,
        &planning::Physical,
    ] {
        let (rows, report) = c.plan(planner).unwrap();
        assert_eq!(report.plan.objective, 0.);
        let [drop] = rows.as_slice() else {
            panic!("{rows:?}")
        };
        assert_eq!(drop.location(), Some(&Location::planet("nauvis")));
    }
}
