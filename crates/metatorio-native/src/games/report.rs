//! The game selects a short summary. Keep raw receipts opaque
//! until the user requests a preview or copies the exact original.
use egui::{ColorImage, Grid, ScrollArea, TextureHandle, Ui};
use metatorio_games::{GameQuery, ReportIcon, ReportView};
use metatorio_workspace::GameDocumentEdit;
use std::collections::HashMap;

pub(super) struct Answer {
    pub(super) query: GameQuery,
    raw: bool,
    // Table and row positions are stable only within this immutable reply.
    icons: HashMap<(usize, usize), TextureHandle>,
}

impl Answer {
    pub(super) fn new(query: GameQuery) -> Self {
        Self {
            query,
            raw: false,
            icons: HashMap::new(),
        }
    }
}

pub(super) fn proposals(
    ui: &mut Ui,
    answer: &GameQuery,
    generation: u64,
) -> Option<GameDocumentEdit> {
    let edits = &answer.actions;
    if edits.is_empty() {
        return None;
    }
    let mut choice = None;
    ScrollArea::vertical()
        .id_salt(("proposals", generation))
        .max_height((ui.available_height() * 0.4).max(48.))
        .show(ui, |ui| {
            for edit in edits {
                let source = format!("{}/{}", edit.capability, edit.provider);
                let label = if edits.len() == 1 {
                    edit.label.clone()
                } else {
                    format!("{} · {source}", edit.label)
                };
                if ui
                    .push_id(&edit.id, |ui| {
                        ui.button(label).on_hover_text(source).clicked()
                    })
                    .inner
                {
                    choice = Some(GameDocumentEdit::Adopt {
                        id: edit.id.clone(),
                    });
                }
            }
        });
    choice
}

pub(super) fn show(ui: &mut Ui, answer: &mut Answer, received: bool) {
    let Answer { query, raw, icons } = answer;
    let view = query
        .view
        .as_ref()
        .filter(|view| !(view.facts.is_empty() && view.notes.is_empty() && view.tables.is_empty()));
    let previous = *raw;
    ui.horizontal_wrapped(|ui| {
        if view.is_some() {
            ui.selectable_value(raw, false, "概览");
            ui.selectable_value(raw, true, "原始 JSON");
        }
        copy(ui, &query.raw);
    });
    let reset = received || previous != *raw;
    let mut scroll = ScrollArea::vertical().id_salt("report");
    if reset {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    scroll.show(ui, |ui| match view {
        Some(view) if !*raw => summary(ui, view, reset, icons),
        _ => text_preview(ui, &query.raw),
    });
}

fn summary(
    ui: &mut Ui,
    view: &ReportView,
    reset: bool,
    icons: &mut HashMap<(usize, usize), TextureHandle>,
) {
    if !view.facts.is_empty() {
        Grid::new("report-facts")
            .max_col_width((ui.available_width() * 0.48).max(1.))
            .show(ui, |ui| {
                for fact in &view.facts {
                    ui.weak(&fact.label);
                    ui.strong(&fact.value);
                    ui.end_row();
                }
            });
    }
    for note in &view.notes {
        ui.label(note);
    }
    for (index, table) in view.tables.iter().enumerate() {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong(&table.title);
            ui.weak(if table.rows.len() < table.total {
                format!("显示 {} / {} 行", table.rows.len(), table.total)
            } else {
                format!("共 {} 行", table.total)
            });
        });
        let mut scroll = ScrollArea::horizontal().id_salt(("report-scroll", index));
        if reset {
            scroll = scroll.horizontal_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            Grid::new(("report-table", index))
                .striped(true)
                .max_col_width(210.)
                .show(ui, |ui| {
                    for label in &table.columns {
                        ui.strong(label);
                    }
                    ui.end_row();
                    for (number, row) in table.rows.iter().enumerate() {
                        let mut cells = row.cells.iter();
                        if let Some(icon) = &row.icon
                            && let Some(first) = cells.next()
                        {
                            ui.horizontal(|ui| {
                                thumbnail(ui, icon, icons, (index, number));
                                ui.add(egui::Label::new(first).wrap());
                            });
                        }
                        for cell in cells {
                            ui.label(cell);
                        }
                        ui.end_row();
                    }
                });
        });
    }
}

fn thumbnail(
    ui: &mut Ui,
    icon: &ReportIcon,
    icons: &mut HashMap<(usize, usize), TextureHandle>,
    key: (usize, usize),
) {
    let [w, h] = icon.size().map(|n| n as f32);
    let size = egui::vec2(w, h) * (ui.spacing().icon_width / w.max(h));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let texture = icons.entry(key).or_insert_with(|| {
            ui.ctx().load_texture(
                "report icon",
                ColorImage::from_rgba_unmultiplied(icon.size(), icon.pixels()),
                egui::TextureOptions::LINEAR,
            )
        });
        egui::Image::new((texture.id(), size)).paint_at(ui, rect);
    }
}

pub(super) fn preview(ui: &mut Ui, text: &str) {
    copy(ui, text);
    text_preview(ui, text);
}

fn copy(ui: &mut Ui, text: &str) {
    if ui.button("复制全文").clicked() {
        ui.ctx().copy_text(text.to_owned());
    }
}

fn text_preview(ui: &mut Ui, text: &str) {
    let end = text.floor_char_boundary(12_000);
    if end < text.len() {
        ui.weak("仅显示开头，复制可获取完整原文。");
    }
    ui.monospace(&text[..end]);
}
