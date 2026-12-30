//! Project paths belong to open documents. Resolve the current name, take the
//! snapshot, write it and switch the binding in that order, under one FIFO gate.
//! A Save As changes two path associations. The gate also covers opening a file
//! that did not exist yet when the request arrived. Ordinary edits, solves and
//! queries never take the gate. Acquire project_io, runtime and project_files in that order.

use super::{
    AppState, Host, ProjectFileOpen, ProjectId, Runtime, emit, ensure_context_loaded_offlock,
    with_runtime,
};
use metatorio_runtime::{AppDocument, DispatchResult, solve::WorkspaceId};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek},
    path::Path,
    sync::Arc,
};
use xxhash_rust::xxh3::{Xxh3Default, xxh3_128};

#[cfg(windows)]
mod windows;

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

#[derive(Default)]
pub(super) struct Files {
    workspace: Option<WorkspaceId>,
    sources: HashMap<String, Source>,
}

struct Source {
    projects: Vec<ProjectId>,
    binding: Binding,
    version: DiskVersion,
    // Only a completed write proves this binding contains a particular
    // World revision. Import may remap IDs, and another host can mark saved.
    saved_revision: Option<u64>,
}

#[derive(PartialEq, Eq)]
enum Binding {
    // A single project can save back to this file.
    Current,
    // Collections stay protected even when only one member remains.
    // Migrated projects must not overwrite the original.
    Protected,
    // Undo can reopen a saved and closed project. Retain its origin
    // for duplicate-open detection but require an explicit Save As.
    Closed,
}

impl AppState {
    fn files_for(&self, runtime: &Runtime) -> Result<std::sync::MutexGuard<'_, Files>, String> {
        let mut files = self.project_files.lock().map_err(|e| e.to_string())?;
        let workspace = Some(runtime.workspace_id());
        if files.workspace != workspace {
            files.sources.clear();
            files.workspace = workspace;
        }
        Ok(files)
    }
}

/// Only paths from this workspace can be used for automatic saves.
pub fn project_save_path(state: &AppState, project: ProjectId) -> Option<String> {
    let runtime = state.runtime.lock().ok()?;
    runtime.state().project_entity(project)?;
    let files = state.files_for(&runtime).ok()?;
    files.destination(project).map(|(path, _)| path)
}

/// Detect accidental edits, including equal-length files with restored
/// timestamps. Track the actual bytes, never a re-serialization of remapped
/// project IDs. This is a change detector, not authentication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskVersion {
    len: u64,
    hash: u128,
}

impl DiskVersion {
    fn of(raw: &[u8]) -> Self {
        Self {
            len: raw.len() as u64,
            hash: xxh3_128(raw),
        }
    }

    fn read(file: &mut File) -> io::Result<Self> {
        file.rewind()?;
        let mut block = [0; 32 * 1024];
        let mut hash = Xxh3Default::new();
        let mut len = 0;
        loop {
            let count = match file.read(&mut block) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            hash.update(&block[..count]);
            len += count as u64;
        }
        Ok(Self {
            len,
            hash: hash.digest128(),
        })
    }
}

#[derive(Clone, Copy)]
enum Destination {
    New,
    Bound(DiskVersion),
    // Only an explicit Save As to a file that already existed when the
    // save began may replace an unrelated single project.
    Selected(DiskVersion),
}

impl Destination {
    // Freeze the bytes *before* exporting the World, including for explicit
    // Save As. Selecting an existing file does not authorize replacing a
    // newer version which arrived while this save was being staged.
    fn selected(target: &Path) -> io::Result<Self> {
        // Reject directories, devices and pipes before trying to consume
        // an unbounded stream while holding the project's file queue.
        match fs::metadata(target) {
            Ok(meta) if !meta.is_file() => Err(io::Error::other("另存目标不是普通文件")),
            Ok(_) => DiskVersion::read(&mut File::open(target)?).map(Self::Selected),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::New),
            Err(e) => Err(e),
        }
    }
}

