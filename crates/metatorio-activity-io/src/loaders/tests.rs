use super::*;
use crate::{Fidelity, Outcome};

fn loader() -> Loader {
    Loader::new("Catalog", "Read a catalog", parse_catalog)
}

fn editor() -> Editor {
    Editor::new(|input, fields| {
        let mut doc = parse_catalog(input)?;
        fields.number(
            "cost",
            "Mining cost",
            "credits/t",
            &mut doc.activities[0].cost,
        )?;
        Ok(doc)
    })
}

#[test]
fn adapters_follow_native_order_and_keep_their_own_metadata_and_editor() {
    let mut app = App::new();
    {
        let id = format!("mill.{}", 2);
        let example = include_str!("../../../../example/extensions/ore-washing/washing.json")
            .replace("ore-washing", &id);
        let decoder = Loader::new(format!("Site {id}"), format!("Model {id}"), |text| {
            let mut doc = parse_catalog(text)?;
            doc.model.fidelity = Fidelity::Approximate;
            Ok(doc)
        })
        .with_example(format!("Example {id}"), &example);
        app.provide::<Adapter>(Adapter::new(&id, decoder).with_editor(editor()));
    }
    app.provide::<Loaders>(Node::new("first", loader()).before(DEFAULT_ID));
    app.provide::<Editor>(Node::new("mill.1", editor()));
    app.provide::<Adapter>(Adapter::new("mill.1", loader()));
    let registry = app
        .add(crate::tests::washing_example)
        .try_finish(Loaders::assemble)
        .unwrap();
    let worker = registry.clone();
    assert!(Arc::ptr_eq(&registry.providers, &worker.providers));
    assert_eq!(worker.startup_example().unwrap().0, DEFAULT_ID);
    let opted_in = worker.clone().with_startup_example("mill.2").unwrap();
    assert_eq!(opted_in.startup_example().unwrap().0, "mill.2");
    assert_eq!(worker.startup_example().unwrap().0, DEFAULT_ID);
    assert!(worker.clone().with_startup_example("mill.1").is_err());
    assert!(worker.clone().with_startup_example("missing").is_err());
    let list = registry.descriptors();
    assert_eq!(
        list.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["first", DEFAULT_ID, "mill.2", "mill.1"]
    );
    assert!(list[1].is_default && !list[2].is_default);
    assert!(list[2].editable && list[3].editable);
    assert_eq!(list[2].label, "Site mill.2");
    assert_eq!(list[2].description, "Model mill.2");
    let example = list[2].example.as_ref().unwrap();
    assert_eq!(example.label, "Example mill.2");
    let updated = worker
        .configure(
            &list[2].id,
            example.document.clone(),
            vec![Change {
                id: "cost".into(),
                value: "7".into(),
            }],
        )
        .unwrap();
    let preview = updated.preview.unwrap();
    assert_eq!(preview.model().id, "mill.2");
    assert_eq!(preview.model().fidelity, Fidelity::Approximate);
    let Outcome::Preview { activities, .. } = preview.outcome() else {
        panic!("expected preview")
    };
    assert_eq!(activities[0].cost, 7.);
    let failure = worker
        .evaluate("mill.2", updated.document.unwrap(), Mode::Full(None), false)
        .unwrap_err();
    assert_eq!(failure.code, "approximation-not-authorized");
}

#[test]
fn runtime_providers_cannot_replace_the_default_or_shadow_other_providers() {
    let mut substituted = App::new();
    substituted.provide::<Loaders>(Node::new(
        DEFAULT_ID,
        loader().with_revision(&["catalog/1"]),
    ));
    assert!(substituted.try_finish(Loaders::assemble).is_err());
    let mut no_native = App::new();
    no_native.provide::<Adapter>(Adapter::new(DEFAULT_ID, loader()));
    assert!(no_native.try_finish(Loaders::assemble).is_err());

    for bad in [
        Adapter::new(DEFAULT_ID, loader()),
        Adapter::new("site", loader()),
        Adapter::new("bad id", loader()),
        Adapter::new("bad", Loader::new(" ", "Description", parse_catalog)),
        Adapter::new("bad", loader().with_example("Empty", " ")),
        Adapter::new("bad", loader())
            .with_editor(editor())
            .with_editor(editor()),
    ] {
        let mut app = App::new().add(install);
        app.provide::<Adapter>(Adapter::new("site", loader()));
        app.provide::<Adapter>(bad);
        assert!(app.try_finish(Loaders::assemble).is_err());
    }
    let mut conflict = App::new().add(install);
    conflict.provide::<Adapter>(Adapter::new("shared", loader()).with_editor(editor()));
    conflict.provide::<Editor>(Node::new("shared", editor()));
    let reason = conflict.try_finish(Loaders::assemble).err().unwrap();
    assert!(reason.contains("shared") && reason.contains("编辑器"));
}

