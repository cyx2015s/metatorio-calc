use super::*;
use crate::app::{RuntimeCommand, disk_name, dispatch, execute_command};
use metatorio_runtime::HistoryAction::{Redo, Undo};
use metatorio_runtime::message::{AppMessage, ApplicationAction, CloseDecision, ProjectAction};
use std::{future::Future, path::PathBuf, pin::Pin, sync::Mutex, task::Poll};
use tokio::sync::oneshot;

#[cfg(windows)]
mod interprocess;

#[cfg(feature = "highs")]
#[path = "../../../../../tests/support/order.rs"]
mod order;

struct FileHost {
    state: AppState,
    dir: tempfile::TempDir,
    errors: Mutex<Vec<serde_json::Value>>,
    revisions: Mutex<Vec<u64>>,
    metadata: Mutex<Vec<bool>>,
    changed: tokio::sync::Notify,
}

impl Host for FileHost {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        self.dir.path().to_owned()
    }
    fn emit(&self, event: &str, value: serde_json::Value) {
        if event == "document-changed" {
            if value.is_null() {
                // The lock observations are asserted in the uncontended case.
                // An already queued writer may own the gate on other tests.
                self.metadata.lock().unwrap().push(
                    self.state.runtime.try_lock().is_ok()
                        && self.state.project_files.try_lock().is_ok()
                        && self.state.documents().files().try_lock().is_ok(),
                );
                return;
            }
            self.revisions.lock().unwrap().push(value.as_u64().unwrap());
            self.changed.notify_one();
            // A host can query the document or open another file from here.
            assert!(self.state.documents().files().try_lock().is_ok());
            assert!(self.state.runtime.try_lock().is_ok());
            assert!(self.state.project_files.try_lock().is_ok());
        }
        if event == "command-error" {
            self.errors.lock().unwrap().push(value);
        }
    }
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

fn fixture() -> (Arc<dyn Host>, Arc<FileHost>, ProjectId) {
    fixture_with(AppState::default())
}

fn fixture_with(state: AppState) -> (Arc<dyn Host>, Arc<FileHost>, ProjectId) {
    let file = Arc::new(FileHost {
        state,
        dir: tempfile::tempdir().unwrap(),
        errors: Mutex::default(),
        revisions: Mutex::default(),
        metadata: Mutex::default(),
        changed: tokio::sync::Notify::new(),
    });
    let project = create(&file.state, "original");
    (file.clone(), file, project)
}

