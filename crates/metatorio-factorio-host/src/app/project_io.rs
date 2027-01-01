//! Project paths belong to open documents. Resolve the current name, take the
//! snapshot, write it and switch the binding in that order, under one FIFO gate.
//! A Save As changes two path associations. The gate also covers opening a file
//! that did not exist yet when the request arrived. Ordinary edits, solves and
//! queries never take the gate. Acquire the workspace file queue, runtime and project_files in that order.

use super::{
    FactorioEditor, ProjectFileOpen, ProjectId, Runtime, ensure_context_loaded_offlock,
    with_runtime,
};
use metatorio_runtime::solve::WorkspaceId;
use metatorio_workspace::files::{DiskVersion, Sources};
use std::{fs, path::Path, sync::Arc};
/// Project messages and file bindings carry UTF-8. A lossy conversion
/// could redirect an open or autosave to a different, existing file.
pub fn project_path_text(path: &Path) -> std::io::Result<&str> {
    path.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "工程路径包含无法表示为 Unicode 的字符，请重命名或选择其他路径",
        )
    })
}

pub(super) type Files = Sources<WorkspaceId, ProjectId>;

pub(super) fn files_for<'a>(
    files: &'a std::sync::Mutex<Files>,
    runtime: &Runtime,
) -> Result<std::sync::MutexGuard<'a, Files>, String> {
    let mut files = files.lock().map_err(|e| e.to_string())?;
    files.on_workspace(runtime.workspace_id());
    Ok(files)
}

#[cfg(test)]
pub(crate) fn project_save_path(state: &FactorioEditor, project: ProjectId) -> Option<String> {
    let runtime = state.runtime.lock().ok()?;
    runtime.state().project_entity(project)?;
    let files = files_for(&state.project_files, &runtime).ok()?;
    let file = files.destination(project)?;
    project_path_text(file.path()).ok().map(str::to_owned)
}

/// GUI 与消息共用的工程文件打开入口。重复打开同一文件保留内存中的编辑。
pub async fn open_project_file(
    host: &Arc<FactorioEditor>,
    path: String,
) -> Result<ProjectFileOpen, String> {
    open(host, path, true, None).await
}

/// Open a detached copy. The same parser, migration, ID allocator, history
/// and notification apply, but edits never auto-save over the source.
pub async fn import_project_copy(
    host: &Arc<FactorioEditor>,
    path: String,
    alias: Option<&str>,
) -> Result<ProjectFileOpen, String> {
    open(host, path, false, alias).await
}

