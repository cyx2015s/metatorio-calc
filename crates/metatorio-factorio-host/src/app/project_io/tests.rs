use super::*;
use crate::app::{dispatch, tests::disk_name};
#[cfg(feature = "highs")]
use metatorio_factorio_project::AppDocument;
use metatorio_factorio_project::HistoryAction::{Redo, Undo};
use metatorio_factorio_project::message::{AppMessage, ApplicationAction, ProjectAction};
use std::{future::Future, path::PathBuf, pin::Pin, sync::Mutex, task::Poll};
use tokio::sync::oneshot;

#[cfg(windows)]
mod interprocess;

#[cfg(feature = "highs")]
#[path = "../../../../../tests/support/order.rs"]
mod order;

struct FileFixture {
    state: Arc<FactorioEditor>,
    dir: tempfile::TempDir,
    revisions: Mutex<Vec<u64>>,
    metadata: Mutex<Vec<bool>>,
    changed: tokio::sync::Notify,
    _listeners: Vec<metatorio_workspace::Subscription>,
}

#[cfg(any(unix, windows))]
#[test]
fn project_paths_must_not_alias_after_replacing_an_invalid_character() {
    use std::ffi::OsString;
    #[cfg(unix)]
    let invalid = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let invalid = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[0xd800])
    };
    let invalid = Path::new(&invalid);
    let replacement = Path::new("\u{fffd}");
    assert_eq!(
        invalid.to_string_lossy(),
        project_path_text(replacement).unwrap()
    );
    assert!(project_path_text(invalid).is_err());
}

fn fixture() -> (Arc<FactorioEditor>, Arc<FileFixture>, ProjectId) {
    fixture_with(FactorioEditor::default())
}

fn fixture_with(state: FactorioEditor) -> (Arc<FactorioEditor>, Arc<FileFixture>, ProjectId) {
    let state = Arc::new(state);
    let file = Arc::new_cyclic(|weak: &std::sync::Weak<FileFixture>| {
        let client = weak.clone();
        let changed = state.documents().changes.listen(move |change| {
            let Some(file) = client.upgrade() else { return };
            let Some(revision) = change.revision else {
                file.metadata.lock().unwrap().push(
                    file.state.runtime.try_lock().is_ok()
                        && file.state.project_files.try_lock().is_ok()
                        && file.state.documents().files().try_lock().is_ok(),
                );
                return;
            };
            file.revisions.lock().unwrap().push(revision);
            file.changed.notify_one();
            assert!(file.state.documents().tabs().is_ok());
        });
        FileFixture {
            state: state.clone(),
            dir: tempfile::tempdir().unwrap(),
            revisions: Default::default(),
            metadata: Default::default(),
            changed: tokio::sync::Notify::new(),
            _listeners: vec![changed],
        }
    });
    let project = create(&state, "original");
    (state, file, project)
}

fn create(state: &FactorioEditor, name: &str) -> ProjectId {
    state
        .runtime
        .lock()
        .unwrap()
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: name.into(),
        }))
        .unwrap()
        .created
        .projects[0]
}

fn rename(state: &FactorioEditor, project: ProjectId, name: &str) {
    state
        .runtime
        .lock()
        .unwrap()
        .dispatch(AppMessage::Project {
            project,
            action: ProjectAction::SetName { name: name.into() },
        })
        .unwrap();
}

fn dirty(state: &FactorioEditor, project: ProjectId) -> bool {
    state.runtime.lock().unwrap().state().is_modified(project)
}

async fn replay(host: &Arc<FactorioEditor>, step: metatorio_factorio_project::HistoryAction) {
    dispatch(
        host,
        AppMessage::History {
            project: None,
            action: step,
        },
    )
    .await
    .unwrap();
}

// Only disk fixtures need the complete collection. Release the runtime lock
// before serializing the pinned World into its file representation.
fn collection_document(state: &FactorioEditor) -> metatorio_factorio_project::AppDocument {
    let pinned = state.runtime.lock().unwrap().state().read_snapshot();
    pinned.export_document()
}

fn pathname(path: &Path) -> String {
    dunce::canonicalize(path)
        .unwrap()
        .into_os_string()
        .into_string()
        .unwrap()
}

// Use the same stamp as an open window. Capture before awaiting or
// scheduling the future so tests can deliberately queue stale saves.
fn save(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    path: Option<&Path>,
    close: bool,
) -> impl Future<Output = Result<(), String>> + Send + 'static + use<> {
    let expected = status(host, project).stamp();
    let documents = host.documents().clone();
    let path = path.map(Path::to_path_buf);
    async move { documents.persist_tab(expected, path, close).await.map(drop) }
}
pub(in crate::app) fn save_as(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    path: &Path,
) -> impl Future<Output = Result<(), String>> + Send + 'static + use<> {
    save(host, project, Some(path), false)
}
fn discard(host: &Arc<FactorioEditor>, project: ProjectId) {
    host.documents()
        .close_tab(&status(host, project).stamp())
        .unwrap();
}
fn automatic(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
) -> impl Future<Output = Result<(), String>> + Send + 'static + use<> {
    let owner = host
        .runtime
        .lock()
        .unwrap()
        .state()
        .project_version(project)
        .unwrap();
    let host = host.clone();
    async move { autosave(&host, owner).await }
}

/// Pause the real writer after capture, before exporting the pinned World.
async fn paused(
    host: &Arc<FactorioEditor>,
    write: impl Future<Output = Result<(), String>> + Send + 'static,
) -> (
    oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    let (started, ready) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let gate = Mutex::new(Some((started, wait)));
    let _watch = host
        .documents()
        .files()
        .try_lock()
        .unwrap()
        .before_stage
        .listen(move |_| {
            if let Some((start, wait)) = gate.lock().unwrap().take() {
                let _ = start.send(());
                let _ = wait.blocking_recv();
            }
        });
    let task = tokio::spawn(write);
    ready.await.unwrap();
    (release, task)
}