impl Source {
    fn writable_project(&self) -> Option<ProjectId> {
        match self.projects.as_slice() {
            [project] if self.binding == Binding::Current => Some(*project),
            _ => None,
        }
    }
}

/// Same lock order and binding test as saving. Closed projects may retain
/// their source for undo but have no place in the active desktop snapshot.
pub(super) fn project_paths(
    state: &AppState,
    runtime: &Runtime,
) -> Result<Vec<(ProjectId, String)>, String> {
    Ok(state
        .files_for(runtime)?
        .sources
        .iter()
        .filter_map(|(path, source)| {
            let project = source.writable_project()?;
            runtime.state().project_entity(project)?;
            Some((project, path.clone()))
        })
        .collect())
}

impl Files {
    fn destination(&self, project: ProjectId) -> Option<(String, DiskVersion)> {
        self.sources.iter().find_map(|(path, source)| {
            (source.writable_project() == Some(project)).then(|| (path.clone(), source.version))
        })
    }

    fn live(&self, path: &str, runtime: &Runtime) -> Vec<ProjectId> {
        self.sources
            .get(path)
            .into_iter()
            .flat_map(|source| &source.projects)
            .copied()
            .filter(|id| runtime.state().project_entity(*id).is_some())
            .collect()
    }

    /// Rebinding either end removes the old association. A previously
    /// closed project must not reclaim this destination on undo.
    fn bind(
        &mut self,
        runtime: &mut Runtime,
        path: &str,
        projects: &[ProjectId],
        migrated: bool,
        version: DiskVersion,
        saved_revision: Option<u64>,
    ) {
        self.sources.retain(|_, source| {
            source.projects.retain(|id| !projects.contains(id));
            !source.projects.is_empty()
        });
        let binding = if projects.len() == 1 && !migrated {
            Binding::Current
        } else {
            Binding::Protected
        };
        let displaced = self.sources.insert(
            path.to_owned(),
            Source {
                projects: projects.to_vec(),
                binding,
                version,
                saved_revision,
            },
        );
        // A superseded owner may still return through undo or redo. It
        // cannot recover this path or claim the new bytes as its own.
        if let Some(source) = displaced {
            for id in source.projects {
                runtime.mark_unsaved(id);
            }
        }
    }

    fn conflicts(&self, path: &str, project: ProjectId, runtime: &Runtime) -> bool {
        self.sources.get(path).is_some_and(|source| {
            source.projects.iter().any(|&id| {
                (source.binding == Binding::Protected || id != project)
                    && runtime.state().project_entity(id).is_some()
            })
        })
    }
}

/// GUI 与消息共用的工程文件打开入口。重复打开同一文件保留内存中的编辑。
pub async fn open_project_file(
    host: &Arc<dyn Host>,
    path: String,
) -> Result<ProjectFileOpen, String> {
    open(host, path, true).await
}

/// Open a detached copy. The same parser, migration, ID allocator, history
/// and notification apply, but edits never auto-save over the source.
pub async fn import_project_copy(
    host: &Arc<dyn Host>,
    path: String,
) -> Result<ProjectFileOpen, String> {
    open(host, path, false).await
}

