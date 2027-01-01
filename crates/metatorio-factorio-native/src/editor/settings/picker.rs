use super::super::catalog::Search;
use super::{
    Key, ResolvedSettings, SettingAction as Edit, Ui,
    controls::{Amount, Number, title},
};
use metatorio_core::{Accessible, IdWithQuality};
use metatorio_data::{
    ModuleComponent, TechnologyComponent,
    store::{PrototypeGroup as Group, PrototypeRecord, PrototypeStore},
};
use metatorio_factorio_host::app::{technology_base_level, technology_max_level_value};
use metatorio_factorio_project::PlanningAction as Plan;
use metatorio_factorio_project::settings::{SettingField as _, fields};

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

    fn include(
        key: Key,
        store: &PrototypeStore,
        record: PrototypeRecord<'_>,
        quality: Option<&String>,
    ) -> bool {
        match key {
            fields::InfiniteLevels::KEY => {
                record
                    .component::<TechnologyComponent>()
                    .is_some_and(|tech| {
                        technology_max_level_value(tech, &record.name)
                            .is_none_or(|max| max > technology_base_level(&record.name))
                    })
            }
            fields::MachinePreferences::KEY => quality.is_some_and(|q| {
                store
                    .projection::<metatorio_factorio_catalog::prototype::RankedMachines>()
                    .grades(record)
                    .contains(q)
            }),
            fields::EnumerateModules::KEY => record.component::<ModuleComponent>().is_some(),
            fields::ReactorNeighbours::KEY => {
                metatorio_factorio_catalog::prototype::supports_reactor_neighbours(record)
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
                    if ui.selectable_value(q, value.clone(), value).changed() {
                        self.catalog.invalidate();
                    }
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
            |r| Self::include(self.key, store, r, self.quality.as_ref()),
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
                            let exists = s
                                .milestones
                                .iter()
                                .any(|m| m.node.name_in(group) == Some(name.as_str()));
                            if pick(ui, exists) {
                                action = Some(Edit::AddMilestone {
                                    node: Accessible::for_prototype(group, name.clone()),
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
