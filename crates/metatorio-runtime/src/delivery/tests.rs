use super::*;
use metatorio_core::Location;
use metatorio_factorio_engine::{MechanicSolution, SolveStatus};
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
            mechanic: id,
            cost: 0.,
            channels: vec![],
            fuel_draws: None,
        }];
        snapshot.settlement(result).map(drop)
    };
    check(&mut result, home.clone(), 0.).unwrap();
    assert!(check(&mut result, Location::space(), 0.).is_err());
    for amount in [-1., 1e-12] {
        assert!(check(&mut result, home.clone(), amount).is_err());
    }
}
#[cfg(all(test, feature = "highs"))]
#[test]
fn loose_inputs_keep_the_actual_model_boundary_after_serialization() {
    use crate::Runtime;
    use metatorio_core::{DualVar, IdWithQuality};
    use metatorio_data::store::PrototypeStore;
    use metatorio_factorio_engine::{BoundaryFlow, BoundaryRole};
    use metatorio_factorio_model::{FactoryId, ProjectId};
    use serde_json::json;

    let item = |name: &str| DualVar::item(name.into());
    let recipe = |input: &str, output: &str| {
        json!({
            "category":"crafting", "enabled":true, "energy_required":1,
            "ingredients":[{"type":"item","name":input,"amount":1}],
            "results":[{"type":"item","name":output,"amount":1}]
        })
    };
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"ore":{"stack_size":10},"plate":{"stack_size":10},"wire":{"stack_size":10}},
        "assembling-machine":{"mill":{"crafting_categories":["crafting"], "crafting_speed":1,
            "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]}},
        "recipe":{"press":recipe("ore","plate"),"draw":recipe("plate","wire")}
    }))
    .unwrap();
    let row = |id, name: &str| {
        json!({"id":id,"enabled":true,"mechanic":{
            "type":"recipe","recipe":IdWithQuality::from(name),"machine":IdWithQuality::from("mill")
        }})
    };
    let mut runtime = Runtime::from_document(
        serde_json::from_value(json!({"projects":[{
            "id":1, "context_id":"game", "factories":[{"id":2,"strict_source":false,
                "mechanics":[row(3,"press"),row(4,"draw")],
                "targets":[{"id":5,"flow":item("wire"),"amount":1}]}]
        }]}))
        .unwrap(),
    )
    .unwrap();
    runtime.install_context("game".into(), store).unwrap();
    let snapshot = runtime
        .factory_snapshot(ProjectId(1), FactoryId(2))
        .unwrap();
    let point = snapshot.solve().unwrap();
    assert!(snapshot.delivery(&point).is_ok());
    let point: crate::ScopedSolution =
        serde_json::from_value(serde_json::to_value(point).unwrap()).unwrap();
    assert!(snapshot.delivery(&point).is_err());
    let mut point = point.into_result();
    let settle = |result: &SolveResult| snapshot.settlement(result);
    let external = |key: DualVar| {
        point
            .report
            .boundary
            .iter()
            .find(|row| row.resource.flow == key)
            .map(|row| (row.role, row.amount))
    };
    assert_eq!(external(item("ore")), Some((BoundaryRole::OpenInput, -1.)));
    assert_eq!(external(item("plate")), None);
    assert_eq!(external(item("wire")), Some((BoundaryRole::Order, 1.)));
    let boundary = settle(&point).unwrap();
    assert_eq!(
        boundary
            .get(&item("ore").into())
            .unwrap()
            .exchange
            .open_input,
        1.
    );
    assert_eq!(
        boundary
            .get(&item("plate").into())
            .unwrap()
            .exchange
            .open_input,
        0.
    );
    // Neither a missing declaration nor an extraneous one can be
    // repaired by interpreting all unpriced deficits as open.
    let mut missing = point.clone();
    missing
        .report
        .boundary
        .retain(|row| row.role != BoundaryRole::OpenInput);
    assert!(settle(&missing).is_err());
    let mut stale = point.clone();
    stale
        .report
        .boundary
        .iter_mut()
        .find(|b| b.role == BoundaryRole::Order)
        .unwrap()
        .direct_target = Some(0.);
    assert!(settle(&stale).is_err());
    let mut extra = point.clone();
    extra.report.boundary.push(BoundaryFlow {
        resource: item("unrelated").into(),
        role: BoundaryRole::OpenInput,
        amount: -1.,
        direct_target: None,
    });
    assert!(settle(&extra).is_err());
    // Both lack a price. A corrupted plate deficit must not silently
    // acquire the same free inlet as the ore.
    let SolveStatus::Solved { flows, .. } = &mut point.status else {
        unreachable!()
    };
    flows
        .iter_mut()
        .find(|f| f.resource.flow == item("plate"))
        .unwrap()
        .amount = -1.;
    assert!(settle(&point).is_err());
}
