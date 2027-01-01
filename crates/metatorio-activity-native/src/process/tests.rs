use super::*;
use egui::{CentralPanel, Context, Event, RawInput, Rect, pos2, vec2};
use metatorio_activity_io::NativeExport;
use std::time::{Duration, Instant};

const WASHING: &str = include_str!("../../../../example/extensions/ore-washing/washing.json");

mod bundle;
mod offers;
mod repair;

fn frame(panel: &mut ProcessPanel, ctx: &Context) -> egui::FullOutput {
    events(panel, ctx, vec![])
}

fn events(panel: &mut ProcessPanel, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(810., 560.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| panel.show(ui));
    })
}

// Exercise the actual hit boxes, including button enablement, at the
// smallest supported workbench size. No platform clipboard is touched.
fn click(panel: &mut ProcessPanel, ctx: &Context, label: &str) -> egui::FullOutput {
    let out = frame(panel, ctx);
    let pos = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let pos = t.pos + t.galley.size() * 0.5;
                s.clip_rect.contains(pos).then_some(pos)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("control is not visible: {label}"));
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    events(panel, ctx, vec![Event::PointerMoved(pos), button(true)]);
    events(panel, ctx, vec![button(false)])
}

fn finish(panel: &mut ProcessPanel, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let output = frame(panel, ctx);
        if panel.job.is_none() {
            assert!(output.shapes.len() > 5);
            break;
        }
        assert!(Instant::now() < deadline, "activity worker timed out");
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn solved_cost(panel: &ProcessPanel) -> f64 {
    let Some(Outcome::Solved { cost, .. }) = panel.solution.as_deref().map(Report::outcome) else {
        panic!("no solution: {:?}", panel.error)
    };
    *cost
}

#[test]
fn graph_and_table_treat_adapter_keys_as_opaque() {
    let ctx = Context::default();
    let mut panel = ProcessPanel::from_providers(Ok(Loaders::portable()));
    let red = r#"["red","a:water"]"#;
    let blue = r#"["blue","b:water"]"#;
    let common = "no-namespace-assumption/".repeat(6);
    let activities = ["left", "right"].map(|end| {
        serde_json::json!({
            "id": format!("{common}{end}"), "unit": "unit/s", "cost": 1,
            "terms": [{"row": red, "rate": -1}, {"row": blue, "rate": 1}]
        })
    });
    let catalog = serde_json::json!({
        "version": 1, "model": {"id":"transfer", "cost_unit":"credit/s",
        "fidelity":"exact", "assumptions":[]},
        "rows": [
            {"id":red, "unit":"L/s", "bound":{"equal":-1}},
            {"id":blue, "unit":"L/s", "bound":{"equal":1}}
        ],
        "activities": activities,
    });
    panel.open("catalog", catalog.to_string());
    finish(&mut panel, &ctx);
    for (index, suffix) in ["left", "right"].into_iter().enumerate() {
        panel.activity = index;
        let output = frame(&mut panel, &ctx);
        let has = |label: &str| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
        };
        assert!(has(red) && has(blue), "the table must retain both raw IDs");
        assert!(has(&format!("#1  {red}")) && has(&format!("#2  {blue}")));
        assert!(has(&format!("#{}  {common}{suffix}", index + 1)));
    }
}

#[test]
fn a_host_can_omit_the_editable_adapter_and_even_all_examples() {
    use ecs_app::{App, order::Node};
    use metatorio_activity_io::loaders::{self, Loader};
    let ctx = Context::default();
    let mut panel = ProcessPanel::from_providers(
        App::new()
            .add(metatorio_bundle::bundled_catalog)
            .try_finish(Loaders::assemble),
    );
    finish(&mut panel, &ctx);
    assert!(panel.error.is_none());
    assert_eq!(panel.document.as_ref().unwrap().loader, loaders::DEFAULT_ID);
    assert!(!panel.unsaved());

    let mut app = App::new().add(loaders::install);
    app.provide::<Loaders>(Node::new(
        "external",
        Loader::new("External", "No example", |_| {
            panic!("must not invent an input")
        }),
    ));
    let mut empty = ProcessPanel::from_providers(app.try_finish(Loaders::assemble));
    finish(&mut empty, &ctx);
    assert!(empty.error.is_none() && empty.document.is_none());
    assert_eq!(empty.import.as_ref().unwrap().0, loaders::DEFAULT_ID);
    assert!(!empty.unsaved());
}

