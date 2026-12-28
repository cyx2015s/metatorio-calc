//! A production picker lives only while its row draft is open. The catalog
//! and the row are borrowed together from the currently validated frame.
use super::{
    IdWithQuality, MechanicAction as Edit, MechanicComponents, PrototypeStore, Ui, WARN,
    editor_qualities,
};
use crate::{editor::catalog::Search, project::Rows};
use metatorio_data::{
    ResourceEntityComponent,
    store::{PrototypeGroup as Group, PrototypeRecord},
};
use metatorio_runtime::validate::{MechanicOptions as Choices, MechanicPicker as Pick};
use metatorio_runtime::{MechanicId, state::read::LocalEditPreview};

enum Field {
    Recipe(String),
    Resource,
    Machine(String),
    Item(String),
    Fluid,
}

impl Field {
    fn edit(&self, name: &str) -> Edit {
        match self {
            Self::Recipe(q) => Edit::SetRecipe(IdWithQuality::new(name, q)),
            Self::Resource => Edit::SetResource(name.to_owned()),
            Self::Machine(q) => Edit::SetMachine(IdWithQuality::new(name, q)),
            Self::Item(q) => Edit::SetItem(IdWithQuality::new(name, q)),
            Self::Fluid => Edit::SetFluid(name.to_owned()),
        }
    }
}

pub(super) struct Picker {
    field: Field,
    results: Search,
    allowed: Result<Option<Vec<String>>, String>,
    name: String,
    qualities: Vec<String>,
    preview: Option<Result<LocalEditPreview, String>>,
}

impl Picker {
    pub(super) fn available(store: &PrototypeStore, row: MechanicComponents<'_>) -> bool {
        row.recipe.is_some()
            || row.resource.is_some()
            || row.item.is_some()
            // Fluid converters have no machine. A solid generator retains
            // serialized fluid data but has no active working-fluid inlet.
            || (row.fluid.is_some()
                && (row.machine.is_none() || row.temperature_fields(Some(store)).input.is_some()))
    }