async fn open(host: &Arc<dyn Host>, path: String, bind: bool) -> Result<ProjectFileOpen, String> {
    let state = host.state();
    let workspace = with_runtime(state, |r| Ok(r.workspace_id()))?;
    let current = |r: &Runtime| {
        if r.workspace_id() != workspace {
            return Err("打开期间工作区已更换，请在当前工作区重新打开工程。".to_owned());
        }
        Ok(())
    };
    let gate = state.project_io.lock().await;
    let requested = path.clone();
    let canonical = tokio::task::spawn_blocking(move || dunce::canonicalize(&requested))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("无法打开工程「{path}」：{error}"))?;
    let path = project_path_text(&canonical)
        .map_err(|e| e.to_string())?
        .to_owned();
    let previous = with_runtime(state, |runtime| {
        current(runtime)?;
        if !bind {
            return Ok(None);
        }
        let existing = state.files_for(runtime)?.live(&path, runtime);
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
    let (value, version) = tokio::task::spawn_blocking(move || {
        // Opening once ensures that even a concurrent replacement cannot
        // give the parser and the recorded version two different inputs.
        let raw = fs::read_to_string(canonical).map_err(|e| e.to_string())?;
        let value = metatorio_runtime::ProjectImport::parse(&raw).map_err(|e| e.to_string())?;
        Ok::<_, String>((value, bind.then(|| DiskVersion::of(raw.as_bytes()))))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("读取工程「{path}」失败：{error}"))?;
    let legacy_context = if value.is_legacy() {
        let active = with_runtime(state, |runtime| {
            current(runtime)?;
            Ok(runtime.active_context().map(str::to_string))
        })?
            .ok_or_else(|| format!("旧版工程「{path}」需要游戏数据才能迁移品质和配方。请先加载对应游戏数据，再重新打开。"))?;
        ensure_context_loaded_offlock(state, &active).await?;
        Some(active)
    } else {
        None
    };
    let (projects, reused, revision, notices) = with_runtime(state, |runtime| {
        // An undo during parsing can restore a project with this origin.
        current(runtime)?;
        let existing = state.files_for(runtime)?.live(&path, runtime);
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
        if let Some(version) = version {
            state.files_for(runtime)?.bind(
                runtime,
                &path,
                &projects,
                !notices.is_empty(),
                version,
                None,
            );
        }
        Ok((projects, false, runtime.state().revision(), notices))
    })?;
    drop(gate);
    if !reused {
        emit(host, "document-changed", revision);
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
    host: &Arc<dyn Host>,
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
    host: &Arc<dyn Host>,
    project: ProjectId,
    destination: SaveTo,
) -> Result<Option<DispatchResult>, String> {
    persist_checked(host, project, destination, None).await
}

pub(super) async fn persist_checked(
    host: &Arc<dyn Host>,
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
    host: &Arc<dyn Host>,
    project: ProjectId,
    destination: SaveTo,
    expected: Option<metatorio_runtime::EditGuard>,
    stage: impl FnOnce(&AppDocument, &Path) -> Result<tempfile::NamedTempFile, String> + Send + 'static,
) -> Result<Option<DispatchResult>, String> {
    // Capture the workspace before waiting. Ordinary edits while queued must
    // still be included when the writer reaches the head of the queue.
    let (workspace, writer) = with_runtime(host.state(), |runtime| {
        Ok((
            runtime.workspace_id(),
            runtime.state().project_entity(project),
        ))
    })?;
    let guard = host.state().project_io.clone().lock_owned().await;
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
    let (path, bound) = match destination {
        SaveTo::As(path) => (path, None),
        _ => match with_runtime(host.state(), |runtime| {
            same_writer(runtime)?;
            Ok(host.state().files_for(runtime)?.destination(project))
        })? {
            Some((path, version)) => (path, Some(version)),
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
        let gate = guard;
        let state = host.state();
        let target = Path::new(&path);
        let origin =
            canonical_destination(target).map_err(|e| format!("无法定位工程「{path}」：{e}"))?;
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
        let writable = |runtime: &Runtime| {
            same_writer(runtime)?;
            let files = state.files_for(runtime)?;
            if files.conflicts(&origin, project, runtime) {
                return Err(format!(
                    "「{path}」已由其他项目或工程合集打开，或包含迁移前的原始数据，请另存到不同文件。"
                ));
            }
            Ok(files)
        };
        let (view, covered) = with_runtime(state, |runtime| {
            check(runtime)?;
            let files = writable(runtime)?;
            let covered = automatic
                && !runtime.state().dirty_projects().contains(&project)
                && files.sources.get(&path).and_then(|s| s.saved_revision).is_some_and(|version| {
                    runtime.state().project_revision(project).ok() == Some(version)
                });
            Ok((runtime.state().read_snapshot(), covered))
        })?;
        // A writer ahead of us can already have saved all our edits. Still
        // verify the bound bytes. Missing or replaced files take the normal
        // path, including recreation and the dirty-state error handling.
        if covered
            && let Some(version) = bound
            && matches!(
                existing_destination(target, &origin, Destination::Bound(version)),
                Ok(Some(_))
            )
        {
            with_runtime(state, |runtime| writable(runtime).map(drop))?;
            return Ok(None);
        }
        let destination = match bound {
            Some(version) => Destination::Bound(version),
            None => Destination::selected(target).map_err(|e| format!("无法检查另存目标「{path}」：{e}"))?,
        };
        let saved_at = view.revision();
        let snapshot = view.document_for_save(project).map_err(|e| e.to_string())?;
        drop(view);
        let mut staged = stage(&snapshot, target).map_err(|e| format!("写入工程「{path}」失败：{e}"))?;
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
        let written = DiskVersion::read(staged.as_file_mut());
        let mut metadata_changed = false;
        let prepare = || {
            let existing = existing_destination(target, &origin, destination)?;
            #[cfg(windows)]
            let existing = existing.map(|file| windows::Replacement::reserve(file, target)).transpose()?;
            Ok::<_, io::Error>(existing)
        };
        let closed = commit_after_check(state, prepare, |runtime, replace| {
            // Keep the final ownership check, rename and binding change in
            // one critical section. No serialization, hashing or flush here.
            let mut files = writable(runtime)?;
            let revision = runtime.state().project_revision(project).map_err(|e| e.to_string())?;
            let remains_dirty = !same_content || revision > checked_at || check(runtime).is_err();
            let (version, actual) = written.and_then(|version| {
                match replace? {
                    None => { staged.persist_noclobber(target).map_err(|e| e.error)?; }
                    #[cfg(windows)]
                    Some(checked) => checked.publish(staged, target)?,
                    #[cfg(not(windows))]
                    Some(_) => { staged.persist(target).map_err(|e| e.error)?; }
                }
                Ok((version, dunce::canonicalize(target)?))
            }).map_err(|error| {
                // A formerly clean bound file can be missing or have
                // changed outside the editor. Keep it visibly unsaved.
                if bound.is_some() {
                    let was_dirty = runtime.state().dirty_projects().contains(&project);
                    runtime.mark_unsaved(project);
                    metadata_changed = !was_dirty && runtime.state().dirty_projects().contains(&project);
                }
                format!("保存工程「{path}」失败：{error}")
            })?;
            // A successful Save As switches future writes even if an edit is queued.
            let saved_path = project_path_text(&actual).map_err(|e| e.to_string())?;
            files.bind(
                runtime,
                saved_path,
                &[project],
                false,
                version,
                (!remains_dirty).then_some(revision),
            );
            let was_dirty = runtime.state().dirty_projects().contains(&project);
            // Save As can change just the destination, even for a clean file.
            metadata_changed = bound.is_none() || was_dirty != remains_dirty;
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
            if let Some(source) = files.sources.get_mut(saved_path) {
                source.binding = Binding::Closed;
                // Undo of Save and Close restores a detached copy.
                runtime.mark_unsaved(project);
            }
            Ok(Some(result))
        });
        // A cancelled IPC waiter cannot cancel an in-flight file replacement.
        // Keep the matching close notification with its writer. Release every
        // lock before notifying and never sample a later edit's revision.
        drop(gate);
        if let Ok(Some(receipt)) = &closed && receipt.changed {
            emit(&host, "document-changed", receipt.revision);
        } else if metadata_changed {
            // A save alone never advances the document cursor. Ask all
            // windows to read the latest status, including after an MCP save.
            emit(&host, "document-changed", None::<u64>);
        }
        closed
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Don't carry a filesystem observation across a wait for the editor.
/// If busy, join the lock queue without doing any I/O, then check again.
fn commit_after_check<V, T>(
    state: &AppState,
    mut check: impl FnMut() -> V,
    commit: impl FnOnce(&mut Runtime, V) -> Result<T, String>,
) -> Result<T, String> {
    loop {
        let verified = check();
        if let Ok(mut runtime) = state.runtime.try_lock() {
            return commit(&mut runtime, verified);
        }
        drop(verified);
        with_runtime(state, |_| Ok(()))?;
    }
}

/// Verify the destination after the slow serialization and flush. A missing
/// file can be recreated, but a new arrival may not be overwritten. Existing
/// files return the same handle used to check their content. On Windows
/// its share mode guards against in-place writes through publication.
/// Other platforms still use an optimistic content check and atomic rename.
fn existing_destination(
    target: &Path,
    origin: &str,
    expected: Destination,
) -> io::Result<Option<File>> {
    let conflict =
        || io::Error::other("原文件已被外部修改或替换，未覆盖磁盘内容。请另存到不同文件。");
    if matches!(expected, Destination::Bound(_)) && project_path_text(target)? != origin {
        return Err(conflict());
    }
    let before = match fs::metadata(target) {
        Ok(info) if info.is_file() => info,
        Ok(_) => return Err(conflict()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if canonical_destination(target)? != origin {
                return Err(conflict());
            }
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let version = match expected {
        Destination::New => return Err(conflict()),
        Destination::Bound(version) | Destination::Selected(version) => version,
    };
    #[cfg(windows)]
    let mut file = windows::guard(target)?;
    #[cfg(not(windows))]
    let mut file = File::open(target)?;
    // The collection check and digest must describe the same file, even
    // when a concurrent replace changes what a second open would observe.
    if matches!(expected, Destination::Selected(_)) && is_collection(&file)? {
        return Err(io::Error::other(
            "目标是多项目工程合集，另存单个项目会丢失其他项目。请另选文件。",
        ));
    }
    if before.len() != version.len || DiskVersion::read(&mut file)? != version {
        return Err(conflict());
    }
    let after = fs::metadata(target)?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || before.created().ok() != after.created().ok()
        || canonical_destination(target)? != origin
    {
        return Err(conflict());
    }
    Ok(Some(file))
}

/// Count only top-level entries. IgnoredAny is zero-sized, so even an
/// existing large save needs no second workspace or JSON value tree.
fn is_collection(file: &File) -> std::io::Result<bool> {
    use serde::de::IgnoredAny;

    #[derive(serde::Deserialize)]
    struct Header {
        // Keep AppDocument's field order for positional JSON accepted by serde.
        #[serde(default, rename = "schema_version")]
        _version: IgnoredAny,
        projects: Vec<IgnoredAny>,
    }

    let mut input = BufReader::new(file);
    if input.fill_buf()?.starts_with(b"\xef\xbb\xbf") {
        input.consume(3);
    }
    match serde_json::from_reader::<_, Header>(input) {
        Ok(header) => Ok(header.projects.len() > 1),
        // Explicit Save As may replace non-project files. An I/O failure
        // leaves us unable to establish what the destination contains.
        Err(e) if e.is_io() => Err(e.into()),
        Err(_) => Ok(false),
    }
}

/// For a not-yet-created file, canonicalize its parent so a relative Save As
/// cannot bypass another project's remembered destination after external deletion.
fn canonical_destination(path: &Path) -> std::io::Result<String> {
    let canonical = match dunce::canonicalize(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let name = path.file_name().ok_or(e)?;
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            dunce::canonicalize(parent)?.join(name)
        }
        Err(e) => return Err(e),
    };
    Ok(project_path_text(&canonical)?.to_owned())
}

#[cfg(test)]
mod tests;
