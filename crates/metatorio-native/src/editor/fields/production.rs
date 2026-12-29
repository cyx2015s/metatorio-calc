//! Bind the runtime's form to a guarded World row. Only the open picker
//! owns a choice, search results and a cached trial of the exact edit.
use super::{
    Content, IdWithQuality, MechanicAction as Edit, PrototypeStore, Row, Rows, Ui, WARN,
    editor_qualities,
};
use crate::editor::catalog::Search;
use metatorio_data::store::{PrototypeGroup as Group, PrototypeRecord};
use metatorio_runtime::{
    editor::{PrototypeRole as Role, Selector, form},
    state::read::LocalEditPreview,
    validate::MechanicPicker as Pick,
};

mod modes;
use modes::Modes;

fn selectors<'a>(
    store: &'a PrototypeStore,
    row: Row<'a>,
) -> impl Iterator<Item = &'static Selector> + 'a {
    form(row.content.activity_kind())
        .into_iter()
        .flat_map(|f| &f.selectors)
        .filter(move |s| {
            s.role != Role::Fluid
                || row
                    .local()
                    .is_some_and(|m| m.has_working_fluid(Some(store)))
        })
}

// One correspondence between the role, its current value, its write
// command and its catalog. A plain name can never acquire a quality.
enum Reference<'a> {
    Name(&'a str, fn(String) -> Edit),
    Graded(&'a IdWithQuality, fn(IdWithQuality) -> Edit),
}

fn reference(role: Role, row: Row<'_>) -> Option<(Reference<'_>, Group, Option<Pick>)> {
    use Reference::*;
    Some(match role {
        Role::Recipe => (
            Graded(row.local()?.recipe?, Edit::SetRecipe),
            Group::Recipe,
            None,
        ),
        Role::Resource => (
            Name(row.local()?.resource?, Edit::SetResource),
            Group::Entity,
            Some(Pick::Resource),
        ),
        Role::Machine => (
            Graded(row.local()?.machine?, Edit::SetMachine),
            Group::Entity,
            Some(Pick::Machine),
        ),
        Role::Item => {
            let item = match row.content {
                Content::Local(m) => m.item?,
                Content::RocketExport(item) | Content::OrbitalDrop(item) => item,
            };
            (Graded(item, Edit::SetItem), Group::Item, Some(Pick::Item))
        }
        Role::Fluid => (
            Name(row.local()?.fluid?, Edit::SetFluid),
            Group::Fluid,
            Some(Pick::WorkingFluid),
        ),
        Role::Tile => (Name(row.local()?.tile?, Edit::SetTile), Group::Tile, None),
        Role::Accumulator => (
            Graded(row.local()?.accumulator?, Edit::SetAccumulator),
            Group::Entity,
            None,
        ),
        Role::Process => return None, // The whole mode is selected atomically.
    })
}

struct Names {
    selector: &'static Selector,
    results: Search,
    allowed: Result<Option<Vec<String>>, String>,
    name: String,
    quality: Option<String>,
    qualities: Vec<String>,
}

impl Names {
    fn new(store: &PrototypeStore, selector: &'static Selector, row: Row<'_>) -> Option<Self> {
        let (current, group, picker) = reference(selector.role, row)?;
        let (name, quality, qualities) = match current {
            Reference::Name(name, _) => (name.to_owned(), None, vec![]),
            Reference::Graded(v, _) => (
                v.id.clone(),
                Some(v.quality.clone()),
                editor_qualities(Some(store)),
            ),
        };
        let allowed = picker.map_or(Ok(None), |p| {
            p.for_content(store, row.content)
                .map(|options| options.map(|mut o| std::mem::take(o.names_mut())))
                .map_err(|e| e.to_string())
        });
        let mut results = Search::new(group);
        results.bind(store);
        Some(Self {
            selector,
            results,
            allowed,
            name,
            quality,
            qualities,
        })
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        row: Row<'_>,
        trial: &mut Trial,
    ) -> Option<Edit> {
        let allowed = match &self.allowed {
            Ok(names) => names,
            Err(e) => {
                ui.colored_label(WARN, e);
                return None;
            }
        };
        let include = |record: PrototypeRecord<'_>| {
            self.selector.accepts(record)
                && allowed
                    .as_ref()
                    .is_none_or(|names| names.binary_search(&record.name).is_ok())
        };
        let known = store
            .get(self.results.group, &self.name)
            .is_some_and(include);
        ui.strong(if self.name.is_empty() {
            "尚未选择"
        } else {
            &self.name
        });
        if !known && !self.name.is_empty() {
            ui.colored_label(WARN, "当前原型不可用，请重选。");
        }
        let mut valid = known;
        if let Some(q) = &mut self.quality {
            ui.horizontal_wrapped(|ui| {
                ui.label("品质");
                for name in &self.qualities {
                    if ui.selectable_label(q == name, name).clicked() {
                        q.clone_from(name);
                        trial.0 = None;
                    }
                }
            });
            if !self.qualities.contains(q) {
                valid = false;
                ui.colored_label(WARN, format!("品质 {q} 不可用，请重选。"));
            }
        }
        let (current, _, _) = reference(self.selector.role, row)?;
        let edit = match current {
            Reference::Name(_, edit) => {
                trial.apply(ui, store, rows, row, valid, || edit(self.name.clone()))
            }
            Reference::Graded(v, edit) => {
                let grade = self.quality.as_ref()?;
                if row.local().is_none() {
                    valid &= self.name != v.id || *grade != v.quality;
                }
                trial.apply(ui, store, rows, row, valid, || {
                    edit(IdWithQuality::new(&self.name, grade))
                })
            }
        };
        if edit.is_some() {
            return edit;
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
                trial.0 = None;
            }
        });
        None
    }
}