    pub(super) fn open(
        ui: &mut Ui,
        store: &PrototypeStore,
        row: MechanicComponents<'_>,
    ) -> Option<Self> {
        let (field, name, group, pick) = ui
            .horizontal_wrapped(|ui| {
                if let Some(item) = row.item {
                    return ui.button("更换物品").clicked().then(|| {
                        (
                            Field::Item(item.quality.clone()),
                            &item.id,
                            Group::Item,
                            Some(Pick::Item),
                        )
                    });
                }
                if let Some(fluid) = row.fluid {
                    return ui.button("更换流体").clicked().then_some((
                        Field::Fluid,
                        fluid,
                        Group::Fluid,
                        Some(Pick::WorkingFluid),
                    ));
                }
                let machine = row.machine?;
                if let Some(recipe) = row.recipe
                    && ui.button("更换配方").clicked()
                {
                    return Some((
                        Field::Recipe(recipe.quality.clone()),
                        &recipe.id,
                        Group::Recipe,
                        None,
                    ));
                }
                if let Some(resource) = row.resource
                    && ui.button("更换资源").clicked()
                {
                    return Some((
                        Field::Resource,
                        resource,
                        Group::Entity,
                        Some(Pick::Resource),
                    ));
                }
                ui.button("更换机器").clicked().then(|| {
                    (
                        Field::Machine(machine.quality.clone()),
                        &machine.id,
                        Group::Entity,
                        Some(Pick::Machine),
                    )
                })
            })
            .inner?;
        let allowed = pick.map_or(Ok(None), |p| match p.options(store, row) {
            Err(e) => Err(e.to_string()),
            Ok(Some(
                Choices::Machine { names }
                | Choices::MiningMachine { names }
                | Choices::Resource { names }
                | Choices::Item { names }
                | Choices::Fluid { names },
            )) => Ok(Some(names)),
            Ok(None) if !matches!(field, Field::Machine(_)) => Ok(None),
            _ => Err("设备选项与当前操作不一致".to_owned()),
        });
        let mut results = Search::new(group);
        results.bind(store);
        Some(Self {
            qualities: if matches!(field, Field::Resource | Field::Fluid) {
                vec![]
            } else {
                editor_qualities(Some(store))
            },
            field,
            results,
            allowed,
            name: name.clone(),
            preview: None,
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        id: MechanicId,
        row: MechanicComponents<'_>,
    ) -> Option<Edit> {
        let allowed = match &self.allowed {
            Ok(names) => names,
            Err(e) => {
                ui.colored_label(WARN, e);
                return None;
            }
        };
        // An unfinished mining row can be unfiltered, but a building
        // with a pickup result must never be offered as a resource.
        let resource = matches!(self.field, Field::Resource);
        let include = |record: PrototypeRecord<'_>| {
            if let Some(names) = allowed {
                return names.binary_search(&record.name).is_ok();
            }
            !resource || record.component::<ResourceEntityComponent>().is_some()
        };
        let known = store
            .get(self.results.group, &self.name)
            .is_some_and(include);
        let mut valid = known;
        ui.separator();
        ui.strong(if self.name.is_empty() {
            "尚未选择"
        } else {
            self.name.as_str()
        });
        if !known && !self.name.is_empty() {
            ui.colored_label(WARN, "当前原型不可用，请重选。");
        }
        if let Field::Recipe(q) | Field::Machine(q) | Field::Item(q) = &mut self.field {
            ui.horizontal_wrapped(|ui| {
                ui.label("品质");
                for name in &self.qualities {
                    if ui.selectable_label(q == name, name).clicked() {
                        q.clone_from(name);
                        self.preview = None;
                    }
                }
            });
            if !self.qualities.contains(q) {
                valid = false;
                ui.colored_label(WARN, format!("品质 {q} 不可用，请重选。"));
            }
        }
        let changed = |current: &IdWithQuality, grade: &str| {
            current.id != self.name || current.quality != grade
        };
        let (label, changed) = match &self.field {
            Field::Resource => ("应用资源", row.resource? != &self.name),
            Field::Recipe(q) => ("应用配方", changed(row.recipe?, q)),
            Field::Machine(q) => ("应用机器", changed(row.machine?, q)),
            Field::Item(q) => ("应用物品", changed(row.item?, q)),
            Field::Fluid => ("应用流体", row.fluid? != &self.name),
        };
        let action = || self.field.edit(&self.name);
        valid &= changed;
        if valid {
            // The row guard covers the catalog and inherited preferences.
            // A repaint with the same selection never runs another trial.
            let preview = self.preview.get_or_insert_with(|| {
                rows.preview_local_edit(store, id, action())
                    .map_err(|e| e.to_string())
            });
            match preview {
                Err(error) => {
                    valid = false;
                    ui.colored_label(WARN, error.as_str());
                }
                Ok(changes) => {
                    if let Some(machine) = &changes.machine {
                        ui.label(format!("换用 {} · {}", machine.id, machine.quality));
                    }
                    if changes.removed_modules > 0 {
                        ui.colored_label(
                            WARN,
                            format!("将移除末尾 {} 个插件", changes.removed_modules),
                        );
                    }
                    if !changes.cleared_fields.is_empty() {
                        ui.colored_label(
                            WARN,
                            format!("将清空{}", changes.cleared_fields.join("、")),
                        );
                    }
                    for issue in &changes.issues {
                        ui.colored_label(WARN, issue);
                    }
                }
            }
        }
        if ui.add_enabled(valid, egui::Button::new(label)).clicked() {
            return Some(action());
        }
        self.results.input(ui);
        self.results.show(ui, store, include, |ui, r| {
            let button = egui::Button::new(&r.name)
                .selected(self.name == r.name)
                .truncate();
            if ui
                .add_sized([ui.available_width(), 25.], button)
                .on_hover_text(&r.name)
                .clicked()
            {
                self.name.clone_from(&r.name);
                self.preview = None;
            }
        });
        None
    }
}
