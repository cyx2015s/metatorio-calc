//! Native project editor with a headless egui frame driver for regression tests.

#[cfg(feature = "desktop")]
pub mod desktop;
#[cfg(feature = "workspace")]
pub mod editor;
pub mod games;
#[cfg(feature = "workspace")]
pub mod process;
#[cfg(feature = "workspace")]
pub mod profiles;
#[cfg(feature = "workspace")]
pub mod project;
#[cfg(feature = "workspace")]
pub mod scenario;
#[cfg(feature = "workspace")]
pub mod session;
#[cfg(feature = "workspace")]
mod solution;

/// A standalone workbench can publish a new file, never overwrite an input.
fn write_new(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::{io::Write, path::Path};
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

const ACCENT: egui::Color32 = egui::Color32::from_rgb(0, 99, 100);

/// The benchmark and the real desktop use the same fonts and spacing.
pub fn configure(ctx: &egui::Context) {
    use egui::{Color32, FontData, FontDefinitions, FontFamily};
    let mut fonts = FontDefinitions::default();
    let cjk = [
        r"C:\Windows\Fonts\msyh.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ]
    .iter()
    .find_map(|p| std::fs::read(p).ok())
    .map(FontData::from_owned)
    .unwrap_or_else(|| FontData::from_static(include_bytes!("../../../assets/font.ttf")));
    fonts.font_data.insert("CJK".into(), cjk.into());
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("CJK".into());
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(egui::Visuals::light());
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8., 6.);
        style.spacing.button_padding = egui::vec2(9., 5.);
        style.spacing.interact_size.y = 25.;
        style.spacing.window_margin = egui::Margin::same(13);
        style.visuals.panel_fill = Color32::from_rgb(247, 249, 250);
        style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(231, 237, 240);
        style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(40, 56, 65);
        style.visuals.selection.bg_fill = Color32::from_rgb(176, 226, 220);
        style.visuals.selection.stroke.color = ACCENT;
        style.visuals.hyperlink_color = ACCENT;
    });
}
