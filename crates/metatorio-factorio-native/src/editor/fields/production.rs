//! Bind the runtime's form to a guarded World row. Only the open picker
//! owns a choice, search results and a cached trial of the exact edit.
use super::{
    IdWithQuality, MechanicAction as Edit, PrototypeStore, Row, Rows, Ui, WARN, editor_qualities,
};
use crate::editor::catalog::Search;
use metatorio_data::store::PrototypeRecord;
use metatorio_factorio_catalog::preset::{NewMechanic, PrototypeRole as Role};
use metatorio_factorio_project::{
    MechanicReplacement, ScopeAction,
    editor::{Reference, Selector, form},
    state::read::LocalEditPreview,
};

mod modes;
pub(in crate::editor) use modes::{ModeTarget, Modes, PlanningFilters};

fn selectors<'a>(
    store: &'a PrototypeStore,
    row: Row<'a>,
) -> impl Iterator<Item = &'static Selector> + 'a {
    form(row.content.kind)
        .into_iter()
        .flat_map(|f| &f.selectors)
        .filter(move |s| {
            (s.role == Role::Process || s.reference(row.content).is_some())
                && (s.role != Role::Fluid || row.content.has_working_fluid(Some(store)))
        })
}

pub(in crate::editor) struct Names {
    selector: &'static Selector,
    results: Search,
    allowed: Result<Option<Vec<String>>, String>,
    inherited: Option<String>,
    name: String,
    quality: Option<String>,
    qualities: Vec<String>,
}

impl Names {
    pub(in crate::editor) fn title(&self) -> &'static str {
        self.selector.title
    }
    pub(in crate::editor) fn new(
        store: &PrototypeStore,
        selector: &'static Selector,
        content: metatorio_core::mechanic::MechanicComponents<'_>,
    ) -> Option<Self> {
        let current = selector.reference(content)?;
        let (name, quality, qualities) = match current {
            Reference::Name(name, _) => (name.to_owned(), None, vec![]),
            Reference::Graded(v, _) => {
                let qualities = editor_qualities(Some(store));
                let grade = super::reference_quality(Some(v), &qualities).to_owned();
                (v.id.clone(), Some(grade), qualities)
            }
        };
        let mut inherited = None;
        let allowed = selector.picker.map_or(Ok(None), |p| {
            use metatorio_factorio_project::validate::MechanicOptions;
            match p.options(store, content).map_err(|e| e.to_string())? {
                None => Ok(None),
                Some(MechanicOptions::Prototype {
                    role,
                    names,
                    inherited_name,
                }) if role == selector.role => {
                    inherited = inherited_name;
                    Ok(Some(names))
                }
                _ => Err("选择条件已改变，请重新打开".into()),
            }
        });
        let mut results = Search::new(selector.group());
        results.bind(store);
        Some(Self {
            selector,
            results,
            allowed,
            inherited,
            name,
            quality,
            qualities,
        })
    }

    fn grade(&mut self, ui: &mut Ui) -> bool {
        let Some(q) = &mut self.quality else {
            return false;
        };
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("品质");
            for name in &self.qualities {
                if ui.selectable_label(q == name, name).clicked() {
                    q.clone_from(name);
                    changed = true;
                }
            }
        });
        changed
    }

    fn pick(&mut self, ui: &mut Ui, store: &PrototypeStore) -> Option<String> {
        let selector = self.selector;
        let allowed = self.allowed.as_ref().ok()?.as_deref();
        let mut picked = None;
        self.results.input(ui);
        self.results.show(
            ui,
            store,
            |r| accepts(selector, allowed, r),
            |ui, r| {
                let button = egui::Button::new(&r.name)
                    .selected(self.name == r.name)
                    .truncate();
                if ui
                    .add_sized([ui.available_width(), 25.], button)
                    .on_hover_text(&r.name)
                    .clicked()
                {
                    picked = Some(r.name.clone());
                }
            },
        );
        picked
    }

    /// A fresh configuration has no earlier choices to reconcile. Pair
    /// the selected value with its caption for destructive replacements.
    pub(in crate::editor) fn create(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        content: metatorio_core::mechanic::MechanicComponents<'_>,
    ) -> Option<(Edit, String)> {
        if let Err(e) = &self.allowed {
            ui.colored_label(WARN, e);
            return None;
        }
        self.grade(ui);
        let name = self.pick(ui, store)?;
        Some(match self.selector.reference(content)? {
            Reference::Name(_, edit) => (edit(name.clone()), name),
            Reference::Graded(_, edit) => {
                let grade = self.quality.as_ref()?;
                let caption = format!("{name} · {grade}");
                (edit(IdWithQuality::new(name, grade)), caption)
            }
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
            Ok(names) => names.as_deref(),
            Err(e) => {
                ui.colored_label(WARN, e);
                return None;
            }
        };
        let known = store
            .get(self.results.group, &self.name)
            .is_some_and(|r| accepts(self.selector, allowed, r));
        if let Some(default) = &self.inherited
            && ui
                .selectable_label(self.name.is_empty(), format!("跟随设备 · {default}"))
                .clicked()
        {
            self.name.clear();
            trial.0 = None;
        }
        ui.strong(if self.name.is_empty() {
            self.inherited.as_deref().unwrap_or("尚未选择")
        } else {
            &self.name
        });
        if !known && !self.name.is_empty() {
            ui.colored_label(WARN, "当前原型不可用，请重选。");
        }
        let mut valid = known;
        if self.grade(ui) {
            trial.0 = None;
        }
        if let Some(q) = &self.quality {
            if !self.qualities.contains(q) {
                valid = false;
                ui.colored_label(WARN, format!("品质 {q} 不可用，请重选。"));
            }
        }
        let current = self.selector.reference(row.content)?;
        let edit = match current {
            Reference::Name(_, _) if self.name.is_empty() && self.inherited.is_some() => trial
                .apply(ui, store, rows, row, true, || {
                    Edit::Inherit(self.selector.role)
                }),
            Reference::Name(_, edit) => {
                trial.apply(ui, store, rows, row, valid, || edit(self.name.clone()))
            }
            Reference::Graded(_, edit) => {
                let grade = self.quality.as_ref()?;
                trial.apply(ui, store, rows, row, valid, || {
                    edit(IdWithQuality::new(&self.name, grade))
                })
            }
        };
        if edit.is_some() {
            return edit;
        }
        if let Some(name) = self.pick(ui, store) {
            self.name = name;
            trial.0 = None;
        }
        None
    }
}

