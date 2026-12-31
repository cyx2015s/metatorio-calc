//! An immutable selection within a complete Factorio document. Files are addressed
//! before import repairs IDs. The World, installed game data and chosen
//! provider set remain together for the lifetime of a session.

use crate::RuntimeError;
use crate::state::{ChildOf, DisplayAnnotation, Entity, RowAnnotation, read::ReadSnapshot};
use crate::{
    Diagnostic, FactoryId, MechanicId, ProjectId, ProjectImport, Runtime, UniverseId,
    analysis::AnalysisScope,
};
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Document, Empty, Games, Source, Writable};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// File ID. Omit only for a single project.
    pub project: Option<ProjectId>,
    /// Complete file scope. Omit only for a project with exactly one table.
    pub scope: Option<AnalysisScope>,
}

/// The scope prefix in editor forms uses the live IDs after file repairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopePath {
    pub project: ProjectId,
    pub scope: AnalysisScope,
}

impl std::fmt::Display for ScopePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, id) = match self.scope {
            AnalysisScope::Factory(id) => ("factory", id.0),
            AnalysisScope::Universe(id) => ("universe", id.0),
        };
        write!(f, "project/{}/{kind}/{id}", self.project.0)
    }
}

// Each key must have just one spelling, including zero. In particular a
// patch cannot update a field twice via an initial '+' or leading zeroes.
pub(super) fn path_id(raw: &str) -> Option<u64> {
    match raw.as_bytes() {
        [b'0'] | [b'1'..=b'9', ..] => raw.parse().ok(),
        _ => None,
    }
}

impl ScopePath {
    pub fn split(key: &str) -> Option<(Self, &str)> {
        let (project, rest) = key.strip_prefix("project/")?.split_once('/')?;
        let (kind, rest) = rest.split_once('/')?;
        let (id, suffix) = rest.split_once('/')?;
        let project = ProjectId(path_id(project)?);
        let id = path_id(id)?;
        let scope = match kind {
            "factory" => AnalysisScope::Factory(FactoryId(id)),
            "universe" => AnalysisScope::Universe(UniverseId(id)),
            _ => return None,
        };
        Some((Self { project, scope }, suffix))
    }

    pub fn parse_row(key: &str) -> Option<(Self, MechanicId)> {
        let (owner, suffix) = Self::split(key)?;
        Some((owner, MechanicId(path_id(suffix.strip_prefix("row/")?)?)))
    }
}

pub struct Project {
    runtime: Runtime,
    id: ProjectId,
    scope: AnalysisScope,
    context_id: String,
    notices: Arc<[Diagnostic]>,
}

/// A third-party editor can inspect its own pending changes and issue
/// typed edits to the selected scope. It never owns the installation,
/// workspace, file path, or undo stack.
///
/// A transaction is local to the invocation, even inside nested edits.
/// A plugin cannot transplant the World from a cached project.
///
/// ```compile_fail
/// use metatorio_games::Editable;
/// use metatorio_runtime::factorio::{Project,ScopeDraft};
/// fn replace(current:&mut ScopeDraft<'_>, old:&Project) {
///     let _ = old.propose(|other| {
///         std::mem::swap(current, other);
///         Ok(())
///     });
/// }
/// ```
///
/// ```compile_fail,E0308
/// use metatorio_games::Editable;
/// use metatorio_runtime::factorio::Project;
/// fn publish_cached(current:&Project, old:Project) {
///     let _ = current.propose(|_| Ok(old));
/// }
/// ```
pub struct ScopeDraft<'a> {
    runtime: &'a mut Runtime,
    project: ProjectId,
    scope: AnalysisScope,
    failed: bool,
}

