//! Search only when a filter changes. Keep indices into the immutable store,
//! never cloned prototype lists or references across frames.
use super::{
    Key, ProjectAction as Edit, ResolvedSettings, Ui,
    controls::{Amount, Number, title},
};
use metatorio_core::{Accessible, IdWithQuality};
use metatorio_data::{
    TechnologyComponent,
    store::{PrototypeGroup as Group, PrototypeRecord, PrototypeStore},
};
use metatorio_runtime::PlanningAction as Plan;
use metatorio_shell::app::{technology_base_level, technology_max_level_value};

pub(super) struct Picker {
    key: Key,
    group: Group,
    quality: Option<String>,
    search: String,
    matches: Option<Vec<usize>>,
}

impl Picker {
    pub(super) fn new(key: Key) -> Self {
        let group = match key {
            Key::InfiniteLevels => Group::Technology,
            Key::MachinePreferences | Key::ReactorNeighbours => Group::Entity,
            Key::RecipeProductivity => Group::Recipe,
            Key::EnumerateModules | Key::Milestones => Group::Item,
            _ => unreachable!(),
        };
        Self {
            key,
            group,
            quality: None,
            search: String::new(),
            matches: None,
        }
    }

    fn include(&self, record: &PrototypeRecord) -> bool {
        match self.key {
            Key::InfiniteLevels => record
                .component::<TechnologyComponent>()
                .is_some_and(|tech| {
                    technology_max_level_value(tech, &record.name)
                        .is_none_or(|max| max > technology_base_level(&record.name))
                }),
            Key::MachinePreferences => {
                record.has("CraftingMachineComponent")
                    || record.has("MiningDrillComponent")
                    || record.has("OffshorePumpComponent")
            }
            Key::EnumerateModules => record.has("ModuleComponent"),
            Key::ReactorNeighbours => {
                record.has("ReactorComponent") || record.has("FusionReactorComponent")
            }
            _ => true,
        }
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
        if self.key == Key::Milestones {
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
        if matches!(self.key, Key::MachinePreferences | Key::EnumerateModules) {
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
        let Some(records) = store.group_map(self.group) else {
            ui.weak("当前游戏数据不含这类原型。");
            return (None, false);
        };
        let reset = self.matches.is_none();
        if reset {
            let query = self.search.trim().to_lowercase();
            self.matches = Some(
                records
                    .values()
                    .enumerate()
                    .filter(|(_, r)| {
                        self.include(r)
                            && (query.is_empty() || r.name.to_lowercase().contains(&query))
                    })
                    .map(|(i, _)| i)
                    .collect(),
            );
        }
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
                let Some((name, _)) = records.get_index(rows[i]) else {
                    continue;
                };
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
                        Key::Milestones => {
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
                        Key::MachinePreferences | Key::EnumerateModules => {
                            let id = IdWithQuality::new(name, self.quality.as_ref().unwrap());
                            if self.key == Key::MachinePreferences {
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
                        Key::InfiniteLevels => {
                            if pick(ui, s.infinite_levels.iter().any(|t| t.tech == *name)) {
                                *number = Some(Number::new(Amount::Research(name.clone()), 1));
                            }
                        }
                        Key::RecipeProductivity => {
                            if pick(ui, s.recipe_productivity.iter().any(|r| r.recipe == *name)) {
                                *number = Some(Number::new(Amount::Recipe(name.clone()), 0));
                            }
                        }
                        Key::ReactorNeighbours => {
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