async fn queue<F: Future>(mut operation: Pin<&mut F>) {
    std::future::poll_fn(|cx| {
        assert!(operation.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
}

#[tokio::test]
async fn importing_a_copy_has_a_new_revision_and_no_automatic_destination() {
    let (host, file, original) = fixture();
    let source = file.dir.path().join("sample.metatorio");
    save_as(&host, original, &source).await.unwrap();
    let before = file.state.runtime.lock().unwrap().state().revision();
    let copy = import_project_copy(&host, source.to_string_lossy().into_owned(), None)
        .await
        .unwrap();
    assert!(!copy.reused);
    let detached = copy.projects[0];
    assert_ne!(original, detached);
    let snapshot = crate::app::sync_document(&host, Some(before))
        .await
        .unwrap()
        .snapshot;
    assert_eq!(snapshot.revision, before + 1);
    assert!(matches!(
        snapshot.update,
        metatorio_factorio_project::DocumentUpdate::Full { .. }
    ));
    assert_eq!(project_save_path(&file.state, detached), None);
    rename(&file.state, detached, "new");
    automatic(&host, detached).await.unwrap();
    assert_eq!(disk_name(&source), "original");
    let opened = open_project_file(&host, source.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert!(opened.reused);
    assert_eq!(opened.projects, [original]);
}

#[tokio::test]
async fn replaying_an_import_does_not_save_workspace_ids_over_the_source() {
    let (host, file, project) = fixture();
    let original = file.dir.path().join("original.metatorio");
    let copy = file.dir.path().join("copy.metatorio");
    save_as(&host, project, &original).await.unwrap();
    fs::copy(&original, &copy).unwrap();
    let bytes = fs::read(&copy).unwrap();

    let opened = open_project_file(&host, project_path_text(&copy).unwrap().into())
        .await
        .unwrap();
    assert!(opened.notices.is_empty());
    let imported = opened.projects[0];
    assert_ne!(imported, project);
    replay(&host, Undo).await;
    assert!(fs::read(&copy).unwrap() == bytes);
    replay(&host, Redo).await;
    let disk = metatorio_factorio_project::ProjectImport::read(&copy)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(disk.projects[0].id, project);
    assert!(fs::read(&copy).unwrap() == bytes);
    assert!(!dirty(&file.state, imported));

    discard(&host, imported);
    replay(&host, Undo).await;
    assert!(fs::read(&copy).unwrap() == bytes);
    assert!(dirty(&file.state, imported));
    assert!(status(&host, imported).file.unwrap().protected);
    // Only a fresh selection restores autosave authority after closing.
    save_as(&host, imported, &copy).await.unwrap();
    dispatch(
        &host,
        AppMessage::Project {
            project: imported,
            action: ProjectAction::SetName {
                name: "edited".into(),
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(disk_name(&copy), "edited");
    replay(&host, Undo).await;
    assert_eq!(disk_name(&copy), "original");
    replay(&host, Redo).await;
    assert_eq!(disk_name(&copy), "edited");
    assert!(fs::read(original).unwrap() == bytes);
}

#[tokio::test]
async fn redo_import_keeps_an_unsaved_copy_if_save_as_claimed_its_file() {
    let (host, file, owner) = fixture();
    let path = file.dir.path().join("claimed.metatorio");
    let mut source = collection_document(&file.state);
    source.projects[0].name = "imported".into();
    metatorio_factorio_project::write_document_file(&source, &path).unwrap();
    let opened = open_project_file(&host, project_path_text(&path).unwrap().into())
        .await
        .unwrap();
    let copy = opened.projects[0];
    replay(&host, Undo).await;
    save_as(&host, owner, &path).await.unwrap();
    replay(&host, Redo).await;
    assert_eq!(disk_name(&path), "original");
    assert_eq!(project_save_path(&file.state, copy), None);
    assert!(dirty(&file.state, copy));
    assert!(!dirty(&file.state, owner));
    assert!(save_as(&host, copy, &path).await.is_err());

    let other = file.dir.path().join("recovered.metatorio");
    save_as(&host, copy, &other).await.unwrap();
    replay(&host, Undo).await;
    replay(&host, Redo).await;
    assert!(!dirty(&file.state, copy));
    assert_eq!(
        project_save_path(&file.state, copy).unwrap(),
        pathname(&other)
    );
    assert_eq!(disk_name(&other), "imported");
}

#[tokio::test]
async fn detached_copy_cannot_inherit_a_destination_from_an_abandoned_branch() {
    let (host, file, original) = fixture();
    let source = file.dir.path().join("branch.metatorio");
    save_as(&host, original, &source).await.unwrap();
    file.state.runtime.lock().unwrap().undo().unwrap();
    // Creating a project truncates the redo stack. The host still has
    // the source path, and an outside client may still address 'original'.
    create(&file.state, "new branch");
    let path = source.to_str().unwrap().to_owned();
    let copy = import_project_copy(&host, path.clone(), None)
        .await
        .unwrap()
        .projects[0];
    rename(&file.state, copy, "must not overwrite the source");
    automatic(&host, copy).await.unwrap();
    assert_eq!(disk_name(&source), "original");
    assert_ne!(original, copy);
    assert_eq!(project_save_path(&file.state, copy), None);
    let reopened = open_project_file(&host, path).await.unwrap();
    assert!(!reopened.reused);
    assert_ne!(reopened.projects, [copy]);
}

#[tokio::test]
async fn queued_open_and_copy_cannot_import_into_a_replacement_workspace() {
    for bind in [true, false] {
        let (host, file, _) = fixture();
        let path = file.dir.path().join("queued.metatorio");
        metatorio_factorio_project::write_document_file(&collection_document(&file.state), &path)
            .unwrap();
        let gate = file.state.documents().files().lock().await;
        let mut opening = Box::pin(open(
            &host,
            project_path_text(&path).unwrap().into(),
            bind,
            None,
        ));
        queue(opening.as_mut()).await;
        let replacement = {
            let mut runtime = file.state.runtime.lock().unwrap();
            let next = runtime.state().clone();
            runtime.replace_workspace(next).unwrap();
            runtime.state().read_snapshot()
        };
        drop(gate);
        assert!(opening.await.is_err());
        assert!(replacement.is_current(file.state.runtime.lock().unwrap().state()));
    }
}

#[tokio::test]
async fn queued_save_as_cannot_cross_workspace_boundaries() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("queued.metatorio");
    let gate = file.state.documents().files().lock().await;
    let mut save = Box::pin(save_as(&host, p, &path));
    queue(save.as_mut()).await;
    {
        let mut runtime = file.state.runtime.lock().unwrap();
        let replacement = runtime.state().clone();
        runtime.replace_workspace(replacement).unwrap();
    }
    drop(gate);
    assert!(save.await.is_err());
    assert!(dirty(&file.state, p));
    assert!(project_save_path(&file.state, p).is_none());
    assert!(!path.exists());
}

#[tokio::test]
async fn save_as_cannot_bind_an_identical_replacement_workspace() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("old-session.metatorio");
    let (release, task) = paused(&host, save_as(&host, p, &path)).await;
    {
        let mut runtime = file.state.runtime.lock().unwrap();
        // Same file IDs, byte-identical project, same revision, new lifetimes.
        let replacement = runtime.state().clone();
        runtime.replace_workspace(replacement).unwrap();
    }
    assert!(dirty(&file.state, p));
    release.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert!(dirty(&file.state, p));
    assert!(project_save_path(&file.state, p).is_none());
    assert!(!path.exists());
}

// Start all file operations *after* the mount. The ID and revision match,
// but neither direction of the old file binding belongs to this project.
async fn mount_over_saved_project() -> (Arc<FactorioEditor>, Arc<FileFixture>, ProjectId, PathBuf) {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("original.metatorio");
    save_as(&host, p, &path).await.unwrap();
    assert_eq!(disk_name(&path), "original");
    assert_eq!(project_save_path(&file.state, p), Some(pathname(&path)));

    let mut next = metatorio_factorio_project::RuntimeState::default();
    let result = next
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "replacement".into(),
        }))
        .unwrap();
    assert_eq!(result.created.projects, [p]);
    {
        let mut runtime = file.state.runtime.lock().unwrap();
        assert_eq!(runtime.state().revision(), next.revision());
        runtime.replace_workspace(next).unwrap();
    }
    (host, file, p, path)
}

#[tokio::test]
async fn mounted_project_has_no_remembered_path_for_save_or_close() {
    let (host, file, p, path) = mount_over_saved_project().await;
    assert_eq!(project_save_path(&file.state, p), None);
    for close in [false, true] {
        assert!(save(&host, p, None, close).await.is_err());
    }
    assert!(dirty(&file.state, p));
    assert_eq!(disk_name(&path), "original");
}

#[tokio::test]
async fn mounted_project_autosaves_only_after_its_own_save_as() {
    let (host, file, p, path) = mount_over_saved_project().await;
    let original = fs::read(&path).unwrap();
    automatic(&host, p).await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(dirty(&file.state, p));

    let own = file.dir.path().join("replacement.metatorio");
    save_as(&host, p, &own).await.unwrap();
    assert_eq!(disk_name(&own), "replacement");
    rename(&file.state, p, "edited");
    automatic(&host, p).await.unwrap();
    assert_eq!(disk_name(&own), "edited");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(!dirty(&file.state, p));
}

#[tokio::test]
async fn mounted_project_does_not_shadow_the_original_on_open() {
    let (host, file, p, path) = mount_over_saved_project().await;
    let opened = open_project_file(&host, path.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert!(!opened.reused);
    assert_eq!(opened.projects.len(), 1);
    let imported = opened.projects[0];
    assert_ne!(imported, p);
    let view = file.state.runtime.lock().unwrap().state().read_snapshot();
    assert_eq!(view.project(p).unwrap().name(), "replacement");
    assert_eq!(view.project(imported).unwrap().name(), "original");
    assert_eq!(project_save_path(&file.state, p), None);
    assert_eq!(
        project_save_path(&file.state, imported),
        Some(opened.path.clone())
    );
    let again = open_project_file(&host, opened.path).await.unwrap();
    assert!(again.reused);
    assert_eq!(again.projects, [imported]);
}

#[tokio::test]
async fn returning_to_the_pinned_value_during_save_can_mark_it_clean() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("undone.metatorio");
    save_as(&host, p, &path).await.unwrap();
    rename(&file.state, p, "pinned");
    let (release, task) = paused(&host, automatic(&host, p)).await;
    let stamp = || {
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_revision(p)
            .unwrap()
    };
    let before = stamp();
    rename(&file.state, p, "briefly changed");
    let changed = stamp();
    file.state.runtime.lock().unwrap().undo().unwrap();
    assert!(before < changed && changed < stamp());
    release.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(disk_name(&path), "pinned");
    assert!(!dirty(&file.state, p));
}

fn project_guard(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
) -> Option<crate::app::DispatchGuard> {
    let guard = host.runtime.lock().unwrap().edit_guard(project).unwrap();
    Some(crate::app::DispatchGuard::Project(guard))
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn cancelling_a_desktop_plan_leaves_other_saves_and_accepted_edits_alone() {
    use crate::app::{cancel_analysis, dispatch_desktop};
    use metatorio_core::DualVar;
    use metatorio_factorio_model::{ExternalInputId, TargetId};
    use metatorio_factorio_project::{ScopeAction, SolveAction};
    use order::{F, P};

    let flow = DualVar::custom("credit".into());
    let mut project = order::project(
        "trade",
        [([TargetId(4), TargetId(6)], flow.clone(), 3.)],
        [([ExternalInputId(5), ExternalInputId(7)], flow, 2.)],
    );
    order::tables(&mut project).0.strict_source = false;
    let runtime = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    let (host, file, other) =
        fixture_with(FactorioEditor::default().with_workspace(runtime).unwrap());
    let first = file.dir.path().join("order.metatorio");
    let second = file.dir.path().join("other.metatorio");
    save_as(&host, P, &first).await.unwrap();
    let original = fs::read(&first).unwrap();
    let plan = || AppMessage::edit(P, F, ScopeAction::Solve(SolveAction::AutoPlan));

    // Hold the catalog load. Cancellation must not wait for it, occupy the
    // file queue, or allow a different command to register as a plan.
    let gate = file.state.context_loads.lock("trade".into()).await;
    let mut pending = std::pin::pin!(dispatch_desktop(
        &host,
        project_guard(&host, P),
        plan(),
        Some("early")
    ));
    queue(pending.as_mut()).await;
    save_as(&host, other, &second).await.unwrap();
    assert_eq!(disk_name(&second), "original");
    cancel_analysis(&file.state, "early").unwrap();
    let stopped = tokio::time::timeout(std::time::Duration::from_secs(3), pending)
        .await
        .expect("a cancelled waiter still depends on the blocked catalog");
    assert_eq!(stopped.unwrap_err().code, "cancelled");
    assert_eq!(fs::read(&first).unwrap(), original);
    assert!(!dirty(&file.state, P));
    drop(gate);

    let data = serde_json::json!({"planet":{"nauvis":{}}, "quality":{"normal":{"level":0}}});
    file.state
        .runtime
        .lock()
        .unwrap()
        .install_context(
            "trade".into(),
            metatorio_data::store::PrototypeStore::load(&data).unwrap(),
        )
        .unwrap();
    // A late cancel after publication cannot roll the order back or stop
    // its automatic write to disk.
    let retry = dispatch_desktop(&host, project_guard(&host, P), plan(), Some("retry"));
    let (done, ()) = tokio::join!(retry, async {
        tokio::time::timeout(std::time::Duration::from_secs(10), file.changed.notified())
            .await
            .unwrap();
        cancel_analysis(&file.state, "retry").unwrap();
    });
    assert!(done.unwrap().changed);
    let saved = metatorio_factorio_project::ProjectImport::read(&first)
        .unwrap()
        .into_document()
        .unwrap();
    let factory = saved.projects[0].factories().next().unwrap();
    assert!(factory.strict_source);
    assert_eq!(factory.targets[0].amount, 3.);
    assert_eq!(disk_name(&second), "original");
}

#[tokio::test]
async fn desktop_requires_a_guard_before_an_edit_can_reach_the_world_or_disk() {
    use crate::app::dispatch_desktop;
    use metatorio_factorio_project::message::{ScopeAction, SolveAction};
    let (host, file, project) = fixture();
    let path = file.dir.path().join("copy.metatorio");
    let read = || file.state.runtime.lock().unwrap().state().read_snapshot();
    let start = read();
    let factory = start
        .project_rows()
        .next()
        .unwrap()
        .factories()
        .next()
        .unwrap()
        .0;
    let rename = AppMessage::Project {
        project,
        action: ProjectAction::SetName {
            name: "edited".into(),
        },
    };
    let changes = [
        rename.clone(),
        AppMessage::Application(ApplicationAction::ReorderProject {
            project,
            position: 0,
        }),
        AppMessage::edit(
            project,
            factory,
            ScopeAction::SetStrictSink { strict: true },
        ),
        AppMessage::edit(project, factory, ScopeAction::Solve(SolveAction::AutoPlan)),
    ];
    for edit in changes {
        let error = dispatch_desktop(&host, None, edit.clone(), None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "stale-edit", "{edit:?}");
    }
    assert_eq!(read().revision(), start.revision());
    assert!(!path.exists());
    assert!(file.revisions.lock().unwrap().is_empty());
    let stale = status(&host, project).stamp();
    let saved = dispatch_desktop(&host, project_guard(&host, project), rename, None)
        .await
        .unwrap();
    assert!(saved.changed);
    assert!(
        host.documents()
            .persist_tab(stale, Some(path.clone()), false)
            .await
            .is_err()
    );
    assert!(!path.exists());
    save_as(&host, project, &path).await.unwrap();
    assert_eq!(disk_name(&path), "edited");
}

fn status(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
) -> metatorio_workspace::GameDocumentTicket {
    host.documents()
        .tabs()
        .unwrap()
        .tabs
        .into_iter()
        .find(|t| t.game == metatorio_factorio_catalog::ID && t.id == project.0.to_string())
        .unwrap()
}

#[tokio::test]
async fn project_file_status_can_change_without_a_document_edit() {
    let (host, file, p) = fixture();
    let first = file.dir.path().join("first.metatorio");
    let second = file.dir.path().join("second.metatorio");
    assert!(save(&host, p, None, false).await.is_err());
    let initial = status(&host, p);
    assert!(initial.modified && initial.file.is_none());
    let mut binding = None;

    // A second Save As of an already clean file changes the binding alone.
    for dest in [&first, &second] {
        save_as(&host, p, dest).await.unwrap();
        let current = status(&host, p);
        assert!(!current.modified);
        assert_eq!(current.session, initial.session);
        let info = current.file.unwrap();
        assert_eq!(info.name, dest.file_name().unwrap().to_str().unwrap());
        assert!(!info.protected);
        assert_ne!(binding.as_ref(), Some(&info.binding));
        binding = Some(info.binding);
    }
    let saved = fs::read(&second).unwrap();
    fs::write(&second, b"outside writer").unwrap();
    assert!(save(&host, p, None, false).await.is_err());
    assert_eq!(fs::read(&second).unwrap(), b"outside writer");
    let conflict = status(&host, p);
    assert!(conflict.modified && conflict.file.unwrap().error.is_some());

    fs::write(&second, saved).unwrap();
    save(&host, p, None, false).await.unwrap();
    assert!(!status(&host, p).modified);
    // Repaint hints carry no revision. The host can immediately re-read.
    let events = file.metadata.lock().unwrap();
    assert!(!events.is_empty() && events.iter().all(|available| *available));
    assert!(file.revisions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stale_selection_does_not_write_and_an_independent_project_does_not_expire_it() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("current.metatorio");
    let (release, task) = paused(&host, save_as(&host, p, &path)).await;
    rename(&file.state, p, "new edit");
    release.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert!(dirty(&file.state, p));
    assert!(status(&host, p).modified);
    assert!(!path.exists());
    assert!(project_save_path(&file.state, p).is_none());
    let (release, task) = paused(&host, save_as(&host, p, &path)).await;
    let other = create(&file.state, "unrelated");
    release.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(!dirty(&file.state, p));
    assert!(dirty(&file.state, other));
    assert_eq!(disk_name(&path), "new edit");
}

#[tokio::test]
async fn save_before_close_notifies_the_committed_revision_even_if_the_waiter_left() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("closing.metatorio");
    save_as(&host, p, &path).await.unwrap();
    rename(&file.state, p, "final state");
    let expected = file.state.runtime.lock().unwrap().state().revision() + 1;
    let (release, task) = paused(&host, save(&host, p, None, true)).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();

    // The FIFO writer owns both the file and the close. Losing the IPC
    // waiter must not leave another view editing a non-existent project.
    tokio::time::timeout(std::time::Duration::from_secs(4), file.changed.notified())
        .await
        .expect("missing notification for the closed project");
    assert_eq!(disk_name(&path), "final state");
    assert!(
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(p)
            .is_none()
    );
    assert_eq!(*file.revisions.lock().unwrap(), [expected]);
}

#[tokio::test]
async fn cancelled_save_as_waiter_cannot_release_the_file_queue_early() {
    let (host, file, p) = fixture();
    let old = file.dir.path().join("old.metatorio");
    let new = file.dir.path().join("new.metatorio");
    save_as(&host, p, &old).await.unwrap();
    rename(&file.state, p, "at save as");
    let (release, task) = paused(&host, save_as(&host, p, &new)).await;

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let mut auto = std::pin::pin!(automatic(&host, p));
    let mut explicit = std::pin::pin!(save(&host, p, None, false));
    let mut open = std::pin::pin!(open_project_file(&host, new.to_string_lossy().into_owned()));
    queue(auto.as_mut()).await;
    queue(explicit.as_mut()).await;
    queue(open.as_mut()).await;
    release.send(()).unwrap();
    let (a, b, opened) = tokio::join!(auto, explicit, open);
    a.unwrap();
    // This save still referred to the previous binding.
    assert!(b.is_err());
    let opened = opened.unwrap();
    assert!(opened.reused);
    assert_eq!(opened.projects, [p]);
    assert_eq!(project_save_path(&file.state, p).unwrap(), opened.path);
    assert_eq!(disk_name(&old), "original");
    assert_eq!(disk_name(&new), "at save as");
    assert!(!dirty(&file.state, p));
}

#[tokio::test]
async fn two_projects_cannot_take_the_same_destination_or_a_collection() {
    let (host, file, p) = fixture();
    let other = create(&file.state, "other");
    let path = file.dir.path().join("claimed.metatorio");
    let alias = file.dir.path().join(".").join("claimed.metatorio");
    let before = file.dir.path().join("other.metatorio");
    save_as(&host, other, &before).await.unwrap();
    rename(&file.state, other, "unsaved");
    let (release, first) = paused(&host, save_as(&host, p, &path)).await;
    let mut second = std::pin::pin!(save_as(&host, other, &alias));
    queue(second.as_mut()).await;
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    assert!(second.await.is_err());
    assert_eq!(disk_name(&path), "original");
    assert!(dirty(&file.state, other));
    assert_eq!(
        project_save_path(&file.state, other).unwrap(),
        pathname(&before)
    );
    let collection = file.dir.path().join("collection.metatorio");
    let document = collection_document(&file.state);
    metatorio_factorio_project::write_document_file(&document, &collection).unwrap();
    let imported = open_project_file(&host, collection.to_string_lossy().into_owned())
        .await
        .unwrap();
    // Even when only one member remains, this file is still a collection.
    save_as(
        &host,
        imported.projects[0],
        &file.dir.path().join("split.metatorio"),
    )
    .await
    .unwrap();
    assert!(
        save_as(&host, imported.projects[1], &collection)
            .await
            .is_err()
    );
    let mut runtime = Runtime::new();
    runtime.load_document_file(&collection).unwrap();
    assert_eq!(runtime.state().read_snapshot().export_document(), document);
}

#[tokio::test]
async fn save_as_preserves_unbound_collections_and_keeps_the_previous_autosave_path() {
    let (host, file, project) = fixture();
    let bound = file.dir.path().join("current.metatorio");
    save_as(&host, project, &bound).await.unwrap();
    create(&file.state, "second");
    let target = file.dir.path().join("collection.json");
    let document = collection_document(&file.state);
    metatorio_factorio_project::write_document_file(&document, &target).unwrap();
    let before = std::fs::read(&target).unwrap();

    // Even an unopened file is protected. A failed Save As cannot redirect
    // the next automatic write or mark the current project clean.
    rename(&file.state, project, "edited");
    assert!(save_as(&host, project, &target).await.is_err());
    assert_eq!(fs::read(&target).unwrap(), before);
    assert!(dirty(&file.state, project));
    assert_eq!(disk_name(&bound), "original");
    automatic(&host, project).await.unwrap();
    assert_eq!(disk_name(&bound), "edited");
    assert!(!dirty(&file.state, project));

    // The native host can import all members without binding the source.
    let copy = import_project_copy(&host, target.to_string_lossy().into_owned(), None)
        .await
        .unwrap();
    assert_eq!(copy.projects.len(), 2);
    let member = copy.projects[0];
    rename(&file.state, member, "detached");
    assert!(save_as(&host, member, &target).await.is_err());
    assert_eq!(project_save_path(&file.state, member), None);
    automatic(&host, member).await.unwrap();
    assert!(dirty(&file.state, member));
    assert_eq!(std::fs::read(target).unwrap(), before);
}

#[tokio::test]
async fn bound_file_same_size_and_mtime_change_blocks_automatic_current_and_close() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("changed.metatorio");
    save_as(&host, p, &path).await.unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    let modified = path.metadata().unwrap().modified().unwrap();
    let outside = original.replacen("original", "external", 1);
    assert_ne!(outside, original);
    assert_eq!(outside.len(), original.len());
    std::fs::write(&path, &outside).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);

    rename(&file.state, p, "my edit");
    assert!(automatic(&host, p).await.is_err());
    for close in [false, true] {
        assert!(save(&host, p, None, close).await.is_err());
    }
    assert!(
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(p)
            .is_some()
    );
    assert!(dirty(&file.state, p));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);

    let alternate = file.dir.path().join("recovered.metatorio");
    save_as(&host, p, &alternate).await.unwrap();
    rename(&file.state, p, "next edit");
    automatic(&host, p).await.unwrap();
    assert_eq!(disk_name(&alternate), "next edit");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);
}

