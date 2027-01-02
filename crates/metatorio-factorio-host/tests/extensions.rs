//! Exercise the public assembly API from outside the host crate.
use ecs_app::{App, Slot, order::Node};
use metatorio_extensions::Extensions;
use metatorio_runtime::analysis::inspection::{Findings, Inspector, PointViewV1};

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
fn failed_assembly_returns_the_slot_and_broken_dependency() {
    for (nodes, why) in [
        (vec![check("a"), check("a")], "duplicate"),
        (vec![check("a").requires("b")], "missing"),
        (vec![check("a").after("b"), check("b").after("a")], "cyclic"),
    ] {
        let mut app = App::new();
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
        let mut app = App::new();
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
    let mut app = App::new();
    app.provide::<Orphan>(42);
    let error = Extensions::assemble(app).err().unwrap();
    assert!(error.contains("Orphan"), "{error}");
}
