use super::*;

#[test]
fn a_retired_choice_stays_visible_until_explicitly_repaired() {
    let ctx = Context::default();
    let adapter = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/twin-mill/adapter.json");
    let providers = metatorio_bundle::BUNDLED.with_lua([adapter]).unwrap();
    let mut panel = ProcessPanel::from_providers(Ok(providers.into_loaders()));
    let source = include_str!("../../../../../example/extensions/twin-mill/order.json")
        .replace("\"once\"", "\"old\"");
    panel.open("twin-mill", source.clone());
    finish(&mut panel, &ctx);
    assert!(panel.error.as_deref().unwrap().contains("不可用"));
    click(&mut panel, &ctx, "尝试修复参数…");
    finish(&mut panel, &ctx);
    let form = panel.repair.as_mut().unwrap();
    assert!(!form.changed());
    assert_eq!(form.draft[4], "old");
    form.draft[0] = "13".into();
    assert_eq!(form.changes().len(), 1);
    click(&mut panel, &ctx, "应用并载入");
    finish(&mut panel, &ctx);
    assert!(panel.error.as_deref().unwrap().contains("不可用"));
    assert_eq!(panel.import.as_ref().unwrap().1, source);
    assert_eq!(panel.repair.as_ref().unwrap().draft[4], "old");
    click(&mut panel, &ctx, "已不可用，请重选 · 旧值 \"old\"");
    frame(&mut panel, &ctx);
    click(&mut panel, &ctx, "直排");
    click(&mut panel, &ctx, "应用并载入");
    finish(&mut panel, &ctx);
    let doc = panel.ready().unwrap();
    assert_eq!(doc.form.draft[0], "13");
    assert_eq!(doc.form.draft[4], "once");
    assert!(panel.unsaved() && panel.history.len() == 1 && panel.cursor == 0);
}

// An existing editable working copy that can also be used for a joint solve.
// The next file has a *valid* enum value the adapter cannot turn into an LP.
fn unsupported_import(ctx: &Context) -> ProcessPanel {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions");
    let providers = metatorio_bundle::BUNDLED
        .with_lua([
            root.join("twin-mill/adapter.json"),
            root.join("line-exchange/adapter.json"),
        ])
        .unwrap();
    let mut panel = ProcessPanel::from_providers(Ok(providers.into_loaders()));
    let example = |p: &ProcessPanel, id: &str| {
        p.providers
            .iter()
            .find(|d| d.id == id)
            .unwrap()
            .example
            .as_ref()
            .unwrap()
            .document
            .clone()
    };
    panel.open("line-exchange", example(&panel, "line-exchange"));
    finish(&mut panel, ctx);
    panel.document.as_mut().unwrap().form.draft[0] = "11".into();
    panel.apply();
    finish(&mut panel, ctx);
    assert!(panel.exchange_source().is_some());
    assert!(panel.unsaved());
    let batch = example(&panel, "twin-mill").replace("\"once\"", "\"batch\"");
    panel.open("twin-mill", batch.clone());
    assert!(panel.confirm_import.is_some() && panel.job.is_none());
    frame(&mut panel, ctx);
    click(&mut panel, ctx, "确认替换");
    finish(&mut panel, ctx);
    assert!(
        panel
            .error
            .as_deref()
            .unwrap()
            .contains("unsupported-model")
    );
    assert_eq!(panel.import.as_ref().unwrap().1, batch);
    assert!(panel.exchange_source().is_none());

    click(&mut panel, ctx, "尝试修复参数…");
    finish(&mut panel, ctx);
    let form = panel.repair.as_ref().unwrap();
    assert_eq!(form.fields.len(), 5);
    assert!(!form.changed());
    click(&mut panel, ctx, "分批启动（不支持）");
    frame(&mut panel, ctx);
    click(&mut panel, ctx, "循环水（近似）");
    assert!(panel.repair.as_ref().unwrap().changed());
    panel.solve();
    panel.replay(0);
    assert!(panel.job.is_none() && panel.exchange_source().is_none());
    for s in frame(&mut panel, ctx).shapes {
        if let egui::Shape::Text(text) = s.shape {
            assert!(!matches!(
                text.galley.text(),
                "开始求解" | "复制活动目录" | "复制原生清单" | "复制求解报告"
            ));
        }
    }
    panel
}

