//! The example is a downstream SDK user, built against public types only.
#[path = "../examples/workshop/community.rs"]
mod community;

use community::Recommend;
use ecs_app::App;
use metatorio_activity_io::{
    Evaluation, Mode, NativeExport, NativeProgram, Outcome,
    loaders::{self, DEFAULT_ID, Loaders},
    project::{self, ActivityCompatibility},
};
use metatorio_foundry::{
    LOADER_ID, Project,
    game::{self, EQUIPMENT, Export},
};
use metatorio_games::{Capability, Games, Preference, Provider};
use metatorio_solver::LpSolver;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const ORDER: &str = include_str!("../fixtures/brass-oriented.json");

fn games() -> Games {
    App::new()
        .add(community::install)
        .add(game::install)
        .try_finish(Games::assemble)
        .unwrap()
}

fn loaders(games: &Games) -> Loaders {
    App::new()
        .add(loaders::install)
        .try_finish(|slots| {
            games.bind_adapters(slots)?;
            Loaders::assemble(slots)
        })
        .unwrap()
}

fn ready(output: NativeExport) -> Value {
    let NativeExport::Ready { json, .. } = output else {
        panic!("expected native export");
    };
    serde_json::from_str(&json).unwrap()
}

#[test]
fn a_custom_host_can_install_only_the_contract_and_its_own_exporter() {
    let unbound = App::new()
        .add(game::contracts)
        .try_finish(Games::assemble)
        .unwrap();
    assert!(unbound.select::<Export>(None).is_err());
    let mut alternate = App::new();
    alternate.provide::<Provider>(
        Provider::new::<Export>(
            "cost",
            "Current cost",
            "The continuous optimum",
            Arc::new(|solution| NativeExport::json("Cost", vec![], &solution.plan().cost)),
        )
        .preferred(),
    );
    let games = alternate.try_finish(|slots| unbound.extend(slots)).unwrap();
    assert!(games.select::<Export>(Some(EQUIPMENT)).is_err());
    let report = loaders(&games)
        .evaluate_with_export(LOADER_ID, ORDER.into(), Mode::Full(None), true)
        .unwrap();
    let Some(NativeExport::Ready { json, .. }) = report.export() else {
        panic!("unbound export")
    };
    assert!((json.parse::<f64>().unwrap() - 625.).abs() < 1e-5);
}

#[test]
fn downstream_service_borrows_real_machines_even_before_feasibility_is_known() {
    let base = App::new()
        .add(game::install)
        .try_finish(Games::assemble)
        .unwrap();
    let games = App::new()
        .add(community::install)
        .try_finish(|slots| base.extend(slots))
        .unwrap();
    assert!(base.select::<Recommend>(Some("fast")).is_err());
    assert!(games.select::<Recommend>(None).is_err());
    let mut project: Project = serde_json::from_str(ORDER).unwrap();
    project.target_per_second = 100_000.;
    for (provider, index) in [("fast", 2), ("compact", 1)] {
        let lookup = games.select::<Recommend>(Some(provider)).unwrap();
        let machine = (lookup.provider)(&project).unwrap();
        assert!(std::ptr::eq(machine, &project.machines[index]));
        assert_ne!(machine.id, "cold"); // speed 10, wrong heat mode
    }
    assert!(matches!(
        project.compile().unwrap().solve(LpSolver::default()),
        Err(metatorio_solver::Error::Infeasible)
    ));
}

#[test]
fn two_exporters_share_one_checked_solution_and_cannot_relabel_it() {
    let games = games();
    let project: Project = serde_json::from_str(ORDER).unwrap();
    let compiled = project.compile().unwrap();
    let plan = compiled.program().solve(LpSolver::default()).unwrap();
    assert!((plan.cost - 625.).abs() < 1e-5);
    let stock = games.select::<Export>(None).unwrap();
    let reserve = games.select::<Export>(Some("reserve")).unwrap();
    assert_eq!(stock.id(), EQUIPMENT); // installed after the external implementation
    let manifest = ready(compiled.export_with(&plan, stock.provider));
    assert_eq!(manifest["equipment"][0]["layout"]["orientation"], "north");
    let ledger = ready(compiled.export_with(&plan, reserve.provider));
    assert_eq!(ledger[0]["network"], "mill");
    assert!(ledger[0]["free_su"].as_f64().unwrap().abs() < 1e-5);
    assert_eq!(ledger[1]["network"], "aux");
    assert!((ledger[1]["free_su"].as_f64().unwrap() - 5000.).abs() < 1e-5);

    // Equal mathematical revision, different geometry. Neither native
    // provider may receive the other program's solution.
    let turned: Project = serde_json::from_str(&ORDER.replace("\"north\"", "\"south\"")).unwrap();
    let other = turned.compile().unwrap();
    for exporter in [stock, reserve] {
        assert!(matches!(
            other.export_with(&plan, exporter.provider),
            NativeExport::Unavailable { .. }
        ));
    }
}

