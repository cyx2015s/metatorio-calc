//! Replace the installed route provider. The order has no selected modes,
//! no launch capacity for sale, and two physically different rocket grades.
use super::{import, install, script, select_providers};
use metatorio_games::{Preference, Source};
use metatorio_runtime::{
    FactoryId, ProjectId, Runtime, ScopedSolution, SolveStatus,
    factorio::{
        Project,
        processes::{DualVar, Location, Resource},
    },
    solve::PlanMethod,
};
use serde_json::{Value, json};
use std::path::Path;

const DATA: &str = include_str!("../../../../example/extensions/parcel/dump.json");
const ORDER: &str = include_str!("../../../../example/extensions/parcel/sample.metatorio");
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

fn delivered(rt: &Runtime, result: &ScopedSolution, provider: &str) {
    // One 1500 g crate cannot use three cheap 500 g rockets. It needs
    // 1500/2000 * 8 = 6 parts. Each consumes one plate and one machine.
    let SolveStatus::Solved { cost, .. } = &result.status else {
        panic!("{:?}", result.status)
    };
    near(*cost, 6. * 2. + 1.5 * 2. + 10. / 10. + 100. / 100.);
    near(result.report.budgets[0].value, 6.);
    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    let solution = snapshot.delivery(result).unwrap();
    let stock = |location| Resource::new(location, DualVar::item("crate".into()));
    let orbit = stock(Location::space());
    for (planet, sign) in [("nauvis", -1.), ("gleba", 1.)] {
        let host = Location::planet(planet);
        let leg = solution
            .activities
            .iter()
            .find(|a| {
                a.definition.location() == Some(&host)
                    && a.definition
                        .components()
                        .process
                        .is_some_and(|p| p.provider == provider)
            })
            .unwrap();
        let c = leg.definition.components();
        assert_eq!(c.peer, orbit.location.as_ref());
        assert!(c.machine.is_none());
        near(leg.row.amount, 1.);
        let ground = stock(host);
        for (endpoint, rate) in [(&ground, sign), (&orbit, -sign)] {
            near(
                leg.ports.iter().find(|(r, _)| *r == endpoint).unwrap().1,
                rate,
            );
        }
    }
}

#[test]
fn replacing_the_route_provider_keeps_lift_grades_prices_and_saved_choices() {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/parcel/manifest.json");
    let installed = install(&manifest).unwrap();
    for provider in ["orbital", "parcel"] {
        let mut games =
            select_providers(installed.clone(), &format!("factorio/processes={provider}")).unwrap();
        for planner in ["physical", "optimize"] {
            games
                .set_preference("factorio", "plan", Preference::Provider(planner.into()))
                .unwrap();
            let mut rt = import(&games, DATA, ORDER);
            let result = rt.auto_plan(P, F).unwrap();
            let plan = result.report.plan.as_ref().unwrap();
            near(plan.objective, 17.);
            if planner == "physical" {
                assert_eq!(plan.method, PlanMethod::Enumerated);
            } else {
                assert!(
                    matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
                    "{:?}",
                    plan.method
                );
            }
            delivered(&rt, &result, provider);
            let file = serde_json::to_string(&rt.document_for_save(P).unwrap()).unwrap();
            let session = games
                .open(
                    "factorio",
                    Source {
                        document: &file,
                        data: Some(DATA.as_bytes()),
                    },
                    "{}",
                )
                .unwrap();
            let reopened = session.read::<Project>().unwrap().runtime();
            delivered(reopened, &reopened.solve(P, F).unwrap(), provider);
        }
    }
}

#[test]
fn an_operation_and_a_same_site_route_use_no_machine_and_keep_channel_identity() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
        local api = ...
        local dock = {kind="planet", name="nauvis"}
        local lane = api.array{{axis={namespace="trial",revision=1,id="lane"},member="north"}}
        return api.array{
            {id="pack", title="Pack", required_site=dock, base_cost=2,
             ports=api.array{{kind="item",name="plate",rate=-1},
                             {kind="item",name="crate",rate=1,dimensions=lane}}},
            {id="clear", title="Clear", route={
                fixed={host=dock,peer=dock}, charges={fixed=4},
                input={["end"]="host",dimensions=lane}, output={["end"]="peer"}
            }}
        }
    "#;
    let games = install(&script(dir.path(), source)).unwrap();
    let mut games = select_providers(games, "factorio/processes=trial").unwrap();
    let mut order: Value = serde_json::from_str(ORDER).unwrap();
    let scope = &mut order["projects"][0]["scopes"][0];
    scope["targets"][0]["flow"]["location"]["name"] = json!("nauvis");
    scope["external_inputs"].as_array_mut().unwrap().remove(0);
    scope["budgets"][0]["max"] = json!(0);
    for planner in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(planner.into()))
            .unwrap();
        let mut rt = import(&games, DATA, &order.to_string());
        let result = rt.auto_plan(P, F).unwrap();
        near(result.report.plan.as_ref().unwrap().objective, 1. + 2. + 4.);
        near(result.report.budgets[0].value, 0.);
    }
}

