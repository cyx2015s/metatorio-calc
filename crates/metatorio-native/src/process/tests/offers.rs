use super::*;
use serde_json::{Value, json};

const ID: &str = "etching-lab";

fn open(ctx: &Context, offers: Value) -> ProcessPanel {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/etching-lab/adapter.json");
    let loaders = metatorio_bundle::BUNDLED
        .with_lua([path])
        .unwrap()
        .into_loaders();
    let mut panel = ProcessPanel::from_providers(Ok(loaders));
    finish(&mut panel, ctx);
    let example = panel
        .providers
        .iter()
        .find(|p| p.id == ID)
        .unwrap()
        .example
        .as_ref()
        .unwrap();
    let mut source: Value = serde_json::from_str(&example.document).unwrap();
    source["Fe/Cl"]["offers"] = offers;
    panel.open(ID, source.to_string());
    finish(&mut panel, ctx);
    assert!(panel.error.is_none(), "{:?}", panel.error);
    assert_eq!(panel.ready().unwrap().loader, ID);
    panel
}

fn solve(panel: &mut ProcessPanel, ctx: &Context, cost: f64) {
    if LpSolver::default().is_available() {
        click(panel, ctx, "开始求解");
        finish(panel, ctx);
        assert!((solved_cost(panel) - cost).abs() < 1e-6);
        assert_eq!(
            panel.solution.as_ref().unwrap().revision(),
            panel.ready().unwrap().preview.revision()
        );
    }
}

#[test]
fn lua_supplier_field_uses_escaped_identity_through_edit_solve_and_undo() {
    let ctx = Context::default();
    let mut panel = open(&ctx, json!({"a/b~c": 0.5, "a~1b~0c": 3}));
    let doc = panel.ready().unwrap();
    assert!(doc.form_warning.is_none());
    assert!(
        doc.form
            .fields
            .iter()
            .any(|f| f.id == "/Fe~1Cl/offers/a~1b~0c" && f.value == "0.5")
    );
    let revision = doc.preview.revision().to_owned();
    solve(&mut panel, &ctx, 51.);

    click(&mut panel, &ctx, "0.5");
    events(
        &mut panel,
        &ctx,
        vec![command(egui::Key::A), Event::Paste("1".into())],
    );
    click(&mut panel, &ctx, "应用并预览");
    finish(&mut panel, &ctx);
    assert!(panel.solution.is_none() && panel.error.is_none());
    let doc = panel.ready().unwrap();
    assert_ne!(doc.preview.revision(), revision);
    let source: Value = serde_json::from_str(&doc.text).unwrap();
    let offers = &source["Fe/Cl"]["offers"];
    assert_eq!(offers.as_object().unwrap().len(), 2);
    assert_eq!(offers["a/b~c"].as_f64(), Some(1.));
    assert_eq!(offers["a~1b~0c"], 3);
    solve(&mut panel, &ctx, 53.);

    click(&mut panel, &ctx, "撤销");
    finish(&mut panel, &ctx);
    assert!(panel.solution.is_none());
    assert_eq!(panel.ready().unwrap().preview.revision(), revision);
}

#[test]
fn valid_offer_with_command_separator_remains_solvable_in_native_project() {
    let ctx = Context::default();
    let mut panel = open(&ctx, json!({"A=B": 0.5}));
    let doc = panel.ready().unwrap();
    assert!(doc.form.fields.is_empty());
    assert!(doc.form_warning.as_deref().unwrap().contains("A=B"));
    let source = doc.text.clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("offers.mactivity");
    panel.save_project_as(path.clone());
    finish(&mut panel, &ctx);
    assert!(!panel.unsaved());
    panel.open_project_file(path);
    finish(&mut panel, &ctx);
    click(&mut panel, &ctx, "恢复原生工程");
    finish(&mut panel, &ctx);
    assert_eq!(panel.ready().unwrap().text, source);
    assert_eq!(panel.ready().unwrap().loader, ID);
    assert!(!panel.unsaved());
    solve(&mut panel, &ctx, 51.);
    assert!(frame(&mut panel, &ctx).shapes.iter().any(|s| {
        matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "参数只读，可继续试算")
    }));
}

#[test]
fn only_optional_form_read_errors_can_be_downgraded() {
    use ecs_app::{App, order::Node};
    use metatorio_factorio_host::activities::{Failure, editor::Editor, loaders};
    for code in ["cancelled", "editor-limit"] {
        let mut app = App::new().add(loaders::install);
        app.provide::<Editor>(Node::new(
            loaders::DEFAULT_ID,
            Editor::new(move |_, _| Err::<(), _>(Failure::new(code, "editor unavailable"))),
        ));
        let loaders = app.try_finish(Loaders::assemble).unwrap();
        let read = |edits, expected| {
            Document::read(
                &loaders,
                loaders::DEFAULT_ID.into(),
                true,
                Arc::new(WASHING.into()),
                edits,
                expected,
            )
        };
        assert!(
            read(vec![], Some("stale"))
                .err()
                .unwrap()
                .contains("stale-preview")
        );
        assert!(
            read(
                vec![Change {
                    id: "x".into(),
                    value: "1".into()
                }],
                None
            )
            .err()
            .unwrap()
            .contains(code)
        );
        let loaded = read(vec![], None);
        if code == "cancelled" {
            assert!(loaded.err().unwrap().contains(code));
        } else {
            assert!(loaded.unwrap().form_warning.unwrap().contains(code));
        }
    }
}
