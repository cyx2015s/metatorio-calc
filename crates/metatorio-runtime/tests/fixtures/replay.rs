use super::factorio;
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::{ProjectImport, settings::fields};
use metatorio_runtime::{Runtime, ScopedSolution};
fn external_dump(variable: &str) -> PrototypeStore {
    let path = std::env::var_os(variable)
        .unwrap_or_else(|| panic!("set {variable} to the Factorio data-raw dump"));
    let raw = std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {variable}: {e}"));
    metatorio_data::dump::parse(&raw)
        .unwrap_or_else(|e| panic!("invalid {variable}: {e}"))
        .store
}

fn planning_fixture(file: ProjectImport, store: PrototypeStore) -> (Runtime, ProjectId, FactoryId) {
    let doc = file.into_document().expect("expected a typed project file");
    let owner = doc.projects.first().expect("fixture needs a project");
    let project = owner.id;
    let factory = owner
        .factories()
        .next()
        .expect("fixture needs a factory")
        .id;
    let context_id = owner
        .context_id
        .clone()
        .expect("fixture must pin a context");
    let mut runtime = Runtime::from_document(doc).unwrap();
    runtime.install_context(context_id, store).unwrap();
    assert_eq!(
        *runtime
            .state()
            .read_scope(project, factory)
            .unwrap()
            .setting::<fields::Solver>()
            .unwrap(),
        metatorio_solver::LpSolver::Highs,
        "check the solver in both project settings and factory overrides"
    );
    (runtime, project, factory)
}

fn legendary_biter_egg_runtime() -> (Runtime, ProjectId, FactoryId) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/legendary-biter-egg.json");
    planning_fixture(
        ProjectImport::read(&path).unwrap(),
        factorio::VANILLA.clone(),
    )
}

/// Reopen the saved factory without any of the planning session's caches.
fn plan_and_reopen(mut runtime: Runtime, project: ProjectId, factory: FactoryId) -> ScopedSolution {
    let planned = runtime.auto_plan(project, factory).expect("auto plan");
    assert_eq!(planned.report.solver, metatorio_solver::LpSolver::Highs);
    let SolveStatus::Solved { cost, .. } = planned.status else {
        panic!("plan did not solve: {:?}", planned.status);
    };
    let saved = runtime.document_for_save(project).unwrap();
    let json = serde_json::to_string(&saved).unwrap();
    let (reopened, p, f) = planning_fixture(
        ProjectImport::parse(&json).unwrap(),
        runtime.context_arc(project).unwrap().as_ref().clone(),
    );
    assert_eq!((p, f), (project, factory));
    assert!(reopened.state().read_scope(p, f).unwrap().strict_source());
    let verified = reopened.solve(p, f).expect("solve saved plan");
    let SolveStatus::Solved { cost: actual, .. } = verified.status else {
        panic!("saved plan failed to solve: {:?}", verified.status);
    };
    assert!(cost.is_finite() && actual.is_finite());
    assert!(
        (actual - cost).abs() <= 1e-5 * cost.abs().max(1.0),
        "planned {cost}, saved {actual}"
    );
    verified
}

/// 固定机制与重新规划后保存的工程都必须按目标品质交付传说虫卵。
#[test]
#[ignore = "release planning and replay of the legendary biter egg project"]
fn legendary_biter_egg_document_and_saved_plan_meet_the_target() {
    let (runtime, project, factory) = legendary_biter_egg_runtime();
    let direct = runtime.solve(project, factory).unwrap();
    let planned = plan_and_reopen(runtime, project, factory);
    let egg = DualVar::item(IdWithQuality::new("biter-egg", "legendary"));
    for result in [direct, planned] {
        let SolveStatus::Solved { flows, .. } = &result.status else {
            panic!("legendary biter eggs must be solvable: {:?}", result.status);
        };
        let supplied = flows
            .iter()
            .filter(|row| row.resource.flow == egg)
            .map(|row| row.amount)
            .sum::<f64>();
        assert!(
            supplied.is_finite() && supplied >= 1.0 - 1e-7,
            "legendary eggs/s: {supplied}"
        );
    }
}

#[test]
#[ignore = "set AUTOPLAN_FIXTURE and AUTOPLAN_DUMP to a saved HiGHS project and its context"]
fn autoplan_writeback_fixture_solves() {
    let path =
        std::env::var_os("AUTOPLAN_FIXTURE").expect("set AUTOPLAN_FIXTURE to the project path");
    let file = ProjectImport::read(std::path::Path::new(&path)).expect("read AUTOPLAN_FIXTURE");
    let (runtime, project, factory) = planning_fixture(file, external_dump("AUTOPLAN_DUMP"));
    plan_and_reopen(runtime, project, factory);
}