fn command(key: egui::Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }
}

fn paste_source(panel: &mut ProcessPanel, ctx: &Context, text: &str) {
    click(panel, ctx, "载入模型");
    assert_eq!(panel.import.as_ref().unwrap().1, "");
    click(panel, ctx, "粘贴模型文本");
    events(panel, ctx, vec![Event::Paste(text.into())]);
    assert_eq!(panel.import.as_ref().unwrap().1, text);
}

#[test]
fn validating_user_input_is_not_a_save_even_after_undo() {
    let ctx = Context::default();
    let mut panel = panel();
    finish(&mut panel, &ctx);
    assert!(!panel.unsaved());
    let source = format!("{}\n", panel.document.as_ref().unwrap().text);
    paste_source(&mut panel, &ctx, &source);
    let (scroll, input) = panel.source_editor.unwrap();
    assert!(egui::TextEdit::load_state(&ctx, input).is_some());
    assert!(panel.unsaved());
    click(&mut panel, &ctx, "校验并载入");
    finish(&mut panel, &ctx);
    assert_eq!(panel.document.as_ref().unwrap().text.as_str(), source);
    assert!(egui::TextEdit::load_state(&ctx, input).is_none());
    assert!(egui::scroll_area::State::load(&ctx, scroll).is_none());
    assert!(
        panel.unsaved(),
        "validating an in-memory source must not mark it saved"
    );
    click(&mut panel, &ctx, "1000");
    events(
        &mut panel,
        &ctx,
        vec![command(egui::Key::A), Event::Paste("1500".into())],
    );
    click(&mut panel, &ctx, "应用并预览");
    finish(&mut panel, &ctx);
    assert_eq!(panel.cursor, 1);
    click(&mut panel, &ctx, "撤销");
    finish(&mut panel, &ctx);
    assert_eq!(panel.cursor, 0);
    assert_eq!(panel.document.as_ref().unwrap().text.as_str(), source);
    assert!(panel.unsaved());
}

#[test]
fn replacing_text_or_a_working_copy_requires_consent_and_a_valid_document() {
    let ctx = Context::default();
    let mut panel = panel();
    finish(&mut panel, &ctx);
    let example = panel
        .providers
        .iter()
        .find(|p| p.id == panel.document.as_ref().unwrap().loader)
        .unwrap()
        .example
        .clone()
        .unwrap();
    let source = format!("{}\n", example.document);
    paste_source(&mut panel, &ctx, &source);
    for label in [example.label.as_str(), "返回原副本"] {
        click(&mut panel, &ctx, label);
        click(&mut panel, &ctx, "继续编辑");
        assert_eq!(panel.import.as_ref().unwrap().1, source);
    }
    click(&mut panel, &ctx, "校验并载入");
    finish(&mut panel, &ctx);
    assert_eq!(panel.document.as_ref().unwrap().text.as_str(), source);

    paste_source(&mut panel, &ctx, "{");
    let (_, input) = panel.source_editor.unwrap();
    click(&mut panel, &ctx, "校验并载入");
    click(&mut panel, &ctx, "继续编辑");
    assert!(panel.job.is_none() && panel.error.is_none());
    click(&mut panel, &ctx, "校验并载入");
    click(&mut panel, &ctx, "确认替换");
    finish(&mut panel, &ctx);
    assert!(panel.error.is_some());
    assert_eq!(panel.document.as_ref().unwrap().text.as_str(), source);
    assert_eq!(panel.import.as_ref().unwrap().1, "{");
    assert!(egui::TextEdit::load_state(&ctx, input).is_some());
    assert!(panel.unsaved());

    click(&mut panel, &ctx, "尝试修复参数…");
    finish(&mut panel, &ctx);
    assert!(panel.repair.is_none() && panel.error.is_some());
    assert_eq!(panel.import.as_ref().unwrap().1, "{");
    assert_eq!(panel.document.as_ref().unwrap().text.as_str(), source);
    assert!(egui::TextEdit::load_state(&ctx, input).is_some());

    click(&mut panel, &ctx, "关闭");
    click(&mut panel, &ctx, &example.label);
    click(&mut panel, &ctx, "确认放弃输入");
    assert_eq!(panel.import.as_ref().unwrap().1, example.document);
    click(&mut panel, &ctx, "校验并载入");
    click(&mut panel, &ctx, "确认替换");
    finish(&mut panel, &ctx);
    assert_eq!(
        panel.document.as_ref().unwrap().text.as_str(),
        example.document
    );
    assert!(!panel.unsaved());
}

