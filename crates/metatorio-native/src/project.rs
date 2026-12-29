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
    fn detail(self) -> String;
    fn matches(self, needle: &str) -> bool;
}

fn cargo_direction(content: Content<'_>) -> &'static str {
    match content {
        Content::RocketExport(_) => "火箭发射",
        Content::OrbitalDrop(_) => "轨道投送",
        Content::Local(_) => unreachable!(),
    }
}

impl<'a> RowText<'a> for Row<'a> {
    fn title(self) -> &'a str {
        let m = match self.content {
            Content::RocketExport(c) | Content::OrbitalDrop(c) => return &c.id,
            Content::Local(m) => m,
        };
        let name = match m.kind {
            MechanicKind::Mining => m.resource,
            MechanicKind::FluidFuel | MechanicKind::FluidHeat => m.fluid,
            MechanicKind::TileDispose => m.tile,
            _ => m.recipe.or(m.item).or(m.machine).map(|id| &id.id),
        };
        name.map_or("未配置", String::as_str)
    }

    fn detail(self) -> String {
        let mut parts = vec![];
        if let Some(location) = self.location {
            parts.push(location.to_string());
        }
        match self.content {
            Content::RocketExport(c) | Content::OrbitalDrop(c) => {
                parts.push(cargo_direction(self.content).to_owned());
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
                if let Some(process) = m.process {
                    parts.push(process.to_string());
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
                    parts.push(format!("{:?}", m.kind));
                }
            }
        }
        parts.join("  ·  ")
    }

    fn matches(self, needle: &str) -> bool {
        let contains = |s: &str| s.contains(needle) || s.to_lowercase().contains(needle);
        if contains(self.title()) || self.location.is_some_and(|loc| contains(&loc.to_string())) {
            return true;
        }
        match self.content {
            Content::RocketExport(c) | Content::OrbitalDrop(c) => {
                contains(cargo_direction(self.content)) || contains(&c.quality)
            }
            Content::Local(m) => {
                m.process
                    .is_some_and(|key| contains(&key.provider) || contains(&key.id))
                    || m.references()
                        .quality_ids()
                        .any(|key| contains(&key.id) || contains(&key.quality))
            }
        }
    }
}

#[test]
fn process_row_keeps_opaque_key_searchable_without_an_installed_catalog() {
    use metatorio_core::{IdWithQuality, Mechanic, ProcessKey, ProcessMechanic};
    let process = ProcessKey {
        provider: "external".into(),
        id: r#"{"serial":18446744073709551615}"#.into(),
        revision: 9,
    };
    let key = process.to_string();
    let mechanism = Mechanic::Process(ProcessMechanic {
        process,
        machine: IdWithQuality::new("device", "rare"),
    });
    let row = Row {
        id: MechanicId(1),
        enabled: true,
        location: None,
        content: Content::Local(mechanism.components()),
    };
    assert_eq!(row.title(), "device");
    assert!(row.detail().contains(&key));
    for needle in ["device", "rare", "external", "18446744073709551615"] {
        assert!(row.matches(needle));
    }
}
