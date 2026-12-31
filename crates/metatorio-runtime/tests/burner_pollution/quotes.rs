//! A physical additional recipe can be the first burner in a category with
//! nonzero emissions. Its fuel can neither borrow a multiplier nor lose one.
use super::*;
use metatorio_core::Resource;
use metatorio_runtime::ExternalInput;
use metatorio_runtime::FactoryDocument;
use metatorio_runtime::FactoryId;
use metatorio_runtime::FlowTarget;
use metatorio_runtime::ProductionEntry;
use metatorio_runtime::analysis::PlanColumn;

use metatorio_runtime::analysis::{PriceReport, RecipePrice, RecipeStatus};

const FACTORY: FactoryId = FactoryId(7);
fn data(multiplier: f64) -> serde_json::Value {
    let mut data = raw();
    data["item"][CARBON]["fuel_emissions_multiplier"] = json!(multiplier);
    for (name, speed, pollution) in [
        ("slow", 0.5, 0.),
        ("ordinary", 1., 19.2),
        ("efficient", 1., 9.6),
    ] {
        let mut machine = data["assembling-machine"][MACHINE].clone();
        machine["crafting_speed"] = json!(speed);
        machine["energy_source"]["emissions_per_minute"]["pollution"] = json!(pollution);
        data["assembling-machine"][name] = machine;
        data["item"][name] = json!({"place_result":name,"stack_size":1});
    }
    data
}

// Each active incumbent costs 9 + 3. The 0.5/s anonymous one emits
// nothing; the 1/s one uses an explicit item. A cap at half the latter's
// rate requires one slow machine and half a fast machine. The marginal
// value of the product is 24, the pollution rent is 12 / rate.
fn incumbents(cheap_wood: bool, dirty: bool) -> FactoryDocument {
    let mut f = anonymous(FACTORY.0, if dirty { 0.16 } else { 0.08 }, cheap_wood);
    if cheap_wood {
        f.external_inputs[2].penalty = 80.;
    }
    let mut incumbent = f.mechanics[0].clone();
    incumbent.id = MechanicId(997);
    assert_eq!(
        incumbent.mechanic.local().unwrap().kind,
        MechanicKind::Recipe
    );
    *incumbent
        .mechanic
        .activity_mut()
        .unwrap()
        .components_mut()
        .machine
        .unwrap() = if cheap_wood || dirty {
        "efficient"
    } else {
        "ordinary"
    }
    .into();
    *incumbent
        .mechanic
        .activity_mut()
        .unwrap()
        .fuel_mut()
        .unwrap() = Some(Fuel::Item {
        item: if cheap_wood { "wood" } else { CARBON }.into(),
    });
    f.mechanics.push(incumbent);
    assert_eq!(
        f.mechanics[0].mechanic.local().unwrap().kind,
        MechanicKind::Recipe
    );
    *f.mechanics[0]
        .mechanic
        .activity_mut()
        .unwrap()
        .components_mut()
        .machine
        .unwrap() = "slow".into();
    f.mechanics[1].id = MechanicId(100_003);
    f
}

fn offers(rt: &Runtime, scope: FactoryId) -> PriceReport {
    let read = || rt.analysis_snapshot(P, scope).unwrap();
    let AnalysisResult::RecipeLoss(full) = read()
        .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
        .unwrap()
        .result
    else {
        panic!()
    };
    let AnalysisResult::RecipeLoss(page) = read()
        .recipe_quotes(|_, _| {})
        .unwrap()
        .page(0, 100, None)
        .unwrap()
        .result
    else {
        panic!()
    };
    assert_eq!(json!(full.recipes), json!(page.recipes));
    full
}

fn check_offer(row: &RecipePrice, energy: f64, emissions: f64, rent: f64) {
    near(row.inputs, energy);
    near(
        row.terms
            .iter()
            .find(|t| t.resource.flow == air())
            .unwrap()
            .amount,
        emissions,
    );
    near(row.budget_cost, emissions * rent);
    let rc = 9. + energy + emissions * rent - 24.;
    near(row.reduced_cost.unwrap(), rc);
    assert_eq!(
        row.status,
        if rc < 0. {
            RecipeStatus::Opportunity
        } else {
            RecipeStatus::Loss
        }
    );
}