#[test]
fn text_edit_history_does_not_cross_document_boundaries() {
    let ctx = Context::default();
    let mut panel = panel();
    finish(&mut panel, &ctx);
    click(&mut panel, &ctx, "1000");
    events(
        &mut panel,
        &ctx,
        vec![command(egui::Key::A), Event::Paste("1500".into())],
    );
    assert!(panel.document.as_ref().unwrap().changed());
    click(&mut panel, &ctx, "应用并预览");
    finish(&mut panel, &ctx);
    assert_eq!(panel.cursor, 1);
    click(&mut panel, &ctx, "1500");
    events(&mut panel, &ctx, vec![command(egui::Key::Z)]);
    assert!(!panel.document.as_ref().unwrap().changed());
    click(&mut panel, &ctx, "撤销");
    finish(&mut panel, &ctx);
    assert_eq!(panel.cursor, 0);
    click(&mut panel, &ctx, "重做");
    finish(&mut panel, &ctx);
    assert_eq!(panel.cursor, 1);
}

#[test]
fn native_controls_require_consent_and_copy_the_registered_export() {
    let ctx = Context::default();
    let mut panel = panel();
    finish(&mut panel, &ctx);
    if !LpSolver::default().is_available() {
        assert!(frame(&mut panel, &ctx).shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "当前构建没有求解后端")
        }));
        return;
    }
    click(&mut panel, &ctx, "开始求解");
    assert!(panel.job.is_none() && panel.solution.is_none());
    click(&mut panel, &ctx, "我接受上述近似假设");
    assert!(panel.accepted);
    click(&mut panel, &ctx, "开始求解");
    finish(&mut panel, &ctx);
    assert!((solved_cost(&panel) - 625.).abs() < 1e-6);
    let copied = click(&mut panel, &ctx, "复制原生清单");
    let Some(NativeExport::Ready { json, .. }) = panel.solution.as_ref().unwrap().export() else {
        panic!("expected the foundry manifest")
    };
    assert!(
        copied
            .platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == json))
    );
    click(&mut panel, &ctx, "我接受上述近似假设");
    assert!(!panel.accepted && panel.solution.is_none());
}

