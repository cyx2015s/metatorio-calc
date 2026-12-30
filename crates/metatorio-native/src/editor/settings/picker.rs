use super::super::catalog::Search;
use super::{
    Key, ResolvedSettings, SettingAction as Edit, Ui,
    controls::{Amount, Number, title},
};
use metatorio_core::{Accessible, IdWithQuality};
use metatorio_data::{
    CraftingMachineComponent, MiningDrillComponent, ModuleComponent, OffshorePumpComponent,
    TechnologyComponent,
    store::{PrototypeGroup as Group, PrototypeRecord, PrototypeStore},
};
use metatorio_runtime::PlanningAction as Plan;
use metatorio_runtime::settings::{SettingField as _, fields};
use metatorio_shell::app::{technology_base_level, technology_max_level_value};

pub(super) struct Picker {
    key: Key,
    quality: Option<String>,
    catalog: Search,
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
            catalog: Search::new(group),
            quality: None,
        }
    }

    fn include(key: Key, record: PrototypeRecord<'_>) -> bool {
        match key {
            fields::InfiniteLevels::KEY => {
                record
                    .component::<TechnologyComponent>()
                    .is_some_and(|tech| {
                        technology_max_level_value(tech, &record.name)
                            .is_none_or(|max| max > technology_base_level(&record.name))
                    })
            }
            fields::MachinePreferences::KEY => {
                record.component::<CraftingMachineComponent>().is_some()
                    || record.component::<MiningDrillComponent>().is_some()
                    || record.component::<OffshorePumpComponent>().is_some()
            }
            fields::EnumerateModules::KEY => record.component::<ModuleComponent>().is_some(),
            fields::ReactorNeighbours::KEY => {
                metatorio_runtime::prototype::supports_reactor_neighbours(record)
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
        if self.key == fields::Milestones::KEY {
            ui.horizontal(|ui| {
                for (group, label) in [
                    (Group::Item, "物品"),
                    (Group::Technology, "科技"),
                    (Group::Recipe, "配方"),
                ] {
                    ui.selectable_value(&mut self.catalog.group, group, label);
                }
            });
            ui.weak("新里程碑默认解锁，添加后可以切换。");
        }
        if self.catalog.bind(store) {
            self.quality = None;
        }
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
                self.catalog.input(ui);
                ui.button("返回列表").clicked()
            })
            .inner;
        if cancel {
            return (None, true);
        }
        let mut action = None;
        let group = self.catalog.group;
        self.catalog.show(
            ui,
            store,
            |r| Self::include(self.key, r),
            |ui, record| {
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
                            let node = match group {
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
            },
        );
        (action, number.is_some())
    }
}