#[tokio::test]
async fn bound_file_replaced_with_a_collection_while_saving_is_not_lost() {
    let (host, file, _) = fixture();
    let path = file.dir.path().join("switched.metatorio");
    std::fs::write(
        &path,
        format!(
            "\u{feff}{}",
            serde_json::json!({
                "schema_version":{"game":"factorio","requires":[]}, "projects":[{"id":20,"name":"base"}]
            })
        ),
    )
    .unwrap();
    let p = open_project_file(&host, path.to_str().unwrap().to_owned())
        .await
        .unwrap()
        .projects[0];
    rename(&file.state, p, "my edit");
    let (release, save) = paused(&host, automatic(&host, p)).await;
    let collection = collection_document(&file.state);
    assert_eq!(collection.projects.len(), 2);
    metatorio_factorio_project::write_document_file(&collection, &path).unwrap();
    let outside = std::fs::read(&path).unwrap();
    release.send(()).unwrap();
    assert!(save.await.unwrap().is_err());
    assert!(save_as(&host, p, &path).await.is_err());
    assert!(dirty(&file.state, p));
    assert_eq!(std::fs::read(&path).unwrap(), outside);
    assert_eq!(std::fs::read_dir(file.dir.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn bound_file_cross_editor_conflict_keeps_clean_project_open_for_explicit_save_as() {
    let (first, source, a) = fixture();
    let path = source.dir.path().join("shared.metatorio");
    save_as(&first, a, &path).await.unwrap();
    // A separate app has its own queue, IDs and copy of the opened file.
    let (second, editor, _) = fixture();
    let b = open_project_file(&second, path.to_str().unwrap().to_owned())
        .await
        .unwrap()
        .projects[0];
    assert!(!dirty(&editor.state, b));
    rename(&source.state, a, "changed in first editor");
    automatic(&first, a).await.unwrap();
    assert!(save(&second, b, None, true).await.is_err());
    assert!(dirty(&editor.state, b));
    assert_eq!(disk_name(&path), "changed in first editor");

    // Undoing the open does not resolve the conflict. Redo must not retry
    // that save, nor present the in-memory copy as already saved.
    replay(&second, Undo).await;
    assert!(!dirty(&editor.state, b));
    replay(&second, Redo).await;
    assert!(dirty(&editor.state, b));
    assert_eq!(disk_name(&path), "changed in first editor");

    // Explicitly naming an existing single-project destination still
    // authorizes replacing it. The other app will detect that revision.
    rename(&editor.state, b, "chosen version");
    save_as(&second, b, &path).await.unwrap();
    assert!(save(&first, a, None, false).await.is_err());
    assert_eq!(disk_name(&path), "chosen version");
}

#[tokio::test]
async fn save_as_cannot_take_the_path_of_a_project_restored_while_staging() {
    let (host, file, a) = fixture();
    let first = file.dir.path().join("a.metatorio");
    let second = file.dir.path().join("b.metatorio");
    save_as(&host, a, &first).await.unwrap();
    rename(&file.state, a, "unsaved");
    let b = create(&file.state, "other");
    save_as(&host, b, &second).await.unwrap();
    let before = fs::read(&second).unwrap();
    discard(&host, b);

    // B may be restored and reclaim its file before A has published.
    let (release, task) = paused(&host, save_as(&host, a, &second)).await;
    file.state.runtime.lock().unwrap().undo().unwrap();
    assert!(status(&host, b).file.unwrap().protected);
    release.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert_eq!(fs::read(&second).unwrap(), before);
    assert!(project_save_path(&file.state, b).is_none());
    assert!(dirty(&file.state, a));
    automatic(&host, a).await.unwrap();
    assert_eq!(disk_name(&first), "unsaved");
    assert_eq!(fs::read(&second).unwrap(), before);
}

#[tokio::test]
async fn queued_save_as_belongs_to_the_original_project_generation() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("queued.metatorio");
    let gate = file.state.documents().files().lock().await;
    let mut save = Box::pin(save_as(&host, p, &path));
    queue(save.as_mut()).await;
    discard(&host, p);
    host.runtime.lock().unwrap().undo().unwrap();
    drop(gate);
    assert!(save.await.is_err());
    assert!(!path.exists());
    assert_eq!(project_save_path(&file.state, p), None);
    save_as(&host, p, &path).await.unwrap();
    assert_eq!(disk_name(&path), "original");
}

#[tokio::test]
async fn discarded_writer_cannot_publish_even_if_undo_restores_the_same_project_id() {
    for restore in [false, true] {
        let (host, file, p) = fixture();
        let path = file.dir.path().join("bound.metatorio");
        save_as(&host, p, &path).await.unwrap();
        let before = fs::read(&path).unwrap();
        rename(&file.state, p, "not yet saved");
        let (release, task) = paused(&host, automatic(&host, p)).await;
        discard(&host, p);
        if restore {
            host.runtime.lock().unwrap().undo().unwrap();
        }
        release.send(()).unwrap();
        assert!(task.await.unwrap().is_err());
        // Reporting a missing project after the rename would be too late.
        assert_eq!(fs::read(&path).unwrap(), before, "restore={restore}");
        if restore {
            assert!(dirty(&file.state, p));
            automatic(&host, p).await.unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            save_as(&host, p, &path).await.unwrap();
            assert_eq!(disk_name(&path), "not yet saved");
        }
    }
}

#[tokio::test]
async fn save_as_cannot_replace_a_newer_version_of_the_selected_single_project() {
    let (host, file, p) = fixture();
    let original = file.dir.path().join("original.metatorio");
    save_as(&host, p, &original).await.unwrap();
    rename(&file.state, p, "my edit");
    let path = file.dir.path().join("existing.metatorio");
    let selected = r#"{"projects":[{"id":18,"name":"selected"}]}"#;
    let outside = selected.replace("selected", "external");
    assert_eq!(outside.len(), selected.len());
    fs::write(&path, selected).unwrap();
    let modified = path.metadata().unwrap().modified().unwrap();
    let (release, task) = paused(&host, save_as(&host, p, &path)).await;
    fs::write(&path, &outside).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    release.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), outside);
    assert!(dirty(&file.state, p));
    assert_eq!(
        project_save_path(&file.state, p).unwrap(),
        pathname(&original)
    );

    // Explicitly choosing the latest file still permits replacing it.
    save_as(&host, p, &path).await.unwrap();
    assert_eq!(disk_name(&path), "my edit");
    assert_eq!(disk_name(&original), "original");
}

