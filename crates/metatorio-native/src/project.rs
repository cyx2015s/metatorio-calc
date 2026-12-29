//! Borrowed views over the two existing document scopes. A transport row
//! is never presented to the local mechanic editor as a fictitious recipe.
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::state::read::ReadSnapshot;
pub(crate) use metatorio_runtime::state::read::{
    ReadContent as Content, ReadRow as Row, ReadScope as Rows,
};
use metatorio_runtime::{analysis::AnalysisScope, *};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

/// Captured while the lock is held, then rendered without a lock. If a
/// worker owns the runtime, even the current text field stays interactive.
pub struct View {
    pub version: InputVersion,
    pub document: ReadSnapshot,
    pub dirty_projects: BTreeSet<ProjectId>,
    pub history: HistoryStatus,
    projects: HashMap<ProjectId, ProjectInputs>,
}

struct ProjectInputs {
    guard: EditGuard,
    store: Option<Arc<PrototypeStore>>,
}

impl View {
    pub fn capture(runtime: &Runtime) -> Self {
        let state = runtime.state();
        let document = state.read_snapshot();
        Self {
            version: runtime.input_version(),
            dirty_projects: state.dirty_projects().clone(),
            history: state.history_status(),
            projects: document
                .projects()
                .map(|(id, _)| {
                    (
                        id,
                        ProjectInputs {
                            guard: runtime.edit_guard(id).expect("published project"),
                            store: runtime.context_arc(id).ok(),
                        },
                    )
                })
                .collect(),
            document,
        }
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
    fn matches(self, store: Option<&PrototypeStore>, needle: &str) -> bool;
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
                        if let Some(site) = mode.intake() {
                            parts.push(format!("地格 {}", site.tile));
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

    fn matches(self, store: Option<&PrototypeStore>, needle: &str) -> bool {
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
                        matches_process(key, store.and_then(|s| key.get(s).ok()), needle)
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
    query: &str,
) -> bool {
    query.split_whitespace().all(|word| {
        let hit = |s: &str| {
            s.contains(word)
                || (s.chars().any(char::is_uppercase) && s.to_lowercase().contains(word))
        };
        hit(&key.provider)
            || hit(&key.id)
            || word
                .strip_prefix('@')
                .is_some_and(|n| n.parse::<u32>() == Ok(key.revision))
            || mode.is_some_and(|m| {
                hit(m.title())
                    || hit(&m.machine().id)
                    || hit(&m.machine().quality)
                    || m.intake().is_some_and(|site| hit(&site.tile))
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
        assert!(row.matches(None, needle));
    }
}
