//! Exercise the public assembly API from outside the host crate.
use ecs_app::{App, Slot, order::Node};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, PointViewV1};
use metatorio_shell::{
    activities::loaders,
    app::{AppState, activity_loaders},
    extensions::Extensions,
};

// Compile the same single-file plugin a third-party host copies. Keep the
// archive fixture here so the standalone example needs no repository assets.
#[cfg(test)]
#[path = "../../metatorio-activity-io/examples/weaving.rs"]
mod weaving;

#[test]
fn installed_weaving_edits_the_shipped_order_and_replays_without_the_plugin() {
    use metatorio_shell::activities::{
        Evaluation, Mode,
        editor::Change,
        project::{self, ActivityCompatibility},
    };

    let app = App::new().add(loaders::install).add(weaving::install);
    let host = AppState::with_extensions(Extensions::assemble(app).unwrap());
    let installed = host.activity_providers().unwrap();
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

struct Check;
impl Inspector for Check {
    fn inspect(&self, _: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        Ok(None)
    }
}

fn check(id: &'static str) -> Node<Box<dyn Inspector>> {
    Node::new(id, Box::new(Check))
}

#[test]
fn only_the_bundled_host_chooses_a_catalog_example_and_startup_document() {
    let custom = Extensions::assemble(App::new().add(loaders::install)).unwrap();
    let bundled = metatorio_bundle::BUNDLED.install().unwrap();
    let catalog = |extensions: &Extensions| {
        extensions
            .loaders()
            .descriptors()
            .into_iter()
            .find(|d| d.is_default)
            .unwrap()
    };
    assert!(catalog(&custom).example.is_none());
    assert!(custom.loaders().startup_example().is_none());
    assert_eq!(
        catalog(&bundled).example.unwrap().document,
        include_str!("../../../example/extensions/ore-washing/washing.json")
    );
    assert_eq!(bundled.loaders().startup_example().unwrap().0, "foundry");
}

#[test]
fn failed_assembly_returns_the_slot_and_broken_dependency() {
    for (nodes, why) in [
        (vec![check("a"), check("a")], "duplicate"),
        (vec![check("a").requires("b")], "missing"),
        (vec![check("a").after("b"), check("b").after("a")], "cyclic"),
    ] {
        let mut app = App::new().add(loaders::install);
        for node in nodes {
            app.provide::<dyn Inspector>(node);
        }
        let error = Extensions::assemble(app).err().unwrap();
        assert!(
            error.contains("Inspector") && error.contains(why) && error.contains("a"),
            "{error}"
        );
    }
    for id in ["", "bad id", "bad\0id"] {
        let mut app = App::new().add(loaders::install);
        app.provide::<dyn Inspector>(check(id));
        assert!(Extensions::assemble(app).is_err());
    }
}

#[test]
fn a_provider_for_an_uninstalled_extension_point_is_a_configuration_error() {
    struct Orphan;
    impl Slot for Orphan {
        type Item = i32;
    }
    let mut app = App::new().add(loaders::install);
    app.provide::<Orphan>(42);
    let error = Extensions::assemble(app).err().unwrap();
    assert!(error.contains("Orphan"), "{error}");
}

#[test]
fn independent_hosts_may_reuse_an_id_in_unrelated_slots() {
    let app = App::new().add(loaders::install).add(|app: &mut App| {
        app.provide::<dyn Inspector>(check("catalog"));
    });
    let first = AppState::with_extensions(Extensions::assemble(app).unwrap());
    // Fix the two registries under comparison, independent of any extra
    // Rust or Lua loaders installed in this build by the downstream host.
    let app = App::new()
        .add(loaders::install)
        .add(metatorio_foundry::install);
    let second = AppState::with_extensions(Extensions::assemble(app).unwrap());
    let ids = |state| {
        activity_loaders(state)
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&first), ["catalog"]);
    assert_eq!(ids(&second), ["catalog", "foundry"]);
    assert_eq!(ids(&first), ["catalog"]);
}