#[test]
fn additional_burner_prices_actual_suppliers_even_before_the_first_sensitive_load() {
    for (m, wood, price, energy, emissions, after) in [
        (0.5, false, 100., 3., 0.1, 14.4),
        (2., false, 100., 3., 0.4, 18.),
        // Only wood currently runs. Idle carbon costs 4.5 or 30 per
        // additional machine. The current category price is only 3.
        (0.5, true, 150., 4.5, 0.1, 15.6),
        (0.5, true, 1000., 3., 0.2, 18.),
    ] {
        let mut f = incumbents(wood, m == 2.);
        f.external_inputs[1].penalty = price;
        let run = |f| runtime(PrototypeStore::load(&data(m)).unwrap(), vec![f]);
        let report = offers(&run(f.clone()), FACTORY);
        near(report.cost, 18.);
        let rent = if m == 2. { 37.5 } else { 75. };
        near(report.budgets[0].max_price.unwrap(), -rent);
        assert_eq!(report.recipes.len(), 1);
        check_offer(&report.recipes[0], energy, emissions, rent);

        let mut proposal = f.mechanics[0].clone();
        proposal.id = MechanicId(341);
        assert_eq!(
            proposal.mechanic.local().unwrap().kind,
            MechanicKind::Recipe
        );
        *proposal
            .mechanic
            .activity_mut()
            .unwrap()
            .components_mut()
            .machine
            .unwrap() = MACHINE.into();
        f.mechanics.push(proposal);
        let rt = run(f);
        let result = rt.solve(P, FACTORY).unwrap();
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("{:?}", result.status)
        };
        near(cost, after);
    }
}

#[test]
fn only_quoted_external_energy_can_compete_with_the_metered_fuel() {
    for key in [demand(), supply()] {
        // Supply price 6 or 75 per 75 kW. The neutral import becomes a
        // real option only in the first case. It is never worth averaging.
        for (price, energy, emissions) in [(8e-5, 6., 0.2), (1e-3, 3., 0.4)] {
            let mut f = incumbents(false, true);
            f.external_inputs.push(ExternalInput {
                id: ExternalInputId(901),
                flow: key.clone().into(),
                penalty: price,
            });
            let rt = runtime(PrototypeStore::load(&data(2.)).unwrap(), vec![f]);
            let report = offers(&rt, FACTORY);
            near(report.cost, 18.);
            check_offer(&report.recipes[0], energy, emissions, 37.5);
        }
    }
}

#[test]
fn unsupported_signed_category_and_missing_raw_balance_cannot_be_free_bids() {
    for target in [false, true] {
        let mut f = incumbents(false, false);
        if target {
            f.target_expressions = mixed(demand(), 1., 1., 1.).target_expressions;
            f.external_inputs.push(ExternalInput {
                id: ExternalInputId(91),
                flow: item(MACHINE).into(),
                penalty: 1.,
            });
        } else {
            f.strict_source = false;
            f.external_inputs.truncate(1);
            f.budgets.truncate(1);
        }
        let rt = runtime(PrototypeStore::load(&data(0.5)).unwrap(), vec![f]);
        let report = offers(&rt, FACTORY);
        let q = &report.recipes[0];
        assert_eq!(q.status, RecipeStatus::MissingPrice);
        assert_eq!(q.reduced_cost, None);
        assert!(
            q.terms
                .iter()
                .any(|t| t.resource.flow == demand() && t.missing)
        );
    }
}

#[test]
fn marginal_fuel_routes_cannot_cross_planets() {
    let mut raw = data(0.5);
    raw["planet"]["remote"] = raw["planet"]["nauvis"].clone();
    let mut doc = runtime(PrototypeStore::load(&raw).unwrap(), vec![])
        .state()
        .read_snapshot()
        .export_document();
    doc.projects[0].settings.milestones.push(Milestone {
        node: Accessible::planet("remote".into()),
        unlocked: true,
    });
    let id = FactoryId(42);
    let mut u = FactoryDocument {
        discover_sites: true,
        id,
        strict_source: true,
        ..Default::default()
    };
    for (site, off) in [("nauvis", 0), ("remote", 1_000_000)] {
        let mut f = incumbents(site == "remote", false);
        if off != 0 {
            // Identical S and D categories. The other planet has only neutral wood.
            f.external_inputs.remove(1);
            f.mechanics.remove(1);
        }
        let location = Location::planet(site);
        let at = |flow| Resource::new(location.clone(), flow);
        for r in f.external_inputs {
            u.external_inputs.push(ExternalInput {
                id: ExternalInputId(off + r.id.0),
                flow: at(r.flow.flow),
                penalty: r.penalty,
            });
        }
        u.targets.push(FlowTarget {
            id: TargetId(off + 70),
            flow: at(item(PRODUCT)).into(),
            amount: 1.,
        });
        for r in f.mechanics.iter() {
            u.mechanics.push(ProductionEntry {
                id: MechanicId(off + r.id.0),
                enabled: true,
                mechanic: PlanColumn::placed(
                    r.mechanic.activity().unwrap().clone(),
                    Some(location.clone()),
                ),
            });
        }
        u.budgets.push(cap(
            Indicator::Linear(Box::new(LinearIndicator {
                id: format!("emit:{site}"),
                version: 1,
                label: site.into(),
                unit: "/s".into(),
                assumptions: vec![],
                terms: vec![LinearTerm {
                    dimensions: Default::default(),
                    measure: Measure::NetOutput(air()),
                    location: Some(location),
                    factor: 1.,
                }],
            })),
            0.08,
        ));
    }
    doc.projects[0].scopes.push(u);
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("py".into(), PrototypeStore::load(&raw).unwrap())
        .unwrap();
    let report = offers(&rt, id);
    near(report.cost, 36.);
    for (site, emission) in [("nauvis", 0.1), ("remote", 0.2)] {
        let row = report
            .recipes
            .iter()
            .find(|q| q.location == Some(Location::planet(site)))
            .unwrap();
        check_offer(row, 3., emission, 75.);
    }
}

