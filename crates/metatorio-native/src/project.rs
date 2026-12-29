//! Borrowed views over the two existing document scopes. A transport row
//! is never presented to the local mechanic editor as a fictitious recipe.
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::state::read::ReadSnapshot;
pub(crate) use metatorio_runtime::state::read::{
    ReadContent as Content, ReadRow as Row, ReadScope as Rows,
};
use metatorio_runtime::{analysis::AnalysisScope, *};
use metatorio_shell::app::{self, AppState, CatalogLabels};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, OnceLock, Weak},
};

/// Captured while the lock is held, then rendered without a lock. If a
/// worker owns the runtime, even the current text field stays interactive.
pub struct View {
    pub version: InputVersion,
    pub document: ReadSnapshot,
    pub dirty_projects: BTreeSet<ProjectId>,
    pub history: HistoryStatus,
    projects: HashMap<ProjectId, ProjectInputs>,
    // One open search at a time. Older workers may only fill their own
    // detached slot, never the replacement catalog's label table.
    labels: Option<LabelSlot>,
}

struct ProjectInputs {
    guard: EditGuard,
    store: Option<Arc<PrototypeStore>>,
    catalog: Option<(String, u64)>,
}

struct LabelSlot {
    store: Weak<PrototypeStore>,
    ready: Arc<OnceLock<CatalogLabels>>,
}