enum Choices {
    Names(Names),
    Modes(Modes),
}

pub(super) struct Picker {
    choices: Choices,
    trial: Trial,
}

impl Picker {
    pub(super) fn open(ui: &mut Ui, store: &PrototypeStore, row: Row<'_>) -> Option<Self> {
        let field = ui
            .horizontal_wrapped(|ui| {
                let mut chosen = None;
                for selector in selectors(store, row) {
                    if ui.button(selector.title).clicked() {
                        chosen = Some(selector);
                    }
                }
                chosen
            })
            .inner?;
        let choices = if field.role == Role::Process {
            Choices::Modes(Modes::new(row.local()?.process?))
        } else {
            Choices::Names(Names::new(store, field, row)?)
        };
        Some(Self {
            choices,
            trial: Trial::default(),
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        row: Row<'_>,
    ) -> Option<Edit> {
        ui.separator();
        match &mut self.choices {
            Choices::Names(names) => names.show(ui, store, rows, row, &mut self.trial),
            Choices::Modes(modes) => modes.show(ui, store, rows, row, &mut self.trial),
        }
    }
}

#[derive(Default)]
struct Trial(Option<Result<LocalEditPreview, String>>);

impl Trial {
    fn apply(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        row: Row<'_>,
        mut valid: bool,
        action: impl Fn() -> Edit,
    ) -> Option<Edit> {
        // Only local rows can change dependent roles. Both cargo directions
        // have a single unrestricted item and use the same guarded write.
        if valid && row.local().is_some() {
            // The row guard covers the catalog and inherited preferences.
            // A repaint with the same selection never runs another trial.
            let preview = self.0.get_or_insert_with(|| {
                rows.preview_local_edit(store, row.id, action())
                    .map_err(|e| e.to_string())
            });
            match preview {
                Err(error) => {
                    valid = false;
                    ui.colored_label(WARN, error.as_str());
                }
                Ok(changes) => {
                    // Reselecting the same machine can repair a saved inlet.
                    // Only the reducer knows if the complete row is unchanged.
                    valid = changes.changed;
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
        ui.add_enabled(valid, egui::Button::new("应用选择"))
            .clicked()
            .then(action)
    }
}