async fn open(
    host: &Arc<FactorioEditor>,
    path: String,
    bind: bool,
    alias: Option<&str>,
) -> Result<ProjectFileOpen, String> {
    let (workspace, mapping) = with_runtime(host, |r| {
        let mapping = alias
            .map(|name| {
                r.active_context()
                    .map(|id| (name, id.to_owned()))
                    .ok_or("请先载入该别名对应的原型数据")
            })
            .transpose()?;
        Ok((r.workspace_id(), mapping))
    })?;
    let current = |r: &Runtime| {
        if r.workspace_id() != workspace {
            return Err("打开期间工作区已更换，请在当前工作区重新打开工程。".to_owned());
        }
        Ok(())
    };
    let mut gate = host.documents().files().lock().await;
    let requested = path.clone();
    let canonical = tokio::task::spawn_blocking(move || dunce::canonicalize(&requested))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("无法打开工程「{path}」：{error}"))?;
    let path = project_path_text(&canonical)
        .map_err(|e| e.to_string())?
        .to_owned();
    let mut claim = None;
    let previous = with_runtime(host, |runtime| {
        current(runtime)?;
        if !bind {
            return Ok(None);
        }
        let files = files_for(&host.project_files, runtime)?;
        let existing = files.live(&canonical, |id| {
            runtime.state().project_entity(id).is_some()
        });
        if existing.is_empty() {
            claim = Some(gate.reserve(&canonical, files.binding(&canonical))?);
        }
        Ok((!existing.is_empty()).then(|| {
            let notices = import_notices(runtime, &existing);
            (existing, notices)
        }))
    })?;
    if let Some((projects, notices)) = previous {
        return Ok(ProjectFileOpen {
            notices,
            path,
            projects,
            reused: true,
        });
    }
    let (mut value, file) = tokio::task::spawn_blocking(move || {
        // Opening once ensures that even a concurrent replacement cannot
        // give the parser and the recorded version two different inputs.
        let raw = fs::read_to_string(canonical).map_err(|e| e.to_string())?;
        let value =
            metatorio_factorio_project::ProjectImport::parse(&raw).map_err(|e| e.to_string())?;
        Ok::<_, String>((
            value,
            claim.map(|c| c.bind(DiskVersion::of(raw.as_bytes()))),
        ))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("读取工程「{path}」失败：{error}"))?;
    if let Some((old, id)) = mapping {
        value
            .resolve_context_alias(old, &id)
            .map_err(|e| e.to_string())?;
    }
    let legacy_context = if value.is_legacy() {
        let active = with_runtime(host, |runtime| {
            current(runtime)?;
            Ok(runtime.active_context().map(str::to_string))
        })?
            .ok_or_else(|| format!("旧版工程「{path}」需要游戏数据才能迁移品质和配方。请先加载对应游戏数据，再重新打开。"))?;
        ensure_context_loaded_offlock(host, &active).await?;
        Some(active)
    } else {
        None
    };
    let (projects, reused, revision, notices) = with_runtime(host, |runtime| {
        // An undo during parsing can restore a project with this origin.
        current(runtime)?;
        let existing = files_for(&host.project_files, runtime)?.live(Path::new(&path), |id| {
            runtime.state().project_entity(id).is_some()
        });
        if bind && !existing.is_empty() {
            let notices = import_notices(runtime, &existing);
            return Ok((existing, true, runtime.state().revision(), notices));
        }
        if let Some(active) = legacy_context
            && runtime.active_context() != Some(active.as_str())
        {
            return Err(format!(
                "读取旧版工程「{path}」期间游戏数据已切换，请重新打开。"
            ));
        }
        let first = runtime.state().project_bindings().len();
        runtime
            .import_project_file(value)
            .map_err(|error| format!("导入工程「{path}」失败：{error}"))?;
        let projects = runtime
            .state()
            .project_bindings()
            .skip(first)
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        let notices = import_notices(runtime, &projects);
        if let Some(file) = file {
            for id in files_for(&host.project_files, runtime)?.bind(
                file,
                &projects,
                !notices.is_empty(),
                None,
            ) {
                runtime.mark_unsaved(id);
            }
        }
        Ok((projects, false, runtime.state().revision(), notices))
    })?;
    drop(gate);
    if !reused {
        host.changed(Some(revision));
    }
    Ok(ProjectFileOpen {
        path,
        projects,
        reused,
        notices,
    })
}

fn import_notices(
    runtime: &Runtime,
    projects: &[ProjectId],
) -> Vec<metatorio_factorio_project::Diagnostic> {
    projects
        .iter()
        .flat_map(|id| runtime.state().import_notices(*id).iter().cloned())
        .collect()
}

mod save;
mod tabs;
pub(super) use save::autosave;
pub(super) use tabs::Projects;

#[cfg(any(test, feature = "test-harness"))]
#[doc(hidden)]
pub async fn prepare_test_destination(host: &Arc<FactorioEditor>, project: ProjectId, path: &Path) {
    assert!(!path.try_exists().unwrap());
    let tabs = host.documents();
    let tab = tabs
        .tabs()
        .unwrap()
        .tabs
        .into_iter()
        .find(|t| t.game == metatorio_factorio_catalog::ID && t.id == project.0.to_string())
        .unwrap();
    tabs.persist_tab(tab.stamp(), Some(path.to_owned()), false)
        .await
        .unwrap();
    std::fs::remove_file(path).unwrap();
}
#[cfg(test)]
pub(super) mod tests;
