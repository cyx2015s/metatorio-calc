//! The binary selects providers. File ownership and window behavior live in the workspace.
use clap::Parser;
use metatorio_game_native::desktop;
use std::error::Error;

#[derive(Parser)]
#[command(about = "Metatorio 原生编辑器")]
struct Options {
    #[cfg(feature = "factorio-editor")]
    #[command(flatten)]
    projects: metatorio_factorio_native::desktop::Startup,
    /// 独立打开产线试算台
    #[cfg(feature = "activities")]
    #[arg(long)]
    #[cfg_attr(feature = "factorio-editor", arg(conflicts_with = "factorio"))]
    processes: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    let title = match option_env!("METATORIO_PREVIEW_ID") {
        Some(_) => "Metatorio 2.0 预览版 · 原生编辑器",
        None => "Metatorio · 原生编辑器",
    };
    let options = Options::parse();
    #[cfg(not(any(feature = "factorio-editor", feature = "activities")))]
    let _ = options;
    #[cfg(feature = "activities")]
    if options.processes {
        let mut panel = metatorio_activity_native::ProcessPanel::from_providers(
            metatorio_bundle::CATALOG.configured().loaders,
        );
        return desktop::run_tool("Metatorio · 产线试算台", move |ui| {
            panel.show(ui);
            (panel.unsaved(), panel.writing())
        });
    }
    #[cfg(feature = "factorio-editor")]
    if let Some(mut panel) = options.projects.profile(metatorio_bundle::BUNDLED) {
        return desktop::run_tool("Metatorio · 规则编辑", move |ui| {
            panel.show(ui, metatorio_factorio_native::desktop::save_profile);
            (panel.unsaved(), panel.pending())
        });
    }
    let runtime = desktop::workers()?;
    let services = metatorio_bundle::Services::configured()?;
    #[cfg(feature = "factorio-editor")]
    let projects = runtime.block_on(
        options
            .projects
            .open(services.factorio()?, &metatorio_bundle::app_data_dir()?),
    )?;
    desktop::run(title, runtime, services.documents, move |ctx, workers| {
        #[cfg(not(feature = "factorio-editor"))]
        let _ = (ctx, workers);
        Ok(vec![
            #[cfg(feature = "factorio-editor")]
            metatorio_factorio_native::desktop::attach(projects, ctx, workers)?.mount(),
        ])
    })
}
