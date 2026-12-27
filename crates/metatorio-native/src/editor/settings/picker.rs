//! Search only when a filter changes. Keep IDs in the immutable store,
//! never cloned prototype lists or references across frames.
use super::{
    Key, ProjectAction as Edit, ResolvedSettings, Ui,
    controls::{Amount, Number, title},
};
use metatorio_core::{Accessible, IdWithQuality};
use metatorio_data::{
    TechnologyComponent,
    store::{PrototypeGroup as Group, PrototypeId, PrototypeRecord, PrototypeStore},
};
use metatorio_runtime::PlanningAction as Plan;
use metatorio_runtime::settings::{SettingField as _, fields};
use metatorio_shell::app::{technology_base_level, technology_max_level_value};

pub(super) struct Picker {
    key: Key,
    group: Group,
    quality: Option<String>,
    search: String,
    first: Option<PrototypeId>,
    matches: Option<Vec<PrototypeId>>,
}

impl Picker {
    pub(super) fn new(key: Key) -> Self {
        let group = match key {
            fields::InfiniteLevels::KEY => Group::Technology,
            fields::MachinePreferences::KEY | fields::ReactorNeighbours::KEY => Group::Entity,
            fields::RecipeProductivity::KEY => Group::Recipe,
            fields::EnumerateModules::KEY | fields::Milestones::KEY => Group::Item,
            _ => unreachable!(),
        };
        Self {
            key,
            group,
            quality: None,
            search: String::new(),
            first: None,
            matches: None,
        }
    }

    fn include(&self, record: PrototypeRecord<'_>) -> bool {
        match self.key {
            fields::InfiniteLevels::KEY => {
                record
                    .component::<TechnologyComponent>()
                    .is_some_and(|tech| {
                        technology_max_level_value(tech, &record.name)
                            .is_none_or(|max| max > technology_base_level(&record.name))
                    })
            }
            fields::MachinePreferences::KEY => {
                record.has("CraftingMachineComponent")
                    || record.has("MiningDrillComponent")
                    || record.has("OffshorePumpComponent")
            }
            fields::EnumerateModules::KEY => record.has("ModuleComponent"),
            fields::ReactorNeighbours::KEY => {
                record.has("ReactorComponent") || record.has("FusionReactorComponent")
            }
            _ => true,
        }
    }

    // IDs include their owning World. Check the entire group, including
    // when a previous search returned no rows. A replacement context may
    // have the same names in the same order with different capabilities.
    fn bind(&mut self, store: &PrototypeStore) {
        let first = store.group(self.group).next().map(|record| record.id());
        if self.first != first {
            self.first = first;
            self.matches = None;
            self.quality = None;
        }
    }