#[test]
fn repair_publishes_only_a_confirmed_valid_document_and_revokes_consent() {
    let ctx = Context::default();
    let mut panel = unsupported_import(&ctx);
    let old = panel.history.clone();
    let text = panel.import.clone();
    let values = panel.repair.as_ref().unwrap().draft.clone();

    click(&mut panel, &ctx, "应用并载入");
    click(&mut panel, &ctx, "继续编辑");
    assert_eq!(panel.repair.as_ref().unwrap().draft, values);
    assert!(panel.job.is_none() && panel.error.is_some());

    panel.repair.as_mut().unwrap().draft[0] = "0".into();
    click(&mut panel, &ctx, "应用并载入");
    click(&mut panel, &ctx, "确认替换");
    finish(&mut panel, &ctx);
    assert!(panel.error.is_some());
    assert_eq!(panel.repair.as_ref().unwrap().draft[0], "0");
    assert_eq!(panel.import, text);
    assert_eq!(panel.history, old);
    assert_eq!(panel.cursor, 1);
    assert_eq!(panel.document.as_ref().unwrap().text, old[1]);

    panel.repair.as_mut().unwrap().draft = values;
    click(&mut panel, &ctx, "应用并载入");
    click(&mut panel, &ctx, "确认替换");
    finish(&mut panel, &ctx);
    assert!(panel.error.is_none(), "{:?}", panel.error);
    assert!(panel.repair.is_none() && panel.import.is_none());
    assert!(panel.unsaved() && panel.history.len() == 1 && panel.cursor == 0);
    let fixed = panel.history[0].clone();
    let doc = panel.ready().unwrap();
    assert_eq!(doc.loader, "twin-mill");
    assert_eq!(doc.preview.model().fidelity, Fidelity::Approximate);
    assert!(panel.solution.is_none() && !panel.accepted);
    if LpSolver::default().is_available() {
        click(&mut panel, &ctx, "开始求解");
        assert!(panel.job.is_none() && panel.solution.is_none());
        click(&mut panel, &ctx, "我接受上述近似假设");
        click(&mut panel, &ctx, "开始求解");
        finish(&mut panel, &ctx);
        assert!((solved_cost(&panel) - 30.).abs() < 1e-6);
        assert_eq!(
            panel.solution.as_ref().unwrap().revision(),
            panel.ready().unwrap().preview.revision()
        );
    }
    panel.document.as_mut().unwrap().form.draft[0] = "11".into();
    panel.apply();
    finish(&mut panel, &ctx);
    assert_eq!(panel.cursor, 1);
    click(&mut panel, &ctx, "撤销");
    finish(&mut panel, &ctx);
    assert_eq!(panel.ready().unwrap().text, fixed);
    assert!(panel.unsaved() && !panel.accepted && panel.solution.is_none());
}

#[test]
fn cancelling_a_late_repair_preserves_the_source_draft_and_old_history() {
    let ctx = Context::default();
    let mut panel = unsupported_import(&ctx);
    let history = panel.history.clone();
    let (id, text) = panel.import.clone().unwrap();
    let values = panel.repair.as_ref().unwrap().draft.clone();
    let edits = panel.repair.as_ref().unwrap().changes();
    let candidate = text.clone();
    let (release, wait) = mpsc::channel();
    let (done, compiled) = mpsc::channel();
    // Hold a successful reply until the actual cancel button is clicked.
    panel.run("正在校验工程", move |loaders| {
        let doc = Document::read(&loaders, id, true, candidate.into(), edits, None)?;
        done.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(15)).unwrap();
        Ok(Update::Preview(Box::new(doc), Transition::Repair))
    });
    compiled.recv_timeout(Duration::from_secs(15)).unwrap();
    let token = panel.job.as_ref().unwrap().token.clone();
    click(&mut panel, &ctx, "取消");
    assert!(token.is_cancelled());
    release.send(()).unwrap();
    finish(&mut panel, &ctx);
    assert_eq!(panel.repair.as_ref().unwrap().draft, values);
    click(&mut panel, &ctx, "返回原文");
    click(&mut panel, &ctx, "继续编辑");
    assert_eq!(panel.repair.as_ref().unwrap().draft, values);
    click(&mut panel, &ctx, "返回原文");
    click(&mut panel, &ctx, "确认放弃草稿");
    assert_eq!(panel.import.as_ref().unwrap().1, text);
    click(&mut panel, &ctx, "返回原副本");
    click(&mut panel, &ctx, "确认放弃输入");
    assert_eq!(panel.history, history);
    assert_eq!(panel.cursor, 1);
    assert_eq!(*panel.exchange_source().unwrap().document, history[1]);
}
