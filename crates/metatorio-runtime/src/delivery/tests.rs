//! Physical replay checks the LP-to-game conversion independently of the
//! publication guard. A bad decoded row can never be injected by a client.
use super::*;
use crate::{MechanicSolution, solve::FuelDraw};
use metatorio_core::{DualVar, LocalActivity, Location, PlanColumn, Resource};
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_output::{BoundaryPort, ResourceTransfer, Settlement};

fn row(id: u64) -> MechanicSolution {
    MechanicSolution {
        location: None,
        mechanic: MechanicId(id),
        amount: 1.,
        cost: 0.,
        channels: Vec::new(),
        fuel_draws: None,
    }
}

#[test]
fn a_metered_burn_and_a_separate_order_can_share_a_converter_but_not_spend_the_same_watt_twice() {
    // Two burners can use 75 kW each. Only 100 kW is available at the source.
    let category = metatorio_core::FuelCategories::from(["chemical"]);
    let source = Resource::from(DualVar::item_fuel_supply(category.clone(), false));
    let demand = Resource::from(DualVar::item_fuel(category, true));
    let converter = MechanicSolution {
        channels: vec![(source.clone(), FlowChannel::Fuel(1))],
        ..row(1)
    };
    let mut burner = row(2);
    burner.channels.push((demand.clone(), FlowChannel::Fuel(2)));
    burner.fuel_draws = Some(vec![FuelDraw {
        source: converter.mechanic,
        watts: 75_000.,
        emission_delta: vec![crate::ResourceBalance {
            resource: DualVar::pollution("smog".into()).into(),
            amount: -0.5,
        }],
    }]);
    let mut other = row(3);
    let supply: PlanColumn = LocalActivity::item_fuel(metatorio_core::ItemFuelMechanic {
        item: "coal".into(),
    })
    .into();
    let consumer: PlanColumn = LocalActivity::recipe(Default::default()).into();
    let check = |rows: [&MechanicSolution; 3]| {
        let activities = rows.map(|row| {
            let (definition, flow, rate) = if row.mechanic == converter.mechanic {
                (&supply, source.clone(), 100_000.)
            } else {
                (&consumer, demand.clone(), -75_000.)
            };
            SolvedActivity {
                row,
                definition,
                ports: AddressedFlows {
                    working: Vec::new(),
                    fuel: vec![(flow, rate * row.amount)],
                },
            }
        });
        check_draws(&activities)
    };
    check([&converter, &burner, &other]).unwrap();
    let reject = |edit: &dyn Fn(&mut FuelDraw)| {
        let mut bad = burner.clone();
        edit(&mut bad.fuel_draws.as_mut().unwrap()[0]);
        assert!(check([&converter, &bad, &other]).is_err());
    };
    reject(&|d| d.source = MechanicId(99));
    reject(&|d| d.source = burner.mechanic);
    for watts in [90_000., 0., -1., f64::NAN] {
        reject(&|d| d.watts = watts);
    }
    reject(&|d| d.emission_delta[0].amount = f64::INFINITY);
    reject(&|d| d.emission_delta[0].resource.location = Some(Location::space()));
    let mut misrouted = converter.clone();
    misrouted.channels[0].0 = demand.clone();
    assert!(check([&misrouted, &burner, &other]).is_err());
    let mut idle = converter.clone();
    idle.amount = 0.;
    assert!(check([&idle, &burner, &other]).is_err());
    other.channels.clone_from(&burner.channels);
    other.fuel_draws = burner.fuel_draws.clone();
    assert!(check([&converter, &burner, &other]).is_err());
    other.fuel_draws.as_mut().unwrap()[0].watts = 25_000.;
    check([&converter, &burner, &other]).unwrap();
}

#[test]
fn an_idle_draft_is_not_a_source_and_a_load_cannot_change_sites() {
    use crate::Runtime;
    use metatorio_core::mechanic::MechanicKind;
    use metatorio_factorio_catalog::preset::NewMechanic;
    use metatorio_factorio_model::{FactoryId, ProjectId};
    use metatorio_factorio_project::AppMessage;
    use serde_json::json;
    let mut rt = Runtime::new();
    rt.import_document_value(
        json!({"projects":[{"id":1,"context_id":"test","factories":[{"id":2}]}]}),
    )
    .unwrap();
    rt.install_context(
        "test".into(),
        metatorio_data::store::PrototypeStore::load(&json!({"planet":{"nauvis":{}}})).unwrap(),
    )
    .unwrap();
    let home = Location::planet("nauvis");
    let (p, f) = (ProjectId(1), FactoryId(2));
    let id = rt
        .dispatch(AppMessage::edit(
            p,
            f,
            metatorio_factorio_project::ScopeAction::place(
                NewMechanic::new(MechanicKind::Recipe),
                Some(home.clone()),
            ),
        ))
        .unwrap()
        .created
        .mechanics[0];
    let snapshot = rt.factory_snapshot(p, f).unwrap();
    let mut result = snapshot.solve().unwrap().into_result();
    let check = |result: &mut SolveResult, location, amount| {
        let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
            panic!("idle draft")
        };
        *mechanics = vec![MechanicSolution {
            amount,
            location: Some(location),
            ..row(id.0)
        }];
        snapshot.settlement(result).map(drop)
    };
    check(&mut result, home.clone(), 0.).unwrap();
    assert!(check(&mut result, Location::space(), 0.).is_err());
    for amount in [-1., 1e-12] {
        assert!(check(&mut result, home.clone(), amount).is_err());
    }
}

#[test]
fn a_downgrade_must_explain_both_signed_heat_orders_even_without_machines() {
    let from = Resource::from(DualVar::heat_at(500.));
    let to = Resource::from(DualVar::heat_at(100.));
    let ports = [(from.clone(), -1e6), (to.clone(), 1e6)]
        .into_iter()
        .map(|(key, amount)| {
            (
                key,
                BoundaryPort {
                    solved: Some(amount),
                    goal: Some(amount),
                    ..Default::default()
                },
            )
        })
        .collect();
    let mut settlement = Settlement::new(
        ports,
        vec![ResourceTransfer {
            from_channel: FlowChannel::Shared,
            to_channel: FlowChannel::Shared,
            from,
            to,
            amount: 1e6,
            heat: None,
        }],
    );
    replay::check(&[], &settlement).unwrap();
    settlement.transfers[0].amount *= 0.5;
    assert!(replay::check(&[], &settlement).is_err());
    settlement.transfers.clear();
    assert!(replay::check(&[], &settlement).is_err());
}
