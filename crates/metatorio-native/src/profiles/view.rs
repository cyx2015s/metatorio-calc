use super::*;
use crate::editor::ACCENT;
use egui::{Button, Label, RichText, ScrollArea, TextEdit, Ui};
use metatorio_factorio_host::profiles::ProfileOption;

fn title<'a>(row: &'a ProfileOption, value: &'a str) -> &'a str {
    if let FieldKind::Choice { options } = &row.field.kind
        && let Some(choice) = options.iter().find(|c| c.value == value)
    {
        return &choice.label;
    }
    value
}

fn detail(ui: &mut Ui, row: &ProfileOption, draft: &mut String) -> Option<String> {
    let field = &row.field;
    let mut change = None;
    ui.heading(&field.label);
    ui.weak(&field.id);
    if !row.help.is_empty() {
        ui.label(&row.help);
    }
    let options = match &field.kind {
        FieldKind::Number { unit } => {
            ui.horizontal(|ui| {
                let edit = ui.add(
                    TextEdit::singleline(draft)
                        .id(egui::Id::new(("profile-number", &field.id)))
                        .desired_width((ui.available_width() - 64.).max(45.)),
                );
                if edit.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && *draft != field.value
                {
                    change = Some(draft.clone());
                }
                ui.add(Label::new(unit).truncate()).on_hover_text(unit);
            });
            ui.weak(format!(
                "采集值 {}{unit} · 上次预览 {}{unit}",
                row.captured, field.value
            ));
            if ui
                .add_enabled(*draft != row.captured, Button::new("恢复此项"))
                .clicked()
            {
                draft.clone_from(&row.captured);
            }
            return change;
        }
        FieldKind::Choice { options } => options,
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("采集时为「{}」", title(row, &row.captured)));
        if ui
            .add_enabled(field.value != row.captured, Button::new("恢复此项"))
            .clicked()
        {
            change = Some(row.captured.clone());
        }
    });
    ui.separator();
    for choice in options {
        let selected = choice.value == field.value;
        let button = ui.radio(selected, &choice.label);
        if button.clicked() && !selected {
            change = Some(choice.value.clone());
        }
        button.on_hover_ui(|ui| {
            ui.strong(&choice.value);
            if let Some(info) = row.details.get(&choice.value) {
                ui.label(info);
            }
        });
    }
    if let Some(description) = row.details.get(&field.value) {
        ui.separator();
        ui.strong("当前选择的影响");
        ui.label(description);
    }
    change
}

