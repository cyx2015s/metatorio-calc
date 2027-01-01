//! Borrow the production rows directly. Equipment and peer addresses are independent.
use metatorio_core::{Location, Processes};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_host::app::{self, CatalogLabels, FactorioEditor};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::state::read::ReadSnapshot;
pub(crate) use metatorio_factorio_project::state::read::{ReadRow as Row, ReadScope as Rows};
use metatorio_factorio_project::{AppMessage, MechanicListAction, ScopeAction, SolveAction};
use metatorio_runtime::factorio::labels;
use metatorio_runtime::*;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};
#[cfg(test)]
use {
    metatorio_core::mechanic::MechanicKind,
    metatorio_factorio_project::{ApplicationAction, ProjectAction},
};

/// Captured while the lock is held, then rendered without a lock. If a
/// worker owns the runtime, even the current text field stays interactive.
pub struct View {
    pub version: InputVersion,
    pub document: ReadSnapshot,
    projects: HashMap<ProjectId, ProjectInputs>,
    // One open search at a time. Older workers may only fill their own
    // detached slot, never the replacement catalog's label table.
    labels: Option<Arc<LabelSlot>>,
}

struct ProjectInputs {
    guard: EditGuard,
    store: Option<Arc<PrototypeStore>>,
    catalog: Option<(String, u64)>,
}

struct LabelSlot {
    catalog: (String, u64),
    ready: OnceLock<CatalogLabels>,
}

impl View {
    pub fn capture(runtime: &Runtime) -> Self {
        let state = runtime.state();
        let document = state.read_snapshot();
        Self {
            version: runtime.input_version(),
            labels: None,
            projects: document
                .projects()
                .map(|(id, _)| {
                    (
                        id,
                        ProjectInputs {
                            guard: runtime.edit_guard(id).expect("published project"),
                            store: runtime.context_arc(id).ok(),
                            catalog: document.project(id).and_then(|project| {
                                let key =
                                    project.context_id().or_else(|| runtime.active_context())?;
                                Some((key.to_owned(), runtime.installation_generation(key)?))
                            }),
                        },
                    )
                })
                .collect(),
            document,
        }
    }
    pub(crate) fn retain_labels(&mut self, previous: &mut View) {
        if previous.version.workspace_id() == self.version.workspace_id() {
            self.labels = previous.labels.take();
        }
    }

    pub(crate) fn discard_labels(&mut self) {
        self.labels = None;
    }

    fn label_slot(&self, owner: &ProjectInputs) -> Option<&LabelSlot> {
        let catalog = owner.catalog.as_ref()?;
        self.labels.as_deref().filter(|s| &s.catalog == catalog)
    }

    pub(crate) fn labels(&self, project: ProjectId) -> Option<&CatalogLabels> {
        self.label_slot(self.projects.get(&project)?)?.ready.get()
    }

    /// Capture the installed store, not the active context of a later frame.
    /// The worker has no borrow of the editor, document or runtime lock.
    pub(crate) fn request_labels(
        &mut self,
        project: ProjectId,
    ) -> Option<impl FnOnce(&FactorioEditor) + Send + use<>> {
        let owner = self.projects.get(&project)?;
        if self.label_slot(owner).is_some() {
            return None;
        }
        let store = owner.store.clone()?;
        let slot = Arc::new(LabelSlot {
            catalog: owner.catalog.clone()?,
            ready: OnceLock::new(),
        });
        self.labels = Some(slot.clone());
        Some(move |state: &FactorioEditor| {
            let (id, installation) = &slot.catalog;
            if let Ok(labels) = app::catalog_labels(state, id, &store)
                && labels.stamp.installation == *installation
            {
                let _ = slot.ready.set(labels);
            }
        })
    }

    pub fn guard(&self, project: ProjectId) -> Option<&EditGuard> {
        Some(&self.projects.get(&project)?.guard)
    }

    pub(crate) fn current_row(
        &self,
        base: &EditGuard,
        scope: Scope,
        id: MechanicId,
        index: usize,
    ) -> bool {
        self.guard(scope.project).is_some_and(|current| {
            !current.session.is_empty()
                && base.project == current.project
                && base.session == current.session
                && base.context_generation == current.context_generation
                && base.revision <= current.revision
                && scope.rows(self).is_some_and(|rows| {
                    rows.row_id(index) == Some(id)
                        && rows
                            .mechanic_version(id)
                            .is_some_and(|v| base.revision >= v)
                })
        })
    }