#[cfg(feature = "highs")]
#[test]
fn native_pricing_and_full_highs_use_the_same_document_and_manifest() {
    let ctx = Context::default();
    let mut panel = ProcessPanel::from_providers(Ok(installed([])));
    finish(&mut panel, &ctx);
    let revision = panel
        .document
        .as_ref()
        .unwrap()
        .preview
        .revision()
        .to_owned();
    click(&mut panel, &ctx, "我接受上述近似假设");
    let mut solve = |method: Method, expected: &str| {
        if panel.method != method {
            let current = panel.method.label();
            click(&mut panel, &ctx, current);
            frame(&mut panel, &ctx);
            click(&mut panel, &ctx, method.label());
        }
        assert!(panel.method == method);
        click(&mut panel, &ctx, "开始求解");
        finish(&mut panel, &ctx);
        let report = panel.solution.as_ref().expect("missing task result");
        assert_eq!(report.revision(), revision);
        let Outcome::Solved {
            solver,
            method: actual,
            pricing_passes,
            cost,
            activities,
            ..
        } = report.outcome()
        else {
            panic!("expected an optimized plan")
        };
        assert_eq!(*solver, LpSolver::Highs);
        assert_eq!(*actual, expected);
        assert_eq!(*pricing_passes > 0, method == Method::Generated);
        assert!((*cost - 625.).abs() < 1e-6);
        let Some(NativeExport::Ready { json, .. }) = report.export() else {
            panic!("expected an equipment manifest")
        };
        let manifest: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(manifest["column_generation"], method == Method::Generated);
        assert_eq!(manifest["pricing_passes"], *pricing_passes);
        activities
            .iter()
            .map(|a| (a.id.clone(), a.amount))
            .collect::<Vec<_>>()
    };
    let full = solve(Method::Full(LpSolver::Highs), "full");
    let generated = solve(Method::Generated, "column-generation");
    assert!(!full.is_empty());
    assert_eq!(full.len(), generated.len());
    for ((id, x), (key, y)) in full.iter().zip(generated) {
        assert_eq!(id, &key);
        assert!((x - y).abs() < 1e-6, "{id}: {x} vs {y}");
    }
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[test]
fn native_frames_edit_solve_and_replay_real_documents() {
    let ctx = Context::default();
    let mut panel = panel();
    finish(&mut panel, &ctx);
    assert!(panel.error.is_none(), "{:?}", panel.error);
    let doc = panel.document.as_ref().unwrap();
    assert_eq!(doc.limits.len(), 2);
    let capacity = doc
        .form
        .fields
        .iter()
        .position(|f| f.id == "capacity/mill")
        .unwrap();
    panel.solve();
    finish(&mut panel, &ctx);
    assert!(
        panel
            .error
            .as_ref()
            .unwrap()
            .contains("approximation-not-authorized")
    );
    panel.accepted = true;
    panel.solve();
    finish(&mut panel, &ctx);
    assert!((solved_cost(&panel) - 625.).abs() < 1e-6);
    assert!(matches!(
        panel.solution.as_ref().unwrap().export(),
        Some(NativeExport::Ready { .. })
    ));
    panel.document.as_mut().unwrap().form.draft[capacity] = "1e-400".into();
    assert!(panel.unsaved());
    panel.apply();
    finish(&mut panel, &ctx);
    assert!(panel.error.as_ref().unwrap().contains("invalid-change"));
    assert_eq!(panel.history.len(), 1);
    panel.document.as_mut().unwrap().form.draft[capacity] = "1500".into();
    panel.apply();
    finish(&mut panel, &ctx);
    assert!(panel.solution.is_none() && !panel.accepted);
    assert_eq!(panel.cursor, 1);
    assert!(panel.unsaved());
    panel.accepted = true;
    panel.solve();
    finish(&mut panel, &ctx);
    assert!((solved_cost(&panel) - 375.).abs() < 1e-6);
    for (i, expected) in [(0, "1000"), (1, "1500")] {
        panel.replay(i);
        finish(&mut panel, &ctx);
        assert_eq!(
            panel.document.as_ref().unwrap().form.draft[capacity],
            expected
        );
        assert!(panel.solution.is_none() && !panel.accepted);
        assert_eq!(panel.unsaved(), i != 0);
    }
    panel.replay(0);
    finish(&mut panel, &ctx);
    panel.document.as_mut().unwrap().form.draft[capacity] = "749".into();
    panel.apply();
    finish(&mut panel, &ctx);
    assert_eq!(panel.history.len(), 2);
    panel.accepted = true;
    panel.solve();
    finish(&mut panel, &ctx);
    assert!(panel.error.as_ref().unwrap().contains("infeasible"));
}

#[test]
fn switching_loaders_discards_stale_results_and_isolates_history() {
    let ctx = Context::default();
    let mut panel = panel();
    let old = panel.job.as_ref().unwrap().token.clone();
    panel.open("catalog", WASHING.into());
    assert!(old.is_cancelled());
    finish(&mut panel, &ctx);
    assert_eq!(panel.history.len(), 1);
    assert!(panel.document.as_ref().unwrap().form.fields.is_empty());
    if LpSolver::default().is_available() {
        panel.solve();
        finish(&mut panel, &ctx);
        assert!((solved_cost(&panel) - 35.).abs() < 1e-6);
        assert!(panel.solution.as_ref().unwrap().export().is_none());
    }
    panel.open("missing", WASHING.into());
    finish(&mut panel, &ctx);
    assert!(panel.error.as_ref().unwrap().contains("unknown-loader"));
    panel.open("catalog", WASHING.replace(r#""exact""#, r#""unsupported""#));
    finish(&mut panel, &ctx);
    let error = panel.error.as_ref().unwrap();
    assert!(error.contains("unsupported-model") && error.contains("Recovery fraction"));
    assert_eq!(panel.document.as_ref().unwrap().loader, "catalog");
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[test]
fn lua_mill_rewires_a_grid_and_replays_without_reusing_results_or_consent() {
    const ORDER: &str = include_str!("../../../../example/extensions/twin-mill/order.json");
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/twin-mill/adapter.json");
    let providers = installed([manifest]);
    let ctx = Context::default();
    let mut panel = ProcessPanel::from_providers(Ok(providers));
    finish(&mut panel, &ctx);
    for button in ["载入模型", "每秒 12 份铁粉", "校验并载入"] {
        click(&mut panel, &ctx, button);
    }
    finish(&mut panel, &ctx);
    let doc = panel.document.as_ref().unwrap();
    assert_eq!(doc.loader, "twin-mill");
    assert_eq!(doc.text.as_str(), ORDER);
    assert_eq!(doc.preview.model().fidelity, Fidelity::Exact);
    let choose = |panel: &mut ProcessPanel, from, to| {
        click(panel, &ctx, from);
        frame(panel, &ctx);
        click(panel, &ctx, to);
        assert!(panel.document.as_ref().unwrap().changed());
        click(panel, &ctx, "应用并预览");
        finish(panel, &ctx);
        assert!(panel.error.is_none(), "{:?}", panel.error);
        assert!(panel.solution.is_none() && !panel.accepted);
    };
    let solve = |panel: &mut ProcessPanel, grid: &str, cost: f64, wet: f64, water: f64| {
        click(panel, &ctx, "开始求解");
        finish(panel, &ctx);
        assert!((solved_cost(panel) - cost).abs() < 1e-6);
        let output = click(panel, &ctx, "复制原生清单");
        let json = output
            .platform_output
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .expect("no exported mill plan");
        let plan: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(plan["item"], "dust@iron");
        assert_eq!(
            plan["notes"],
            serde_json::json!({"region":"north","batches":[],"owner":null})
        );
        assert!((plan["points"].as_f64().unwrap() - cost).abs() < 1e-6);
        assert!((plan["water_mB_s"].as_f64().unwrap() - water).abs() < 1e-6);
        let machine = plan["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["variant"] == "wet")
            .unwrap();
        assert_eq!(machine["grid"], grid);
        assert!((machine["equivalent"].as_f64().unwrap() - wet).abs() < 1e-6);
    };

    // Red power caps wet at three machines. Rewiring raises that to five
    // (water bound), then recovery permits six, with explicit consent.
    solve(&mut panel, "red", 30., 3., 30.);
    choose(&mut panel, "红网", "蓝网");
    let doc = panel.document.as_ref().unwrap();
    let grid = doc
        .form
        .fields
        .iter()
        .position(|f| f.id == "/mills/wet/grid")
        .unwrap();
    assert_eq!(doc.form.draft[grid], "blue");
    solve(&mut panel, "blue", 26., 5., 50.);
    choose(&mut panel, "直排", "循环水（近似）");
    assert_eq!(
        panel.document.as_ref().unwrap().preview.model().fidelity,
        Fidelity::Approximate
    );
    click(&mut panel, &ctx, "开始求解");
    assert!(panel.job.is_none() && panel.solution.is_none());
    click(&mut panel, &ctx, "我接受上述近似假设");
    solve(&mut panel, "blue", 24., 6., 30.);
    let copy = click(&mut panel, &ctx, "复制活动目录");
    let frozen = copy
        .platform_output
        .commands
        .into_iter()
        .find_map(|command| {
            if let egui::OutputCommand::CopyText(text) = command {
                Some(text)
            } else {
                None
            }
        })
        .unwrap();
    let standalone = installed([]);
    let replay = standalone
        .evaluate("catalog", frozen, Mode::Full(None), true)
        .unwrap();
    let Outcome::Solved { cost, .. } = replay.outcome() else {
        panic!()
    };
    assert!((*cost - 24.).abs() < 1e-6);
    assert!(replay.frozen_catalog().is_none());
    for (button, cursor, expected) in [
        ("撤销", 1, "blue"),
        ("撤销", 0, "red"),
        ("重做", 1, "blue"),
        ("重做", 2, "blue"),
    ] {
        click(&mut panel, &ctx, button);
        finish(&mut panel, &ctx);
        assert_eq!(panel.cursor, cursor);
        assert!(panel.solution.is_none() && !panel.accepted);
        let doc = panel.document.as_ref().unwrap();
        assert_eq!(doc.form.draft[grid], expected);
        if cursor == 0 {
            assert_eq!(doc.text.as_str(), ORDER);
            assert!(!panel.unsaved());
        }
    }
    click(&mut panel, &ctx, "开始求解");
    assert!(panel.job.is_none() && panel.solution.is_none());
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[test]
fn native_field_can_change_exported_ports_independently_of_the_lp() {
    const SOURCE: &str = include_str!("../../../metatorio-foundry/fixtures/brass-oriented.json");
    let ctx = Context::default();
    let mut panel = panel();
    finish(&mut panel, &ctx);
    paste_source(&mut panel, &ctx, SOURCE);
    click(&mut panel, &ctx, "校验并载入");
    finish(&mut panel, &ctx);
    let current = panel
        .document
        .as_ref()
        .unwrap()
        .preview
        .revision()
        .to_string();
    click(&mut panel, &ctx, "朝北");
    frame(&mut panel, &ctx);
    click(&mut panel, &ctx, "镜像后朝东");
    click(&mut panel, &ctx, "应用并预览");
    finish(&mut panel, &ctx);
    assert!(panel.error.is_none(), "{:?}", panel.error);
    assert_eq!(panel.document.as_ref().unwrap().preview.revision(), current);
    assert!(!panel.accepted && panel.solution.is_none());
    click(&mut panel, &ctx, "我接受上述近似假设");
    click(&mut panel, &ctx, "开始求解");
    finish(&mut panel, &ctx);
    assert!((solved_cost(&panel) - 625.).abs() < 1e-6);
    let Some(NativeExport::Ready { json, .. }) = panel.solution.as_ref().unwrap().export() else {
        panic!("missing native geometry")
    };
    let plan: serde_json::Value = serde_json::from_str(json).unwrap();
    let layout = &plan["equipment"][0]["layout"];
    assert_eq!(layout["orientation"], "mirror-east");
    assert_eq!(layout["ports"][3]["exterior"], serde_json::json!([-1, 2]));
    click(&mut panel, &ctx, "撤销");
    finish(&mut panel, &ctx);
    assert!(panel.solution.is_none());
    assert_eq!(panel.document.as_ref().unwrap().text.as_str(), SOURCE);
}

fn installed<const N: usize>(paths: [std::path::PathBuf; N]) -> Loaders {
    use metatorio_bundle::{CATALOG, bundled_games};
    let games = ecs_app::App::new()
        .add(bundled_games)
        .try_finish(metatorio_games::Games::assemble)
        .unwrap();
    let games = CATALOG.extend(&games, paths).unwrap();
    CATALOG.bundled(&games).unwrap()
}

fn panel() -> ProcessPanel {
    ProcessPanel::from_providers(Ok(installed([])))
}
