use super::{DualVar, ResourceId, import, install, select_providers};
use metatorio_games::{Games, Preference, Source};
use metatorio_runtime::{
    AppMessage, Diagnostic, FactoryId, ProjectId, Runtime, ScopedSolution, SettingAction,
    SettingValue, SolveStatus,
    factorio::{
        Project,
        processes::{Location, Resource},
    },
    settings::fields::AllAccessible,
    solve::FailureReason,
};
use serde_json::{Value, json};
use std::path::Path;

const DATA: &str = include_str!("../../../../example/extensions/barge/dump.json");
const ORDER: &str = include_str!("../../../../example/extensions/barge/sample.metatorio");
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn games() -> Games {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/barge/manifest.json");
    select_providers(install(&manifest).unwrap(), "factorio/processes=barge").unwrap()
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

fn cost(result: &ScopedSolution) -> f64 {
    let SolveStatus::Solved { cost, .. } = &result.status else {
        panic!("{:?}", result.status);
    };
    *cost
}

fn check_delivery(rt: &Runtime, result: &ScopedSolution) {
    // 24 for water, 9 for a 3x3 tank, 1 each for express and gas,
    // then 2 regular activities at 12 each.
    near(cost(result), 59.);
    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    let point = snapshot.delivery(result).unwrap();
    let dock = |body| Location::custom(ResourceId::new("barge.wharf", 1, body).unwrap());
    let water = |body| Resource::new(dock(body), DualVar::fluid("water".into(), [15.into(); 2]));
    let gas = Resource::new(
        dock("nauvis"),
        DualVar::resource(ResourceId::new("barge", 1, "pressurant").unwrap()),
    );
    let (source, transfer, target) = (water("nauvis"), water("gleba"), water("aquilo"));
    let purchase = |key| point.settlement.get(key).unwrap().exchange.purchase;
    near(purchase(&source), 12.);
    near(purchase(&gas), 1.);
    near(point.settlement.get(&target).unwrap().solved.unwrap(), 12.);
    for (origin, destination, load, device) in [
        (&source, &transfer, 1., Some("storage-tank")),
        (&transfer, &target, 2., None),
    ] {
        let leg = point
            .activities
            .iter()
            .find(|a| a.row.location == origin.location && a.row.amount > 0.)
            .unwrap();
        near(leg.row.amount, load);
        assert_eq!(
            leg.definition.components().machine.map(|m| m.id.as_str()),
            device
        );
        for (stock, rate) in [(origin, -12.), (destination, 12.)] {
            near(
                leg.ports.iter().find(|(key, _)| *key == stock).unwrap().1,
                rate,
            );
        }
    }
}

#[test]
fn two_legs_preserve_the_same_liquid_grade_device_and_contract_after_reopening() {
    let mut games = games();
    for planner in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(planner.into()))
            .unwrap();
        let mut rt = import(&games, DATA, ORDER);
        let solved = rt.auto_plan(P, F).unwrap();
        check_delivery(&rt, &solved);
        let saved = serde_json::to_string(&rt.document_for_save(P).unwrap()).unwrap();
        let session = games
            .open(
                "factorio",
                Source {
                    document: &saved,
                    data: Some(DATA.as_bytes()),
                },
                "{}",
            )
            .unwrap();
        let reopened = session.read::<Project>().unwrap().runtime();
        check_delivery(reopened, &reopened.solve(P, F).unwrap());
    }
}

fn check_transit_lock(games: &Games, order: &Value) {
    // Grant the actual bodies, not the liquid. A research grant is not a
    // substitute for a shipment through a locked intermediate wharf.
    let mut rt = import(games, DATA, &order.to_string());
    let setting = |action| AppMessage::Settings {
        project: P,
        target: None,
        action,
    };
    let planet = |name: &str| {
        serde_json::from_value(json!({"Prototype": {
            "group": "planet", "name": name
        }}))
        .unwrap()
    };
    rt.dispatch(setting(SettingAction::SetValue(SettingValue::new::<
        AllAccessible,
    >(false))))
        .unwrap();
    for name in ["nauvis", "gleba", "aquilo"] {
        rt.dispatch(setting(SettingAction::AddMilestone {
            node: planet(name),
            unlocked: true,
        }))
        .unwrap();
    }
    rt.dispatch(setting(SettingAction::SetMilestoneUnlocked {
        node: planet("gleba"),
        unlocked: false,
    }))
    .unwrap();
    let revision = rt.state().revision();
    let error = Diagnostic::from(rt.auto_plan(P, F).unwrap_err());
    assert_eq!(error.reason, Some(FailureReason::Infeasible), "{error:?}");
    assert_eq!(rt.state().revision(), revision);
    rt.undo().unwrap();
    near(cost(&rt.auto_plan(P, F).unwrap()), 60.);
}

#[test]
fn both_wharves_the_intermediate_body_and_the_same_grade_are_required() {
    let games = games();
    let mut data: Value = serde_json::from_str(DATA).unwrap();
    let mut order: Value = serde_json::from_str(ORDER).unwrap();
    let plan = |data: &Value, order: &Value| {
        let mut rt = import(&games, &data.to_string(), &order.to_string());
        let before = rt.state().revision();
        let result = rt.auto_plan(P, F);
        if result.is_err() {
            assert_eq!(rt.state().revision(), before);
        }
        result
    };
    let goal = &mut order["projects"][0]["scopes"][0]["targets"][0]["flow"]["flow"]["Fluid"];
    goal["temperature"] = json!([100, 100]);
    assert!(plan(&data, &order).is_err());
    order["projects"][0]["scopes"][0]["external_inputs"][0]["flow"]["flow"]["Fluid"]["temperature"] =
        json!([100, 100]);
    // Both legs now use the slower service, independent of equipment unlocks.
    check_transit_lock(&games, &order);
    data["space-connection"]["nauvis-gleba"]["to"] = json!("solar-system-edge");
    assert!(plan(&data, &order).is_err());
    // The line name carries no routing information. The new direct line
    // omits length, so its two regular activities use 600 km each.
    data["space-connection"]["替代 / : 直达"] = json!({"from":"nauvis","to":"aquilo"});
    near(cost(&plan(&data, &order).unwrap()), 24.48);
}
