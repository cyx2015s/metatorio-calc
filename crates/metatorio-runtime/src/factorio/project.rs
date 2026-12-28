//! A read-only selection from a Factorio project. Files are addressed
//! before import repairs IDs. The World, installed game data and chosen
//! provider set remain together for the lifetime of a session.

use crate::{
    Diagnostic, ProjectId, ProjectImport, Runtime, analysis::AnalysisScope,
    settings::InspectionRegistry,
};
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Document, Empty, Games, Source};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// File ID. Omit only for a single project.
    pub project: Option<u64>,
    /// File factory or universe. Defaults to the sole regular factory.
    pub scope: Option<AnalysisScope>,
}

pub struct Project {
    runtime: Runtime,
    id: ProjectId,
    scope: AnalysisScope,
    context_id: String,
    notices: Vec<Diagnostic>,
}

#[derive(Serialize)]
pub struct Answer<'a, T> {
    project: ProjectId,
    scope: AnalysisScope,
    context_id: &'a str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    import_notices: &'a [Diagnostic],
    result: T,
}

/// File IDs precede session-local collision repair. Locate the exact
/// object while its file identity is still available. The importer
/// preserves project and scope order, including for legacy prices.
fn unique(
    ids: impl Iterator<Item = u64>,
    expected: Option<u64>,
    flag: &str,
) -> Result<usize, String> {
    let mut matches = ids
        .enumerate()
        .filter(|(_, id)| expected.is_none_or(|v| v == *id));
    match (matches.next(), matches.next(), expected) {
        (Some((index, _)), None, _) => Ok(index),
        (_, _, None) => Err(format!("请指定文件中唯一的 {flag} ID")),
        (None, _, Some(id)) => Err(format!("工程中找不到 {flag} ID {id}")),
        (_, Some(_), Some(id)) => Err(format!("工程中存在重复的 {flag} ID {id}，无法唯一定位")),
    }
}

impl Project {
    /// Bind only a fresh workspace. File and memory importers share all
    /// migration, ambiguity checks and saved context identity checks.
    pub fn from_import(
        games: Games,
        file: ProjectImport,
        context_id: String,
        store: PrototypeStore,
        selection: Selection,
        inspectors: Option<&InspectionRegistry>,
    ) -> Result<Self, String> {
        let Selection { project, scope } = selection;
        let mut runtime = Runtime::with_games(games);
        if let Some(registry) = inspectors {
            runtime
                .attach_inspectors(registry)
                .map_err(|e| e.to_string())?;
        }
        runtime.install_context(context_id.clone(), store);
        runtime.set_active_context(Some(context_id.clone()));
        let (flag, expected) = match scope {
            Some(AnalysisScope::Universe(id)) => ("universe", Some(id.0)),
            Some(AnalysisScope::Factory(id)) => ("factory", Some(id.0)),
            None => ("factory", None),
        };
        let universe = matches!(scope, Some(AnalysisScope::Universe(_)));
        let original = if file.is_legacy() {
            // Pre-document projects only acquire IDs during migration.
            runtime
                .import_project_file(file)
                .map_err(|e| e.to_string())?;
            None
        } else {
            let doc = file.into_document().map_err(|e| e.to_string())?;
            let i = unique(doc.projects.iter().map(|p| p.id.0), project, "project")?;
            let p = &doc.projects[i];
            let j = if universe {
                unique(p.universes.iter().map(|u| u.id.0), expected, flag)?
            } else {
                unique(p.factories.iter().map(|f| f.id.0), expected, flag)?
            };
            runtime.import_projects(doc).map_err(|e| e.to_string())?;
            Some((i, j))
        };
        let view = runtime.state().read_snapshot();
        let i = match original {
            Some((i, _)) => i,
            None => unique(view.projects().map(|(p, _)| p.0), project, "project")?,
        };
        let (id, _) = view.projects().nth(i).ok_or("导入后未找到原项目")?;
        if let Some(expected) = view.project_context(id).map_err(|e| e.to_string())?
            && expected != context_id
        {
            return Err(format!(
                "工程需要上下文 {expected}，当前文件为 {context_id}"
            ));
        }
        let scopes = || {
            view.scopes(id).filter_map(|(scope, _)| match scope {
                AnalysisScope::Factory(f) if !universe => Some((scope, f.0)),
                AnalysisScope::Universe(u) if universe => Some((scope, u.0)),
                _ => None,
            })
        };
        let j = match original {
            Some((_, j)) => j,
            None => unique(scopes().map(|(_, key)| key), expected, flag)?,
        };
        let (selected, _) = scopes().nth(j).ok_or("导入后未找到原工厂")?;
        let mut notices = runtime.state().import_notices(id).to_vec();
        if project.is_some_and(|key| key != id.0) || scope.is_some_and(|s| s != selected) {
            notices.push(Diagnostic::new("remapped-scope",
                format!("已按文件 ID 定位。导入后项目 ID 为 {}，工厂为 {selected:?}。结果中的行号属于这次载入的工程。",id.0)));
        }
        Ok(Self {
            runtime,
            id,
            scope: selected,
            context_id,
            notices,
        })
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }
    pub fn id(&self) -> ProjectId {
        self.id
    }
    pub fn scope(&self) -> AnalysisScope {
        self.scope
    }
    pub fn context_id(&self) -> &str {
        &self.context_id
    }
    pub fn notices(&self) -> &[Diagnostic] {
        &self.notices
    }
    pub fn store(&self) -> &PrototypeStore {
        self.runtime
            .context_store_by_id(&self.context_id)
            .expect("the selected context remains installed")
    }

    pub fn answer<T>(&self, result: T) -> Answer<'_, T> {
        Answer {
            project: self.id,
            scope: self.scope,
            context_id: &self.context_id,
            import_notices: &self.notices,
            result,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Solved {
    Factory(crate::SolveResult),
    Universe(crate::universe::UniverseSolveResult),
}

impl Document for Project {
    const GAME: &'static str = super::ID;
    const DATA: Option<&'static str> = Some("Factorio 原型 dump（含已冻结的 Mod 规则）");
    type Selection = Selection;
    type Solve = Empty;

    fn open(games: &Games, source: Source<'_>, selection: Selection) -> Result<Self, String> {
        let raw = source.data.ok_or("需要原型数据")?;
        let file = ProjectImport::parse(source.document).map_err(|e| e.to_string())?;
        let id = metatorio_data::profile::context_id(raw);
        let passes = super::CatalogPasses::for_games(games)?;
        let store = metatorio_data::dump::parse_with(raw, |b| passes.attach(b))?.store;
        Self::from_import(games.clone(), file, id, store, selection, None)
    }

    fn solve(&self, _: Empty) -> Result<impl Serialize, String> {
        let result = match self.scope {
            AnalysisScope::Factory(id) => {
                self.runtime.solve_factory(self.id, id).map(Solved::Factory)
            }
            AnalysisScope::Universe(id) => self
                .runtime
                .solve_universe(self.id, id)
                .map(Solved::Universe),
        }
        .map_err(|e| e.to_string())?;
        Ok(self.answer(result))
    }
}
