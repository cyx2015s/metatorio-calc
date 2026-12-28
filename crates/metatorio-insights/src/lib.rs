//! Factorio inspection and review plugins. Analysis borrows the active point
//! of a solved frontier. The optional review editor writes only display data.

use ecs_app::{Slot, Slots, order::Node};
pub use metatorio_runtime::analysis::InspectionFact;
use metatorio_runtime::analysis::{
    AnalysisReport, AnalysisResult, AnalysisRun, AnalysisScope, PlanInspection, PlanUsage,
    SupplyUsage,
};

use metatorio_runtime::{
    LocalSettings,
    settings::{InspectionRegistry, SettingField},
};

mod equipment;
mod profile;
pub mod review;
use metatorio_data::store::PrototypeCatalog;
use metatorio_games::Games;
use metatorio_runtime::factorio::ProjectLoader;
pub use metatorio_runtime::factorio::{CatalogPass, CatalogPasses};
pub use profile::profile_trace;
mod supply;
#[cfg(test)]
mod tests;
pub use equipment::equipment;
pub use supply::{SupplyBreakdown, space_exploration};

/// Narrow view, borrowed only for one invocation. In particular this does
/// not expose the host, document, other observations, or writeback handles.
#[non_exhaustive]
pub struct PointViewV1<'a> {
    pub scope: AnalysisScope,
    /// When true, row IDs belong to this candidate set, not the document.
    pub candidates: bool,
    pub revision: u64,
    pub cost: f64,
    pub mechanics: &'a [PlanUsage],
    pub supplies: &'a [SupplyUsage],
    /// The exact catalog pinned by the solve. A standalone inspection of
    /// an exported report has no catalog and cannot infer one by name.
    pub catalog: Option<&'a PrototypeCatalog>,
    settings: &'a LocalSettings,
}

impl PointViewV1<'_> {
    pub fn setting<F: SettingField>(&self) -> Option<&F::Value> {
        self.settings.value::<F>()
    }
}

pub struct Findings {
    pub title: String,
    pub facts: Vec<InspectionFact>,
    pub notes: Vec<String>,
}

/// `None` means the inspection does not apply. Errors are visible to the
/// reader, but cannot invalidate a perfectly usable solution.
pub trait Inspector: Send + Sync + 'static {
    /// Called exactly once during assembly. A duplicate or invalid field
    /// rejects the group before the host starts accepting documents.
    fn register_settings(&self, _fields: &mut InspectionRegistry) -> Result<(), String> {
        Ok(())
    }

    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String>;
}

impl Slot for dyn Inspector {
    type Item = Node<Box<Self>>;
}

/// Names read from local manifests are owned by the host. They never need
/// to be leaked as static strings to enter an ordered node. Runtime
/// providers follow the ordered Rust nodes, in explicit installation order.
pub struct NamedInspector {
    pub id: String,
    pub inspector: Box<dyn Inspector>,
}

impl Slot for NamedInspector {
    type Item = Self;
}

/// Immutable run list. The host chooses when to lend it a solved report.
pub struct Inspectors {
    loader: ProjectLoader,
    providers: Vec<NamedInspector>,
}

impl Inspectors {
    /// No additional host inspectors. Preserve the installed settings and
    /// passes, including those already used to produce frozen catalogs.
    pub fn for_runtime(runtime: &metatorio_runtime::Runtime) -> Self {
        Self {
            loader: ProjectLoader::installed(runtime),
            providers: Vec::new(),
        }
    }

