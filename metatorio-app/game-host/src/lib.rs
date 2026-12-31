//! Standalone desktop installation, also used by the WebView smoke test.
use ecs_app::App;
use metatorio_games::Games;

pub fn games() -> Result<Games, String> {
    let app = App::new().add(metatorio_dsp::install_core);
    #[cfg(feature = "tools")]
    let app = app.add(metatorio_dsp::tools::install);
    #[cfg(not(feature = "tools"))]
    let app = app.add(metatorio_dsp::tools::install_editors);
    #[cfg(feature = "logistics")]
    let app = app.add(metatorio_dsp_logistics::install);
    metatorio_games::finish(app, Games::assemble)
}