#[test]
fn approval_is_bound_to_all_compiled_columns_before_solve_or_export() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let change = Arc::new(AtomicUsize::new(0));
    let emitted = Arc::new(AtomicUsize::new(0));
    let active = change.clone();
    let exports = emitted.clone();
    // The file, loader and public model name all remain unchanged. An adapter
    // may consult an external table which changes between the two commands.
    let provider = Loader::native("Live", "Native model", move |_, request| {
        let mut catalog = parse_catalog(
            r#"{
            "version":1, "model":{"id":"live","cost_unit":"c","fidelity":"approximate","assumptions":["steady state"]},
            "rows":[{"id":"need","unit":"item/s","bound":{"equal":1}}],
            "activities":[
                {"id":"chosen","unit":"machine","cost":1,"terms":[{"row":"need","rate":1}]},
                {"id":"idle","unit":"machine","cost":10,"terms":[{"row":"need","rate":1}]}]
        }"#,
        )?;
        match active.load(SeqCst) {
            0 => {}
            1 => catalog.model.assumptions[0] = "ignores delays".into(),
            2 => catalog.activities[1].cost = 11.,
            3 => catalog.activities[1].terms[0].rate = 0.5,
            4 => catalog.rows[0].unit = "item/min".into(),
            5 => catalog.rows[0].bound = crate::Row::AtLeast(1.),
            6 => catalog.rows[0].bound = crate::Row::Equal(2.),
            7 => catalog.activities[1].id = "another".into(),
            8 => catalog.activities[1].unit = "pair".into(),
            _ => unreachable!(),
        }
        request.catalog_with_export(catalog, |_| {
            exports.fetch_add(1, SeqCst);
            None
        })
    });
    let mut app = App::new().add(install);
    app.provide::<Adapter>(Adapter::new("live", provider));
    let readers = app.try_finish(Loaders::assemble).unwrap();
    let report = readers
        .evaluate("live", "{}".into(), Mode::Preview, false)
        .unwrap();
    let revision = report.revision();
    let run = |mode| {
        readers.run(
            "live",
            "{}".into(),
            Evaluation::new(mode)
                .allow_approximate(true)
                .export(true)
                .expect_revision(Some(revision)),
        )
    };
    let compile = |allow| readers.compile("live", "{}".into(), Some(revision), allow);
    assert_eq!(
        compile(false).unwrap_err().code,
        "approximation-not-authorized"
    );
    let compiled = compile(true).unwrap();
    assert_eq!(compiled.revision(), revision);
    assert_eq!(compiled.program().activities().len(), 2);
    assert_eq!(compiled.row_unit("need"), Some("item/s"));
    assert_eq!(compiled.activity_unit("idle"), Some("machine"));
    assert_eq!(compiled.activity_unit("missing"), None);
    assert_eq!(
        compiled
            .program()
            .activities()
            .nth(1)
            .unwrap()
            .indexed_terms(),
        &[(0, 1.)]
    );
    for i in 1..=8 {
        change.store(i, SeqCst);
        assert_eq!(compile(true).unwrap_err().code, "stale-preview");
        for mode in [Mode::Preview, Mode::Full(None), Mode::ColumnGeneration] {
            assert_eq!(run(mode).unwrap_err().code, "stale-preview", "change {i}");
        }
    }
    assert_eq!(emitted.load(SeqCst), 0);
    change.store(0, SeqCst);
    assert_eq!(run(Mode::Preview).unwrap().revision(), revision);
    if metatorio_solver::LpSolver::default().is_available() {
        assert_eq!(run(Mode::Full(None)).unwrap().revision(), revision);
        assert_eq!(emitted.load(SeqCst), 1);
    }
}
