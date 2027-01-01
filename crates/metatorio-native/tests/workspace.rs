//! Cross-game acceptance at the same public entry point as the desktop.
//! Only the OS pickers and the viewport are replaced for unattended runs.
#![cfg(all(
    feature = "desktop",
    feature = "highs",
    any(feature = "dsp", all(feature = "factorio-editor", feature = "foundry"))
))]

use egui::{Context, ViewportCommand, ViewportEvent, ViewportId};
use metatorio_game_native::{Prompt, Window, desktop};
use metatorio_workspace::DocumentHost;
use serde_json::Value;
#[cfg(feature = "factorio-editor")]
use std::fs;
use std::{path::PathBuf, sync::Arc};

#[path = "../../metatorio-game-native/tests/support/frames.rs"]
mod frames;
use frames::*;

fn select_game(window: &mut Window, ctx: &Context, host: &DocumentHost, id: &str) {
    let readers = host
        .games()
        .unwrap()
        .descriptors()
        .into_iter()
        .filter(|g| g.document.is_some() && !host.mounted(&g.id))
        .collect::<Vec<_>>();
    let game = readers.iter().find(|g| g.id == id).unwrap();
    let view = frame(window, ctx, vec![]);
    if visible(&view, &game.label).is_none() {
        let current = readers
            .iter()
            .find(|g| visible(&view, &g.label).is_some())
            .expect("current game");
        click(window, ctx, &current.label);
        click(window, ctx, &format!("{} · {}", game.label, id));
    }
    if let Some(folder) = game.document.as_ref().unwrap().data_directory.as_ref() {
        click(window, ctx, &format!("目录 · {folder}"));
    }
}

fn copy_result(window: &mut Window, ctx: &Context) -> Value {
    // Some models require explicit opt-in (e.g. the assumed mixing cycle).
    if visible(&frame(window, ctx, vec![]), "同意并求解").is_some() {
        click(window, ctx, "同意并求解");
    }
    let output = press(window, ctx, "复制全文");
    output
        .platform_output
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => {
                Some(serde_json::from_str::<Value>(text).unwrap()["result"].take())
            }
            _ => None,
        })
        .expect("query copied")
}

#[cfg(feature = "factorio-editor")]
fn projects(
    ctx: &Context,
    workers: &tokio::runtime::Runtime,
    project: PathBuf,
) -> (
    Arc<DocumentHost>,
    (&'static str, Box<dyn metatorio_game_native::Editor>),
) {
    use clap::Parser;
    use metatorio_factorio_native::{
        Projects,
        desktop::Startup,
        session::{Dialog, Session},
    };
    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        startup: Startup,
    }
    let dump =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let cli = Cli::parse_from(["test", "--dump", dump.to_str().unwrap(), "--rows", "7"]);
    let services = metatorio_bundle::Services::configured().unwrap();
    let state = workers
        .block_on(
            cli.startup
                .open(services.factorio().unwrap(), project.parent().unwrap()),
        )
        .unwrap();
    let host = services.documents;
    let session = Session::from_state(state, ctx, workers.handle().clone()).unwrap();
    let view = Projects::new(session, move |prompt| {
        assert!(matches!(prompt, Dialog::OpenProject));
        Some(project.clone())
    });
    (host, view.mount())
}

#[cfg(feature = "factorio-editor")]
fn edit_target(window: &mut Window, ctx: &Context) {
    click(window, ctx, "订单与外供");
    let page = frame(window, ctx, vec![]);
    let target = labels(&page)
        .find(|name| name.starts_with("目标 · "))
        .unwrap();
    click(window, ctx, target);
    replace(window, ctx, "10", "12.25");
    assert!(window.unsaved());
    click(window, ctx, "应用数值");
}

fn exit_blocked(ctx: &Context, window: &mut Window) -> bool {
    let mut input = egui::RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    let out = ctx.run(input, |ctx| window.frame(ctx));
    out.viewport_output[&ViewportId::ROOT]
        .commands
        .iter()
        .any(|c| matches!(c, ViewportCommand::CancelClose))
}

#[cfg(all(feature = "factorio-editor", feature = "foundry"))]
#[test]
fn brass_and_smelting_edits_share_a_window_but_not_save_points() {
    exercise("foundry", None, 100., 60., |result, amount| {
        let order = &result["answer"];
        assert_eq!(order["target_per_second"], amount);
        let copper = order["imports"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["supply"]["item"]["id"] == "metatorio:copper_ingot")
            .unwrap();
        assert!((copper["per_second"].as_f64().unwrap() - amount / 2.).abs() < 1e-8);
    });
}