impl View {
    pub fn capture(runtime: &Runtime) -> Self {
        let state = runtime.state();
        let document = state.read_snapshot();
        Self {
            version: runtime.input_version(),
            dirty_projects: state.dirty_projects().clone(),
            history: state.history_status(),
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

    fn label_slot(&self, store: &Arc<PrototypeStore>) -> Option<&LabelSlot> {
        self.labels
            .as_ref()
            .filter(|s| s.store.ptr_eq(&Arc::downgrade(store)))
    }

    pub(crate) fn labels(&self, project: ProjectId) -> Option<&CatalogLabels> {
        let store = self.projects.get(&project)?.store.as_ref()?;
        self.label_slot(store)?.ready.get()
    }

    /// Capture the installed store, not the active context of a later frame.
    /// The worker has no borrow of the editor, document or runtime lock.
    pub(crate) fn request_labels(
        &mut self,
        project: ProjectId,
    ) -> Option<impl FnOnce(&AppState) + Send + use<>> {
        let owner = self.projects.get(&project)?;
        let store = owner.store.as_ref()?;
        if self.label_slot(store).is_some() {
            return None;
        }
        let (id, installation) = owner.catalog.clone()?;
        let store = store.clone();
        let ready = Arc::new(OnceLock::new());
        self.labels = Some(LabelSlot {
            store: Arc::downgrade(&store),
            ready: ready.clone(),
        });
        Some(move |state: &AppState| {
            if let Ok(labels) = app::catalog_labels(state, &id, &store)
                && labels.stamp.installation == installation
            {
                let _ = ready.set(labels);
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

    pub fn context_store(&self, id: ProjectId) -> Option<&PrototypeStore> {
        self.projects.get(&id)?.store.as_deref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub project: ProjectId,
    pub target: AnalysisScope,
}

impl Scope {
    pub fn new(project: ProjectId, target: impl Into<AnalysisScope>) -> Self {
        Self {
            project,
            target: target.into(),
        }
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
    fn matches(
        self,
        store: Option<&PrototypeStore>,
        labels: Option<&CatalogLabels>,
        needle: &str,
    ) -> bool;
}

fn label(content: Content<'_>) -> &'static str {
    editor::form(content.activity_kind()).map_or("未知机制", |form| form.label)
}

impl<'a> RowText<'a> for Row<'a> {
    fn title(self) -> &'a str {
        let name = match self.content {
            Content::RocketExport(c) | Content::OrbitalDrop(c) => Some(&c.id),
            Content::Local(m) => m
                .recipe
                .map(|v| &v.id)
                .or(m.resource)
                .or(m.item.map(|v| &v.id))
                .or(m.machine.map(|v| &v.id))
                .or(m.fluid),
        };
        name.filter(|s| !s.is_empty())
            .map_or("未配置", String::as_str)
    }

    fn detail(self, store: Option<&PrototypeStore>) -> String {
        let mut parts = vec![];
        if let Some(location) = self.location {
            parts.push(location.to_string());
        }
        match self.content {
            Content::RocketExport(c) | Content::OrbitalDrop(c) => {
                parts.push(label(self.content).to_owned());
                if c.quality != "normal" {
                    parts.push(c.quality.clone());
                }
            }
            Content::Local(m) => {
                let refs = m.references();
                if let Some(machine) = refs.machine {
                    if machine.id != self.title() {
                        parts.push(machine.id.clone());
                    }
                    if machine.quality != "normal" {
                        parts.push(format!("机器 {}", machine.quality));
                    }
                }
                if let Some(tile) = m.tile {
                    parts.push(format!("地格 {tile}"));
                }
                if let Some(categories) = store.and_then(|store| m.converted_fuel(store)) {
                    parts.push(format!("燃料转换 {}", categories.join(" / ")));
                }
                if m.fluid.is_some_and(String::is_empty)
                    && let Some(default) = store.and_then(|store| m.inlet_filter(store))
                {
                    parts.push(format!("流体 {default}（跟随设备）"));
                }
                if let Some(fluid) = m.fluid
                    && fluid != self.title()
                    && !fluid.is_empty()
                {
                    let role = if m.has_working_fluid(store) {
                        "流体"
                    } else {
                        "未用流体"
                    };
                    parts.push(format!("{role} {fluid}"));
                }
                if let Some(cell) = m.accumulator
                    && !cell.id.is_empty()
                {
                    parts.push(format!("蓄电器 {} · {}", cell.id, cell.quality));
                }
                if let Some(key) = m.process {
                    if let Some(mode) = store.and_then(|s| key.get(s).ok()) {
                        parts.push(mode.caption());
                        if let Some(tile) = mode.required_tile() {
                            parts.push(format!("地格 {tile}"));
                        }
                        parts.push(format!("{} @{}", key.provider, key.revision));
                    } else {
                        parts.push(key.to_string());
                    }
                }
                if let Some(product) = refs.recipe.or(refs.item)
                    && product.quality != "normal"
                {
                    parts.push(format!("产物 {}", product.quality));
                }
                if let Some(fuel) = refs.fuel {
                    match fuel {
                        metatorio_core::Fuel::Item { item } => {
                            parts.push(format!("燃料 {}", item.id))
                        }
                        metatorio_core::Fuel::Fluid { fluid, .. } => {
                            parts.push(format!("燃料 {fluid}"))
                        }
                    }
                }
                if let Some(modules) = refs.modules {
                    if !modules.modules.is_empty() {
                        parts.push(format!("插件 ×{}", modules.modules.len()));
                    }
                    if !modules.beacons.is_empty() {
                        parts.push(format!("信标组 ×{}", modules.beacons.len()));
                    }
                }
                if parts.is_empty() {
                    parts.push(label(self.content).to_owned());
                }
            }
        }
        parts.join("  ·  ")
    }

    fn matches(
        self,
        store: Option<&PrototypeStore>,
        labels: Option<&CatalogLabels>,
        needle: &str,
    ) -> bool {
        let contains = |s: &str| s.contains(needle) || s.to_lowercase().contains(needle);
        if contains(self.title())
            || contains(label(self.content))
            || self.location.is_some_and(|loc| contains(&loc.to_string()))
        {
            return true;
        }
        match self.content {
            Content::RocketExport(c) | Content::OrbitalDrop(c) => contains(&c.quality),
            Content::Local(m) => {
                [m.tile, m.resource, m.fluid]
                    .into_iter()
                    .flatten()
                    .any(|s| contains(s))
                    || m.process.is_some_and(|key| {
                        matches_process(key, store.and_then(|s| key.get(s).ok()), labels, needle)
                    })
                    || m.references()
                        .quality_ids()
                        .any(|key| contains(&key.id) || contains(&key.quality))
            }
        }
    }
}

/// Both the factory and the open picker search the author's display
/// vocabulary and stable identifiers. A missing mode still has its key.
pub(crate) fn matches_process(
    key: &metatorio_core::ProcessKey,
    mode: Option<&metatorio_core::process::FrozenProcess>,
    labels: Option<&CatalogLabels>,
    query: &str,
) -> bool {
    let names = labels.map(|l| &l.names).filter(|m| !m.is_empty());
    let mut path = String::new();
    query.split_whitespace().all(|word| {
        let hit = |s: &str| {
            s.contains(word)
                || (s.chars().any(char::is_uppercase) && s.to_lowercase().contains(word))
        };
        // A tile and a fluid may share a name. Only match translations for
        // the actual kind, never a fallback from a different prototype group.
        let mut named = |kind: &str, id: &str| {
            if hit(id) {
                return true;
            }
            let Some(names) = names else {
                return false;
            };
            path.clear();
            path.push_str(kind);
            path.push('/');
            path.push_str(id);
            names.get(&path).is_some_and(|text| {
                if text.contains('[') {
                    hit(&metatorio_data::locale::plain_text(text))
                } else {
                    hit(text)
                }
            })
        };
        hit(&key.provider)
            || hit(&key.id)
            || word
                .strip_prefix('@')
                .is_some_and(|n| n.parse::<u32>() == Ok(key.revision))
            || mode.is_some_and(|m| {
                hit(m.title())
                    || named("entity", &m.machine().id)
                    || named("quality", &m.machine().quality)
                    || m.required_tile().is_some_and(|tile| named("tile", tile))
                    || m.required_technology()
                        .is_some_and(|tech| named("technology", tech))
                    || m.materials().any(|flow| match flow {
                        DualVar::Item(item) => {
                            named("item", &item.id) || named("quality", &item.quality)
                        }
                        DualVar::Fluid { name, .. } => named("fluid", name),
                        _ => false,
                    })
                    || m.facets()
                        .iter()
                        .any(|f| hit(&f.label) || hit(&f.text) || hit(&f.key) || hit(&f.value))
            })
    })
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
        content: Content::Local(mechanism),
    };
    assert_eq!(row.title(), "device");
    assert!(row.detail(None).contains(&key));
    for needle in ["device", "rare", "external", "18446744073709551615"] {
        assert!(row.matches(None, None, needle));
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
    let state = AppState::from_runtime(rt).unwrap();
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
