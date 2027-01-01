//! The binary selects providers. File ownership and window behavior live in the workspace.
use clap::Parser;
use metatorio_game_native::desktop;
use std::error::Error;

#[derive(Parser)]
#[command(about = "Metatorio 原生编辑器")]
struct Options {
    #[cfg(feature = "workspace")]
    #[command(flatten)]
    projects: metatorio_factorio_native::desktop::Startup,
    /// 独立打开产线试算台
    #[cfg(feature = "activities")]
    #[arg(long)]
    #[cfg_attr(feature = "workspace", arg(conflicts_with = "factorio"))]
    processes: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    const TITLE: &str = "Metatorio · 原生编辑器";
    let options = Options::parse();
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
    #[cfg(feature = "workspace")]
    {
        use metatorio_bundle::BUNDLED;
        if let Some(mut panel) = options.projects.profile(BUNDLED) {
            return desktop::run_tool("Metatorio · 规则编辑", move |ui| {
                panel.show(ui, metatorio_factorio_native::desktop::save_profile);
                (panel.unsaved(), panel.pending())
            });
        }
        let runtime = desktop::workers()?;
        let projects = runtime.block_on(
            options
                .projects
                .open(BUNDLED, &metatorio_bundle::app_data_dir()?),
        )?;
        desktop::run(
            TITLE,
            runtime,
            projects.documents().clone(),
            move |ctx, workers| {
                Ok(vec![
                    metatorio_factorio_native::desktop::attach(projects, ctx, workers)?.mount(),
                ])
            },
        )
    }
    #[cfg(not(feature = "workspace"))]
    {
        let _ = options;
        let host = metatorio_workspace::DocumentHost::new(metatorio_bundle::configured_games()?);
        desktop::run(
            TITLE,
            desktop::workers()?,
            std::sync::Arc::new(host),
            |_, _| Ok(vec![]),
        )
    }
}
