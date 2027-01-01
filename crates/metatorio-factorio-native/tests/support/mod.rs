use metatorio_factorio_native::session::{Dialog, Session};

/// Drive the project view without window chrome. End-to-end tab and file
/// actions are exercised by the installed desktop, not emulated here.
pub fn render(session: &mut Session, ctx: &egui::Context) -> Option<Dialog> {
    session.poll(ctx).unwrap();
    session.draw(ctx)
}