    pub fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        Self::for_games(&Games::default(), slots)
    }

    /// Include the same game fields and catalog passes as the native reader.
    pub fn for_games(games: &Games, slots: &mut Slots<'_>) -> Result<Self, String> {
        let native = slots
            .take_ordered_with_ids::<dyn Inspector>()
            .map_err(|e| e.to_string())?;
        let providers: Vec<_> = native
            .into_iter()
            .map(|(id, inspector)| NamedInspector {
                id: id.to_owned(),
                inspector,
            })
            .chain(slots.take::<NamedInspector>())
            .collect();
        let mut names = std::collections::HashSet::new();
        let loader = ProjectLoader::for_workspace(games, slots, |settings| {
            for NamedInspector { id, inspector } in &providers {
                if id.is_empty() || id.contains(|c: char| c.is_whitespace() || c.is_control()) {
                    return Err(format!("无效的分析插件 ID {id:?}"));
                }
                if !names.insert(id) {
                    return Err(format!("重复注册分析插件 {id:?}"));
                }
                inspector
                    .register_settings(settings)
                    .map_err(|e| format!("{id}: {e}"))?;
            }
            Ok(())
        })?;
        Ok(Self { loader, providers })
    }

    pub fn project_loader(&self) -> &ProjectLoader {
        &self.loader
    }
    pub fn catalog_passes(&self) -> &CatalogPasses {
        self.loader.catalog_passes()
    }

    pub fn settings(&self) -> &InspectionRegistry {
        self.loader.settings()
    }

    pub fn inspect(
        &self,
        scope: AnalysisScope,
        candidates: bool,
        report: &mut AnalysisReport,
    ) -> Result<(), String> {
        self.inspect_with_settings(scope, candidates, report, self.settings().defaults())
    }

    pub fn inspect_with_settings(
        &self,
        scope: AnalysisScope,
        candidates: bool,
        report: &mut AnalysisReport,
        settings: &LocalSettings,
    ) -> Result<(), String> {
        let AnalysisResult::Frontier(frontier) = &mut report.result else {
            return Ok(());
        };
        for point in &mut frontier.points {
            point.inspections = self.inspect_point(PointViewV1 {
                scope,
                candidates,
                revision: report.revision,
                cost: point.cost,
                mechanics: &point.mechanics,
                supplies: &point.supplies,
                catalog: None,
                settings,
            })?;
        }
        metatorio_tasks::check_cancelled()
    }

    /// Live annotations can read only the actual source and values of each point.
    pub fn inspect_run(&self, run: &mut AnalysisRun) -> Result<(), String> {
        use metatorio_runtime::analysis::AnalysisSnapshot;
        let mut checked = false;
        run.inspect_points(|snapshot, candidates, point| {
            let (scope, revision, store) = match snapshot {
                AnalysisSnapshot::Factory(f) => {
                    (AnalysisScope::Factory(f.frame().id), f.revision, &f.store)
                }
                AnalysisSnapshot::Universe(u) => {
                    (AnalysisScope::Universe(u.frame().id), u.revision, &u.store)
                }
            };
            // A run has one immutable source for all frontier points.
            if !checked {
                self.catalog_passes().check(store)?;
                checked = true;
            }
            self.inspect_point(PointViewV1 {
                scope,
                candidates,
                revision,
                cost: point.cost,
                mechanics: &point.mechanics,
                supplies: &point.supplies,
                catalog: Some(store),
                settings: snapshot.inspection_settings(),
            })
        })?;
        metatorio_tasks::check_cancelled()
    }

    fn inspect_point(&self, view: PointViewV1<'_>) -> Result<Vec<PlanInspection>, String> {
        let mut results = Vec::new();
        for NamedInspector { id, inspector } in &self.providers {
            metatorio_tasks::check_cancelled()?;
            let output = inspector.inspect(&view).and_then(|output| {
                if let Some(f) = &output
                    && (f.title.trim().is_empty()
                        || f.facts.iter().any(|m| {
                            m.label.trim().is_empty()
                                || m.unit.trim().is_empty()
                                || !m.value.is_finite()
                        }))
                {
                    return Err("分析插件返回了无效的数值、单位或标签".into());
                }
                Ok(output)
            });
            let finding = match output {
                Ok(None) => continue,
                Ok(Some(data)) => data,
                Err(message) => Findings {
                    title: format!("{id} 分析失败"),
                    facts: Vec::new(),
                    notes: vec![message],
                },
            };
            results.push(PlanInspection {
                id: id.clone(),
                title: finding.title,
                facts: finding.facts,
                notes: finding.notes,
            });
        }
        Ok(results)
    }
}
