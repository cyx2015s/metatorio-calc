//! All pending rows belong to one published ticket. Preset selection and consent
//! belong to the open project and survive a successful edit or history move.
use crate::assets::Icons;
use egui::{CollapsingHeader, ComboBox, TextEdit, Ui};
use metatorio_games::worksheet::{
    CellInput, RowEdit, SheetField, SheetGroup, SheetHint, SheetRow, SolvePreset, Worksheet,
};
use std::{collections::BTreeMap, sync::Arc};

// Positions only index this immutable sheet. Commands carry its native
// group and row IDs. None reserves one insertion per group.
type Address = (usize, Option<usize>);

#[derive(Default)]
pub(super) struct Sheet {
    data: Option<Arc<Worksheet>>,
    edits: Edits,
    preset: String,
    // Installation indices are stable until the document is closed. A new
    // explanation on the same preset requires the user's approval again.
    approvals: Vec<(usize, usize, String, String)>,
}

#[derive(Default)]
struct Edits {
    drafts: BTreeMap<Address, Draft>,
    locate: Option<Address>,
    together: bool,
    generation: u64,
}

struct Draft {
    generation: u64,
    change: RowEdit,
    filters: BTreeMap<String, String>,
}

pub(super) enum Action {
    Read,
    Solve,
    Edit(Vec<RowEdit>),
}

impl Sheet {
    pub(super) fn editing(&self) -> bool {
        !self.edits.drafts.is_empty()
    }

    pub(super) fn invalidate(&mut self) {
        self.data = None;
        self.edits = Edits::default();
    }

    pub(super) fn switch(&mut self) {
        self.invalidate();
        self.preset.clear();
    }

    pub(super) fn load(&mut self, data: Arc<Worksheet>) {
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
        Some(serde_json::json!({"preset": self.selected()?.id}).to_string())
    }

    pub(super) fn follow(&mut self, hint: &SheetHint) {
        let Some(sheet) = &self.data else { return };
        let Some((g, group)) = sheet
            .groups
            .iter()
            .enumerate()
            .find(|(_, g)| g.id == hint.group)
        else {
            return;
        };
        if let Some(id) = &hint.row {
            // Existing rows are navigation targets, never implicit edits.
            self.edits.locate = group
                .rows
                .iter()
                .position(|r| &r.id == id)
                .map(|r| (g, Some(r)));
        } else if group.add.is_some() && !self.editing() {
            let mut draft = edit_row(group, None);
            if let RowEdit::Set { values, .. } = &mut draft {
                values.extend(hint.initial.clone());
            }
            self.edits.stage((g, None), draft);
            self.edits.locate = self.edits.together.then_some((g, None));
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        source: (usize, usize),
        icons: &mut Icons,
    ) -> Option<Action> {
        let Some(sheet) = &self.data else {
            return ui.button("读取工作表").clicked().then_some(Action::Read);
        };
        let mut action = None;
        if !self.edits.together && !self.editing() && !sheet.presets.is_empty() {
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
        self.edits.show(ui, sheet, icons).or(action)
    }
}

impl Edits {
    fn stage(&mut self, key: Address, change: RowEdit) {
        self.generation += 1;
        self.drafts.entry(key).or_insert_with(|| Draft {
            generation: self.generation,
            change,
            filters: BTreeMap::new(),
        });
    }

    fn show(&mut self, ui: &mut Ui, sheet: &Worksheet, icons: &mut Icons) -> Option<Action> {
        if !self.together
            && let Some((&(g, r), draft)) = self.drafts.iter_mut().next()
        {
            let group = &sheet.groups[g];
            ui.heading(&group.title);
            if let Some(row) = r.map(|i| &group.rows[i])
                && !row.title.is_empty()
            {
                ui.label(&row.title);
            }
            draft.show(ui, sheet, group, icons);
            if ui
                .button(if r.is_some() {
                    "应用本行"
                } else {
                    "确认添加"
                })
                .clicked()
            {
                return Some(Action::Edit(vec![draft.change.clone()]));
            }
            if ui.button("一起修改").clicked() {
                self.together = true;
                self.locate = Some((g, r));
            }
            if ui.button("放弃草稿").clicked() {
                self.drafts.clear();
            }
            return None;
        }
        let mut action = None;
        let mut apply = false;
        if self.together {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("一起修改 · {} 行", self.drafts.len()));
                if self.drafts.is_empty() {
                    if ui.button("退出一起修改").clicked() {
                        self.together = false;
                    }
                } else {
                    apply = ui.button("应用全部").clicked();
                    if ui.button("放弃全部").clicked() {
                        self.drafts.clear();
                        self.together = false;
                    }
                }
            });
            ui.weak("可跨组选择多行。点击“应用全部”后一起生效，可一次撤销。");
        } else if ui.button("一起修改").clicked() {
            self.together = true;
        }
        for (index, group) in sheet.groups.iter().enumerate() {
            let locate = self.locate.is_some_and(|(g, _)| g == index);
            let header = CollapsingHeader::new(&group.title)
                .id_salt(&group.id)
                .default_open(group.expanded)
                .open(locate.then_some(true))
                .show(ui, |ui| {
                    if !group.description.is_empty() {
                        ui.weak(&group.description);
                    }
                    let rows = group
                        .rows
                        .iter()
                        .enumerate()
                        .map(|(i, row)| (Some(i), row.title.as_str()))
                        .chain(group.add.as_deref().map(|add| (None, add)));
                    for (i, title) in rows {
                        let key = (index, i);
                        let response = ui.push_id(key, |ui| self.row(ui, sheet, key, title, icons));
                        if let Some(command) = response.inner {
                            action = Some(command);
                        }
                        if self.locate == Some(key) {
                            response.response.scroll_to_me(Some(egui::Align::Center));
                        }
                    }
                });
            if locate && header.fully_open() {
                self.locate = None;
            }
        }
        if apply && !self.drafts.is_empty() {
            // Keep the drafts until the host acknowledges publication.
            action = Some(Action::Edit(
                self.drafts.values().map(|d| d.change.clone()).collect(),
            ));
        }
        action
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        sheet: &Worksheet,
        key: Address,
        title: &str,
        icons: &mut Icons,
    ) -> Option<Action> {
        let group = &sheet.groups[key.0];
        let row = key.1.map(|i| &group.rows[i]);
        if let Some(draft) = self.drafts.get_mut(&key) {
            let discard = ui
                .horizontal_wrapped(|ui| {
                    if !title.is_empty() {
                        ui.strong(title);
                    }
                    ui.button("放弃本行").clicked()
                })
                .inner;
            if let Some(row) = row
                && matches!(draft.change, RowEdit::Remove { .. })
            {
                summary(ui, sheet, group, row, icons);
            }
            draft.show(ui, sheet, group, icons);
            if discard {
                self.drafts.remove(&key);
            }
            return None;
        }
        let Some(row) = row else {
            if ui.button(title).clicked() {
                self.stage(key, edit_row(group, None));
            }
            return None;
        };
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let edit = ui.button("编辑");
            if self.locate == Some(key) {
                edit.request_focus();
            }
            if edit.clicked() {
                self.stage(key, edit_row(group, Some(row)));
            }
            if row.removable && ui.button("移除").clicked() {
                let remove = RowEdit::Remove {
                    group: group.id.clone(),
                    row: row.id.clone(),
                };
                if self.together {
                    self.stage(key, remove);
                } else {
                    action = Some(Action::Edit(vec![remove]));
                }
            }
            if !title.is_empty() {
                ui.strong(title);
            }
        });
        summary(ui, sheet, group, row, icons);
        action
    }
}