    fn refresh(&mut self, store: &PrototypeStore) -> bool {
        if self.matches.is_some() {
            return false;
        }
        let query = self.search.trim().to_lowercase();
        self.matches = Some(
            store
                .group(self.group)
                .filter(|&r| {
                    self.include(r) && (query.is_empty() || r.name.to_lowercase().contains(&query))
                })
                .map(|r| r.id())
                .collect(),
        );
        true
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        store: Option<&PrototypeStore>,
        active: &ResolvedSettings,
        number: &mut Option<Number>,
    ) -> (Option<Edit>, bool) {
        let Some(store) = store else {
            return (None, true);
        };
        let s = &active.settings;
        let p = &active.planning;
        if self.key == fields::Milestones::KEY {
            ui.horizontal(|ui| {
                for (group, label) in [
                    (Group::Item, "物品"),
                    (Group::Technology, "科技"),
                    (Group::Recipe, "配方"),
                ] {
                    if ui.selectable_value(&mut self.group, group, label).changed() {
                        self.matches = None;
                    }
                }
            });
            ui.weak("新里程碑默认解锁，添加后可以切换。");
        }
        self.bind(store);
        if matches!(
            self.key,
            fields::MachinePreferences::KEY | fields::EnumerateModules::KEY
        ) {
            let q = self.quality.get_or_insert_with(|| s.major_quality.clone());
            ui.horizontal_wrapped(|ui| {
                ui.label("品质");
                for value in store.quality_order() {
                    ui.selectable_value(q, value.clone(), value);
                }
            });
        }
        let cancel = ui
            .horizontal(|ui| {
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("搜索原型名")
                            .desired_width(260.),
                    )
                    .changed()
                {
                    self.matches = None;
                }
                ui.button("返回列表").clicked()
            })
            .inner;
        if cancel {
            return (None, true);
        }
        if self.first.is_none() {
            ui.weak("当前游戏数据不含这类原型。");
            return (None, false);
        }
        let reset = self.refresh(store);
        let rows = self.matches.as_deref().unwrap_or_default();
        ui.weak(format!("匹配 {} 项", rows.len()));
        let mut scroll = egui::ScrollArea::vertical()
            .max_height(260.)
            .id_salt("choices");
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut action = None;
        scroll.show_rows(ui, 25., rows.len(), |ui, range| {
            for i in range {
                let Some(record) = store.record(rows[i]) else {
                    continue;
                };
                let name = &record.name;
                let pick = |ui: &mut Ui, exists: bool| {
                    ui.add_enabled(
                        !exists,
                        egui::Button::new(if exists { "已添加" } else { "添加" }),
                    )
                    .clicked()
                };
                ui.horizontal(|ui| {
                    title(ui, name.clone(), 82.);
                    match self.key {
                        fields::Milestones::KEY => {
                            let node = match self.group {
                                Group::Item => Accessible::Item(name.clone()),
                                Group::Technology => Accessible::Tech(name.clone()),
                                Group::Recipe => Accessible::Recipe(name.clone()),
                                _ => unreachable!(),
                            };
                            if pick(ui, s.milestones.iter().any(|m| m.node == node)) {
                                action = Some(Edit::AddMilestone {
                                    node,
                                    unlocked: true,
                                });
                            }
                        }
                        fields::MachinePreferences::KEY | fields::EnumerateModules::KEY => {
                            let id = IdWithQuality::new(name, self.quality.as_ref().unwrap());
                            if self.key == fields::MachinePreferences::KEY {
                                if pick(ui, p.machine_preferences.contains(&id)) {
                                    action = Some(Edit::Planning(Plan::AddMachinePreference {
                                        machine: id,
                                    }));
                                }
                            } else if pick(ui, p.enumerate_modules.contains(&id)) {
                                action =
                                    Some(Edit::Planning(Plan::AddEnumeratedModule { module: id }));
                            }
                        }
                        fields::InfiniteLevels::KEY => {
                            if pick(ui, s.infinite_levels.iter().any(|t| t.tech == *name)) {
                                *number = Some(Number::new(Amount::Research(name.clone()), 1));
                            }
                        }
                        fields::RecipeProductivity::KEY => {
                            if pick(ui, s.recipe_productivity.iter().any(|r| r.recipe == *name)) {
                                *number = Some(Number::new(Amount::Recipe(name.clone()), 0));
                            }
                        }
                        fields::ReactorNeighbours::KEY => {
                            if pick(ui, s.reactor_neighbours.contains_key(name)) {
                                *number = Some(Number::new(Amount::Neighbours(name.clone()), 3));
                            }
                        }
                        _ => unreachable!(),
                    }
                });
            }
        });
        (action, number.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn switching_data_invalidates_even_an_empty_search_and_identical_names() {
        let first = PrototypeStore::load(&json!({"recipe":{"same":{}}})).unwrap();
        let second = PrototypeStore::load(&json!({"recipe":{"same":{},"added":{}}})).unwrap();
        let mut picker = Picker::new(fields::RecipeProductivity::KEY);
        picker.search = "added".into();
        picker.bind(&first);
        assert!(picker.refresh(&first));
        assert!(picker.matches.as_ref().unwrap().is_empty());
        assert!(!picker.refresh(&first));

        picker.bind(&second);
        assert!(picker.refresh(&second));
        let rows = picker.matches.as_ref().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(second.record(rows[0]).unwrap().name, "added");
        assert!(first.record(rows[0]).is_none());

        picker.bind(&first);
        assert!(picker.refresh(&first));
        assert!(picker.matches.as_ref().unwrap().is_empty());
    }
}