    pub(crate) fn current_result(&self, result: &crate::solution::ResultView) -> bool {
        let scope = result.scope;
        // A replacement can reuse all file IDs and revision counters.
        // Within the same workspace, only numerical edits expire a solution.
        result.workspace == self.version.workspace_id()
            && self.context_store(scope.project).is_some()
            && self.guard(scope.project).is_some_and(|g| {
                !g.session.is_empty() && Some(g.context_generation) == result.context_generation
            })
            && scope.rows(self).is_some_and(|rows| {
                result.revision >= rows.solve_version() && result.revision <= self.version.revision
            })
    }

    pub fn first_scope(&self) -> Option<Scope> {
        self.document
            .projects()
            .find_map(|(id, _)| self.first_in(id))
    }

    pub(crate) fn first_in(&self, project: ProjectId) -> Option<Scope> {
        let (target, _) = self.document.scopes(project).next()?;
        Some(Scope { project, target })
    }

    pub(crate) fn catalog_id(&self, id: ProjectId) -> Option<&str> {
        self.projects
            .get(&id)?
            .catalog
            .as_ref()
            .map(|(id, _)| id.as_str())
    }

    pub fn context_store(&self, id: ProjectId) -> Option<&PrototypeStore> {
        self.projects.get(&id)?.store.as_deref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub project: ProjectId,
    pub target: FactoryId,
}

impl Scope {
    pub fn new(project: ProjectId, target: FactoryId) -> Self {
        Self { project, target }
    }

    pub(crate) fn rows(self, state: &View) -> Option<Rows<'_>> {
        state.document.scope(self.project, self.target)
    }

    pub fn edit(self, mechanic: MechanicId, action: MechanicAction) -> AppMessage {
        AppMessage::edit(
            self.project,
            self.target,
            ScopeAction::Mechanic { mechanic, action },
        )
    }

    pub fn toggle(self, mechanic: MechanicId, enabled: bool) -> AppMessage {
        AppMessage::edit(
            self.project,
            self.target,
            ScopeAction::MechanicList(MechanicListAction::SetEnabled { mechanic, enabled }),
        )
    }

    pub fn solve(self) -> AppMessage {
        AppMessage::edit(
            self.project,
            self.target,
            ScopeAction::Solve(SolveAction::Recompute),
        )
    }
}

pub(crate) trait RowText<'a> {
    fn title(self) -> &'a str;
    fn detail(self, store: Option<&PrototypeStore>) -> String;
}

impl<'a> RowText<'a> for Row<'a> {
    fn title(self) -> &'a str {
        labels::title(self.content)
    }

    fn detail(self, store: Option<&PrototypeStore>) -> String {
        let mut parts = labels::details(self.content, store);
        if parts.is_empty() {
            parts.insert(0, labels::activity(self.content).to_owned());
        }
        if let Some(location) = self.location {
            parts.insert(
                0,
                store.map_or_else(|| location.to_string(), |s| site_name(s, location)),
            );
        }
        parts.join("  ·  ")
    }
}

