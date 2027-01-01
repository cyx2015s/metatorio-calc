//! The queue and the editor have different lifetimes. A background save
//! follows the latest version of its original project at the head of the
//! queue. A user confirmation is valid only for the exact displayed tab.
use super::{FactorioEditor, Files, ProjectId, Runtime, files_for, project_path_text, tabs};
use metatorio_factorio_project::state::ProjectVersion;
use metatorio_workspace::{
    Editor, TabStamp,
    files::{Directory, SaveTarget, Staged},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) fn write<T>(
    editor: &Editor<Runtime>,
    bindings: &Mutex<Files>,
    directory: &mut Directory,
    owner: ProjectVersion,
    expected: Option<&TabStamp>,
    destination: Option<PathBuf>,
    receipt: impl FnOnce(&Runtime, &Files, ProjectId) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let project = owner.project();
    let verify = |runtime: &Runtime| {
        if !owner.still_open(runtime.state()) {
            return Err(
                "保存期间工作区已更换，或项目已关闭并重新打开。请检查当前文件。".to_owned(),
            );
        }
        let files = files_for(bindings, runtime)?;
        if let Some(expected) = expected {
            tabs::verify(runtime, &files, project, expected)?;
        }
        Ok(files)
    };
    let automatic = expected.is_none();
    let target = match destination {
        Some(path) => SaveTarget::selected(path),
        None => {
            let runtime = editor.lock()?;
            let files = verify(&runtime)?;
            match files.destination(project).and_then(|file| file.target()) {
                Some(target) => target,
                None if automatic => return Ok(None),
                None => return Err("项目尚无可写的原文件，请另存为".into()),
            }
        }
    };
    let path = project_path_text(target.path()).map_err(|e| e.to_string())?;
    let writable = |runtime: &Runtime, origin: &Path| {
        let files = verify(runtime)?;
        if files.conflicts(origin, project, |id| {
            runtime.state().project_entity(id).is_some()
        }) {
            return Err(format!(
                "「{path}」已由其他项目或工程合集打开，或包含迁移前的原始数据，请另存到不同文件。"
            ));
        }
        Ok(files)
    };
    let save = || -> Result<Option<T>, String> {
        let (plan, (view, written, version, covered)) = target.prepare(|origin| {
            project_path_text(origin).map_err(|e| e.to_string())?;
            let runtime = editor.lock()?;
            let files = writable(&runtime, origin)?;
            let state = runtime.state();
            let version = state.project_revision(project).map_err(|e| e.to_string())?;
            let covered = automatic
                && !state.is_modified(project)
                && files.saved_revision(project) == Some(version);
            let written = state.project_version(project).map_err(|e| e.to_string())?;
            Ok((
                directory.reserve(origin, files.binding(origin))?,
                (state.read_snapshot(), written, version, covered),
            ))
        })?;
        if covered && plan.unchanged() {
            let runtime = editor.lock()?;
            drop(writable(&runtime, plan.path())?);
            return Ok(None);
        }
        #[cfg(test)]
        directory.before_stage.publish(&());
        let document = view.document_for_save(project).map_err(|e| e.to_string())?;
        drop(view);
        let staged = metatorio_factorio_project::stage_document_file(&document, plan.path())
            .map_err(|e| e.to_string())?;
        drop(document);
        let staged = Staged::written(staged).map_err(|e| e.to_string())?;
        plan.commit(editor, staged, |runtime, pending| {
            let mut files = writable(runtime, plan.path())?;
            let file = pending.publish().map_err(|e| e.to_string())?;
            for displaced in files.bind(file, &[project], false, Some(version)) {
                runtime.mark_unsaved(displaced);
            }
            runtime.mark_published(written);
            receipt(runtime, &files, project).map(Some)
        })
    };

    save().map_err(|reason| {
        let message = format!("保存工程「{path}」失败：{reason}");
        if target.is_bound()
            && let Ok(mut runtime) = editor.lock()
            && let Ok(mut files) = verify(&runtime)
        {
            files.failed(project, message.clone());
            runtime.mark_unsaved(project);
        }
        message
    })
}

pub(in crate::app) async fn autosave(
    host: &Arc<FactorioEditor>,
    owner: ProjectVersion,
) -> Result<(), String> {
    let host = host.clone();
    let mut directory = host.documents().files().lock().await;
    tokio::task::spawn_blocking(move || {
        let result = write(
            &host.runtime,
            &host.project_files,
            &mut directory,
            owner,
            None,
            None,
            |_, _, _| Ok(()),
        );
        drop(directory);
        if !matches!(result, Ok(None)) {
            host.changed(None);
        }
        result.map(drop)
    })
    .await
    .map_err(|e| e.to_string())?
}
