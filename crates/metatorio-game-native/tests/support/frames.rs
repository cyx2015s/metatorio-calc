use super::Window;
use egui::{Context, Event, RawInput, Rect, pos2, vec2};
use std::time::{Duration, Instant};

pub fn frame(panel: &mut Window, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1024., 650.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| panel.frame(ctx))
}

pub fn visible(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => {
            let pos = t.pos + t.galley.size() * 0.5;
            s.clip_rect.contains(pos).then_some(pos)
        }
        _ => None,
    })
}

pub fn press(panel: &mut Window, ctx: &Context, label: &str) -> egui::FullOutput {
    let out = frame(panel, ctx, vec![]);
    let pos = visible(&out, label)
        .unwrap_or_else(|| panic!("missing {label} in {:?}", labels(&out).collect::<Vec<_>>()));
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(panel, ctx, vec![Event::PointerMoved(pos), button(true)]);
    frame(panel, ctx, vec![button(false)])
}

pub fn click(panel: &mut Window, ctx: &Context, label: &str) {
    press(panel, ctx, label);
    let deadline = Instant::now() + Duration::from_secs(30);
    while panel.pending() {
        assert!(Instant::now() < deadline, "pending {label}");
        std::thread::sleep(Duration::from_millis(3));
        frame(panel, ctx, vec![]);
    }
    // Recompute hover geometry after a progress bar disappears.
    frame(panel, ctx, vec![]);
}

pub fn replace(panel: &mut Window, ctx: &Context, before: &str, text: &str) {
    click(panel, ctx, before);
    frame(
        panel,
        ctx,
        vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            Event::Paste(text.into()),
        ],
    );
}

pub fn labels(output: &egui::FullOutput) -> impl Iterator<Item = &str> {
    output.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) if s.clip_rect.contains(t.pos + t.galley.size() * 0.5) => {
            Some(t.galley.text())
        }
        _ => None,
    })
}