impl ScopeDraft<'_> {
    /// Reads include all successful commands so far, including assigned IDs.
    pub fn read(&self) -> crate::state::read::ReadScope<'_> {
        self.runtime
            .state()
            .read_scope(self.project, self.scope)
            .expect("scope edits cannot remove the selection")
    }

    /// A pinned view of the proposal. Use the entities from this exact view
    /// when linking rows. A snapshot from the source document, even with the
    /// same file IDs and revision, does not authorize a draft edit.
    pub fn snapshot(&self) -> ReadSnapshot {
        self.runtime.state().read_snapshot()
    }

    fn step<R>(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<R, RuntimeError>,
    ) -> Result<R, RuntimeError> {
        if self.failed {
            return Err(RuntimeError::InvalidOperation("本次修改已有失败操作"));
        }
        self.failed = true;
        let value = apply(self)?;
        self.failed = false;
        Ok(value)
    }

    /// Planning must capture and publish on this branch. A snapshot of
    /// the source document belongs to a different workspace.
    pub(super) fn plan(
        &mut self,
        planner: &dyn crate::solve::planning::Planner,
    ) -> Result<super::plan::Plan, RuntimeError> {
        self.step(|draft| {
            let source = draft
                .runtime
                .analysis_snapshot(draft.project, draft.scope)?;
            super::plan::calculate(source, planner, Some(draft.runtime))
        })
    }

    /// Validate the address even for an empty patch or a no-op. Once a
    /// command fails the whole proposal is invalid, including prior changes.
    pub fn dispatch(
        &mut self,
        message: crate::AppMessage,
    ) -> Result<crate::state::CreatedIds, RuntimeError> {
        self.step(|draft| {
            if !message.edits_scope(draft.project, draft.scope) {
                return Err(RuntimeError::InvalidOperation(
                    "文档编辑器只能修改当前选中的工厂",
                ));
            }
            Ok(draft.runtime.dispatch(message)?.created)
        })
    }

    /// Only the selected scope owns the note. Display links may point at
    /// other scopes in the same project. The World validates and tracks
    /// both endpoints, including when a later undo restores a missing link.
    pub fn set_row_annotation<T: DisplayAnnotation>(
        &mut self,
        base: &ReadSnapshot,
        row: Entity,
        next: Option<RowAnnotation<T>>,
    ) -> Result<(), RuntimeError> {
        self.step(|draft| {
            if base.world().get::<ChildOf>(row).map(|p| p.0) != Some(draft.read().entity()) {
                return Err(RuntimeError::InvalidOperation(
                    "行标记只能写入当前选中的工厂",
                ));
            }
            draft.runtime.set_row_annotation(base, row, next)?;
            Ok(())
        })
    }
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

impl<T> Answer<'_, T> {
    /// Preview the same records without dropping import notices from the wire result.
    pub fn result(&self) -> &T {
        &self.result
    }
}

/// File IDs precede session-local collision repair. Locate the exact
/// object while its file identity is still available. The importer
/// preserves project and scope order, including for legacy prices.
fn unique<K: Copy + Eq + std::fmt::Debug>(
    ids: impl Iterator<Item = K>,
    expected: Option<K>,
    flag: &str,
) -> Result<usize, String> {
    let mut matches = ids
        .enumerate()
        .filter(|(_, id)| expected.is_none_or(|v| v == *id));
    match (matches.next(), matches.next(), expected) {
        (Some((index, _)), None, _) => Ok(index),
        (_, _, None) => Err(format!("请指定文件中唯一的 {flag} ID")),
        (None, _, Some(id)) => Err(format!("工程中找不到 {flag} ID {id:?}")),
        (_, Some(_), Some(id)) => Err(format!("工程中存在重复的 {flag} ID {id:?}，无法唯一定位")),
    }
}