#[test]
fn idle_fuel_conversion_retains_spent_item_credit_and_negative_emission_prices() {
    let mut raw = data(0.5);
    raw["item"][CARBON]["burnt_result"] = json!("ash");
    raw["item"]["ash"] = json!({"stack_size":100});
    for machine in [MACHINE, "efficient"] {
        let e = &mut raw["assembling-machine"][machine]["energy_source"]["emissions_per_minute"]["pollution"];
        *e = json!(-e.as_f64().unwrap());
    }
    let mut f = incumbents(true, false);
    f.external_inputs[1].penalty = 250.;
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(902),
        flow: item("ash").into(),
        penalty: 100.,
    });
    f.targets.push(FlowTarget {
        id: TargetId(743),
        flow: item("ash").into(),
        amount: 1.,
    });
    f.budgets[0] = cap(linear(Measure::NetInput(air()), 1.), 0.08);
    let rt = runtime(PrototypeStore::load(&raw).unwrap(), vec![f]);
    let report = offers(&rt, FACTORY);
    near(report.cost, 118.);
    // 0.03 items/s at 250, each replacing a purchase of 100.
    check_offer(&report.recipes[0], 4.5, -0.1, -75.);
}

#[test]
fn scarcity_price_of_external_energy_is_included() {
    // Half of the slow machine can draw neutral energy at zero cash cost.
    // The cap makes an extra 75 kW cost 3 at this optimum.
    for flow in [demand(), supply()] {
        let mut f = incumbents(false, true);
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(991),
            flow: flow.clone().into(),
            penalty: 0.,
        });
        f.budgets.push(cap(
            Indicator::Supply(Resource {
                dimensions: Default::default(),
                flow,
                location: None,
            }),
            0.0375,
        ));
        let rt = runtime(PrototypeStore::load(&data(2.)).unwrap(), vec![f]);
        let report = offers(&rt, FACTORY);
        near(report.cost, 16.5);
        near(report.budgets.last().unwrap().max_price.unwrap(), -40.);
        check_offer(&report.recipes[0], 3., 0.2, 37.5);
    }
}

#[test]
fn sensitive_load_already_activates_grade() {
    for m in [0.5, 2.] {
        let mut f = incumbents(false, m == 2.);
        // The same incumbent can also receive anonymous energy. This
        // activates the private grade, already priced by the base LP.
        let mut shade = f.mechanics[2].clone();
        shade.id = MechanicId(9042);
        assert_eq!(shade.mechanic.local().unwrap().kind, MechanicKind::Recipe);
        *shade.mechanic.activity_mut().unwrap().fuel_mut().unwrap() = None;
        f.mechanics.push(shade);
        let rt = runtime(PrototypeStore::load(&data(m)).unwrap(), vec![f]);
        let report = offers(&rt, FACTORY);
        near(report.cost, 18.);
        check_offer(
            &report.recipes[0],
            3.,
            0.2 * m,
            if m == 2. { 37.5 } else { 75. },
        );
    }
}

#[test]
fn an_idle_converter_cannot_bid_without_its_raw_item_or_required_spent_outlet() {
    for ash in [false, true] {
        let mut raw = data(0.5);
        let mut f = incumbents(true, false);
        if ash {
            // Cheap if burnt. With strict sinks there is nowhere for the ash.
            raw["item"][CARBON]["burnt_result"] = json!("ash");
            raw["item"]["ash"] = json!({"stack_size":100});
            f.strict_sink = true;
        } else {
            // A binding balance with no source can have a dual price.
            // The carbon converter still cannot run at any positive rate.
            f.external_inputs.remove(1);
            f.budgets.remove(1);
        }
        let rt = runtime(PrototypeStore::load(&raw).unwrap(), vec![f]);
        let report = offers(&rt, FACTORY);
        near(report.cost, 18.);
        check_offer(&report.recipes[0], 3., 0.2, 75.);
    }
}