#[tokio::test]
async fn bound_file_new_save_as_path_is_not_claimed_if_another_writer_got_there_first() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("not-there-yet.metatorio");
    let (release, save) = paused(&host, save_as(&host, p, &path)).await;
    let outside = r#"{"projects":[{"id":18,"name":"the other editor"}]}"#;
    std::fs::write(&path, outside).unwrap();
    release.send(()).unwrap();
    assert!(save.await.unwrap().is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);
    assert_eq!(project_save_path(&file.state, p), None);
}

#[tokio::test]
async fn bound_file_tracks_the_opened_bytes_and_can_be_recreated_after_deletion() {
    let (host, file, _) = fixture();
    let path = file.dir.path().join("restored.metatorio");
    // The imported ID collides with the in-memory project. Comparing a
    // re-serialized snapshot to disk would falsely report a conflict.
    std::fs::write(
        &path,
        format!(
            "\u{feff}{}",
            serde_json::json!({
                "schema_version":{"game":"factorio","requires":[]}, "projects":[{"id":1,"name":"original"}]
            })
        ),
    )
    .unwrap();
    let p = open_project_file(&host, path.to_str().unwrap().to_owned())
        .await
        .unwrap()
        .projects[0];
    assert_ne!(p, ProjectId(1));
    rename(&file.state, p, "autosaved");
    automatic(&host, p).await.unwrap();
    assert_eq!(disk_name(&path), "autosaved");
    std::fs::remove_file(&path).unwrap();
    rename(&file.state, p, "recreated");
    save(&host, p, None, false).await.unwrap();
    assert_eq!(disk_name(&path), "recreated");
    assert!(!dirty(&file.state, p));
}

