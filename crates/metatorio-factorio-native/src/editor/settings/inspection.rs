//! Registry-driven controls, including offline editing. An integer may not
//! round-trip through f64, so generic values are submitted as their JSON text.
use super::{Scope, View};
use egui::Ui;
use metatorio_factorio_project::{
    AppMessage, message::InspectionAction as Action, settings::InspectionEditor,
    state::read::ReadSettings,
};

struct Field {
    key: String,
    label: String,
    value: String,
    editor: InspectionEditor,
    explicit: bool,
}

pub(super) struct Page {
    pub visible: bool,
    scope: Scope,
    defaults: bool,
    fields: Vec<Field>,
    draft: Option<(usize, String)>,
}

impl Page {
    pub fn read(state: &View, settings: &ReadSettings, scope: Scope, defaults: bool) -> Self {
        let project = &settings.project_inspections;
        let local = &settings.local_inspections;
        let fields = state
            .document
            .inspection_controls()
            .iter()
            .map(|control| {
                let own = if defaults { project } else { local }.raw(&control.field);
                let value = own
                    .or_else(|| project.raw(&control.field))
                    .unwrap_or(&control.default_json);
                Field {
                    key: control.field.clone(),
                    label: control.label.clone(),
                    value: value.to_owned(),
                    explicit: own.is_some(),
                    editor: control.editor.clone(),
                }
            })
            .collect();
        Self {
            visible: false,
            scope,
            defaults,
            fields,
            draft: None,
        }
    }

    pub fn available(&self) -> bool {
        !self.fields.is_empty()
    }
    pub fn dirty(&self) -> bool {
        self.draft.is_some()
    }
    pub fn cancel(&mut self) {
        self.draft = None;
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<AppMessage> {
        ui.heading("前沿报告");
        let mut command = None;
        for (index, field) in self.fields.iter().enumerate() {
            ui.separator();
            ui.push_id(&field.key, |ui| {
                ui.label(&field.label).on_hover_text(&field.key);
                let mut edit = |action| {
                    command = Some(AppMessage::Inspection {
                        project: self.scope.project,
                        target: (!self.defaults).then_some(self.scope.target),
                        field: field.key.clone(),
                        action,
                    });
                };
                if let Some((i, text)) = &mut self.draft
                    && index == *i
                {
                    ui.text_edit_multiline(text);
                    if ui.button("应用 JSON").clicked() {
                        edit(Action::Set { json: text.clone() });
                    }
                    if ui.button("取消").clicked() {
                        self.draft = None;
                    }
                    return;
                }
                ui.add_enabled_ui(self.draft.is_none(), |ui| {
                    match &field.editor {
                        InspectionEditor::Toggle => {
                            let mut value = field.value == "true";
                            if ui.checkbox(&mut value, "启用").changed() {
                                edit(Action::Set {
                                    json: value.to_string(),
                                });
                            }
                        }
                        InspectionEditor::Json { presets } => {
                            if !presets.is_empty() {
                                ui.horizontal_wrapped(|ui| {
                                    for preset in presets {
                                        if ui
                                            .selectable_label(
                                                field.value == preset.json,
                                                &preset.label,
                                            )
                                            .clicked()
                                        {
                                            edit(Action::Set {
                                                json: preset.json.clone(),
                                            });
                                        }
                                    }
                                });
                            }
                            ui.monospace(&field.value);
                            if ui.button("编辑 JSON").clicked() {
                                self.draft = Some((index, field.value.clone()));
                            }
                        }
                    }
                    if field.explicit {
                        if ui
                            .button(if self.defaults {
                                "恢复插件默认值"
                            } else {
                                "恢复跟随"
                            })
                            .clicked()
                        {
                            edit(Action::Reset);
                        }
                    } else if self.defaults {
                        ui.weak("使用插件默认值");
                    } else if ui.button("跟随项目 · 复制为本地").clicked() {
                        edit(Action::Localize);
                    }
                });
            });
        }
        command
    }
}