impl ProfilePanel {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        choose: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
    ) {
        self.poll();
        self.controls(ui, choose);
        if self.pending() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(30));
        }
    }

    fn controls(
        &mut self,
        ui: &mut Ui,
        choose: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
    ) {
        let can_save = self.current.as_ref().is_some_and(|d| self.can_save(d));
        let mut save = false;
        ui.horizontal(|ui| {
            ui.heading("规则选择器");
            if ui
                .add_enabled(can_save, Button::new("另存游戏数据…"))
                .on_hover_text("核对完整原型后写入新文件。可用 --dump 打开。")
                .clicked()
            {
                save = true;
            }
            if let Some(job) = &self.job {
                ui.spinner();
                ui.label(job.status);
            } else if self.unsaved() {
                ui.colored_label(ACCENT, "改选尚未保存");
            }
        });
        if let Some(message) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, message);
            if self
                .current
                .as_ref()
                .is_some_and(|d| d.values == self.draft)
                && ui.button("保留当前选择并继续").clicked()
            {
                self.error = None;
            }
        }
        let Some(doc) = self.current.clone() else {
            return;
        };
        let preview = &doc.preview;
        let sources = preview
            .providers
            .values()
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ");
        ui.horizontal(|ui| {
            ui.strong(format!("势力  {}", preview.force));
            ui.label(format!("存档  {}", preview.save));
            ui.monospace(&preview.base_context);
            ui.add(Label::new(&sources).truncate())
                .on_hover_text(sources);
        });
        ui.add(
            Label::new(RichText::new(format!("采集版本  {}", preview.revision)).weak()).truncate(),
        )
        .on_hover_text(&preview.revision);
        if let Some((path, id)) = &self.saved
            && !self.unsaved()
        {
            ui.horizontal(|ui| {
                ui.colored_label(ACCENT, format!("已保存  {id}"));
                if ui.button("复制路径").clicked() {
                    ui.ctx().copy_text(path.display().to_string());
                }
                ui.add(Label::new(path.display().to_string()).truncate())
                    .on_hover_text(path.display().to_string());
            });
        } else {
            ui.weak("此处仅做离线试选，不改游戏存档。另存时会验证原型，生成可用 --dump 打开的独立副本。");
        }
        if !preview.blocked.is_empty() || !preview.notes.is_empty() {
            ScrollArea::vertical()
                .id_salt("profile-notes")
                .max_height(90.)
                .show(ui, |ui| {
                    for reason in &preview.blocked {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            format!("无法另存 · {reason}"),
                        );
                    }
                    for note in &preview.notes {
                        ui.label(note);
                    }
                });
        }
        ui.separator();
        if let Some(edits) = self.form(ui, &doc) {
            self.edit(edits);
        } else if save {
            // Recheck after processing text input in this same frame.
            self.save(choose);
        }
    }

    fn form(&mut self, ui: &mut Ui, doc: &Document) -> Option<Vec<Change>> {
        let mut edits = None;
        let fields = &doc.preview.fields;
        let changed = fields
            .iter()
            .filter(|o| o.field.value != o.captured)
            .count();
        let pending = fields
            .iter()
            .zip(&self.draft)
            .filter(|(row, draft)| draft.value != row.field.value)
            .count();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .desired_width(270.)
                    .hint_text("搜索名称、选项、原型或效果"),
            );
            if ui.button("清空搜索").clicked() {
                self.filter.clear();
            }
            ui.checkbox(&mut self.changed_only, format!("只看改选 ({changed})"));
            if ui
                .add_enabled(
                    !self.pending() && (changed != 0 || pending != 0),
                    Button::new("全部恢复采集值"),
                )
                .clicked()
            {
                edits = Some(
                    fields
                        .iter()
                        .map(|row| Change {
                            id: row.field.id.clone(),
                            value: row.captured.clone(),
                        })
                        .collect(),
                );
            }
        });
        if pending != 0 {
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!("有 {pending} 项数字草稿。改选时会一并预览。"));
                ui.add_enabled_ui(!self.pending() && edits.is_none(), |ui| {
                    if ui.button("应用并预览").clicked() {
                        edits = Some(self.draft.clone());
                    }
                    if ui.button("放弃数字草稿").clicked() {
                        self.draft.clone_from(&doc.values);
                        self.error = None;
                    }
                });
            });
        }
        let query = self.filter.trim().to_lowercase();
        let visible: Vec<_> = fields
            .iter()
            .enumerate()
            .filter(|(i, o)| {
                (!self.changed_only
                    || o.field.value != o.captured
                    || self.draft[*i].value != o.field.value)
                    && doc.search[*i].contains(&query)
            })
            .collect();
        let Some(&(first, _)) = visible.first() else {
            ui.weak("没有符合条件的选择项");
            return edits;
        };
        if !visible.iter().any(|(i, _)| *i == self.selected) {
            self.selected = first;
        }
        ui.columns(2, |columns| {
            let left = &mut columns[0];
            left.strong(format!("选项  {} / {}", visible.len(), fields.len()));
            ScrollArea::vertical()
                .id_salt("profile-choices")
                .show(left, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    for (i, row) in visible {
                        let f = &row.field;
                        let value = &self.draft[i].value;
                        let mark = if *value != f.value {
                            "待应用  "
                        } else if f.value == row.captured {
                            ""
                        } else {
                            "●  "
                        };
                        let unit = match &f.kind {
                            FieldKind::Number { unit } => unit.as_str(),
                            FieldKind::Choice { .. } => "",
                        };
                        let text = format!("{mark}{}  ·  {}{unit}", f.label, title(row, value));
                        if ui
                            .selectable_label(self.selected == i, text)
                            .on_hover_text(&f.id)
                            .clicked()
                        {
                            self.selected = i;
                        }
                    }
                });
            let row = &fields[self.selected];
            let right = &mut columns[1];
            right.add_enabled_ui(!self.pending() && edits.is_none(), |ui| {
                let result = ScrollArea::vertical()
                    .id_salt(("profile-option", &row.field.id))
                    .show(ui, |ui| {
                        detail(ui, row, &mut self.draft[self.selected].value)
                    });
                if let Some(value) = result.inner {
                    // Always replay the whole draft against the original source, even
                    // when the previous combination was blocked and had no rules.
                    let mut next = self.draft.clone();
                    next[self.selected].value = value;
                    edits = Some(next);
                }
            });
        });
        edits
    }
}