#[tokio::test]
async fn save_as_checks_the_installed_formats_even_when_another_game_is_writing() {
    use metatorio_workspace::{DocumentHost, DocumentSource, open_local_game_document};
    let foundry = ecs_app::App::new()
        .add(metatorio_foundry::install)
        .try_finish(metatorio_games::Games::assemble)
        .unwrap();
    let both = ecs_app::App::new()
        .add(metatorio_runtime::factorio::install_game)
        .try_finish(|slots| foundry.extend(slots))
        .unwrap();
    let bom = "\u{feff}{\"projects\":[{},{}]}";
    let positional = "[2,[{},{}]]";
    for raw in [bom, positional] {
        let archive = metatorio_factorio_project::ProjectImport::parse(raw)
            .unwrap()
            .into_document()
            .unwrap();
        assert_eq!(archive.projects.len(), 2);
    }
    let nested = r#"{"projects":[{"extra":{"projects":[{},{}]}}]}"#;
    assert!(metatorio_factorio_project::ProjectImport::parse(nested).is_err());
    let dir = tempfile::tempdir().unwrap();
    for (host, installed) in [
        (Arc::new(DocumentHost::new(foundry)), false),
        (Arc::new(DocumentHost::new(both)), true),
    ] {
        let mut order = open_local_game_document(
            &host,
            "open".into(),
            metatorio_foundry::LOADER_ID.into(),
            DocumentSource::Starter,
            "{}".into(),
            false,
            |_| panic!("self-contained order"),
        )
        .await
        .unwrap()
        .unwrap();
        let expected =
            metatorio_workspace::save_game_document(&host, "copy".into(), order.session.clone())
                .await
                .unwrap()
                .document;
        let future =
            r#"{"schema_version":{"game":"factorio","requires":["future"]},"projects":[{},{}]}"#;
        let other = r#"{"schema_version":{"game":"loom","requires":[]},"projects":[{},{}]}"#;
        for (index, (raw, protected)) in [
            (bom, installed),
            (positional, installed),
            (future, installed),
            (other, false),
            (nested, false),
        ]
        .into_iter()
        .enumerate()
        {
            let path = dir.path().join(index.to_string());
            fs::write(&path, raw).unwrap();
            let saved = host
                .persist_tab(order.stamp(), Some(path.clone()), false)
                .await;
            assert_eq!(saved.is_err(), protected, "{raw} {saved:?}");
            if let Ok(ticket) = saved {
                order = ticket;
            }
            assert_eq!(
                fs::read_to_string(path).unwrap(),
                if protected { raw } else { &expected }
            );
        }
    }
}