fn title<'a>(
    ui: &mut Ui,
    icons: &mut Icons,
    sheet: &'a Worksheet,
    list: &str,
    raw: &'a str,
) -> &'a str {
    match sheet
        .lists
        .get(list)
        .and_then(|choices| choices.iter().find(|c| c.value == raw))
    {
        Some(choice) => {
            if let Some(key) = &choice.icon {
                icons.show(ui, key);
            }
            &choice.title
        }
        None if raw.is_empty() => "请选择",
        None => raw,
    }
}

fn summary(ui: &mut Ui, sheet: &Worksheet, group: &SheetGroup, row: &SheetRow, icons: &mut Icons) {
    ui.horizontal_wrapped(|ui| {
        for field in &group.fields {
            let raw = row.values.get(&field.id).map_or("", String::as_str);
            let text = match &field.input {
                CellInput::Choice { list } => title(ui, icons, sheet, list, raw).to_owned(),
                CellInput::Number { unit } if !raw.is_empty() => format!("{raw} {unit}"),
                _ => "未填写".into(),
            };
            ui.label(format!("{} {text}", field.title));
        }
    });
}

fn edit_row(group: &SheetGroup, row: Option<&SheetRow>) -> RowEdit {
    let values = group
        .fields
        .iter()
        .map(|field| {
            let value = match row {
                Some(row) => row.values.get(&field.id).cloned().unwrap_or_default(),
                None => field.initial.clone(),
            };
            (field.id.clone(), value)
        })
        .collect();
    RowEdit::Set {
        group: group.id.clone(),
        row: row.map(|r| r.id.clone()),
        values,
    }
}

impl Draft {
    fn show(&mut self, ui: &mut Ui, sheet: &Worksheet, group: &SheetGroup, icons: &mut Icons) {
        let RowEdit::Set { values, .. } = &mut self.change else {
            ui.colored_label(ui.visuals().warn_fg_color, "待移除");
            return;
        };
        ui.push_id(("draft", self.generation), |ui| {
            for field in &group.fields {
                let value = values.get_mut(&field.id).unwrap();
                ui.push_id(&field.id, |ui| {
                    Self::field(ui, sheet, field, value, &mut self.filters, icons)
                });
            }
        });
    }

    fn field(
        ui: &mut Ui,
        sheet: &Worksheet,
        field: &SheetField,
        value: &mut String,
        filters: &mut BTreeMap<String, String>,
        icons: &mut Icons,
    ) {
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
                let filter = filters.entry(field.id.clone()).or_default();
                if choices.len() > 20 {
                    ui.add(TextEdit::singleline(filter).hint_text("按名称或编号筛选"));
                }
                ui.horizontal(|ui| {
                    let label = title(ui, icons, sheet, list, value);
                    ComboBox::from_id_salt("choice")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            for item in choices {
                                if item.title.contains(filter.as_str())
                                    || item.value.contains(filter.as_str())
                                {
                                    ui.horizontal(|ui| {
                                        if let Some(icon) = &item.icon {
                                            icons.show(ui, icon);
                                        }
                                        if ui
                                            .selectable_label(*value == item.value, &item.title)
                                            .clicked()
                                        {
                                            value.clone_from(&item.value);
                                            filter.clear();
                                        }
                                    });
                                }
                            }
                        });
                });
            }
        }
    }
}
