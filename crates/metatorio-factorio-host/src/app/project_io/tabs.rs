//! A project is a tab in the shared window. Its token changes on edits to
//! this project and data reloads, independently of activity in other tabs.
use super::{Files, ProjectId, Runtime, files_for, save};
use crate::app::{ContextRegistry, icons};
use metatorio_factorio_catalog::ID;
use metatorio_factorio_project::state::HistoryActions;
use metatorio_workspace::{Editor, GameDocumentTicket, TabStamp, TabStore, files::Directory};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(in crate::app) struct Projects {
    pub(in crate::app) runtime: Editor<Runtime>,
    pub(in crate::app) files: Arc<Mutex<Files>>,
    pub(in crate::app) catalogs: Arc<Mutex<ContextRegistry>>,
}

fn project(expected: &TabStamp) -> Result<ProjectId, String> {
    expected
        .id
        .parse()
        .map(ProjectId)
        .map_err(|_| "项目编号无效".into())
}

fn ticket(
    runtime: &Runtime,
    files: &Files,
    project: ProjectId,
    history: HistoryActions,
) -> Result<GameDocumentTicket, String> {
    let state = runtime.state();
    let guard = runtime.edit_guard(project).map_err(|e| e.to_string())?;
    let revision = state.project_revision(project).map_err(|e| e.to_string())?;
    let row = state.read_project(project).ok_or("项目已关闭")?;
    Ok(GameDocumentTicket {
        id: project.0.to_string(),
        game: ID.into(),
        title: row.name().to_owned(),
        session: format!(
            "{}:{}:{}:{}",
            guard.session, project.0, revision, guard.context_generation
        ),
        modified: state.is_modified(project),
        can_undo: history.undo.is_some(),
        can_redo: history.redo.is_some(),
        file: files.info(project),
        warnings: vec![],
        unavailable: vec![],
        data_name: None,
    })
}

pub(super) fn verify(
    runtime: &Runtime,
    files: &Files,
    id: ProjectId,
    expected: &TabStamp,
) -> Result<(), String> {
    expected.verify(&ticket(runtime, files, id, HistoryActions::default())?)
}

fn receipt(runtime: &Runtime, files: &Files, id: ProjectId) -> Result<GameDocumentTicket, String> {
    let history = runtime
        .state()
        .history_status()
        .projects
        .into_iter()
        .find(|(p, _)| *p == id)
        .map(|(_, h)| h)
        .unwrap_or_default();
    ticket(runtime, files, id, history)
}

impl TabStore for Projects {
    fn tabs(&self, wait: bool, out: &mut Vec<GameDocumentTicket>) -> Result<(), String> {
        self.runtime.read(wait, |runtime| {
            let mut history = runtime
                .state()
                .history_status()
                .projects
                .into_iter()
                .collect::<HashMap<_, _>>();
            let files = files_for(&self.files, runtime)?;
            for row in runtime.state().project_rows() {
                out.push(ticket(
                    runtime,
                    &files,
                    row.id(),
                    history.remove(&row.id()).unwrap_or_default(),
                )?);
            }
            Ok(())
        })
    }

    fn assets(&self, _: &str, scope: &str) -> Result<Option<metatorio_games::Assets>, String> {
        Ok(icons::catalog(&self.catalogs, scope))
    }

    fn close(&self, expected: &TabStamp) -> Result<Option<u64>, String> {
        let id = project(expected)?;
        let mut runtime = self.runtime.lock()?;
        let mut files = files_for(&self.files, &runtime)?;
        verify(&runtime, &files, id, expected)?;
        let closed = runtime.close_project(id).map_err(|e| e.to_string())?;
        files.close(id);
        // Undo restores a detached copy, never a lease to overwrite a file
        // that could have changed after the tab was closed.
        runtime.mark_unsaved(id);
        Ok(Some(closed.revision))
    }

    fn persist(
        &self,
        directory: &mut Directory,
        expected: &TabStamp,
        destination: Option<PathBuf>,
    ) -> Result<GameDocumentTicket, String> {
        let id = project(expected)?;
        let owner = self
            .runtime
            .lock()?
            .state()
            .project_version(id)
            .map_err(|e| e.to_string())?;
        save::write(
            &self.runtime,
            &self.files,
            directory,
            owner,
            Some(expected),
            destination,
            receipt,
        )?
        .ok_or_else(|| "请选择保存位置".into())
    }
}