#[tokio::test]
async fn close_only_after_successful_current_save_but_discard_still_works() {
    let (host, file, p) = fixture();
    let still_open = || {
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(p)
            .is_some()
    };
    assert!(save(&host, p, None, true).await.is_err());
    assert!(still_open());
    let path = file.dir.path().join("save.metatorio");
    save_as(&host, p, &path).await.unwrap();
    rename(&file.state, p, "needs saving");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(save(&host, p, None, true).await.is_err());
    assert!(still_open() && dirty(&file.state, p));
    std::fs::remove_dir(&path).unwrap();
    let (release, task) = paused(&host, save(&host, p, None, true)).await;
    rename(&file.state, p, "edited while saving");
    release.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert!(!path.exists());
    assert!(still_open() && dirty(&file.state, p));
    save(&host, p, None, true).await.unwrap();
    assert!(!still_open());
    assert_eq!(disk_name(&path), "edited while saving");
    let other = create(&file.state, "discard");
    discard(&host, other);
    assert!(
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_rows()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn undo_restoring_a_discarded_project_cannot_overwrite_an_imported_file() {
    use metatorio_factorio_project::HistoryAction;

    for same_path in [false, true] {
        let (host, file, p) = fixture();
        let first = file.dir.path().join("A.metatorio");
        let second = if same_path {
            first.clone()
        } else {
            file.dir.path().join("B.metatorio")
        };
        save_as(&host, p, &first).await.unwrap();
        let mut unrelated = collection_document(&file.state);
        unrelated.projects[0].name = "different project, same file-local ID".into();
        discard(&host, p);
        metatorio_factorio_project::write_document_file(&unrelated, &second).unwrap();
        let opened = open_project_file(&host, second.to_string_lossy().into_owned())
            .await
            .unwrap();
        for _ in 0..2 {
            dispatch(
                &host,
                AppMessage::History {
                    project: None,
                    action: HistoryAction::Undo,
                },
            )
            .await
            .unwrap();
        }
        let name = |id| {
            file.state
                .runtime
                .lock()
                .unwrap()
                .state()
                .read_project(id)
                .unwrap()
                .name()
                .to_owned()
        };
        assert_eq!(name(p), "original");
        assert_eq!(
            disk_name(&second),
            unrelated.projects[0].name,
            "opened IDs {:?}",
            opened.projects
        );
        assert_ne!(opened.projects, [p]);
        assert!(dirty(&file.state, p));
        assert!(project_save_path(&file.state, p).is_none());
        for _ in 0..2 {
            dispatch(
                &host,
                AppMessage::History {
                    project: None,
                    action: HistoryAction::Redo,
                },
            )
            .await
            .unwrap();
        }
        assert_eq!(name(opened.projects[0]), unrelated.projects[0].name);
        assert_eq!(disk_name(&second), unrelated.projects[0].name);
    }
}

#[tokio::test]
async fn undo_after_saving_and_closing_allows_explicit_save_to_the_same_file() {
    use metatorio_factorio_project::HistoryAction;
    let (host, file, p) = fixture();
    let path = file.dir.path().join("undo.metatorio");
    save_as(&host, p, &path).await.unwrap();
    save(&host, p, None, true).await.unwrap();
    assert_eq!(project_save_path(&file.state, p), None);
    dispatch(
        &host,
        AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        },
    )
    .await
    .unwrap();
    let restored = status(&host, p);
    assert!(restored.modified && restored.file.is_none_or(|f| f.protected));
    rename(&file.state, p, "restored");
    save_as(&host, p, &path).await.unwrap();
    assert_eq!(disk_name(&path), "restored");
}

#[tokio::test]
async fn migrated_quotes_are_opened_once_as_a_protected_copy_and_resave_cleanly() {
    let (host, file, _) = fixture();
    let source = file.dir.path().join("prices.metatorio");
    let output = file.dir.path().join("unique.metatorio");
    // Write actual historical bytes. A round trip through today's writer
    // would erase the permutation and declare set semantics before the test.
    let fuel = |names: &[&str]| {
        serde_json::json!({
            "ItemFuel":{"category":names,"has_burnt_result":true}
        })
    };
    let old = serde_json::json!({
        "schema_version":{"game":"factorio","requires":[]},
        "projects":[{"id":11,"name":"old","factories":[{"id":12,"name":"kilns",
            "external_inputs":[
                {"id":13,"flow":"Heat","penalty":7},{"id":14,"flow":"HeatSupply","penalty":3},
                {"id":15,"flow":fuel(&["jerry","biomass"]),"penalty":8},
                {"id":16,"flow":fuel(&["biomass","jerry"]),"penalty":5},
                {"id":17,"flow":fuel(&["biomass"]),"penalty":2}
            ]}]}]
    });
    std::fs::write(&source, serde_json::to_vec(&old).unwrap()).unwrap();
    let original = std::fs::read(&source).unwrap();
    let open = || open_project_file(&host, source.to_string_lossy().into_owned());
    let opened = open().await.unwrap();
    let p = opened.projects[0];
    assert!(!opened.reused);
    assert!(
        opened
            .notices
            .iter()
            .any(|d| d.code == "merged-external-price")
    );
    assert_eq!(project_save_path(&file.state, p), None);
    replay(&host, Undo).await;
    replay(&host, Redo).await;
    assert!(!dirty(&file.state, p));
    assert_eq!(project_save_path(&file.state, p), None);
    rename(&file.state, p, "after");
    automatic(&host, p).await.unwrap();
    assert!(dirty(&file.state, p));
    let again = open().await.unwrap();
    assert!(again.reused);
    assert_eq!(again.projects, [p]);
    assert!(
        opened
            .notices
            .iter()
            .any(|d| d.code == "fuel-category-sets")
    );
    assert!(dirty(&file.state, p));
    assert_eq!(again.notices, opened.notices);
    assert!(save_as(&host, p, &source).await.is_err());
    save_as(&host, p, &output).await.unwrap();
    assert_eq!(disk_name(&output), "after");
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let saved = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(saved.id()).is_empty());
    let (_, factory) = saved.factories().next().unwrap();
    assert_eq!(factory.external_input_count(), 3);
    assert_eq!([0, 1, 2].map(|i| factory.external_input(i).1), [3., 5., 2.]);
}

