//! A third-party adapter can edit its own file and export the exact same
//! production problem for an installation without that adapter.
use ecs_app::App;
use metatorio_activity_io::loaders;

// Compile the same single-file plugin a third-party host copies. Keep the
// archive fixture here so the standalone example needs no repository assets.
#[path = "../examples/weaving.rs"]
mod weaving;

#[test]
fn installed_weaving_edits_the_shipped_order_and_replays_without_the_plugin() {
    use metatorio_activity_io::{
        Evaluation, Mode,
        editor::Change,
        project::{self, ActivityCompatibility},
    };

    let app = App::new().add(loaders::install).add(weaving::install);
    let readers = app.try_finish(loaders::Loaders::assemble).unwrap();
    let installed = &readers;
    let archive = include_str!("../../../example/extensions/weaving.mactivity");
    let order = project::read(archive, Some(installed)).unwrap();
    assert_eq!(order.state, ActivityCompatibility::Matching);
    assert_eq!(order.source, "ribbon 8");
    // A matching version declaration alone is not proof of the compiled rows.
    installed
        .run(
            &order.loader,
            order.source.clone(),
            Evaluation::new(Mode::Preview).expect_revision(Some(&order.revision)),
        )
        .unwrap();

    let edited = installed
        .configure(
            &order.loader,
            order.source,
            vec![Change {
                id: "length".into(),
                value: "2".into(),
            }],
        )
        .unwrap();
    let text = edited.document.unwrap();
    assert_eq!(text, "ribbon 2");
    let preview = edited.preview.unwrap();
    assert_ne!(preview.revision(), order.revision);
    let stale = project::pack(installed, &order.loader, &text, Some(&order.revision)).unwrap_err();
    assert_eq!(stale.code, "stale-preview");
    let package = project::pack(installed, &order.loader, &text, Some(preview.revision())).unwrap();

    let portable = loaders::Loaders::portable();
    let saved = project::read(&package, Some(&portable)).unwrap();
    assert_eq!(saved.state, ActivityCompatibility::Missing);
    assert_eq!(saved.source, text);
    assert_eq!(saved.revision, preview.revision());
    // Two metres use only the cheap loom. The fallback must retain both.
    let compiled = portable
        .compile(
            loaders::DEFAULT_ID,
            saved.catalog,
            Some(&saved.revision),
            false,
        )
        .unwrap();
    assert_eq!(compiled.program().activities().len(), 2);
    let solver = metatorio_solver::LpSolver::default();
    if solver.is_available() {
        let plan = compiled.program().solve(solver).unwrap();
        assert!((plan.cost - 2.).abs() < 1e-7);
        assert!((plan.amounts["local"] - 2.).abs() < 1e-7);
    }
}