fn create(state: &AppState, name: &str) -> ProjectId {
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

fn rename(state: &AppState, project: ProjectId, name: &str) {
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

fn dirty(state: &AppState, project: ProjectId) -> bool {
    state
        .runtime
        .lock()
        .unwrap()
        .state()
        .dirty_projects()
        .contains(&project)
}

async fn replay(host: &Arc<dyn Host>, step: metatorio_runtime::HistoryAction) -> DispatchResult {
    dispatch(
        host,
        AppMessage::History {
            project: None,
            action: step,
        },
    )
    .await
    .unwrap()
}

// Only disk fixtures need the complete collection. Release the runtime lock
// before serializing the pinned World into its file representation.
fn collection_document(state: &AppState) -> metatorio_runtime::AppDocument {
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

fn save_as(path: &Path) -> SaveTo {
    SaveTo::As(path.to_string_lossy().into_owned())
}

/// Hold a real writer strictly between snapshot and serialization. Dropping
/// the sender on a test failure also releases the blocking thread.
async fn paused(
    host: &Arc<dyn Host>,
    project: ProjectId,
    destination: SaveTo,
) -> (
    oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<Option<DispatchResult>, String>>,
) {
    let (started, ready) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let app = host.clone();
    let task = tokio::spawn(async move {
        let observer = app.clone();
        persist_with(&app, project, destination, None, move |doc, path| {
            assert!(observer.state().runtime.try_lock().is_ok());
            assert!(observer.state().project_files.try_lock().is_ok());
            started.send(()).unwrap();
            wait.blocking_recv().map_err(|e| e.to_string())?;
            metatorio_runtime::stage_document_file(doc, path).map_err(|e| e.to_string())
        })
        .await
    });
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
    persist_project(&host, original, save_as(&source))
        .await
        .unwrap();
    let before = file.state.runtime.lock().unwrap().state().revision();
    let copy = import_project_copy(&host, source.to_string_lossy().into_owned())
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
        metatorio_runtime::DocumentUpdate::Full { .. }
    ));
    assert_eq!(project_save_path(&file.state, detached), None);
    rename(&file.state, detached, "new");
    persist_project(&host, detached, SaveTo::Automatic)
        .await
        .unwrap();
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
    persist_project(&host, project, save_as(&original))
        .await
        .unwrap();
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
    let replayed = replay(&host, Redo).await;
    assert!(replayed.commands.iter().any(|command| matches!(
        command,
        RuntimeCommand::Recompute { project, .. } if *project == imported
    )));
    let disk = metatorio_runtime::ProjectImport::read(&copy)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(disk.projects[0].id, project);
    assert!(fs::read(&copy).unwrap() == bytes);
    assert!(!dirty(&file.state, imported));

    dispatch(
        &host,
        AppMessage::Application(ApplicationAction::CloseProject {
            project: imported,
            decision: CloseDecision::Discard,
        }),
    )
    .await
    .unwrap();
    replay(&host, Undo).await;
    assert!(fs::read(&copy).unwrap() == bytes);
    assert!(!dirty(&file.state, imported));

    // Editing the reopened copy, including undo and redo of that edit, still autosaves.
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
    metatorio_runtime::write_document_file(&source, &path).unwrap();
    let opened = open_project_file(&host, project_path_text(&path).unwrap().into())
        .await
        .unwrap();
    let copy = opened.projects[0];
    replay(&host, Undo).await;
    persist_project(&host, owner, save_as(&path)).await.unwrap();
    replay(&host, Redo).await;
    assert_eq!(disk_name(&path), "original");
    assert_eq!(project_save_path(&file.state, copy), None);
    assert!(dirty(&file.state, copy));
    assert!(!dirty(&file.state, owner));
    assert!(persist_project(&host, copy, save_as(&path)).await.is_err());

    let other = file.dir.path().join("recovered.metatorio");
    persist_project(&host, copy, save_as(&other)).await.unwrap();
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
    persist_project(&host, original, save_as(&source))
        .await
        .unwrap();
    file.state.runtime.lock().unwrap().undo().unwrap();
    // Creating a project truncates the redo stack. The shell still has
    // the source path, and an outside client may still address 'original'.
    create(&file.state, "new branch");
    let path = source.to_str().unwrap().to_owned();
    let copy = import_project_copy(&host, path.clone())
        .await
        .unwrap()
        .projects[0];
    rename(&file.state, copy, "must not overwrite the source");
    persist_project(&host, copy, SaveTo::Automatic)
        .await
        .unwrap();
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
        metatorio_runtime::write_document_file(&collection_document(&file.state), &path).unwrap();
        let gate = file.state.documents().files().lock().await;
        let mut opening = Box::pin(open(&host, project_path_text(&path).unwrap().into(), bind));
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
    let mut save = Box::pin(persist_project(&host, p, save_as(&path)));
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
    let (release, task) = paused(&host, p, save_as(&path)).await;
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
async fn mount_over_saved_project() -> (Arc<dyn Host>, Arc<FileHost>, ProjectId, PathBuf) {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("original.metatorio");
    persist_project(&host, p, save_as(&path)).await.unwrap();
    assert_eq!(disk_name(&path), "original");
    assert_eq!(project_save_path(&file.state, p), Some(pathname(&path)));

    let mut next = metatorio_runtime::RuntimeState::default();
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
    for to in [SaveTo::Current, SaveTo::BeforeClose] {
        assert!(persist_project(&host, p, to).await.is_err());
    }
    assert!(dirty(&file.state, p));
    assert_eq!(disk_name(&path), "original");
}

#[tokio::test]
async fn mounted_project_autosaves_only_after_its_own_save_as() {
    let (host, file, p, path) = mount_over_saved_project().await;
    let original = fs::read(&path).unwrap();
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(dirty(&file.state, p));

    let own = file.dir.path().join("replacement.metatorio");
    persist_project(&host, p, save_as(&own)).await.unwrap();
    assert_eq!(disk_name(&own), "replacement");
    rename(&file.state, p, "edited");
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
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
    let (release, task) = paused(&host, p, save_as(&path)).await;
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
    assert_eq!(disk_name(&path), "original");
    assert!(!dirty(&file.state, p));
}

fn project_guard(host: &Arc<dyn Host>, project: ProjectId) -> Option<crate::app::DispatchGuard> {
    let guard = host
        .state()
        .runtime
        .lock()
        .unwrap()
        .edit_guard(project)
        .unwrap();
    Some(crate::app::DispatchGuard::Project(guard))
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn cancelling_a_desktop_plan_leaves_other_saves_and_accepted_edits_alone() {
    use crate::app::{cancel_analysis, dispatch_desktop};
    use metatorio_core::DualVar;
    use metatorio_runtime::{ExternalInputId, ScopeAction, SolveAction, TargetId};
    use order::{F, P};

    let flow = DualVar::Custom {
        name: "credit".into(),
    };
    let mut project = order::project(
        "trade",
        [([TargetId(4), TargetId(6)], flow.clone(), 3.)],
        [([ExternalInputId(5), ExternalInputId(7)], flow, 2.)],
    );
    order::tables(&mut project).0.strict_source = false;
    let runtime = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    let (host, file, other) = fixture_with(AppState::default().with_workspace(runtime).unwrap());
    let first = file.dir.path().join("order.metatorio");
    let second = file.dir.path().join("other.metatorio");
    persist_project(&host, P, save_as(&first)).await.unwrap();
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
    let save = AppMessage::Application(ApplicationAction::SaveProjectAs {
        project: other,
        path: second.to_string_lossy().into_owned(),
    });
    assert!(
        dispatch_desktop(
            &host,
            project_guard(&host, other),
            save.clone(),
            Some("not-a-plan")
        )
        .await
        .is_err()
    );
    assert!(!second.exists());
    dispatch_desktop(&host, project_guard(&host, other), save, None)
        .await
        .unwrap();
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
    let saved = metatorio_runtime::ProjectImport::read(&first)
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
    use metatorio_runtime::message::{DeleteDecision, ScopeAction, SolveAction};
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
    let save = AppMessage::Application(ApplicationAction::SaveProjectAs {
        project,
        path: path.to_string_lossy().into_owned(),
    });
    let rename = AppMessage::Project {
        project,
        action: ProjectAction::SetName {
            name: "edited".into(),
        },
    };
    let changes = [
        rename.clone(),
        save.clone(),
        AppMessage::Application(ApplicationAction::SaveProject { project }),
        AppMessage::Application(ApplicationAction::CloseProject {
            project,
            decision: CloseDecision::Discard,
        }),
        AppMessage::Application(ApplicationAction::DeleteProject {
            project,
            decision: DeleteDecision::Confirm,
        }),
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
    let stale = project_guard(&host, project);
    let saved = dispatch_desktop(&host, project_guard(&host, project), rename, None)
        .await
        .unwrap();
    assert!(saved.changed);
    assert_eq!(
        dispatch_desktop(&host, stale, save.clone(), None)
            .await
            .unwrap_err()
            .code,
        "stale-edit"
    );
    assert!(!path.exists());
    dispatch_desktop(&host, project_guard(&host, project), save, None)
        .await
        .unwrap();
    assert_eq!(disk_name(&path), "edited");
}

async fn file_status(host: &Arc<dyn Host>, base: u64) -> serde_json::Value {
    let sync = crate::app::sync_document(host, Some(base)).await.unwrap();
    let value = serde_json::to_value(sync).unwrap();
    assert_eq!(value["revision"], base);
    assert_eq!(value["update"]["kind"], "current");
    value
}

#[tokio::test]
async fn project_file_status_can_change_without_a_document_edit() {
    use serde_json::json;
    let (host, file, p) = fixture();
    let first = file.dir.path().join("first.metatorio");
    let second = file.dir.path().join("second.metatorio");
    let base = file.state.runtime.lock().unwrap().state().revision();
    let error = crate::app::dispatch_desktop(
        &host,
        project_guard(&host, p),
        AppMessage::Application(ApplicationAction::SaveProject { project: p }),
        None,
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("尚无保存路径"));
    let initial = file_status(&host, base).await;
    assert_eq!(initial["dirty_projects"], json!([p]));
    assert_eq!(initial["project_paths"], json!([]));

    // A second Save As of an already clean file changes the binding alone.
    for dest in [&first, &second] {
        persist_project(&host, p, save_as(dest)).await.unwrap();
        let current = file_status(&host, base).await;
        assert_eq!(current["dirty_projects"], json!([]));
        assert_eq!(current["project_paths"], json!([[p, pathname(dest)]]));
    }
    let saved = fs::read(&second).unwrap();
    fs::write(&second, b"outside writer").unwrap();
    assert!(persist_project(&host, p, SaveTo::Current).await.is_err());
    assert_eq!(fs::read(&second).unwrap(), b"outside writer");
    assert_eq!(file_status(&host, base).await["dirty_projects"], json!([p]));

    fs::write(&second, saved).unwrap();
    persist_project(&host, p, SaveTo::Current).await.unwrap();
    assert_eq!(file_status(&host, base).await["dirty_projects"], json!([]));
    // Repaint hints carry no revision. The host can immediately re-read.
    assert_eq!(*file.metadata.lock().unwrap(), [true; 4]);
    assert!(file.revisions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn late_save_does_not_mark_new_edits_clean_and_ignores_other_projects() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("current.metatorio");
    let (release, task) = paused(&host, p, save_as(&path)).await;
    rename(&file.state, p, "new edit");
    release.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(dirty(&file.state, p));
    let base = file.state.runtime.lock().unwrap().state().revision();
    let pinned = file_status(&host, base).await;
    assert_eq!(pinned["dirty_projects"], serde_json::json!([p]));
    assert_eq!(disk_name(&path), "original");
    assert_eq!(project_save_path(&file.state, p).unwrap(), pathname(&path));
    let (release, task) = paused(&host, p, SaveTo::Current).await;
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
    persist_project(&host, p, save_as(&path)).await.unwrap();
    rename(&file.state, p, "final state");
    let expected = file.state.runtime.lock().unwrap().state().revision() + 1;
    let (release, task) = paused(&host, p, SaveTo::BeforeClose).await;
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
async fn queued_saves_and_open_follow_a_save_as_even_after_its_waiter_is_cancelled() {
    let (host, file, p) = fixture();
    let old = file.dir.path().join("old.metatorio");
    let new = file.dir.path().join("new.metatorio");
    persist_project(&host, p, save_as(&old)).await.unwrap();
    rename(&file.state, p, "at save as");
    let (release, task) = paused(&host, p, save_as(&new)).await;

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    rename(&file.state, p, "latest");
    let auto = RuntimeCommand::Persist {
        project: p,
        path: None,
    };
    let explicit = RuntimeCommand::SaveProject { project: p };
    let mut auto = std::pin::pin!(execute_command(&host, &file.state, &auto));
    let mut explicit = std::pin::pin!(execute_command(&host, &file.state, &explicit));
    let mut open = std::pin::pin!(open_project_file(&host, new.to_string_lossy().into_owned()));
    queue(auto.as_mut()).await;
    queue(explicit.as_mut()).await;
    queue(open.as_mut()).await;
    release.send(()).unwrap();
    let (a, b, opened) = tokio::join!(auto, explicit, open);
    assert!(a.errors.is_empty() && b.errors.is_empty());
    let opened = opened.unwrap();
    assert!(opened.reused);
    assert_eq!(opened.projects, [p]);
    assert_eq!(project_save_path(&file.state, p).unwrap(), opened.path);
    assert_eq!(disk_name(&old), "original");
    assert_eq!(disk_name(&new), "latest");
    assert!(!dirty(&file.state, p));
}

#[tokio::test]
async fn two_projects_cannot_take_the_same_destination_or_a_collection() {
    let (host, file, p) = fixture();
    let other = create(&file.state, "other");
    let path = file.dir.path().join("claimed.metatorio");
    let alias = file.dir.path().join(".").join("claimed.metatorio");
    let before = file.dir.path().join("other.metatorio");
    persist_project(&host, other, save_as(&before))
        .await
        .unwrap();
    rename(&file.state, other, "unsaved");
    let (release, first) = paused(&host, p, save_as(&path)).await;
    let mut second = std::pin::pin!(persist_project(&host, other, save_as(&alias)));
    queue(second.as_mut()).await;
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    let error = second.await.unwrap_err();
    assert!(
        error.contains("其他项目") && error.contains("claimed.metatorio"),
        "{error}"
    );
    assert_eq!(disk_name(&path), "original");
    assert!(dirty(&file.state, other));
    assert_eq!(
        project_save_path(&file.state, other).unwrap(),
        pathname(&before)
    );
    let collection = file.dir.path().join("collection.metatorio");
    let document = collection_document(&file.state);
    metatorio_runtime::write_document_file(&document, &collection).unwrap();
    let imported = open_project_file(&host, collection.to_string_lossy().into_owned())
        .await
        .unwrap();
    // Even when only one member remains, this file is still a collection.
    persist_project(
        &host,
        imported.projects[0],
        save_as(&file.dir.path().join("split.metatorio")),
    )
    .await
    .unwrap();
    assert!(
        persist_project(&host, imported.projects[1], save_as(&collection))
            .await
            .unwrap_err()
            .contains("合集")
    );
    let mut runtime = Runtime::new();
    runtime.load_document_file(&collection).unwrap();
    assert_eq!(runtime.state().read_snapshot().export_document(), document);
}

#[tokio::test]
async fn save_as_preserves_unbound_collections_and_keeps_the_previous_autosave_path() {
    let (host, file, project) = fixture();
    let bound = file.dir.path().join("current.metatorio");
    persist_project(&host, project, save_as(&bound))
        .await
        .unwrap();
    create(&file.state, "second");
    let target = file.dir.path().join("collection.json");
    let document = collection_document(&file.state);
    metatorio_runtime::write_document_file(&document, &target).unwrap();
    let before = std::fs::read(&target).unwrap();

    // Even an unopened file is protected. A failed Save As cannot redirect
    // the next automatic write or mark the current project clean.
    rename(&file.state, project, "edited");
    assert!(
        persist_project(&host, project, save_as(&target))
            .await
            .is_err()
    );
    assert_eq!(fs::read(&target).unwrap(), before);
    assert!(dirty(&file.state, project));
    assert_eq!(disk_name(&bound), "original");
    persist_project(&host, project, SaveTo::Automatic)
        .await
        .unwrap();
    assert_eq!(disk_name(&bound), "edited");
    assert!(!dirty(&file.state, project));

    // The native shell can import all members without binding the source.
    let copy = import_project_copy(&host, target.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert_eq!(copy.projects.len(), 2);
    let member = copy.projects[0];
    rename(&file.state, member, "detached");
    assert!(
        persist_project(&host, member, save_as(&target))
            .await
            .is_err()
    );
    assert_eq!(project_save_path(&file.state, member), None);
    persist_project(&host, member, SaveTo::Automatic)
        .await
        .unwrap();
    assert!(dirty(&file.state, member));
    assert_eq!(std::fs::read(target).unwrap(), before);
}

#[tokio::test]
async fn bound_file_same_size_and_mtime_change_blocks_automatic_current_and_close() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("changed.metatorio");
    persist_project(&host, p, save_as(&path)).await.unwrap();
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
    for destination in [SaveTo::Automatic, SaveTo::Current] {
        let err = persist_project(&host, p, destination).await.unwrap_err();
        assert!(
            err.contains("changed.metatorio") && err.contains("另存"),
            "{err}"
        );
    }
    dispatch(
        &host,
        AppMessage::Application(ApplicationAction::CloseProject {
            project: p,
            decision: CloseDecision::Save,
        }),
    )
    .await
    .unwrap();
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
    assert_eq!(file.errors.lock().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);

    let alternate = file.dir.path().join("recovered.metatorio");
    persist_project(&host, p, save_as(&alternate))
        .await
        .unwrap();
    rename(&file.state, p, "next edit");
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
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
    let (release, save) = paused(&host, p, SaveTo::Automatic).await;
    let collection = collection_document(&file.state);
    assert_eq!(collection.projects.len(), 2);
    metatorio_runtime::write_document_file(&collection, &path).unwrap();
    let outside = std::fs::read(&path).unwrap();
    release.send(()).unwrap();
    let err = save.await.unwrap().unwrap_err();
    assert!(
        err.contains("switched.metatorio") && err.contains("另存"),
        "{err}"
    );
    assert!(
        persist_project(&host, p, save_as(&path))
            .await
            .unwrap_err()
            .contains("合集")
    );
    assert!(dirty(&file.state, p));
    assert_eq!(std::fs::read(&path).unwrap(), outside);
    assert_eq!(std::fs::read_dir(file.dir.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn bound_file_cross_editor_conflict_keeps_clean_project_open_for_explicit_save_as() {
    let (first, source, a) = fixture();
    let path = source.dir.path().join("shared.metatorio");
    persist_project(&first, a, save_as(&path)).await.unwrap();
    // A separate app has its own queue, IDs and copy of the opened file.
    let (second, editor, _) = fixture();
    let b = open_project_file(&second, path.to_str().unwrap().to_owned())
        .await
        .unwrap()
        .projects[0];
    assert!(!dirty(&editor.state, b));
    rename(&source.state, a, "changed in first editor");
    persist_project(&first, a, SaveTo::Automatic).await.unwrap();
    assert!(
        persist_project(&second, b, SaveTo::BeforeClose)
            .await
            .is_err()
    );
    assert!(dirty(&editor.state, b));
    assert_eq!(disk_name(&path), "changed in first editor");

    // Undoing the open does not resolve the conflict. Redo must not retry
    // that save, nor present the in-memory copy as already saved.
    replay(&second, Undo).await;
    assert!(!dirty(&editor.state, b));
    let restored = replay(&second, Redo).await;
    assert!(dirty(&editor.state, b));
    assert!(
        !restored
            .commands
            .iter()
            .any(|c| matches!(c, RuntimeCommand::Persist { .. }))
    );
    assert_eq!(disk_name(&path), "changed in first editor");

    // Explicitly naming an existing single-project destination still
    // authorizes replacing it. The other app will detect that revision.
    rename(&editor.state, b, "chosen version");
    persist_project(&second, b, save_as(&path)).await.unwrap();
    assert!(persist_project(&first, a, SaveTo::Current).await.is_err());
    assert_eq!(disk_name(&path), "chosen version");
}

#[test]
fn a_wait_for_the_editor_discards_the_previous_disk_check() {
    let state = AppState::default();
    let mut checks = 0;
    let observed = commit_after_check(
        &state,
        || {
            let lock = state
                .runtime
                .try_lock()
                .expect("must check the disk outside the editor");
            checks += 1;
            // The first check ends with the editor still busy. Release it
            // exactly when the stale observation is discarded, without timers.
            (checks, (checks == 1).then_some(lock))
        },
        |_, (generation, lock)| {
            assert!(lock.is_none());
            Ok(generation)
        },
    )
    .unwrap();
    assert_eq!(observed, 2);
}

#[tokio::test]
async fn save_as_cannot_take_the_path_of_a_project_restored_while_staging() {
    let (host, file, a) = fixture();
    let first = file.dir.path().join("a.metatorio");
    let second = file.dir.path().join("b.metatorio");
    persist_project(&host, a, save_as(&first)).await.unwrap();
    rename(&file.state, a, "unsaved");
    let b = create(&file.state, "other");
    persist_project(&host, b, save_as(&second)).await.unwrap();
    let before = fs::read(&second).unwrap();
    let binding = project_save_path(&file.state, b).unwrap();
    {
        let mut runtime = file.state.runtime.lock().unwrap();
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::CloseProject {
                project: b,
                decision: CloseDecision::Discard,
            }))
            .unwrap();
        assert!(runtime.state().project_entity(b).is_none());
    }

    // A may initially choose the closed project's file. Undo publishes B
    // immediately, before B's own persistence command can enter the queue.
    let (release, task) = paused(&host, a, save_as(&second)).await;
    file.state.runtime.lock().unwrap().undo().unwrap();
    assert_eq!(project_save_path(&file.state, b).as_ref(), Some(&binding));
    release.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
    assert_eq!(fs::read(&second).unwrap(), before);
    assert_eq!(project_save_path(&file.state, b), Some(binding));
    assert!(dirty(&file.state, a));
    persist_project(&host, a, SaveTo::Automatic).await.unwrap();
    assert_eq!(disk_name(&first), "unsaved");
    assert_eq!(fs::read(&second).unwrap(), before);
}

#[tokio::test]
async fn queued_save_as_belongs_to_the_original_project_generation() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("queued.metatorio");
    let gate = file.state.documents().files().lock().await;
    let mut save = Box::pin(persist_project(&host, p, save_as(&path)));
    queue(save.as_mut()).await;
    {
        let mut runtime = file.state.runtime.lock().unwrap();
        let writer = runtime.state().project_entity(p).unwrap();
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::CloseProject {
                project: p,
                decision: CloseDecision::Discard,
            }))
            .unwrap();
        runtime.undo().unwrap();
        assert_ne!(runtime.state().project_entity(p).unwrap(), writer);
    }
    drop(gate);
    assert!(save.await.unwrap_err().contains("已关闭"));
    assert!(!path.exists());
    assert_eq!(project_save_path(&file.state, p), None);
    persist_project(&host, p, save_as(&path)).await.unwrap();
    assert_eq!(disk_name(&path), "original");
}

#[tokio::test]
async fn discarded_writer_cannot_publish_even_if_undo_restores_the_same_project_id() {
    for restore in [false, true] {
        let (host, file, p) = fixture();
        let path = file.dir.path().join("bound.metatorio");
        persist_project(&host, p, save_as(&path)).await.unwrap();
        let before = fs::read(&path).unwrap();
        rename(&file.state, p, "not yet saved");
        let (release, task) = paused(&host, p, SaveTo::Automatic).await;
        {
            let mut runtime = file.state.runtime.lock().unwrap();
            let writer = runtime.state().project_entity(p).unwrap();
            runtime
                .dispatch(AppMessage::Application(ApplicationAction::CloseProject {
                    project: p,
                    decision: CloseDecision::Discard,
                }))
                .unwrap();
            assert!(runtime.state().project_entity(p).is_none());
            drop(runtime);
            assert!(project_save_path(&file.state, p).is_none());
            if restore {
                let mut runtime = file.state.runtime.lock().unwrap();
                runtime.undo().unwrap();
                assert_ne!(runtime.state().project_entity(p).unwrap(), writer);
            }
        }
        release.send(()).unwrap();
        assert!(task.await.unwrap().is_err());
        // Reporting a missing project after the rename would be too late.
        assert_eq!(fs::read(&path).unwrap(), before, "restore={restore}");
        if restore {
            assert!(dirty(&file.state, p));
            persist_project(&host, p, SaveTo::Automatic).await.unwrap();
            assert_eq!(disk_name(&path), "not yet saved");
        }
    }
}

#[tokio::test]
async fn save_as_cannot_replace_a_newer_version_of_the_selected_single_project() {
    let (host, file, p) = fixture();
    let original = file.dir.path().join("original.metatorio");
    persist_project(&host, p, save_as(&original)).await.unwrap();
    rename(&file.state, p, "my edit");
    let path = file.dir.path().join("existing.metatorio");
    let selected = r#"{"projects":[{"id":18,"name":"selected"}]}"#;
    let outside = selected.replace("selected", "external");
    assert_eq!(outside.len(), selected.len());
    fs::write(&path, selected).unwrap();
    let modified = path.metadata().unwrap().modified().unwrap();
    let (release, task) = paused(&host, p, save_as(&path)).await;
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
    persist_project(&host, p, save_as(&path)).await.unwrap();
    assert_eq!(disk_name(&path), "my edit");
    assert_eq!(disk_name(&original), "original");
}

#[tokio::test]
async fn bound_file_new_save_as_path_is_not_claimed_if_another_writer_got_there_first() {
    let (host, file, p) = fixture();
    let path = file.dir.path().join("not-there-yet.metatorio");
    let (release, save) = paused(&host, p, save_as(&path)).await;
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
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
    assert_eq!(disk_name(&path), "autosaved");
    std::fs::remove_file(&path).unwrap();
    rename(&file.state, p, "recreated");
    persist_project(&host, p, SaveTo::Current).await.unwrap();
    assert_eq!(disk_name(&path), "recreated");
    assert!(!dirty(&file.state, p));
}

#[tokio::test]
async fn after_plugin_failure_the_editor_still_protects_collections_and_saves_single_projects() {
    let (host, file, project) = fixture_with(AppState::from_assembly(Err("bad plugin".into())));
    let target = file.dir.path().join("existing.metatorio");
    let archive = "[2,[{},{}]]";
    fs::write(&target, archive).unwrap();
    assert!(
        persist_project(&host, project, save_as(&target))
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), archive);
    let document = collection_document(&file.state);
    metatorio_runtime::write_document_file(&document, &target).unwrap();
    rename(&file.state, project, "replaced");
    persist_project(&host, project, save_as(&target))
        .await
        .unwrap();
    assert_eq!(disk_name(&target), "replaced");
    rename(&file.state, project, "next edit");
    persist_project(&host, project, SaveTo::Automatic)
        .await
        .unwrap();
    assert_eq!(disk_name(&target), "next edit");
    assert!(!dirty(&file.state, project));
}

#[tokio::test]
async fn save_as_checks_the_installed_formats_even_when_another_game_is_writing() {
    use metatorio_workspace::{
        DocumentHost, DocumentSource, open_local_game_document, persist_game_document,
    };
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
        let archive = metatorio_runtime::ProjectImport::parse(raw)
            .unwrap()
            .into_document()
            .unwrap();
        assert_eq!(archive.projects.len(), 2);
    }
    let nested = r#"{"projects":[{"extra":{"projects":[{},{}]}}]}"#;
    assert!(metatorio_runtime::ProjectImport::parse(nested).is_err());
    let dir = tempfile::tempdir().unwrap();
    for (host, installed) in [
        (AppState::games_only(foundry).documents().clone(), false),
        (Arc::new(DocumentHost::new(both)), true),
    ] {
        let order = open_local_game_document(
            host.panel(),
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
            let saved =
                persist_game_document(&host, order.session.clone(), Some(path.clone())).await;
            assert_eq!(saved.is_err(), protected, "{raw} {saved:?}");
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
    let close = |decision| {
        AppMessage::Application(ApplicationAction::CloseProject {
            project: p,
            decision,
        })
    };
    let still_open = || {
        file.state
            .runtime
            .lock()
            .unwrap()
            .state()
            .read_project(p)
            .is_some()
    };
    dispatch(&host, close(CloseDecision::Save)).await.unwrap();
    assert!(still_open());
    assert_eq!(file.errors.lock().unwrap().len(), 1);
    let path = file.dir.path().join("save.metatorio");
    persist_project(&host, p, save_as(&path)).await.unwrap();
    rename(&file.state, p, "needs saving");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    dispatch(&host, close(CloseDecision::Save)).await.unwrap();
    assert!(still_open() && dirty(&file.state, p));
    assert_eq!(file.errors.lock().unwrap().len(), 2);
    std::fs::remove_dir(&path).unwrap();
    let (release, task) = paused(&host, p, SaveTo::BeforeClose).await;
    rename(&file.state, p, "edited while saving");
    release.send(()).unwrap();
    assert!(task.await.unwrap().unwrap_err().contains("已修改"));
    assert!(still_open() && dirty(&file.state, p));
    let closed = dispatch(&host, close(CloseDecision::Save)).await.unwrap();
    assert!(closed.changed && closed.history.workspace.undo.is_some());
    assert_eq!(*file.revisions.lock().unwrap(), [closed.revision]);
    assert!(!still_open());
    assert_eq!(disk_name(&path), "edited while saving");
    let other = create(&file.state, "discard");
    dispatch(
        &host,
        AppMessage::Application(ApplicationAction::CloseProject {
            project: other,
            decision: CloseDecision::Discard,
        }),
    )
    .await
    .unwrap();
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
    use metatorio_runtime::HistoryAction;

    for same_path in [false, true] {
        let (host, file, p) = fixture();
        let first = file.dir.path().join("A.metatorio");
        let second = if same_path {
            first.clone()
        } else {
            file.dir.path().join("B.metatorio")
        };
        persist_project(&host, p, save_as(&first)).await.unwrap();
        let mut unrelated = collection_document(&file.state);
        unrelated.projects[0].name = "different project, same file-local ID".into();
        dispatch(
            &host,
            AppMessage::Application(ApplicationAction::CloseProject {
                project: p,
                decision: CloseDecision::Discard,
            }),
        )
        .await
        .unwrap();
        metatorio_runtime::write_document_file(&unrelated, &second).unwrap();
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
        assert_eq!(dirty(&file.state, p), same_path);
        if same_path {
            assert_eq!(project_save_path(&file.state, p), None);
        }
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
    use metatorio_runtime::HistoryAction;
    let (host, file, p) = fixture();
    let path = file.dir.path().join("undo.metatorio");
    persist_project(&host, p, save_as(&path)).await.unwrap();
    dispatch(
        &host,
        AppMessage::Application(ApplicationAction::CloseProject {
            project: p,
            decision: CloseDecision::Save,
        }),
    )
    .await
    .unwrap();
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
    let base = file.state.runtime.lock().unwrap().state().revision();
    let restored = file_status(&host, base).await;
    assert_eq!(restored["dirty_projects"], serde_json::json!([p]));
    assert_eq!(restored["project_paths"], serde_json::json!([]));
    rename(&file.state, p, "restored");
    persist_project(&host, p, save_as(&path)).await.unwrap();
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
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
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
    assert!(
        crate::app::dispatch_desktop(
            &host,
            project_guard(&host, p),
            AppMessage::Application(ApplicationAction::SaveProjectAs {
                project: p,
                path: source.to_string_lossy().into_owned(),
            }),
            None,
        )
        .await
        .is_err()
    );
    assert!(dirty(&file.state, p));
    assert_eq!(again.notices, opened.notices);
    assert!(persist_project(&host, p, save_as(&source)).await.is_err());
    persist_project(&host, p, save_as(&output)).await.unwrap();
    assert_eq!(disk_name(&output), "after");
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let saved = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(saved.id()).is_empty());
    let (_, factory) = saved.factories().next().unwrap();
    assert_eq!(factory.external_input_count(), 3);
    assert_eq!([0, 1, 2].map(|i| factory.external_input(i).2), [3., 5., 2.]);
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
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
    assert!(dirty(&file.state, p));
    assert!(
        persist_project(&host, p, save_as(&source))
            .await
            .unwrap_err()
            .contains("另存")
    );
    persist_project(&host, p, save_as(&output)).await.unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let saved = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(saved.id()).is_empty());
    let (_, factory) = saved.factories().next().unwrap();
    assert_eq!(factory.term_count(0), Some(2));
    assert_eq!(factory.terms(0).next().unwrap().2, 0.);
    let copied = metatorio_runtime::ProjectImport::read(&output)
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
    metatorio_runtime::write_document_file(&old, &source).unwrap();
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
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
    assert!(dirty(&file.state, p));
    assert!(
        persist_project(&host, p, save_as(&source))
            .await
            .unwrap_err()
            .contains("另存")
    );
    persist_project(&host, p, save_as(&output)).await.unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let mut fresh = Runtime::new();
    fresh.load_document_file(&output).unwrap();
    let saved = fresh.state().project_rows().next().unwrap();
    assert!(fresh.state().import_notices(saved.id()).is_empty());
    let (_, factory) = saved.factories().next().unwrap();
    assert_eq!(factory.target_count(), 2);
    assert_ne!(factory.target_id(0), factory.target_id(1));
    assert_eq!((factory.target(0).2, factory.target(1).2), (1., 2.));
}

#[tokio::test]
async fn duplicate_expression_alone_protects_the_source_until_save_as() {
    let (host, file, _) = fixture();
    let source = file.dir.path().join("legacy-expression.metatorio");
    let output = file.dir.path().join("deduplicated.metatorio");
    let old = serde_json::from_value(
        serde_json::json!({"projects":[{"id":21,"name":"legacy","factories":[{
        "id":22,"name":"test","target_expressions":[{"id":23,"constant":6.,"terms":[
            {"id":24,"flow":"Electricity","coefficient":1.},
            {"id":25,"flow":"Electricity","coefficient":3.}
        ]}]}]}]}),
    )
    .unwrap();
    metatorio_runtime::write_document_file(&old, &source).unwrap();
    let original = std::fs::read(&source).unwrap();
    let open = || open_project_file(&host, source.to_string_lossy().into_owned());
    let generic = crate::app::dispatch_desktop(
        &host,
        None,
        AppMessage::Application(ApplicationAction::OpenProject {
            path: source.to_string_lossy().into_owned(),
        }),
        None,
    )
    .await
    .unwrap();
    assert!(
        file.errors.lock().unwrap().is_empty(),
        "migration is a successful open"
    );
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
    persist_project(&host, p, SaveTo::Automatic).await.unwrap();
    assert!(dirty(&file.state, p));
    assert_eq!(std::fs::read(&source).unwrap(), original);
    let again = open().await.unwrap();
    assert!(again.reused);
    assert_eq!(again.notices, opened.notices);
    assert!(
        persist_project(&host, p, save_as(&source))
            .await
            .unwrap_err()
            .contains("另存")
    );
    persist_project(&host, p, save_as(&output)).await.unwrap();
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
    persist_project(&host, p, save_as(&target)).await.unwrap();
    rename(&file.state, p, "visible to dialog");
    let guard = file.state.runtime.lock().unwrap().edit_guard(p).unwrap();
    let gate = file.state.documents().files().lock().await;
    let mut close = Box::pin(crate::app::dispatch_edit(
        &host,
        Some(guard),
        AppMessage::Application(ApplicationAction::CloseProject {
            project: p,
            decision: CloseDecision::Save,
        }),
    ));
    queue(close.as_mut()).await;
    rename(&file.state, p, "edited elsewhere");
    drop(gate);
    close.await.unwrap();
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
    assert_eq!(file.errors.lock().unwrap().len(), 1);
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
    persist_project(&host, project, SaveTo::Automatic)
        .await
        .unwrap();
    assert!(dirty(&file.state, project));
    assert_eq!(fs::read_to_string(&old).unwrap(), original);
    assert!(
        persist_project(&host, project, save_as(&old))
            .await
            .unwrap_err()
            .contains("另存")
    );

    persist_project(&host, project, save_as(&copy))
        .await
        .unwrap();
    assert!(!dirty(&file.state, project));
    assert_eq!(
        project_save_path(&file.state, project).unwrap(),
        pathname(&copy)
    );
    assert_eq!(disk_name(&copy), "new copy");
    rename(&file.state, project, "next edit");
    persist_project(&host, project, SaveTo::Automatic)
        .await
        .unwrap();
    let mut expected = metatorio_runtime::ProjectImport::parse(&original)
        .unwrap()
        .into_document()
        .unwrap();
    expected.origin = Default::default();
    expected.projects[0].name = "next edit".into();
    let saved = metatorio_runtime::ProjectImport::read(&copy)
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
    use metatorio_runtime::{
        ScopeAction,
        analysis::AnalysisScope,
        settings::{SettingField as _, fields},
    };

    let (host, file, plain) = fixture();
    let plain_path = file.dir.path().join("plain.metatorio");
    let local = file.dir.path().join("local.metatorio");
    persist_project(&host, plain, save_as(&plain_path))
        .await
        .unwrap();
    fs::write(&local, scoped_project()).unwrap();
    let opened = open_project_file(&host, local.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert!(opened.notices.is_empty());
    let project = opened.projects[0];
    let on_disk = |path: &Path| {
        metatorio_runtime::ProjectImport::read(path)
            .unwrap()
            .into_document()
            .unwrap()
    };
    rename(&file.state, plain, "still compatible");
    persist_project(&host, plain, SaveTo::Automatic)
        .await
        .unwrap();
    let untouched = on_disk(&plain_path);
    assert!(!untouched.origin.is_legacy());
    assert_eq!(untouched.projects.len(), 1);
    assert_eq!(untouched.projects[0].id, plain);

    let universe = on_disk(&local).projects[0].universes().next().unwrap().id;
    file.state
        .runtime
        .lock()
        .unwrap()
        .dispatch(AppMessage::edit(
            project,
            AnalysisScope::Universe(universe),
            ScopeAction::InheritSettings {
                fields: vec![fields::QualityLimit::KEY],
            },
        ))
        .unwrap();
    persist_project(&host, project, SaveTo::Automatic)
        .await
        .unwrap();
    let inherited = on_disk(&local);
    assert!(!inherited.origin.is_legacy());
    assert!(
        inherited.projects[0]
            .universes()
            .next()
            .unwrap()
            .overrides
            .is_empty()
    );

    file.state.runtime.lock().unwrap().undo().unwrap();
    persist_project(&host, project, SaveTo::Automatic)
        .await
        .unwrap();
    let restored = on_disk(&local);
    assert!(!restored.origin.is_legacy());
    let scoped = &restored.projects[0];
    assert_eq!(scoped.settings.quality_limit.as_deref(), Some("rare"));
    let universe = scoped.universes().next().unwrap();
    let layer = &universe.overrides;
    assert!(layer.contains(fields::QualityLimit::KEY));
    assert_eq!(layer.value::<fields::QualityLimit>(), Some(&None));
    let reloaded = metatorio_runtime::RuntimeState::new(restored.clone()).unwrap();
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
    persist_project(&host, id, SaveTo::Automatic).await.unwrap();
    assert!(
        persist_project(&host, id, save_as(&path))
            .await
            .unwrap_err()
            .contains("另存")
    );
    persist_project(&host, id, save_as(&copy)).await.unwrap();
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
                .setting::<metatorio_runtime::settings::fields::AlternativeCount>()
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
    persist_project(&host, project, save_as(&path))
        .await
        .unwrap();
    let stages = Arc::new(AtomicUsize::new(0));
    let save = |to| {
        let stages = stages.clone();
        persist_with(&host, project, to, None, move |doc, target| {
            stages.fetch_add(1, Ordering::Relaxed);
            metatorio_runtime::stage_document_file(doc, target).map_err(|e| e.to_string())
        })
    };

    // Both requests reach the queue before either is allowed to take a snapshot.
    let gate = file.state.documents().files().lock().await;
    rename(&file.state, project, "early");
    let mut first = Box::pin(save(SaveTo::Automatic));
    queue(first.as_mut()).await;
    rename(&file.state, project, "latest");
    let mut second = Box::pin(save(SaveTo::Automatic));
    queue(second.as_mut()).await;
    drop(gate);
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(disk_name(&path), "latest");
    assert!(!dirty(&file.state, project));
    assert_eq!(stages.load(Ordering::Relaxed), 1);

    // Explicit saves still write. A clean flag from a different destination
    // is insufficient to deduplicate a new World revision.
    save(SaveTo::Current).await.unwrap();
    assert_eq!(stages.load(Ordering::Relaxed), 2);
    rename(&file.state, project, "newer");
    file.state.runtime.lock().unwrap().mark_saved(project);
    save(SaveTo::Automatic).await.unwrap();
    assert_eq!(disk_name(&path), "newer");
    assert_eq!(stages.load(Ordering::Relaxed), 3);

    // The destination can disappear or change even at the same revision.
    fs::remove_file(&path).unwrap();
    save(SaveTo::Automatic).await.unwrap();
    assert_eq!(disk_name(&path), "newer");
    fs::write(&path, b"external writer").unwrap();
    assert!(save(SaveTo::Automatic).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"external writer");
    assert!(dirty(&file.state, project));
}