#[tokio::test]
async fn legacy_zero_term_is_kept_but_requires_review_before_overwriting() {
    let (host, file, _) = fixture();
    let source = file.dir.path().join("old-equation.metatorio");
    let output = file.dir.path().join("saved-equation.metatorio");
    let original = serde_json::to_vec(&serde_json::json!({"schema_version":2,"projects":[{
        "id":31, "factories":[{"id":32,"target_expressions":[{"id":33, "constant":1.,"terms":[
            {"id":34,"flow":"Electricity","coefficient":0.},
            {"id":35,"flow":"Heat","coefficient":1.}
        ]}]}]
    }]}))
    .unwrap();
    std::fs::write(&source, &original).unwrap();
    let opened = open_project_file(&host, source.to_string_lossy().into_owned())
        .await
        .unwrap();
    let p = opened.projects[0];
    assert_eq!(opened.notices.len(), 1);
    assert_eq!(opened.notices[0].code, "inactive-zero-term");
    assert_eq!(project_save_path(&file.state, p), None);
    rename(&file.state, p, "new equation semantics");
    automatic(&host, p).await.unwrap();
    assert!(dirty(&file.state, p));
    assert!(
        save_as(&host, p, &source)
            .await
            .unwrap_err()
            .contains("另存")
    );
    save_as(&host, p, &output).await.unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let saved = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(saved.id()).is_empty());
    let (_, factory) = saved.factories().next().unwrap();
    assert_eq!(factory.term_count(0), Some(2));
    assert_eq!(factory.terms(0).next().unwrap().1, 0.);
    let copied = metatorio_factorio_project::ProjectImport::read(&output)
        .unwrap()
        .into_document()
        .unwrap();
    assert!(!copied.origin.is_legacy());
    assert_eq!(fresh.document_for_save(saved.id()).unwrap(), copied);
}

#[tokio::test]
async fn reused_sibling_number_protects_the_source_even_without_conflicting_resources() {
    let (host, file, _) = fixture();
    let source = file.dir.path().join("duplicate-number.metatorio");
    let output = file.dir.path().join("repaired-numbers.metatorio");
    let old = serde_json::from_value(serde_json::json!({"projects":[{
        "id":21,"factories":[{"id":22,"targets":[
            {"id":23,"flow":"Electricity","amount":1.},
            {"id":23,"flow":"Heat","amount":2.}
        ]}]
    }]}))
    .unwrap();
    metatorio_factorio_project::write_document_file(&old, &source).unwrap();
    let original = std::fs::read(&source).unwrap();
    let opened = open_project_file(&host, source.to_string_lossy().into_owned())
        .await
        .unwrap();
    let p = opened.projects[0];
    assert!(
        opened
            .notices
            .iter()
            .any(|d| d.code == "remapped-duplicate-id")
    );
    assert_eq!(project_save_path(&file.state, p), None);
    rename(&file.state, p, "renamed");
    automatic(&host, p).await.unwrap();
    assert!(dirty(&file.state, p));
    assert!(
        save_as(&host, p, &source)
            .await
            .unwrap_err()
            .contains("另存")
    );
    save_as(&host, p, &output).await.unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let saved = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(saved.id()).is_empty());
    let (_, factory) = saved.factories().next().unwrap();
    assert_eq!(factory.target_count(), 2);
    assert_ne!(factory.target_id(0), factory.target_id(1));
    assert_eq!((factory.target(0).1, factory.target(1).1), (1., 2.));
}

#[tokio::test]
async fn duplicate_expression_alone_protects_the_source_until_save_as() {
    let (host, file, _) = fixture();
    let source = file.dir.path().join("legacy-expression.metatorio");
    let output = file.dir.path().join("deduplicated.metatorio");
    let old = serde_json::json!({"schema_version":2,"projects":[{"id":21,"name":"legacy","factories":[{
    "id":22,"name":"test","target_expressions":[{"id":23,"constant":6.,"terms":[
        {"id":24,"flow":"Electricity","coefficient":1.},
        {"id":25,"flow":"Electricity","coefficient":3.}
    ]}]}]}]});
    std::fs::write(&source, serde_json::to_vec(&old).unwrap()).unwrap();
    let original = std::fs::read(&source).unwrap();
    let open = || open_project_file(&host, source.to_string_lossy().into_owned());
    let generic = open().await.unwrap();
    assert!(
        generic
            .notices
            .iter()
            .any(|d| d.code == "merged-expression-flow")
    );
    let opened = open().await.unwrap();
    assert!(opened.reused);
    assert_eq!(generic.notices, opened.notices);
    let p = opened.projects[0];
    assert!(
        opened
            .notices
            .iter()
            .any(|d| d.code == "merged-expression-flow" && d.message.contains("系数 3"))
    );
    assert_eq!(project_save_path(&file.state, p), None);
    rename(&file.state, p, "renamed");
    automatic(&host, p).await.unwrap();
    assert!(dirty(&file.state, p));
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let again = open().await.unwrap();
    assert!(again.reused);
    assert_eq!(again.notices, opened.notices);
    assert!(
        save_as(&host, p, &source)
            .await
            .unwrap_err()
            .contains("另存")
    );
    save_as(&host, p, &output).await.unwrap();
    assert_eq!(disk_name(&output), "renamed");
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let doc = fresh.state().read_snapshot().export_document();
    assert!(fresh.state().import_notices(doc.projects[0].id).is_empty());
    let terms = &doc.projects[0]
        .factories()
        .next()
        .unwrap()
        .target_expressions[0]
        .terms;
    assert_eq!(terms.len(), 1);
    assert_eq!(terms[0].coefficient, 3.);
    assert_eq!(std::fs::read(&source).unwrap(), original);
}

#[tokio::test]
async fn queued_guarded_close_cannot_save_intervening_edits_or_close_the_project() {
    let (host, file, p) = fixture();
    let target = file.dir.path().join("close.metatorio");
    save_as(&host, p, &target).await.unwrap();
    rename(&file.state, p, "visible to dialog");
    let gate = host.documents().files().lock().await;
    let mut close = Box::pin(save(&host, p, None, true));
    queue(close.as_mut()).await;
    rename(&file.state, p, "edited elsewhere");
    drop(gate);
    assert!(close.await.is_err());
    assert_eq!(disk_name(&target), "original");
    assert_eq!(
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(p)
            .unwrap()
            .name(),
        "edited elsewhere"
    );
    assert!(dirty(&file.state, p));
}

fn scoped_project() -> String {
    serde_json::json!({"schema_version":{"game":"factorio","requires":["scoped-settings"]},"projects":[{
        "id":40,"settings":{"quality_limit":"rare"},
        "universes":[{"id":41,"overrides":[{"field":"quality_limit","value":null}]}]
    }]})
    .to_string()
}

#[tokio::test]
async fn upgrade_alone_protects_an_older_file_until_save_as() {
    check_protected_upgrade(
        serde_json::json!({"schema_version":2,"projects":[{"id":40}]}).to_string(),
        "format-upgrade",
    )
    .await;
}

#[tokio::test]
async fn released_item_flow_rate_requires_save_as() {
    let old = serde_json::json!({"schema_version":2,"projects":[{
        "id":40,"settings":{"orbital_transport_costs":{"item_flow_penalty_per_sec":0.125}},
        "universes":[{"id":41}]
    }]});
    check_protected_upgrade(old.to_string(), "gross-item-flow-cost").await;
}