fn accepts(selector: &Selector, allowed: Option<&[String]>, record: PrototypeRecord<'_>) -> bool {
    selector.accepts(record)
        && allowed.is_none_or(|names| names.binary_search(&record.name).is_ok())
}

enum Choices {
    Names(Names, Trial),
    Modes(Modes, Option<metatorio_core::Location>),
}

pub(super) struct Picker {
    choices: Choices,
}

impl Picker {
    pub(super) fn browsing_processes(&self) -> bool {
        matches!(self.choices, Choices::Modes(..))
    }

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
            Choices::Modes(
                Modes::new(store, Some(row.content.process?)),
                row.location.cloned(),
            )
        } else {
            Choices::Names(Names::new(store, field, row.content)?, Trial::default())
        };
        Some(Self { choices })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        row: Row<'_>,
        sites: &mut super::routes::Sites,
        labels: Option<&metatorio_factorio_host::app::CatalogLabels>,
    ) -> Option<ScopeAction> {
        ui.separator();
        let mechanic = row.id;
        let (modes, host) = match &mut self.choices {
            Choices::Names(names, trial) => {
                return Some(ScopeAction::Mechanic {
                    mechanic,
                    action: names.show(ui, store, rows, row, trial)?,
                });
            }
            Choices::Modes(modes, host) => (modes, host),
        };
        if let Some(at) = sites.choose(ui, store, rows, host.as_ref(), None, row.location.is_none())
        {
            *host = at;
        }
        let (mut with, location) = modes.show(
            ui,
            store,
            rows,
            ModeTarget::Edit(row, host.as_ref()),
            labels,
        )?;
        Some(if location.is_some() || with.fields.len() != 1 {
            ScopeAction::ReplaceMechanic(MechanicReplacement {
                mechanic,
                with,
                location,
            })
        } else {
            ScopeAction::Mechanic {
                mechanic,
                action: with.fields.pop()?,
            }
        })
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
        if valid {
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
