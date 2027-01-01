//! The game selects a short summary. Keep raw receipts opaque
//! until the user requests a preview or copies the exact original.
use crate::assets::Icons;
use egui::{Grid, ScrollArea, Ui};
use metatorio_games::{GameQuery, ReportView};
use metatorio_workspace::GameDocumentEdit;

pub(super) struct Answer {
    pub(super) query: GameQuery,
    raw: bool,
    first_frame: bool,
}

impl Answer {
    pub(super) fn new(query: GameQuery) -> Self {
        Self {
            query,
            raw: false,
            first_frame: true,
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

pub(super) fn show(ui: &mut Ui, answer: &mut Answer, icons: &mut Icons) {
    let Answer {
        query,
        raw,
        first_frame,
    } = answer;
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
    let reset = std::mem::take(first_frame) || previous != *raw;
    let mut scroll = ScrollArea::vertical().id_salt("report");
    if reset {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    scroll.show(ui, |ui| match view {
        Some(view) if !*raw => summary(ui, view, reset, icons),
        _ => text_preview(ui, &query.raw),
    });
}

fn summary(ui: &mut Ui, view: &ReportView, reset: bool, icons: &mut Icons) {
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
                    for row in &table.rows {
                        let mut cells = row.cells.iter();
                        if let Some(icon) = &row.icon
                            && let Some(first) = cells.next()
                        {
                            ui.horizontal(|ui| {
                                icons.show(ui, icon);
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
