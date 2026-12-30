//! A row draft belongs to one published ticket. Preset selection and consent
//! belong to the open project and survive a successful edit or history move.
use egui::{CollapsingHeader, ComboBox, TextEdit, Ui};
use metatorio_games::worksheet::{
    CellInput, RowEdit, SheetField, SheetGroup, SheetRow, SolvePreset, Worksheet,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Sheet {
    data: Option<Worksheet>,
    draft: Option<Draft>,
    generation: u64,
    preset: String,
    // Installation indices are stable until the document is closed. A new
    // explanation on the same preset requires the user's approval again.
    approvals: Vec<(usize, usize, String, String)>,
}

struct Draft {
    group: usize,
    row: Option<usize>,
    values: BTreeMap<String, String>,
    filters: BTreeMap<String, String>,
}

pub(super) enum Action {
    Read,
    Solve,
    Edit(RowEdit),
}

impl Sheet {
    pub(super) fn editing(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn invalidate(&mut self) {
        self.data = None;
        self.draft = None;
    }

    pub(super) fn switch(&mut self) {
        self.invalidate();
        self.preset.clear();
    }

    pub(super) fn load(&mut self, data: Worksheet) {
        if !data.presets.iter().any(|p| p.id == self.preset) {
            self.preset = data
                .presets
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        self.data = Some(data);
    }

    fn selected(&self) -> Option<&SolvePreset> {
        self.data
            .as_ref()?
            .presets
            .iter()
            .find(|p| p.id == self.preset)
    }

    fn needs_consent(&self, (operation, provider): (usize, usize)) -> Option<&str> {
        let preset = self.selected()?;
        let notice = preset.consent.as_deref()?;
        if self.approvals.iter().any(|(op, p, id, message)| {
            (*op, *p) == (operation, provider) && id == &preset.id && message == notice
        }) {
            return None;
        }
        Some(notice)
    }

    pub(super) fn solve(&self, source: (usize, usize)) -> Option<String> {
        if self.needs_consent(source).is_some() {
            return None;
        }
        Some(self.selected()?.input.clone())
    }

    pub(super) fn show(&mut self, ui: &mut Ui, source: (usize, usize)) -> Option<Action> {
        let Some(sheet) = &self.data else {
            return ui.button("读取工作表").clicked().then_some(Action::Read);
        };
        if let Some(draft) = &mut self.draft {
            let group = &sheet.groups[draft.group];
            let row = draft.row.map(|i| &group.rows[i]);
            ui.heading(&group.title);
            if let Some(row) = row
                && !row.title.is_empty()
            {
                ui.label(&row.title);
            }
            ui.push_id(("draft", self.generation), |ui| {
                for field in &group.fields {
                    ui.push_id(&field.id, |ui| draft.field(ui, sheet, field));
                }
            });
            if ui.button("应用本行").clicked() {
                return Some(Action::Edit(RowEdit::Set {
                    group: group.id.clone(),
                    row: row.map(|r| r.id.clone()),
                    values: draft.values.clone(),
                }));
            }
            if ui.button("放弃草稿").clicked() {
                self.draft = None;
            }
            return None;
        }
        let mut action = None;
        if !sheet.presets.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for preset in &sheet.presets {
                    if ui
                        .selectable_label(preset.id == self.preset, &preset.title)
                        .clicked()
                    {
                        self.preset.clone_from(&preset.id);
                        action = Some(Action::Solve);
                    }
                }
            });
            if let Some(preset) = self.selected() {
                ui.weak(&preset.description);
            }
            if let Some(notice) = self.needs_consent(source) {
                ui.colored_label(ui.visuals().warn_fg_color, notice);
                if ui.button("同意并求解").clicked() {
                    let approval = (source.0, source.1, self.preset.clone(), notice.to_owned());
                    self.approvals.push(approval);
                    action = Some(Action::Solve);
                }
            } else if ui.button("重新求解").clicked() {
                action = Some(Action::Solve);
            }
        }
        for (index, group) in sheet.groups.iter().enumerate() {
            CollapsingHeader::new(&group.title)
                .id_salt(&group.id)
                .default_open(group.expanded)
                .show(ui, |ui| {
                    if !group.description.is_empty() {
                        ui.weak(&group.description);
                    }
                    for (i, row) in group.rows.iter().enumerate() {
                        ui.push_id(&row.id, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("编辑").clicked() {
                                    self.draft = Some(Draft::new(index, group, Some((i, row))));
                                }
                                if row.removable && ui.button("移除").clicked() {
                                    action = Some(Action::Edit(RowEdit::Remove {
                                        group: group.id.clone(),
                                        row: row.id.clone(),
                                    }));
                                }
                                if !row.title.is_empty() {
                                    ui.strong(&row.title);
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                for field in &group.fields {
                                    let raw = row.values.get(&field.id).map_or("", String::as_str);
                                    let text = match &field.input {
                                        CellInput::Choice { list } => {
                                            title(sheet, list, raw).to_owned()
                                        }
                                        CellInput::Number { unit } if !raw.is_empty() => {
                                            format!("{raw} {unit}")
                                        }
                                        _ => "未填写".into(),
                                    };
                                    ui.label(format!("{} {text}", field.title));
                                }
                            });
                        });
                    }
                    if let Some(add) = &group.add
                        && ui.button(add).clicked()
                    {
                        self.draft = Some(Draft::new(index, group, None));
                    }
                });
        }
        if self.draft.is_some() {
            self.generation += 1;
        }
        action
    }
}

fn title<'a>(sheet: &'a Worksheet, list: &str, raw: &'a str) -> &'a str {
    sheet
        .lists
        .get(list)
        .and_then(|choices| choices.iter().find(|c| c.value == raw))
        .map_or(if raw.is_empty() { "请选择" } else { raw }, |c| {
            c.title.as_str()
        })
}

impl Draft {
    fn new(index: usize, group: &SheetGroup, row: Option<(usize, &SheetRow)>) -> Self {
        let values = group
            .fields
            .iter()
            .map(|field| {
                let value = match row {
                    Some((_, row)) => row.values.get(&field.id).cloned().unwrap_or_default(),
                    None => field.initial.clone(),
                };
                (field.id.clone(), value)
            })
            .collect();
        Self {
            group: index,
            row: row.map(|(i, _)| i),
            values,
            filters: BTreeMap::new(),
        }
    }

    fn field(&mut self, ui: &mut Ui, sheet: &Worksheet, field: &SheetField) {
        let value = self.values.get_mut(&field.id).unwrap();
        ui.label(&field.title);
        match &field.input {
            CellInput::Number { unit } => {
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(value).desired_width(140.).hint_text(
                        if field.optional {
                            "可留空"
                        } else {
                            "必填"
                        },
                    ));
                    ui.weak(unit);
                });
            }
            CellInput::Choice { list } => {
                let Some(choices) = sheet.lists.get(list) else {
                    ui.weak("缺少选项列表");
                    return;
                };
                let filter = self.filters.entry(field.id.clone()).or_default();
                if choices.len() > 20 {
                    ui.add(TextEdit::singleline(filter).hint_text("按名称或编号筛选"));
                }
                ComboBox::from_id_salt("choice")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(title(sheet, list, value))
                    .show_ui(ui, |ui| {
                        for item in choices {
                            if item.title.contains(filter.as_str())
                                || item.value.contains(filter.as_str())
                            {
                                if ui
                                    .selectable_label(*value == item.value, &item.title)
                                    .clicked()
                                {
                                    value.clone_from(&item.value);
                                    filter.clear();
                                }
                            }
                        }
                    });
            }
        }
    }
}
