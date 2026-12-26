//! Exercise the public assembly API from outside the host crate.
use ecs_app::{App, Slot, order::Node};
use metatorio_insights::{Findings, Inspector, PointViewV1};
use metatorio_shell::{
    activities::loaders,
    app::{AppState, activity_loaders},
    extensions::Extensions,
};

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
    let bundled = Extensions::bundled().unwrap();
    let catalog = |extensions: &Extensions| {
        extensions
            .loaders
            .descriptors()
            .into_iter()
            .find(|d| d.is_default)
            .unwrap()
    };
    assert!(catalog(&custom).example.is_none());
    assert!(custom.loaders.startup_example().is_none());
    assert_eq!(
        catalog(&bundled).example.unwrap().document,
        include_str!("../../../example/extensions/ore-washing/washing.json")
    );
    assert_eq!(bundled.loaders.startup_example().unwrap().0, "foundry");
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
    let bundled = AppState::default();
    let ids = |state| {
        activity_loaders(state)
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&first), ["catalog"]);
    assert_eq!(ids(&bundled), ["catalog", "foundry"]);
    assert_eq!(ids(&first), ["catalog"]);
}