async fn check_protected_upgrade(original: String, expected_notice: &str) {
    let (host, file, _) = fixture();
    let old = file.dir.path().join("old.metatorio");
    let copy = file.dir.path().join("current.metatorio");
    fs::write(&old, &original).unwrap();
    let opened = open_project_file(&host, old.to_string_lossy().into_owned())
        .await
        .unwrap();
    let project = opened.projects[0];
    assert_eq!(opened.notices.len(), 1);
    assert_eq!(opened.notices[0].code, expected_notice);
    assert_eq!(project_save_path(&file.state, project), None);
    rename(&file.state, project, "new copy");
    automatic(&host, project).await.unwrap();
    assert!(dirty(&file.state, project));
    assert_eq!(fs::read_to_string(&old).unwrap(), original);
    assert!(
        save_as(&host, project, &old)
            .await
            .unwrap_err()
            .contains("另存")
    );

    save_as(&host, project, &copy).await.unwrap();
    assert!(!dirty(&file.state, project));
    assert_eq!(
        project_save_path(&file.state, project).unwrap(),
        pathname(&copy)
    );
    assert_eq!(disk_name(&copy), "new copy");
    rename(&file.state, project, "next edit");
    automatic(&host, project).await.unwrap();
    let mut expected = metatorio_factorio_project::ProjectImport::parse(&original)
        .unwrap()
        .into_document()
        .unwrap();
    expected.origin = Default::default();
    expected.projects[0].name = "next edit".into();
    let saved = metatorio_factorio_project::ProjectImport::read(&copy)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(saved, expected);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&copy).unwrap();
    assert!(fresh.state().import_notices(project).is_empty());
    assert_eq!(fresh.state().read_snapshot().export_document(), expected);
    assert_eq!(fs::read_to_string(&old).unwrap(), original);
}

#[tokio::test]
async fn automatic_saves_keep_each_bound_projects_own_settings_after_undo() {
    use metatorio_factorio_project::{
        ScopeAction,
        settings::{SettingField as _, fields},
    };

    let (host, file, plain) = fixture();
    let plain_path = file.dir.path().join("plain.metatorio");
    let local = file.dir.path().join("local.metatorio");
    save_as(&host, plain, &plain_path).await.unwrap();
    fs::write(&local, scoped_project()).unwrap();
    let opened = open_project_file(&host, local.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert!(opened.notices.is_empty());
    let project = opened.projects[0];
    let on_disk = |path: &Path| {
        metatorio_factorio_project::ProjectImport::read(path)
            .unwrap()
            .into_document()
            .unwrap()
    };
    rename(&file.state, plain, "still compatible");
    automatic(&host, plain).await.unwrap();
    let untouched = on_disk(&plain_path);
    assert!(!untouched.origin.is_legacy());
    assert_eq!(untouched.projects.len(), 1);
    assert_eq!(untouched.projects[0].id, plain);

    let universe = on_disk(&local).projects[0].factories().next().unwrap().id;
    file.state
        .runtime
        .lock()
        .unwrap()
        .dispatch(AppMessage::edit(
            project,
            universe,
            ScopeAction::InheritSettings {
                fields: vec![fields::QualityLimit::KEY],
            },
        ))
        .unwrap();
    automatic(&host, project).await.unwrap();
    let inherited = on_disk(&local);
    assert!(!inherited.origin.is_legacy());
    assert!(
        inherited.projects[0]
            .factories()
            .next()
            .unwrap()
            .overrides
            .is_empty()
    );

    file.state.runtime.lock().unwrap().undo().unwrap();
    automatic(&host, project).await.unwrap();
    let restored = on_disk(&local);
    assert!(!restored.origin.is_legacy());
    let scoped = &restored.projects[0];
    assert_eq!(scoped.settings.quality_limit.as_deref(), Some("rare"));
    let universe = scoped.factories().next().unwrap();
    let layer = &universe.overrides;
    assert!(layer.contains(fields::QualityLimit::KEY));
    assert_eq!(layer.value::<fields::QualityLimit>(), Some(&None));
    let reloaded = metatorio_factorio_project::RuntimeState::new(restored.clone()).unwrap();
    let settings = reloaded
        .resolved_settings(scoped.id, Some(universe.id.into()))
        .unwrap();
    assert_eq!(settings.settings.quality_limit, None);
    assert_eq!(on_disk(&plain_path), untouched);
}

#[tokio::test]
async fn legacy_template_conflicts_are_scoped_to_the_import_and_protect_the_original() {
    let (host, file, existing) = fixture();
    {
        let mut r = file.state.runtime.lock().unwrap();
        r.install_context(
            "game".into(),
            metatorio_data::store::PrototypeStore::load(&serde_json::json!({})).unwrap(),
        )
        .unwrap();
        r.set_active_context(Some("game".into()));
    }
    let path = file.dir.path().join("legacy.fpp");
    let copy = file.dir.path().join("current.metatorio");
    let raw = serde_json::json!({"proj":{}, "factories":[
        {"name":"ore","mechanics":[
            {"type":"factorio:recipe","alternative_count":2,"instances":[]},
            {"type":"factorio:mining","alternative_count":1,"instances":[]}
        ]},
        {"name":"bars","mechanics":[
            {"type":"factorio:recipe","alternative_count":4,"instances":[]}
        ]}
    ]})
    .to_string();
    std::fs::write(&path, &raw).unwrap();
    let opened = open_project_file(&host, path.to_string_lossy().into_owned())
        .await
        .unwrap();
    // Both the incompatible file format and the per-factory conflict
    // survive the import. A reviewed copy must reopen without either.
    assert_eq!(opened.notices.len(), 2);
    assert!(opened.notices.iter().any(|n| n.code == "format-upgrade"));
    assert!(
        opened
            .notices
            .iter()
            .any(|n| n.code == "legacy-planning-conflict" && n.message.contains("ore"))
    );
    let id = opened.projects[0];
    assert_ne!(existing, id);
    assert!(
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .import_notices(existing)
            .is_empty()
    );
    assert_eq!(project_save_path(&file.state, id), None);
    rename(&file.state, id, "reviewed");
    automatic(&host, id).await.unwrap();
    assert!(
        save_as(&host, id, &path)
            .await
            .unwrap_err()
            .contains("另存")
    );
    save_as(&host, id, &copy).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&copy).unwrap();
    let p = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(p.id()).is_empty());
    let mut factories = p.factories();
    for expected in [2, 4] {
        let (_, factory) = factories.next().unwrap();
        assert_eq!(
            *factory
                .setting::<metatorio_factorio_project::settings::fields::AlternativeCount>()
                .unwrap(),
            Some(expected)
        );
    }
}

#[tokio::test]
async fn queued_autosaves_stage_the_latest_bound_revision_only_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (host, file, project) = fixture();
    let path = file.dir.path().join("queued.metatorio");
    save_as(&host, project, &path).await.unwrap();
    let stages = Arc::new(AtomicUsize::new(0));
    let counter = stages.clone();
    let _watch = host
        .documents()
        .files()
        .try_lock()
        .unwrap()
        .before_stage
        .listen(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });

    // Both requests reach the queue before either is allowed to take a snapshot.
    let gate = file.state.documents().files().lock().await;
    rename(&file.state, project, "early");
    let mut first = Box::pin(automatic(&host, project));
    queue(first.as_mut()).await;
    rename(&file.state, project, "latest");
    let mut second = Box::pin(automatic(&host, project));
    queue(second.as_mut()).await;
    drop(gate);
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(disk_name(&path), "latest");
    assert!(!dirty(&file.state, project));
    assert_eq!(stages.load(Ordering::Relaxed), 1);

    // Explicit saves still write. A clean flag from a different destination
    // is insufficient to deduplicate a new World revision.
    save(&host, project, None, false).await.unwrap();
    assert_eq!(stages.load(Ordering::Relaxed), 2);
    rename(&file.state, project, "newer");
    file.state.runtime.lock().unwrap().mark_saved(project);
    automatic(&host, project).await.unwrap();
    assert_eq!(disk_name(&path), "newer");
    assert_eq!(stages.load(Ordering::Relaxed), 3);

    // The destination can disappear or change even at the same revision.
    fs::remove_file(&path).unwrap();
    automatic(&host, project).await.unwrap();
    assert_eq!(disk_name(&path), "newer");
    fs::write(&path, b"external writer").unwrap();
    assert!(automatic(&host, project).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"external writer");
    assert!(dirty(&file.state, project));
}