impl Project {
    /// Bind only a fresh workspace. File and memory importers share all
    /// migration, ambiguity checks and saved context identity checks.
    pub(super) fn from_import(
        loader: &super::ProjectLoader,
        file: ProjectImport,
        context_id: String,
        store: PrototypeStore,
        selection: Selection,
    ) -> Result<Self, String> {
        let Selection { project, scope } = selection;
        let mut runtime = Runtime::with_loader(loader);
        runtime
            .install_context(context_id.clone(), store)
            .map_err(|e| e.to_string())?;
        runtime.set_active_context(Some(context_id.clone()));
        let mut notices = Vec::new();
        let original = if file.is_legacy() {
            // Pre-document projects only acquire IDs during migration.
            runtime
                .import_project_file(file)
                .map_err(|e| e.to_string())?;
            None
        } else {
            let doc = file.into_document().map_err(|e| e.to_string())?;
            let i = unique(doc.projects.iter().map(|p| p.id), project, "project")?;
            let p = &doc.projects[i];
            let j = unique(p.scopes.iter().map(crate::StoredScope::id), scope, "scope")?;
            let file_scope = p.scopes[j].id();
            let file_id = p.id;
            runtime.import_projects(doc).map_err(|e| e.to_string())?;
            Some((i, j, file_id, file_scope))
        };
        let view = runtime.state().read_snapshot();
        let i = match original {
            Some((i, ..)) => i,
            None => unique(view.projects().map(|(p, _)| p), project, "project")?,
        };
        let (id, _) = view.projects().nth(i).ok_or("导入后未找到原项目")?;
        if let Some(expected) = view.project_context(id).map_err(|e| e.to_string())?
            && expected != context_id
        {
            return Err(format!(
                "工程需要上下文 {expected}，当前文件为 {context_id}"
            ));
        }
        let j = match original {
            Some((_, j, ..)) => j,
            None => unique(view.scopes(id).map(|(key, _)| key), scope, "scope")?,
        };
        let (selected, _) = view.scopes(id).nth(j).ok_or("导入后未找到原工厂")?;
        notices.extend_from_slice(runtime.state().import_notices(id));
        if original.is_some_and(|(_, _, p, s)| p != id || s != selected) {
            notices.push(Diagnostic::new("remapped-scope",
                format!("已按文件 ID 定位。导入后项目 ID 为 {}，工厂为 {selected:?}。结果中的行号属于这次载入的工程。",id.0)));
        }
        runtime.seal_document_branch();
        Ok(Self {
            runtime,
            id,
            scope: selected,
            context_id,
            notices: notices.into(),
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
    pub fn scope_path(&self) -> ScopePath {
        ScopePath {
            project: self.id,
            scope: self.scope,
        }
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

impl metatorio_games::Editable for Project {
    type Draft<'a> = ScopeDraft<'a>;
    /// Apply a single atomic proposal to the selected scope. The normal
    /// World reducer performs validation, quality adjustments and component
    /// edits. Effects stay local. The host publishes one version on success.
    ///
    /// No-op proposals return None. The initial document and its provider
    /// installation remain available even on a late failure.
    fn propose(
        &self,
        apply: impl FnOnce(&mut ScopeDraft<'_>) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut runtime = self.runtime.document_branch();
        let mut draft = ScopeDraft {
            runtime: &mut runtime,
            project: self.id,
            scope: self.scope,
            failed: false,
        };
        apply(&mut draft)?;
        if draft.failed {
            return Err("编辑器忽略了失败操作，已放弃整次修改".into());
        }
        if runtime
            .state()
            .unchanged_proposal(self.runtime.state(), self.id, self.scope)
            .map_err(|e| e.to_string())?
        {
            return Ok(None);
        }
        runtime.seal_document_branch();
        Ok(Some(Self {
            runtime,
            id: self.id,
            scope: self.scope,
            context_id: self.context_id.clone(),
            notices: self.notices.clone(),
        }))
    }
}
impl Writable for Project {
    fn save(&self) -> Result<String, String> {
        // The editor owns a selection, but the file may contain other
        // projects and even references to different, offline catalogs.
        let document = self.runtime.state().read_snapshot().export_document();
        for project in &document.projects {
            project.validate_persisted().map_err(|e| e.to_string())?;
        }
        serde_json::to_string_pretty(&document).map_err(|e| e.to_string())
    }

    fn selection(&self) -> Selection {
        Selection {
            project: Some(self.id),
            scope: Some(self.scope),
        }
    }
}

fn solve_view(result: &crate::SolveResult) -> metatorio_games::ReportView {
    use crate::SolveStatus;
    let report = &result.report;
    let mut view = metatorio_games::ReportView::default();
    view.fact("求解器", report.solver.label());
    match &result.status {
        SolveStatus::Solved {
            cost,
            mechanics,
            flows,
        } => {
            view.fact("目标成本", cost);
            view.fact("生产行", mechanics.len());
            view.fact("资源平衡", flows.len());
            view.fact("外购种类", report.supplies.len());
            view.fact("处置种类", report.disposals.len());
        }
        SolveStatus::NotSolved {
            description,
            no_provider,
            no_consumer,
            ..
        } => {
            view.fact("无供应", no_provider.len());
            view.fact("无消耗", no_consumer.len());
            view.notes.push(description.clone());
        }
    }
    view.notes.extend(report.planning_notices.iter().cloned());
    view
}

/// File coordinates, not positions in a runtime after import. Share the
/// loader's duplicate-field, capabilities and migration checks.
fn scope_choices(text: &str) -> Result<Vec<(String, Selection)>, String> {
    let file = ProjectImport::parse(text).map_err(|e| e.to_string())?;
    if file.is_legacy() {
        // Pre-document tables acquire their coordinates during migration.
        return Ok(vec![(
            "旧版工程".into(),
            Selection {
                project: None,
                scope: None,
            },
        )]);
    }
    let mut choices = Vec::new();
    let mut projects = std::collections::HashSet::new();
    for project in file.into_document().map_err(|e| e.to_string())?.projects {
        if !projects.insert(project.id) {
            return Err(format!(
                "工程中存在重复项目编号 #{}，请先导入工作区修复编号",
                project.id.0
            ));
        }
        let mut existing = std::collections::HashSet::new();
        for table in project.scopes {
            let id = table.id();
            let (kind, name) = match table {
                crate::StoredScope::Factory(f) => ("普通工厂", f.name),
                crate::StoredScope::Universe(u) => ("宇宙工厂", u.name),
            };
            if !existing.insert(id) {
                return Err(format!(
                    "项目「{}」中{kind}编号 #{} 重复，请先导入工作区修复编号",
                    project.name,
                    id.number()
                ));
            }
            let label = format!(
                "{} #{} · {kind} #{}  {name}",
                project.name,
                project.id.0,
                id.number()
            );
            choices.push((
                label,
                Selection {
                    project: Some(project.id),
                    scope: Some(id),
                },
            ));
        }
    }
    Ok(choices)
}

impl Document for Project {
    const GAME: &'static str = super::ID;
    const DATA: Option<&'static str> = Some("Factorio 原型 dump（含已冻结的 Mod 规则）");
    const REPLACEMENT_CHECK: Option<metatorio_games::ReplacementCheck> =
        Some(super::ProjectLoader::check_replacement);
    type Selection = Selection;
    const SELECTION_MENU: Option<fn(&str) -> Result<Vec<(String, Self::Selection)>, String>> =
        Some(scope_choices);
    type Solve = Empty;

    fn open(
        games: &Games,
        imports: &mut metatorio_games::Slots<'_>,
        source: Source<'_>,
        selection: Selection,
    ) -> Result<Self, String> {
        let raw = source.data.ok_or("需要原型数据")?;
        let file = ProjectImport::parse(source.document).map_err(|e| e.to_string())?;
        super::ProjectLoader::assemble(games, imports)?.open(file, raw, selection)
    }

    fn protect_source(&self) -> bool {
        let state = self.runtime.state();
        !self.notices().is_empty() || state.project_bindings().len() != 1
    }

    fn warnings(&self) -> Vec<String> {
        let state = self.runtime.state();
        let mut warnings = Vec::new();
        for project in state.project_rows() {
            let id = project.id();
            let notices = if id == self.id {
                self.notices()
            } else {
                state.import_notices(id)
            };
            for notice in notices {
                warnings.push(format!(
                    "项目 #{} [{}] {}",
                    id.0, notice.code, notice.message
                ));
            }
        }
        warnings
    }

    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        let solved = self
            .runtime
            .solve(self.id, self.scope)
            .map_err(|e| e.to_string())?;
        Ok(metatorio_games::present(self.answer(solved), |answer| {
            solve_view(&answer.result)
        }))
    }
}
