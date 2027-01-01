//! Native project editor with a headless egui frame driver for regression tests.

mod assets;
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

/// Frozen activity exports always need a new path. Editable documents
/// retain a separate file binding in the document host.
#[cfg(any(feature = "workspace", test))]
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

// Frozen activity copies are exports. A different process claiming the same
// name must not result in an overwritten or torn file.
#[test]
fn two_workbenches_cannot_both_publish_a_new_copy() {
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command as Process, Stdio};
    const CHILD: &str = "METATORIO_WORKBENCH_SAVE_TEST_CHILD";
    const NAME: &str = "同时另存.mactivity";
    let publish = |path: &std::path::Path, text: &str| match crate::write_new(path, text) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(error) => panic!("unexpected publication error: {error}"),
    };
    let other = "外部副本\r\n".repeat(8000);
    if std::env::var_os(CHILD).is_some() {
        assert!(
            std::env::current_dir()
                .unwrap()
                .canonicalize()
                .unwrap()
                .starts_with(std::env::temp_dir().canonicalize().unwrap())
        );
        println!("ready");
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_exact(&mut [0]).unwrap();
        println!("published={}", publish(std::path::Path::new(NAME), &other));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let ours = "本机副本\n".repeat(9000);
    let mut process = Process::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .current_dir(dir.path())
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(process.stdout.take().unwrap());
    assert!(
        output
            .by_ref()
            .lines()
            .any(|line| line.unwrap().ends_with("ready"))
    );
    process.stdin.take().unwrap().write_all(&[1]).unwrap();
    let won = publish(&path, &ours);
    let mut result = String::new();
    output.read_to_string(&mut result).unwrap();
    assert!(process.wait().unwrap().success());
    assert!(result.contains(&format!("published={}", !won)), "{result}");
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        if won { ours } else { other }
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