#[test]
fn a_powered_loader_charges_per_piece_and_draws_coolant_per_machine() {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/processes/routes/manifest.json");
    let games = install(&manifest).unwrap();
    let mut games = select_providers(games, "factorio/processes=trial").unwrap();
    let mut data: Value = serde_json::from_str(DATA).unwrap();
    data["item"]["crate"]["weight"] = json!(600);
    data["container"]["loader"] = json!({"inventory_size":1,"collision_box":[[0,0],[1,1]]});
    data["fluid"]["coolant"] =
        json!({"default_temperature":15,"max_temperature":100,"heat_capacity":"1kJ"});
    let large = &mut data["rocket-silo"]["large"];
    large["lift_weight"] = json!(1000);
    large["rocket_parts_required"] = json!(3);

    let power = Resource::new(Location::planet("nauvis"), DualVar::electricity());
    let coolant = Resource::new(
        Location::planet("gleba"),
        DualVar::fluid("coolant".into(), [15.into(); 2]),
    );
    let mut order: Value = serde_json::from_str(ORDER).unwrap();
    let scope = &mut order["projects"][0]["scopes"][0];
    scope["targets"][0]["amount"] = json!(3);
    scope["targets"][0]["flow"]["location"] = json!(Location::space());
    scope["budgets"][0]["max"] = json!(7);
    scope["external_inputs"].as_array_mut().unwrap().extend([
        json!({"id":6,"flow":power,"penalty":0.1}),
        json!({"id":7,"flow":coolant,"penalty":3}),
    ]);

    for planner in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(planner.into()))
            .unwrap();
        let mut rt = import(&games, &data.to_string(), &order.to_string());
        let result = rt.auto_plan(P, F).unwrap();
        let plan = result.report.plan.as_ref().unwrap();
        if planner == "optimize" {
            assert!(
                matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
                "{:?}",
                plan.method
            );
        }
        // 600 g fits the 1000 g silo only. Its steady draw is 1800 g/s:
        // 5.4 parts and plates, one loader, plus 3 per-piece charges.
        let parts = 1.8 * 3.;
        let cost = parts * 2. + 1. + 4. + 3. * (1. + 0.6 * 2.) + 20. * 0.1 + 2. * 3.;
        near(plan.objective, cost);
        near(result.report.budgets[0].value, parts + 1.);
        let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
        let solution = snapshot.delivery(&result).unwrap();
        let loader = solution
            .activities
            .iter()
            .find(|a| {
                a.definition
                    .components()
                    .machine
                    .is_some_and(|m| m.id == "loader")
            })
            .unwrap();
        near(loader.row.amount, 1.);
        for (key, quantity) in [(&power, 20.), (&coolant, 2.)] {
            near(
                solution.settlement.get(key).unwrap().exchange.purchase,
                quantity,
            );
        }
    }
}

#[test]
fn only_the_fixed_byproduct_can_be_unlocked_by_transporting_an_available_item() {
    use metatorio_runtime::{AppMessage, SettingAction};

    let dir = tempfile::tempdir().unwrap();
    let source = r#"
        local api = ...
        local dock = {kind="planet",name="nauvis"}
        return api.array{{
            id="stamp", title="Stamp", watts=5, required_site=dock,
            ports=api.array{{kind="item",name="stamp",rate=1}},
            route={fixed={host=dock,peer={kind="space"}},
                   input={["end"]="host"}, output={["end"]="peer"}}
        }}
    "#;
    let games = install(&script(dir.path(), source)).unwrap();
    let mut data: Value = serde_json::from_str(DATA).unwrap();
    data["item"]["stamp"] = json!({"stack_size":100});
    let mut order: Value = serde_json::from_str(ORDER).unwrap();
    order["projects"][0]["settings"]["all_accessible"] = json!(false);
    let mut rt = import(&games, &data.to_string(), &order.to_string());
    // Prices in a factory are not proof of a project-wide crafting route.
    assert!(
        !rt.project_accessibility(P)
            .unwrap()
            .is_item_accessible("stamp")
    );
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::AddMilestone {
            node: DualVar::item("plate".into()).access_subject().unwrap(),
            unlocked: true,
        },
    })
    .unwrap();
    let reachable = rt.project_accessibility(P).unwrap();
    assert!(reachable.is_item_accessible("stamp"));
    assert!(!reachable.is_item_accessible("crate"));
}
