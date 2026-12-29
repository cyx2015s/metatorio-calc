//! Independent authoring host. Run with --example feeder --features cli,installation.
//! Only this example chooses and loads these scripts. A saved order is usable
//! by any DSP host with the native logistics policy, including a Lua-free build.
mod author;

fn main() -> std::process::ExitCode {
    let mut app = ecs_app::App::new()
        .add(metatorio_dsp::install)
        .add(metatorio_dsp_logistics::install);
    if let Err(error) = author::install(&mut app) {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    metatorio_games::cli::run(app)
}
