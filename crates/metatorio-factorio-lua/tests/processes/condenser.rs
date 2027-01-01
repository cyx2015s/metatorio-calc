//! Only the order supplies the inlet temperature and the two pipe segments.
//! The shared prototype catalog has neither a line nor a 337/338 °C grade.
use super::{DualVar, ResourceId, import, install, near, reopen, select_providers};
use metatorio_factorio_catalog::processes::{Connection, Location, Resource};
use metatorio_factorio_engine::PlanMethod;
use metatorio_factorio_model::{Diagnostic, ExternalInputId, FactoryId, ProjectId, TargetId};
use metatorio_factorio_project::{
    AppMessage, ExternalInputAction, ScopeAction, SettingAction, TargetAction,
    settings::fields::Connections,
};
use metatorio_games::Preference;
use metatorio_runtime::{Runtime, ScopedSolution, factorio::Project};
use metatorio_solver::FailureReason;
use std::path::Path;

const DATA: &str = include_str!("../../../../example/extensions/condenser/dump.json");
const ORDER: &str = include_str!("../../../../example/extensions/condenser/sample.metatorio");
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn key(id: &str) -> ResourceId {
    ResourceId::new("condenser", 1, id).unwrap()
}

fn station(id: &str) -> Location {
    Location::custom(key(id))
}

fn steam(site: &str, degrees: i32) -> Resource {
    Resource::new(
        station(site),
        DualVar::fluid("steam".into(), [degrees.into(); 2]),
    )
}

fn check_delivery(rt: &Runtime, solved: &ScopedSolution, degrees: i32, recovered: f64) {
    // The cheaper 500 °C supply at the receiving station is on a separate circuit.
    let [purchase] = solved.report.supplies.as_slice() else {
        panic!("{:?}", solved.report.supplies)
    };
    assert_eq!(purchase.resource, steam("A", degrees));
    near(purchase.amount, 1.);
    near(purchase.cost, 2.);
    let snapshot = rt.factory_snapshot(P, F).unwrap();
    let delivery = snapshot.delivery(solved).unwrap();
    let water = Resource::new(station("C"), DualVar::fluid("water".into(), [15.into(); 2]));
    let heat = Resource::new(station("C"), DualVar::resource(key("recovered")));
    // Check both sides of the zero-net intermediate stock. A cooling
    // transfer's built-in fluid heat cannot substitute for the Lua outlet.
    let expect = |host, outputs: &[(Resource, f64)]| {
        let inlet = steam(host, degrees);
        let activity = delivery
            .activities
            .iter()
            .find(|a| a.row.location == inlet.location && a.row.amount > 0.)
            .unwrap();
        near(activity.row.amount, 1.);
        let rate = |stock: &Resource| activity.ports.iter().find(|(r, _)| *r == stock).unwrap().1;
        near(rate(&inlet), -1.);
        for (stock, expected) in outputs {
            near(rate(stock), *expected);
        }
    };
    expect("A", &[(steam("B", degrees), 1.)]);
    expect("B", &[(steam("C", degrees), 1.)]);
    expect("C", &[(water, 1.), (heat, recovered)]);
}

fn infeasible(rt: &mut Runtime) {
    let revision = rt.state().revision();
    let error = Diagnostic::from(rt.auto_plan(P, F).unwrap_err());
    assert_eq!(error.reason, Some(FailureReason::Infeasible), "{error:?}");
    assert_eq!(rt.state().revision(), revision);
}

#[test]
fn directed_pipes_bind_the_supplied_grade_through_replanning_and_reopening() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/condenser/manifest.json");
    let mut games =
        select_providers(install(&manifest).unwrap(), "factorio/processes=condenser").unwrap();
    for planner in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(planner.into()))
            .unwrap();
        let mut rt = import(&games, DATA, ORDER);
        // Reverse only the second leg. Every station is still present.
        let pipe = |from, to| Connection {
            relation: key("pipe"),
            from: station(from),
            to: station(to),
        };
        rt.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<Connections>(vec![pipe("C", "B"), pipe("A", "B")]),
        })
        .unwrap();
        infeasible(&mut rt);
        rt.undo().unwrap();

        let solved = rt.auto_plan(P, F).unwrap();
        let plan = solved.report.plan.as_ref().unwrap();
        near(plan.objective, 7.);
        if planner == "physical" {
            assert_eq!(plan.method, PlanMethod::Enumerated);
        } else {
            assert!(matches!(plan.method, PlanMethod::ColumnGeneration { .. }));
        }
        check_delivery(&rt, &solved, 338, 64_600.);
        let session = reopen(&games, &rt, P, DATA);
        let reopened = session.read::<Project>().unwrap().runtime();
        check_delivery(reopened, &reopened.solve(P, F).unwrap(), 338, 64_600.);

        // The purchase budget pays for one unit. A colder supplier cannot
        // deliver the original recovery target by buying more steam.
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
                input: ExternalInputId(5),
                resource: steam("A", 337),
            }),
        ))
        .unwrap();
        infeasible(&mut rt);
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::Target(TargetAction::SetAmount {
                target: TargetId(4),
                amount: 64_400.,
            }),
        ))
        .unwrap();
        let solved = rt.auto_plan(P, F).unwrap();
        check_delivery(&rt, &solved, 337, 64_400.);
    }
}
