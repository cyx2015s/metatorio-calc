//! Project paths belong to open documents. Resolve the current name, take the
//! snapshot, write it and switch the binding in that order, under one FIFO gate.
//! A Save As changes two path associations. The gate also covers opening a file
//! that did not exist yet when the request arrived. Ordinary edits, solves and
//! queries never take the gate. Acquire the workspace file queue, runtime and project_files in that order.

use super::{
    FactorioEditor, ProjectFileOpen, ProjectId, Runtime, ensure_context_loaded_offlock,
    with_runtime,
};
use metatorio_runtime::{AppDocument, DispatchResult, solve::WorkspaceId};
use metatorio_workspace::files::{DiskVersion, SaveTarget, Sources, Staged};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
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

/// Only paths from this workspace can be used for automatic saves.
pub fn project_save_path(state: &FactorioEditor, project: ProjectId) -> Option<String> {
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
        let value = metatorio_runtime::ProjectImport::parse(&raw).map_err(|e| e.to_string())?;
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

fn import_notices(runtime: &Runtime, projects: &[ProjectId]) -> Vec<metatorio_runtime::Diagnostic> {
    projects
        .iter()
        .flat_map(|id| runtime.state().import_notices(*id).iter().cloned())
        .collect()
}

pub(super) enum SaveTo {
    Automatic,
    Current,
    As(String),
    BeforeClose,
}

/// Exercise the real binding and the missing-file recreation path. Tests
/// can check that no disk write happened before an edit was accepted.
#[cfg(test)]
pub(crate) async fn prepare_test_destination(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    path: &Path,
) {
    assert!(!path.try_exists().unwrap());
    persist_project(
        host,
        project,
        SaveTo::As(project_path_text(path).unwrap().into()),
    )
    .await
    .unwrap();
    fs::remove_file(path).unwrap();
}

#[cfg(test)]
pub(super) async fn persist_project(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    destination: SaveTo,
) -> Result<Option<DispatchResult>, String> {
    persist_checked(host, project, destination, None).await
}

pub(super) async fn persist_checked(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    destination: SaveTo,
    expected: Option<&metatorio_runtime::EditGuard>,
) -> Result<Option<DispatchResult>, String> {
    persist_with(
        host,
        project,
        destination,
        expected.cloned(),
        |doc, path| metatorio_runtime::stage_document_file(doc, path).map_err(|e| e.to_string()),
    )
    .await
}

/// Ownership of the gate and host moves to the actual writer. Dropping the
/// waiting IPC future cannot detach an old write from its place in the queue.
async fn persist_with(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    destination: SaveTo,
    expected: Option<metatorio_runtime::EditGuard>,
    stage: impl FnOnce(&AppDocument, &Path) -> Result<tempfile::NamedTempFile, String> + Send + 'static,
) -> Result<Option<DispatchResult>, String> {
    // Capture the workspace before waiting. Ordinary edits while queued must
    // still be included when the writer reaches the head of the queue.
    let (workspace, writer) = with_runtime(host, |runtime| {
        Ok((
            runtime.workspace_id(),
            runtime.state().project_entity(project),
        ))
    })?;
    let mut guard = host.documents().files().lock().await;
    let close = matches!(destination, SaveTo::BeforeClose);
    let automatic = matches!(destination, SaveTo::Automatic) && expected.is_none();
    let same_writer = move |runtime: &Runtime| {
        if runtime.workspace_id() != workspace {
            return Err("保存期间工作区已更换，无法把旧任务关联到当前工程。".to_owned());
        }
        if writer.is_none() || runtime.state().project_entity(project) != writer {
            return Err("保存期间项目已关闭或重新打开，已取消原保存任务。".to_owned());
        }
        Ok(())
    };
    let target = match destination {
        SaveTo::As(path) => SaveTarget::selected(PathBuf::from(path)),
        _ => match with_runtime(host, |runtime| {
            same_writer(runtime)?;
            Ok(files_for(&host.project_files, runtime)?
                .destination(project)
                .and_then(|file| file.target()))
        })? {
            Some(target) => target,
            None if matches!(destination, SaveTo::Automatic) => return Ok(None),
            None => {
                return Err(format!(
                    "项目 {} 尚无保存路径：请先用 save-project-as 指定路径",
                    project.0
                ));
            }
        },
    };
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = &host;
        let path = project_path_text(target.path()).map_err(|e| e.to_string())?;
        let check = |runtime: &Runtime| {
            if let Some(expected) = &expected {
                use metatorio_runtime::{AppMessage, ApplicationAction};
                let save = AppMessage::Application(ApplicationAction::SaveProject { project });
                runtime
                    .check_edit(expected, &save)
                    .map_err(|e| e.to_string())?;
            }
            Ok::<_, String>(())
        };
        let writable = |runtime: &Runtime, origin: &Path| {
            same_writer(runtime)?;
            let files = files_for(&state.project_files, runtime)?;
            if files.conflicts(origin, project, |id| runtime.state().project_entity(id).is_some()) {
                return Err(format!(
                    "「{path}」已由其他项目或工程合集打开，或包含迁移前的原始数据，请另存到不同文件。"
                ));
            }
            Ok(files)
        };
        let (destination, (view, covered)) = target.prepare(|origin| {
            project_path_text(origin).map_err(|e| e.to_string())?;
            with_runtime(state, |runtime| {
                check(runtime)?;
                let files = writable(runtime, origin)?;
                let covered = automatic
                    && !runtime.state().is_modified(project)
                    && files.saved_revision(project).is_some_and(|version| {
                        runtime.state().project_revision(project).ok() == Some(version)
                    });
                let reservation = guard.reserve(origin, files.binding(origin))?;
                Ok((reservation, (runtime.state().read_snapshot(), covered)))
            })
        }).map_err(|e| format!("无法保存工程「{path}」：{e}"))?;
        // A writer ahead of us may already have saved this edit. A missing
        // or externally replaced file must still go through normal handling.
        if covered && destination.unchanged() {
            with_runtime(state, |runtime| writable(runtime, destination.path()).map(drop))?;
            return Ok(None);
        }
        let saved_at = view.revision();
        let snapshot = view.document_for_save(project).map_err(|e| e.to_string())?;
        drop(view);
        let staged = stage(&snapshot, destination.path()).map_err(|e| format!("写入工程「{path}」失败：{e}"))?;
        // A concurrent edit in another project doesn't need a comparison.
        // A changed project may have been undone back to the saved value.
        // Materialize that exceptional comparison outside the runtime lock.
        let candidate = with_runtime(state, |runtime| {
            same_writer(runtime)?;
            let revision = runtime.state().project_revision(project).map_err(|e| e.to_string())?;
            Ok((revision > saved_at).then(|| runtime.state().read_snapshot()))
        })?;
        let (checked_at, same_content) = match candidate {
            Some(view) => (view.revision(), view.export_project(project).map_err(|e| e.to_string())? == snapshot.projects[0]),
            None => (saved_at, true),
        };
        // Hash the staged handle and verify the on-disk bytes outside all
        // runtime/path locks. File ownership can still change through Undo
        // or Close(Discard) without waiting for the project I/O queue.
        let written = Staged::written(staged).map_err(|e| format!("写入工程「{path}」失败：{e}"))?;
        let mut metadata_changed = false;
        let closed = destination.commit(&state.runtime, written, |runtime, replace| {
            // Keep the final ownership check, rename and binding change in
            // one critical section. No serialization, hashing or flush here.
            let mut files = writable(runtime, destination.path())?;
            let revision = runtime.state().project_revision(project).map_err(|e| e.to_string())?;
            let remains_dirty = !same_content || revision > checked_at || check(runtime).is_err();
            let file = replace.publish().map_err(|error| {
                // A formerly clean bound file can be missing or have
                // changed outside the editor. Keep it visibly unsaved.
                if target.is_bound() {
                    files.failed(project, error.to_string());
                    runtime.mark_unsaved(project);
                    metadata_changed = true;
                }
                format!("保存工程「{path}」失败：{error}")
            })?;
            // A successful Save As switches future writes even if an edit is queued.
            for id in files.bind(file, &[project], false, (!remains_dirty).then_some(revision)) {
                runtime.mark_unsaved(id);
            }
            let was_dirty = runtime.state().is_modified(project);
            // Save As can change just the destination, even for a clean file.
            metadata_changed = !target.is_bound() || was_dirty != remains_dirty;
            if remains_dirty {
                runtime.mark_unsaved(project);
                if close {
                    return Err("保存期间项目已修改，已保留项目，请重新保存后关闭。".to_owned());
                }
                return Ok(None);
            }
            runtime.mark_saved(project);
            if !close {
                return Ok(None);
            }
            let result = runtime
                .close_project(project)
                .map_err(|e| e.to_string())?;
            files.close(project);
            // Undo of Save and Close restores a detached copy.
            runtime.mark_unsaved(project);
            Ok(Some(result))
        });
        // A cancelled IPC waiter cannot cancel an in-flight file replacement.
        // Keep the matching close notification with its writer. Release every
        // lock before notifying and never sample a later edit's revision.
        drop(guard);
        if let Ok(Some(receipt)) = &closed && receipt.changed {
            host.changed(Some(receipt.revision));
        } else if metadata_changed {
            // A save alone never advances the document cursor. Ask all
            // windows to read the latest status, including after an MCP save.
            host.changed(None);
        }
        closed
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests;
