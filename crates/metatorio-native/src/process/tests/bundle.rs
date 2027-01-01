use super::*;
use metatorio_factorio_host::activities::{
    loaders::{self, Adapter, Loader},
    project::{pack, read},
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

fn visible(panel: &mut ProcessPanel, ctx: &Context, text: &str) -> bool {
    frame(panel, ctx)
        .shapes
        .iter()
        .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == text))
}

#[test]
fn text_adapter_controls_the_working_copy_history_and_package() {
    use metatorio_factorio_host::activities::{Failure, editor::Editor};

    fn power(text: &str) -> Result<f64, Failure> {
        text.strip_prefix("drive ")
            .and_then(|value| value.parse::<u16>().ok())
            .map(f64::from)
            .ok_or_else(|| Failure::invalid("expected drive <whole kW>"))
    }

    let loader = Loader::new("Drive", "Power limit", |text| {
        let mut catalog: serde_json::Value = serde_json::from_str(WASHING).unwrap();
        let drive = catalog["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["id"] == "drive")
            .unwrap();
        drive["bound"]["at-most"] = power(text)?.into();
        Ok(serde_json::from_str(&catalog.to_string()).unwrap())
    })
    .with_revision(&["drive/1"])
    .with_example("Limited power", "drive 9");
    let editor = Editor::with_writer(
        |text, fields| {
            let mut kw = power(text)?;
            fields.number("power", "Power", "kW", &mut kw)?;
            Ok(kw)
        },
        |value| Ok(format!("drive {value}")),
    );
    let mut app = ecs_app::App::new().add(loaders::install);
    app.provide::<Adapter>(Adapter::new("drive", loader).with_editor(editor));
    let providers = app
        .try_finish(Loaders::assemble)
        .unwrap()
        .with_startup_example("drive")
        .unwrap();
    let ctx = Context::default();
    let mut panel = ProcessPanel::from_providers(Ok(providers.clone()));
    finish(&mut panel, &ctx);
    assert!(panel.error.is_none(), "{:?}", panel.error);
    paste_source(&mut panel, &ctx, "drive 6");
    click(&mut panel, &ctx, "校验并载入");
    finish(&mut panel, &ctx);
    assert_eq!(panel.ready().unwrap().text.as_str(), "drive 6");
    click(&mut panel, &ctx, "6");
    events(
        &mut panel,
        &ctx,
        vec![command(egui::Key::A), Event::Paste("16".into())],
    );
    for (action, source, expected) in [
        ("应用并预览", "drive 16", 27.),
        ("撤销", "drive 6", 39.),
        ("重做", "drive 16", 27.),
    ] {
        click(&mut panel, &ctx, action);
        finish(&mut panel, &ctx);
        assert_eq!(panel.ready().unwrap().text.as_str(), source);
        if LpSolver::default().is_available() {
            panel.solve();
            finish(&mut panel, &ctx);
            assert!((solved_cost(&panel) - expected).abs() < 1e-8);
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.mactivity");
    panel.save_project_as(path.clone());
    finish(&mut panel, &ctx);
    let raw = fs::read_to_string(&path).unwrap();
    assert_eq!(read(&raw, None).unwrap().source, "drive 16");
    let mut reopened = ProcessPanel::from_providers(Ok(providers));
    finish(&mut reopened, &ctx);
    reopened.open_project_file(path);
    finish(&mut reopened, &ctx);
    click(&mut reopened, &ctx, "恢复原生工程");
    finish(&mut reopened, &ctx);
    let current = reopened.ready().unwrap();
    assert_eq!(current.loader, "drive");
    assert_eq!(current.text.as_str(), "drive 16");
    assert_eq!(current.form.draft[0], "16");
}

#[test]
fn a_compact_adapter_preserves_its_zero_byte_defaults() {
    use metatorio_factorio_host::activities::{Failure, editor::Editor};

    // A different source format for the same two looms. Omit the default
    // order entirely, without changing the contract of the weaving example.
    fn length(text: &str) -> Result<f64, Failure> {
        match text {
            "" => Ok(8.),
            "short" => Ok(7.),
            _ => Err(Failure::invalid("unknown preset")),
        }
    }

    let sample = read(
        include_str!("../../../../../example/extensions/weaving.mactivity"),
        None,
    )
    .unwrap();
    let loader = Loader::new("Compact", "Preset overrides", move |text| {
        let mut catalog: serde_json::Value = serde_json::from_str(&sample.catalog).unwrap();
        assert_eq!(catalog["rows"][0]["id"], "ribbon");
        catalog["rows"][0]["bound"]["equal"] = length(text)?.into();
        Ok(serde_json::from_str(&catalog.to_string()).unwrap())
    })
    .with_revision(&["compact/1"]);
    let editor = Editor::with_writer(
        |text, fields| {
            let mut n = length(text)?;
            fields.number("length", "Length", "m/h", &mut n)?;
            Ok(n)
        },
        |n| match n {
            8. => Ok(String::new()),
            7. => Ok("short".into()),
            _ => Err(Failure::invalid("unknown length")),
        },
    );
    let mut app = ecs_app::App::new().add(loaders::install);
    app.provide::<Adapter>(Adapter::new("compact", loader).with_editor(editor));
    let providers = app.try_finish(Loaders::assemble).unwrap();
    assert!(
        providers
            .evaluate(loaders::DEFAULT_ID, String::new(), Mode::Preview, false)
            .is_err()
    );
    let ctx = Context::default();
    let mut panel = ProcessPanel::from_providers(Ok(providers.clone()));
    panel.import = Some(("compact".into(), String::new()));
    finish(&mut panel, &ctx);
    click(&mut panel, &ctx, "校验并载入");
    finish(&mut panel, &ctx);
    assert_eq!(panel.ready().unwrap().form.draft[0], "8");
    for (n, expected) in [("7", "short"), ("8", "")] {
        panel.document.as_mut().unwrap().form.draft[0] = n.into();
        panel.apply();
        finish(&mut panel, &ctx);
        assert_eq!(panel.ready().unwrap().text.as_str(), expected);
    }
    for (button, expected) in [("撤销", "short"), ("重做", "")] {
        click(&mut panel, &ctx, button);
        finish(&mut panel, &ctx);
        assert_eq!(panel.ready().unwrap().text.as_str(), expected);
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("defaults.mactivity");
    panel.save_project_as(path.clone());
    finish(&mut panel, &ctx);
    let file = fs::read_to_string(&path).unwrap();
    let recovered = read(&file, None).unwrap();
    assert_eq!(recovered.source, "");
    for (providers, button, expected) in [
        (providers, "恢复原生工程", ""),
        (
            Loaders::portable(),
            "按冻结目录打开",
            recovered.catalog.as_str(),
        ),
    ] {
        let mut reopened = ProcessPanel::from_providers(Ok(providers));
        reopened.open_project_file(path.clone());
        finish(&mut reopened, &ctx);
        click(&mut reopened, &ctx, button);
        finish(&mut reopened, &ctx);
        let doc = reopened.ready().unwrap();
        assert_eq!(doc.text.as_str(), expected);
        assert_eq!(doc.preview.revision(), recovered.revision);
    }
}

#[test]
fn a_foreign_text_order_survives_copy_solve_and_save_as() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/weaving.mactivity");
    let original = fs::read(&path).unwrap();
    // Exercise missing support in isolation, including builds that link
    // the sample's own provider into the application.
    let mut panel = ProcessPanel::from_providers(Ok(Loaders::portable()));
    finish(&mut panel, &ctx);
    panel.open_project_file(path.clone());
    finish(&mut panel, &ctx);
    assert!(!visible(&mut panel, &ctx, "恢复原生工程"));
    let output = click(&mut panel, &ctx, "复制原文");
    assert!(
        output
            .platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == "ribbon 8"))
    );
    click(&mut panel, &ctx, "按冻结目录打开");
    finish(&mut panel, &ctx);
    assert_eq!(panel.ready().unwrap().loader, loaders::DEFAULT_ID);
    assert!(panel.ready().unwrap().form.fields.is_empty());
    if LpSolver::default().is_available() {
        panel.solve();
        finish(&mut panel, &ctx);
        assert!((solved_cost(&panel) - 13.).abs() < 1e-8);
    }
    let copy = tmp.path().join("copy.mactivity");
    panel.save_project_as(copy.clone());
    finish(&mut panel, &ctx);
    assert_eq!(fs::read(copy).unwrap(), original);

    let bundled = metatorio_bundle::BUNDLED.install().unwrap().into_loaders();
    let installed = bundled.descriptors().iter().any(|d| d.id == "weaving");
    let mut host = ProcessPanel::from_providers(Ok(bundled));
    finish(&mut host, &ctx);
    host.open_project_file(path);
    finish(&mut host, &ctx);
    assert!(host.review.is_some(), "{:?}", host.error);
    assert_eq!(visible(&mut host, &ctx, "恢复原生工程"), installed);
    if installed {
        click(&mut host, &ctx, "恢复原生工程");
        finish(&mut host, &ctx);
        let doc = host.ready().unwrap();
        assert_eq!(doc.loader, "weaving");
        assert_eq!(doc.text.as_str(), "ribbon 8");
        assert_eq!(doc.form.draft[0], "8");
        assert_eq!(
            doc.preview.revision(),
            panel.ready().unwrap().preview.revision()
        );
        if LpSolver::default().is_available() {
            host.solve();
            finish(&mut host, &ctx);
            assert!((solved_cost(&host) - solved_cost(&panel)).abs() < 1e-8);
        }
    }
}

#[test]
fn save_checkpoint_tracks_undo_and_failed_replacement_keeps_drafts() {
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let mut panel = ProcessPanel::from_providers(Ok(metatorio_bundle::BUNDLED
        .install()
        .unwrap()
        .into_loaders()));
    finish(&mut panel, &ctx);
    panel.document.as_mut().unwrap().form.draft[0] = "101".into();
    panel.apply();
    finish(&mut panel, &ctx);
    let source = panel.ready().unwrap().text.clone();
    let path = temp.path().join("铜.mactivity");
    panel.save_project_as(temp.path().join("铜"));
    assert!(panel.writing());
    finish(&mut panel, &ctx);
    assert!(!panel.unsaved(), "{:?}", panel.error);
    assert_eq!(panel.file.as_ref().unwrap().path, path);
    let raw = fs::read_to_string(&path).unwrap();
    assert_eq!(read(&raw, None).unwrap().source, *source);

    panel.replay(0);
    finish(&mut panel, &ctx);
    assert!(panel.unsaved());
    panel.save_project_as(path.clone());
    finish(&mut panel, &ctx);
    assert!(panel.error.as_deref().unwrap().contains("铜.mactivity"));
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    assert!(panel.unsaved());
    panel.replay(1);
    finish(&mut panel, &ctx);
    assert!(!panel.unsaved());

    // A new branch can occupy the saved cursor without representing the save.
    panel.replay(0);
    finish(&mut panel, &ctx);
    panel.document.as_mut().unwrap().form.draft[0] = "102".into();
    panel.apply();
    finish(&mut panel, &ctx);
    assert!(panel.cursor == 1 && panel.unsaved());
    let wrong = temp.path().join("wrong.metatorio");
    panel.save_project_as(wrong.clone());
    assert!(panel.error.is_some() && !wrong.exists());
    let history = panel.history.clone();
    panel.document.as_mut().unwrap().form.draft[0] = "103".into();
    let broken = temp.path().join("broken.mactivity");
    fs::write(&broken, "{").unwrap();
    panel.open_project_file(broken);
    finish(&mut panel, &ctx);
    assert!(panel.error.as_deref().unwrap().contains("broken.mactivity"));
    assert_eq!(panel.ready().unwrap().form.draft[0], "103");

    panel.open_project_file(path.clone());
    finish(&mut panel, &ctx);
    click(&mut panel, &ctx, "恢复原生工程");
    click(&mut panel, &ctx, "继续编辑");
    click(&mut panel, &ctx, "返回试算台");
    assert_eq!(panel.ready().unwrap().form.draft[0], "103");
    assert_eq!(panel.history, history);
    panel.open_project_file(path);
    finish(&mut panel, &ctx);
    click(&mut panel, &ctx, "恢复原生工程");
    click(&mut panel, &ctx, "确认替换");
    finish(&mut panel, &ctx);
    assert_eq!(panel.ready().unwrap().text, source);
    assert!(!panel.unsaved() && panel.history.len() == 1);
}

#[test]
fn offline_replay_preserves_lua_source_and_requires_fresh_consent() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/twin-mill");
    let loaders = metatorio_bundle::BUNDLED
        .with_lua([dir.join("adapter.json")])
        .unwrap()
        .into_loaders();
    let order = fs::read_to_string(dir.join("order.json")).unwrap();
    let source = format!("\u{feff}{}\n", order.replace("\"once\"", "\"recover\""));
    let raw = pack(&loaders, "twin-mill", &source, None).unwrap();
    let original = tmp.path().join("mill.mactivity");
    fs::write(&original, &raw).unwrap();
    let mut offline = ProcessPanel::from_providers(Err("broken manifest".into()));
    offline.open_project_file(original);
    finish(&mut offline, &ctx);
    assert!(!visible(&mut offline, &ctx, "恢复原生工程"));
    let copy = click(&mut offline, &ctx, "复制原文");
    assert!(
        copy.platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == &source))
    );
    click(&mut offline, &ctx, "按冻结目录打开");
    finish(&mut offline, &ctx);
    assert_eq!(offline.ready().unwrap().loader, loaders::DEFAULT_ID);
    assert!(offline.ready().unwrap().form.fields.is_empty());
    let snapshot = tmp.path().join("offline.mactivity");
    offline.save_project_as(snapshot.clone());
    finish(&mut offline, &ctx);
    assert_eq!(fs::read_to_string(&snapshot).unwrap(), raw);

    let mut native = ProcessPanel::from_providers(Ok(loaders));
    finish(&mut native, &ctx);
    native.accepted = true;
    native.open_project_file(snapshot);
    finish(&mut native, &ctx);
    click(&mut native, &ctx, "恢复原生工程");
    finish(&mut native, &ctx);
    assert_eq!(native.ready().unwrap().text.as_str(), source);
    assert_eq!(native.ready().unwrap().form.fields.len(), 5);
    for panel in [&mut native, &mut offline] {
        assert!(!panel.unsaved() && panel.solution.is_none() && !panel.accepted);
        assert_eq!(
            panel.ready().unwrap().preview.model().fidelity,
            Fidelity::Approximate
        );
        if LpSolver::default().is_available() {
            panel.solve();
            finish(panel, &ctx);
            assert!(
                panel
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("approximation-not-authorized")
            );
            panel.accepted = true;
            panel.solve();
            finish(panel, &ctx);
            assert!((solved_cost(panel) - 30.).abs() < 1e-6);
            let export = panel.solution.as_ref().unwrap().export();
            assert_eq!(
                export.is_some(),
                panel.ready().unwrap().loader == "twin-mill"
            );
        }
    }
}