#[cfg(feature = "dsp")]
#[test]
#[ignore = "reads the local installation at METATORIO_DSP_ROOT"]
fn iron_orders_share_the_workspace_and_survive_a_round_trip() {
    let root = PathBuf::from(std::env::var_os("METATORIO_DSP_ROOT").unwrap());
    exercise("dsp", Some(root), 3., 5., |result, amount| {
        let iron = result["balances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["item"] == 1101)
            .unwrap();
        assert_eq!(iron["target"], amount);
        assert!((iron["product"].as_f64().unwrap() - amount).abs() < 1e-8);
    });
}

fn exercise(
    game: &str,
    directory: Option<PathBuf>,
    initial: f64,
    desired: f64,
    check: impl Fn(Value, f64),
) {
    let temp = tempfile::tempdir().unwrap();
    let order = temp.path().join("order.json");
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let runtime = desktop::workers().unwrap();
    #[cfg(feature = "factorio-editor")]
    let project = temp.path().join("smelting.metatorio");
    #[cfg(feature = "factorio-editor")]
    let (host, editors) = {
        let (host, view) = projects(&ctx, &runtime, project.clone());
        (host, vec![view])
    };
    #[cfg(not(feature = "factorio-editor"))]
    let (host, editors) = (
        metatorio_bundle::Services::configured().unwrap().documents,
        vec![],
    );
    let pick_order = order.clone();
    let mut window = Window::new(
        &ctx,
        host.clone(),
        runtime.handle().clone(),
        move |prompt| {
            Some(match prompt {
                #[cfg(feature = "factorio-editor")]
                Prompt::Save(tab) if tab.game == "factorio" => project.clone(),
                Prompt::Save(_) | Prompt::Open => pick_order.clone(),
                Prompt::Directory(_) => directory.clone()?,
                _ => panic!("expected an installation directory"),
            })
        },
        editors,
    )
    .unwrap();
    #[cfg(feature = "factorio-editor")]
    {
        edit_target(&mut window, &ctx);
        assert!(host.tabs().unwrap().tabs[0].modified);
        click(&mut window, &ctx, "＋ 打开");
    }
    select_game(&mut window, &ctx, &host, game);
    click(&mut window, &ctx, "新建项目");
    let delivered = |window: &mut Window, amount: f64| {
        check(copy_result(window, &ctx), amount);
    };
    delivered(&mut window, initial);
    click(&mut window, &ctx, "编辑");
    replace(
        &mut window,
        &ctx,
        &initial.to_string(),
        &desired.to_string(),
    );
    click(&mut window, &ctx, "应用本行");
    delivered(&mut window, desired);
    click(&mut window, &ctx, "撤销");
    delivered(&mut window, initial);
    click(&mut window, &ctx, "重做");
    delivered(&mut window, desired);
    assert!(exit_blocked(&ctx, &mut window));
    click(&mut window, &ctx, "返回编辑");
    click(&mut window, &ctx, "另存为…");
    #[cfg(feature = "factorio-editor")]
    {
        let saved = fs::read(&order).unwrap();
        let tabs = host.tabs().unwrap();
        assert_eq!(tabs.tabs.len(), 2);
        click(&mut window, &ctx, "factorio · 冶炼试验线 *");
        click(&mut window, &ctx, "撤销");
        assert!(!window.unsaved(), "{:#?}", host.tabs().unwrap());
        click(&mut window, &ctx, "重做");
        click(&mut window, &ctx, "另存为…");
        click(&mut window, &ctx, "关闭文档");
        click(&mut window, &ctx, "打开工程…");
        assert!(!window.unsaved(), "{:#?}", host.tabs().unwrap());
        click(&mut window, &ctx, "重新求解");
        click(&mut window, &ctx, "流量平衡");
        let output = frame(&mut window, &ctx, vec![]);
        let flow = labels(&output).collect::<Vec<_>>();
        // One iron ore per plate. Verify that reopening actually solved
        // the edited order, independently of the saved JSON layout.
        assert!(
            flow.contains(&"-12.25") && flow.contains(&"12.25"),
            "{flow:?}"
        );
        click(&mut window, &ctx, &format!("{game} · order.json"));
        assert_eq!(fs::read(&order).unwrap(), saved);
        delivered(&mut window, desired);
    }
    click(&mut window, &ctx, "关闭文档");
    click(&mut window, &ctx, "打开文档…");
    delivered(&mut window, desired);
    assert!(!exit_blocked(&ctx, &mut window));
    assert!(host.tabs().is_err());
}
