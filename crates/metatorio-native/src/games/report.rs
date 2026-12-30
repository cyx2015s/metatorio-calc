//! The game selects a short, text-only summary. Keep raw receipts opaque
//! until the user requests a preview or copies the exact original.
use egui::{Grid, ScrollArea, Ui};
use metatorio_games::{GameQuery, ReportView, host::GameDocumentEdit};

pub(super) fn proposals(
    ui: &mut Ui,
    answer: &GameQuery,
    game: &str,
    generation: u64,
) -> Option<GameDocumentEdit> {
    let edits = answer
        .view
        .as_ref()
        .map_or(&[][..], |view| view.edits.as_slice());
    if edits.is_empty() && answer.prepared.is_none() {
        return None;
    }
    let mut choice = None;
    ScrollArea::vertical()
        .id_salt(("proposals", generation))
        .max_height((ui.available_height() * 0.4).max(48.))
        .show(ui, |ui| {
            // A prepared version is independent of the optional report view.
            if let Some(prepared) = &answer.prepared
                && ui
                    .push_id(&prepared.id, |ui| ui.button(&prepared.label).clicked())
                    .inner
            {
                choice = Some(GameDocumentEdit::Adopt {
                    id: prepared.id.clone(),
                });
            }
            for (index, edit) in edits.iter().enumerate() {
                if edit.game != game {
                    continue;
                }
                let source = format!("{}/{}", edit.capability, edit.provider);
                let label = if edits.len() == 1 && answer.prepared.is_none() {
                    edit.label.clone()
                } else {
                    format!("{} · {source}", edit.label)
                };
                if ui
                    .push_id((generation, index), |ui| {
                        ui.button(label).on_hover_text(source).clicked()
                    })
                    .inner
                {
                    choice = Some(GameDocumentEdit::Apply {
                        capability: edit.capability.clone(),
                        provider: Some(edit.provider.clone()),
                        input: edit.input.clone(),
                    });
                }
            }
        });
    choice
}

pub(super) fn show(ui: &mut Ui, answer: &GameQuery, raw: &mut bool, received: bool) {
    let view = answer
        .view
        .as_ref()
        .filter(|view| !(view.facts.is_empty() && view.notes.is_empty() && view.tables.is_empty()));
    let previous = *raw;
    ui.horizontal_wrapped(|ui| {
        if view.is_some() {
            ui.selectable_value(raw, false, "概览");
            ui.selectable_value(raw, true, "原始 JSON");
        }
        copy(ui, &answer.raw);
    });
    let reset = received || previous != *raw;
    let mut scroll = ScrollArea::vertical().id_salt("report");
    if reset {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    scroll.show(ui, |ui| match view {
        Some(view) if !*raw => summary(ui, view, reset),
        _ => text_preview(ui, &answer.raw),
    });
}

fn summary(ui: &mut Ui, view: &ReportView, reset: bool) {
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
                        for cell in row {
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