fn counted(revision: &'static str, calls: Arc<AtomicUsize>, changed: bool) -> Loaders {
    let mut app = ecs_app::App::new().add(metatorio_bundle::bundled_catalog);
    let loader = Loader::new("refinery", "for replay", move |_| {
        calls.fetch_add(1, SeqCst);
        let text = if changed {
            WASHING.replace("ore-washing", "other-model")
        } else {
            WASHING.to_owned()
        };
        Ok(serde_json::from_str(&text).unwrap())
    })
    .with_revision(&[revision]);
    app.provide::<Adapter>(Adapter::new("refinery", loader));
    app.try_finish(Loaders::assemble).unwrap()
}

#[test]
fn inspection_is_inert_and_even_a_matching_adapter_must_reproduce_the_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("refinery.mactivity");
    let initial = counted("1", Arc::default(), false);
    fs::write(&path, pack(&initial, "refinery", "{}", None).unwrap()).unwrap();
    for revision in ["", "2", "1"] {
        let ctx = Context::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut panel = ProcessPanel::from_providers(Ok(counted(revision, calls.clone(), true)));
        finish(&mut panel, &ctx);
        let old = panel.ready().unwrap().text.clone();
        panel.open_project_file(path.clone());
        finish(&mut panel, &ctx);
        assert_eq!(calls.load(SeqCst), 0);
        assert_eq!(visible(&mut panel, &ctx, "恢复原生工程"), revision == "1");
        if revision == "1" {
            click(&mut panel, &ctx, "恢复原生工程");
            finish(&mut panel, &ctx);
            assert!(panel.error.as_deref().unwrap().contains("stale-preview"));
            assert!(Arc::ptr_eq(&panel.document.as_ref().unwrap().text, &old));
            assert!(panel.ready().is_none());
        }
        click(&mut panel, &ctx, "按冻结目录打开");
        finish(&mut panel, &ctx);
        assert_eq!(calls.load(SeqCst), usize::from(revision == "1"));
        assert_eq!(panel.ready().unwrap().loader, loaders::DEFAULT_ID);
    }
}

#[test]
fn an_editable_example_does_not_run_on_entry_in_an_embedded_host() {
    use metatorio_factorio_host::activities::editor::Editor;
    let mut app = ecs_app::App::new().add(metatorio_bundle::bundled_catalog);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let loader = Loader::new("refinery", "external", move |text| {
        seen.fetch_add(1, SeqCst);
        Ok(serde_json::from_str(text).unwrap())
    })
    .with_example("Source", WASHING);
    app.provide::<Adapter>(
        Adapter::new("refinery", loader).with_editor(Editor::new(|_, _| Ok(()))),
    );
    let mut panel = ProcessPanel::from_providers(app.try_finish(Loaders::assemble));
    let ctx = Context::default();
    finish(&mut panel, &ctx);
    assert_eq!(calls.load(SeqCst), 0);
    assert_eq!(panel.ready().unwrap().loader, loaders::DEFAULT_ID);
}