#[test]
fn only_explicit_successful_exports_call_the_selected_implementation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut app = App::new().add(game::install);
    app.provide::<Provider>(Provider::new::<Export>(
        "counter",
        "Counter",
        "Count completed exports",
        Arc::new(move |solution| {
            counter.fetch_add(1, Ordering::Relaxed);
            assert_eq!(solution.project().machines[3].id, "cold");
            NativeExport::json("Counter", vec![], &solution.plan().cost)
        }),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            LOADER_ID,
            Export::ID,
            Preference::Provider("counter".into()),
        )
        .unwrap();
    let client = loaders(&games);
    games
        .set_preference(LOADER_ID, Export::ID, Preference::Disabled)
        .unwrap();

    let preview = client
        .evaluate_with_export(LOADER_ID, ORDER.into(), Mode::Preview, false)
        .unwrap();
    let reviewed = Some(preview.revision());
    let archive = project::pack(&client, LOADER_ID, ORDER, reviewed).unwrap();
    let _ = client
        .compile(LOADER_ID, ORDER.into(), reviewed, true)
        .unwrap();
    let compiled_only = client
        .evaluate(LOADER_ID, ORDER.into(), Mode::Full(None), true)
        .unwrap();
    assert!(compiled_only.export().is_none());
    let solve =
        |s: &str, allow| client.evaluate_with_export(LOADER_ID, s.into(), Mode::Full(None), allow);
    assert_eq!(
        solve(ORDER, false).unwrap_err().code,
        "approximation-not-authorized"
    );
    let changed = ORDER.replace("target_per_second\": 100", "target_per_second\": 100000");
    let request = Evaluation::new(Mode::Full(None))
        .allow_approximate(true)
        .export(true)
        .expect_revision(reviewed);
    assert_eq!(
        client
            .run(LOADER_ID, changed.clone(), request)
            .unwrap_err()
            .code,
        "stale-preview"
    );
    assert_eq!(solve(&changed, true).unwrap_err().code, "infeasible");
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let result = solve(ORDER, true).unwrap();
    assert!(
        matches!(result.export(), Some(NativeExport::Ready { title, .. }) if title == "Counter")
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    // Provider preference is local to the host, never a document setting.
    let disabled = loaders(&games);
    let live = project::read(&archive, Some(&disabled)).unwrap();
    assert_eq!(live.state, ActivityCompatibility::Matching);
    assert_eq!(live.source, ORDER);
    let result = disabled
        .evaluate_with_export(LOADER_ID, live.source, Mode::Full(None), true)
        .unwrap();
    assert!(
        matches!(result.export(), Some(NativeExport::Unavailable { reason }) if reason.contains("禁用"))
    );
    assert!(
        matches!(result.outcome(), Outcome::Solved { cost, .. } if (*cost - 625.).abs() < 1e-5)
    );
    let portable = Loaders::portable();
    let replay = project::read(&archive, Some(&portable)).unwrap();
    assert_eq!(replay.state, ActivityCompatibility::Missing);
    let result = portable
        .evaluate_with_export(DEFAULT_ID, replay.catalog, Mode::Full(None), true)
        .unwrap();
    assert!(result.export().is_none());
    assert_eq!(result.revision(), preview.revision());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[path = "games/candidates.rs"]
mod candidates;

#[path = "games/editor.rs"]
mod editor;

#[cfg(feature = "highs")]
#[path = "games/pricing.rs"]
mod pricing;

#[cfg(feature = "highs")]
#[path = "games/dispatch.rs"]
mod dispatch;

#[cfg(feature = "workshop-lua")]
#[path = "games/reviews.rs"]
mod reviews;

#[test]
fn an_independent_command_is_callable_through_the_same_open_document() {
    let mut games = games();
    let input = metatorio_games::Source {
        document: ORDER,
        data: None,
    };
    let session = games.open(LOADER_ID, input, "{}").unwrap();
    let source = session.read::<game::Document>().unwrap().project();
    assert_eq!(source.machines.len(), 4);
    assert!(
        session
            .run(None, None, "{}")
            .unwrap_err()
            .contains("approximation-not-authorized")
    );
    let yes = r#"{"allow_approximate":true}"#;
    let full = session.run(None, None, yes).unwrap();
    assert!((full.result["answer"]["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
    assert_eq!(full.result["model"]["fidelity"], "approximate");
    let fast = session.run(Some("recommend"), Some("fast"), "{}").unwrap();
    assert_eq!(fast.result["id"], source.machines[2].id);
    games
        .set_preference(LOADER_ID, "recommend", Preference::Disabled)
        .unwrap();
    let next = games.open(LOADER_ID, input, "{}").unwrap();
    assert!(next.run(Some("recommend"), Some("fast"), "{}").is_err());
    assert_eq!(
        session
            .run(Some("recommend"), Some("fast"), "{}")
            .unwrap()
            .result,
        fast.result
    );
    #[cfg(feature = "highs")]
    {
        let chosen = session.run(Some("pricing"), Some("best"), yes).unwrap();
        assert_eq!(chosen.provider.as_deref(), Some("best"));
        assert!(
            chosen.result["answer"]["column_generation"]
                .as_bool()
                .unwrap()
        );
        assert!((chosen.result["answer"]["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
    }
}
