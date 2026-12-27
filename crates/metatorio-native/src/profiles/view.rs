use super::*;
use crate::editor::ACCENT;
use egui::{Button, Label, RichText, ScrollArea, TextEdit, Ui};
use metatorio_shell::profiles::ProfileOption;

fn title<'a>(row: &'a ProfileOption, value: &'a str) -> &'a str {
    if let FieldKind::Choice { options } = &row.field.kind
        && let Some(choice) = options.iter().find(|c| c.value == value)
    {
        return &choice.label;
    }
    value
}

fn detail(ui: &mut Ui, row: &ProfileOption) -> Option<String> {
    let field = &row.field;
    let FieldKind::Choice { options } = &field.kind else {
        return None;
    };
    let mut change = None;
    ui.heading(&field.label);
    ui.weak(&field.id);
    if !row.help.is_empty() {
        ui.label(&row.help);
    }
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
        let can_save = !self.pending()
            && self.error.is_none()
            && self
                .current
                .as_ref()
                .is_some_and(|d| d.preview.rules.is_some() && d.preview.blocked.is_empty());
        ui.horizontal(|ui| {
            ui.heading("规则选择器");
            if ui
                .add_enabled(can_save, Button::new("另存游戏数据…"))
                .on_hover_text("核对完整原型后写入新文件。可用 --dump 打开。")
                .clicked()
            {
                self.save(choose);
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
            if self.current.is_some() && ui.button("保留当前选择并继续").clicked() {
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
        if let Some((path, id)) = &self.saved {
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
        let mut edits = None;
        let fields = &preview.fields;
        let changed = fields
            .iter()
            .filter(|o| o.field.value != o.captured)
            .count();
        ui.horizontal(|ui| {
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
                    !self.pending() && changed != 0,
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
        let query = self.filter.trim().to_lowercase();
        let visible: Vec<_> = fields
            .iter()
            .enumerate()
            .filter(|(i, o)| {
                (!self.changed_only || o.field.value != o.captured)
                    && doc.search[*i].contains(&query)
            })
            .collect();
        let Some(&(first, _)) = visible.first() else {
            ui.weak("没有符合条件的选择项");
            if let Some(edits) = edits {
                self.edit(edits);
            }
            return;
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
                        let mark = if f.value == row.captured { "" } else { "●  " };
                        let text = format!("{mark}{}  ·  {}", f.label, title(row, &f.value));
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
                    .show(ui, |ui| detail(ui, row));
                if let Some(value) = result.inner {
                    // Always replay the whole draft against the original source, even
                    // when the previous combination was blocked and had no rules.
                    let mut next = doc.values.clone();
                    next[self.selected].value = value;
                    edits = Some(next);
                }
            });
        });
        if let Some(edits) = edits {
            self.edit(edits);
        }
    }
}