/// A single scan borrows the same installation and prototype label cache
/// as the picker. Detached rows still have their own keys and addresses.
pub(crate) fn row_filter<'a>(
    store: Option<&'a PrototypeStore>,
    labels: Option<&'a CatalogLabels>,
    text: &str,
) -> impl FnMut(Row<'_>) -> bool + 'a {
    let needle = text.trim().to_lowercase();
    let mut search = store.map(|store| {
        metatorio_factorio_project::editor::ProcessSearch::words(
            store,
            labels.map(|l| l.names.as_ref()),
            &needle,
        )
    });
    move |row| {
        let contains = |s: &str| s.contains(&needle) || s.to_lowercase().contains(&needle);
        let m = row.content;
        if contains(row.title())
            || contains(labels::activity(m))
            || [m.tile, m.resource, m.fluid]
                .into_iter()
                .flatten()
                .any(|name| contains(name))
            || m.references()
                .quality_ids()
                .any(|key| contains(&key.id) || contains(&key.quality))
        {
            return true;
        }
        match &mut search {
            Some(search) => {
                search.matches_at(m.process, row.location, m.peer, m.tile.map(String::as_str))
            }
            None => {
                m.process.is_some_and(|key| contains(&key.to_string()))
                    || row
                        .location
                        .into_iter()
                        .chain(m.peer)
                        .any(|at| contains(&at.to_string()))
            }
        }
    }
}

pub(crate) fn site_name(store: &PrototypeStore, at: &Location) -> String {
    if let Some(place) = at
        .custom_id()
        .and_then(|id| Processes::active(store).place(id))
    {
        place.title.clone()
    } else if at.is_shared_space() {
        "太空".to_owned()
    } else {
        at.to_string()
    }
}

/// Keep the exact address and dimensions alongside any author-supplied title.
pub(crate) fn resource_name(
    store: Option<&PrototypeStore>,
    key: &metatorio_core::Resource,
) -> String {
    let label = labels::resource(key);
    if let Some(store) = store
        && let Some(id) = key.location.as_ref().and_then(Location::custom_id)
        && let Some(place) = Processes::active(store).place(id)
    {
        format!("{} · {label}", place.title)
    } else {
        label
    }
}

#[test]
fn process_row_keeps_opaque_key_searchable_without_an_installed_catalog() {
    use metatorio_core::{IdWithQuality, ProcessKey, mechanic::MechanicComponents};
    let process = ProcessKey {
        provider: "external".into(),
        id: r#"{"serial":18446744073709551615}"#.into(),
        revision: 9,
    };
    let key = process.to_string();
    let machine = IdWithQuality::new("device", "rare");
    let mechanism = MechanicComponents {
        kind: MechanicKind::Process,
        process: Some(&process),
        machine: Some(&machine),
        ..Default::default()
    };
    let row = Row {
        id: MechanicId(1),
        enabled: true,
        location: None,
        content: mechanism,
    };
    assert_eq!(row.title(), "device");
    assert!(row.detail(None).contains(&key));
    for needle in ["device", "rare", "external", "18446744073709551615"] {
        assert!(row_filter(None, None, needle)(row));
    }
}

#[test]
fn label_workers_follow_the_pinned_installation_and_cannot_fill_a_new_language_slot() {
    let mut rt = Runtime::new();
    let new = |runtime: &mut Runtime, name: &str| {
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: name.into(),
            }))
            .unwrap()
            .created
            .projects[0]
    };
    let pinned = new(&mut rt, "pinned");
    let following = new(&mut rt, "following");
    assert!(View::capture(&rt).request_labels(pinned).is_none());
    let install = |runtime: &mut Runtime, id: &str| {
        let store = PrototypeStore::load(&serde_json::json!({})).unwrap();
        runtime.install_context(id.to_owned(), store).unwrap();
    };
    install(&mut rt, "A");
    install(&mut rt, "B");
    rt.dispatch(AppMessage::Project {
        project: pinned,
        action: ProjectAction::SetContext {
            context: Some("A".into()),
        },
    })
    .unwrap();
    rt.set_active_context(Some("B".into()));
    let mut view = View::capture(&rt);
    let old = view.request_labels(pinned).unwrap();
    assert!(view.request_labels(pinned).is_none());

    // A reinstallation does not reuse an in-flight table, even under the same ID.
    install(&mut rt, "A");
    let mut current = View::capture(&rt);
    current.retain_labels(&mut view);
    let previous_language = current.request_labels(pinned).unwrap();
    current.discard_labels();
    let load = current.request_labels(pinned).unwrap();
    let mut next = View::capture(&rt);
    next.retain_labels(&mut current);
    assert!(next.request_labels(pinned).is_none());
    let installation = rt.installation_generation("A").unwrap();
    let other = rt.installation_generation("B").unwrap();
    let state = FactorioEditor::from_runtime(rt).unwrap();
    old(&state);
    previous_language(&state);
    assert!(next.labels(pinned).is_none());
    load(&state);
    assert_eq!(
        next.labels(pinned).unwrap().stamp.installation,
        installation
    );
    assert!(next.labels(following).is_none());
    assert!(next.request_labels(pinned).is_none());
    next.request_labels(following).unwrap()(&state);
    assert_eq!(next.labels(following).unwrap().stamp.installation, other);
    assert!(next.labels(pinned).is_none());
}
