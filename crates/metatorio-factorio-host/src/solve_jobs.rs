//! Factorio snapshots are captured under the runtime lock. Only a numeric
//! result may cross document revisions, and only on the same installation.
use metatorio_runtime::{
    Diagnostic, FactoryId, ProjectId, RuntimeError,
    solve::{SnapshotTask, StoreIdentity, WorkspaceId},
};
use metatorio_workspace::jobs::{Jobs, Snapshot};
use std::time::Duration;

pub type SolveKey = (ProjectId, FactoryId);
type Inputs = ((WorkspaceId, u64, u64), StoreIdentity);

pub(crate) struct SolveJobs<R>(Jobs<SolveKey, Inputs, R>);

impl<R> Default for SolveJobs<R> {
    fn default() -> Self {
        Self::new(Duration::from_secs(120))
    }
}

impl<R> SolveJobs<R> {
    fn new(default: Duration) -> Self {
        let timeout = std::env::var("METATORIO_SOLVE_TIMEOUT_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(default);
        Self(Jobs::new(timeout))
    }

    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.0.set_timeout(timeout);
        self
    }
}

impl SolveJobs<()> {
    pub(crate) fn for_auto_plan() -> Self {
        Self::new(Duration::from_secs(1800))
    }
}

fn checked<S>(key: SolveKey, task: SnapshotTask<S>) -> Result<SnapshotTask<S>, String> {
    if task.scope_key() != Some(key) {
        return Err("求解任务与队列的项目或工厂不一致".into());
    }
    Ok(task)
}

impl<R: Clone + Send + 'static> SolveJobs<R> {
    /// Planning and cleanup receive the original capture. The commit path
    /// decides whether its generation is still current after preparation.
    pub(crate) async fn prepare_write<S: Send + 'static, T: Send + 'static>(
        &self,
        key: SolveKey,
        task: SnapshotTask<S>,
        compute: impl FnOnce(S) -> Result<T, RuntimeError> + Send + 'static,
    ) -> Result<T, Diagnostic> {
        let task = checked(key, task)?;
        self.0
            .run_once(key, move || {
                task.resolve().and_then(compute).map_err(Diagnostic::from)
            })
            .await
    }

    /// Recheck the captured address before a cache hit and after a miss.
    /// A settings-only projection cannot stand in for a numerical input.
    pub(crate) async fn run_numeric<S: Send + 'static>(
        &self,
        key: SolveKey,
        mut take: impl FnMut() -> Result<SnapshotTask<S>, String> + Send,
        compute: impl Fn(&S) -> Result<R, String> + Send + Sync + 'static,
    ) -> Result<(R, u64), String> {
        let (result, current) = self
            .0
            .read(
                key,
                || {
                    let task = checked(key, take()?)?;
                    let generation = task.numerical_key().ok_or("缺少工厂的求解输入代次")?;
                    Ok(Snapshot {
                        version: (generation, StoreIdentity::of(task.store())),
                        input: task,
                    })
                },
                move |task| compute(&task.resolve().map_err(|e| e.to_string())?),
            )
            .await?;
        Ok((result, current.version().revision))
    }

    #[cfg(test)]
    pub(crate) fn has_validated_result(&self, key: SolveKey) -> bool {
        self.0.has_result(&key)
    }

    #[cfg(test)]
    pub(crate) async fn run_once<T: Send + 'static>(
        &self,
        key: SolveKey,
        task: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        self.0.run_once(key, task).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_data::store::PrototypeStore;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    use metatorio_runtime::message::{AppMessage, ApplicationAction, ProjectAction, ScopeAction};
    use metatorio_runtime::{Runtime, SolveSnapshot};

    /// 造一个带项目/工厂的最小 runtime（内置示例 dump）。
    fn demo_runtime() -> (StdMutex<Runtime>, ProjectId, FactoryId) {
        let dump: serde_json::Value =
            serde_json::from_str(crate::app::DEMO_DUMP).expect("内置示例 dump 应可解析");
        let mut runtime = Runtime::new();
        runtime
            .install_context(
                "demo".to_string(),
                PrototypeStore::load(&dump).expect("内置示例 dump 应可加载"),
            )
            .unwrap();
        runtime.set_active_context(Some("demo".to_string()));
        runtime
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "p".to_string(),
            }))
            .unwrap();
        let project = runtime.state().project_rows().next().unwrap().id();
        runtime
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                },
            })
            .unwrap();
        let (factory, _) = runtime
            .state()
            .read_project(project)
            .unwrap()
            .factories()
            .next()
            .unwrap();
        (StdMutex::new(runtime), project, factory)
    }

    fn task_fn(
        runtime: &Arc<StdMutex<Runtime>>,
        project: ProjectId,
        factory: FactoryId,
    ) -> impl Fn() -> Result<SnapshotTask<SolveSnapshot>, String> + Send + Sync + 'static {
        let runtime = runtime.clone();
        move || {
            runtime
                .lock()
                .unwrap()
                .factory_task(project, factory)
                .map_err(|e| e.to_string())
        }
    }

    #[tokio::test]
    async fn queued_snapshots_must_belong_to_their_scheduler_key() {
        let (runtime, project, first) = demo_runtime();
        let runtime = Arc::new(runtime);
        let second = runtime
            .lock()
            .unwrap()
            .state()
            .read_project(project)
            .unwrap()
            .factories()
            .nth(1)
            .unwrap()
            .0;
        let a = (project, first);
        let b = (project, second);
        let jobs = SolveJobs::<FactoryId>::default();
        let right = task_fn(&runtime, a.0, a.1);
        let wrong = task_fn(&runtime, b.0, b.1);
        let id = |s: &SolveSnapshot| Ok(s.frame().id);
        assert!(jobs.run_numeric(a, &wrong, id).await.is_err());

        // Re-check after work too, even when a caller has changed selection.
        let mut capture = 0;
        let reply = jobs
            .run_numeric(
                a,
                || {
                    capture += 1;
                    if capture == 1 { right() } else { wrong() }
                },
                id,
            )
            .await;
        assert!(reply.is_err());
        assert!(
            jobs.run_numeric(
                a,
                || runtime
                    .lock()
                    .unwrap()
                    .settings_task(a.0, Some(a.1))
                    .map_err(|e| e.to_string()),
                |_| panic!("no numeric inputs")
            )
            .await
            .is_err()
        );
        assert_eq!(jobs.run_numeric(a, &right, id).await.unwrap().0, a.1);
        assert!(jobs.run_numeric(a, &wrong, id).await.is_err());

        let plans = SolveJobs::for_auto_plan();
        assert!(
            plans
                .prepare_write(a, wrong().unwrap(), |s| Ok(s.frame().id))
                .await
                .is_err()
        );
        assert!(
            jobs.prepare_write(a, wrong().unwrap(), |s| Ok(s.frame().id))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn cached_numbers_do_not_keep_a_removed_catalog_alive() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::<u64>::default();
        let take = task_fn(&runtime, project, factory);
        let catalog = Arc::downgrade(take().unwrap().store());
        let (result, _) = jobs
            .run_numeric((project, factory), &take, |_| Ok(17))
            .await
            .unwrap();
        assert_eq!(result, 17);
        let in_flight = take().unwrap();
        runtime.lock().unwrap().remove_context("demo");
        assert!(catalog.upgrade().is_some());
        drop(in_flight);
        assert!(
            catalog.upgrade().is_none(),
            "an obsolete cache key pinned the store"
        );
    }

    #[tokio::test]
    async fn worker_and_cache_hits_share_effective_settings_without_copying_payloads() {
        use metatorio_runtime::settings::{
            Definition, InspectionRegistry, SettingField, SettingImpact,
        };
        use std::thread::{ThreadId, current};

        // Detect any deep copy, including on publication, version recheck
        // and cache hit. Also verify the worker runs off-thread and unlocked.
        static READS: StdMutex<Vec<ThreadId>> = StdMutex::new(Vec::new());
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        struct Probe(u64);
        impl Clone for Probe {
            fn clone(&self) -> Self {
                READS.lock().unwrap().push(current().id());
                Self(self.0)
            }
        }
        impl SettingField for Probe {
            type Value = Probe;
            const DEFINITION: Definition<Probe> =
                Definition::new("test.reader@1", "读者", SettingImpact::Display, || {
                    Probe(7)
                });
        }

        let mut registry = InspectionRegistry::default();
        registry.register::<Probe>().unwrap();
        let doc = metatorio_runtime::AppDocument::from_projects(
            serde_json::from_value(serde_json::json!([{
                "id":1,"context_id":"demo","scopes":[{"id":2}]
            }]))
            .unwrap(),
        );
        let mut runtime = Runtime::with_document_and_inspectors(doc, registry).unwrap();
        runtime
            .install_context(
                "demo".into(),
                PrototypeStore::load(&serde_json::json!({})).unwrap(),
            )
            .unwrap();
        let runtime = Arc::new(StdMutex::new(runtime));
        let jobs = SolveJobs::<u64>::default();
        let key = (ProjectId(1), FactoryId(2));
        let take = task_fn(&runtime, key.0, key.1);
        let worker = runtime.clone();
        let caller = current().id();
        READS.lock().unwrap().clear();
        let result = jobs
            .run_numeric(key, &take, move |s| {
                assert_ne!(current().id(), caller);
                let source = worker
                    .try_lock()
                    .expect("resolution must run outside the runtime lock");
                assert_eq!(
                    s.selected.extensions.value::<Probe>().unwrap(),
                    source.state().setting::<Probe>(key.0, None).unwrap()
                );
                Ok(s.selected.extensions.value::<Probe>().unwrap().0)
            })
            .await
            .unwrap();
        assert_eq!(result, (7, 0));
        assert!(READS.lock().unwrap().is_empty());
        assert_eq!(
            jobs.run_numeric(key, &take, |_| panic!("cache miss"))
                .await
                .unwrap(),
            result
        );
        assert!(READS.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn replacement_world_with_identical_versions_invalidates_cache_and_worker() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let take = task_fn(&runtime, project, factory);
        let key = (project, factory);
        // A different file in the same host. Do not derive its contents or
        // revision from the workspace it replaces.
        let replace = move |runtime: &StdMutex<Runtime>, strict| {
            use metatorio_runtime::{AppDocument, FactoryDocument, ProjectDocument, RuntimeState};
            let next = RuntimeState::new(AppDocument {
                projects: vec![ProjectDocument {
                    id: project,
                    name: "p".into(),
                    scopes: vec![
                        FactoryDocument {
                            id: factory,
                            name: "f".into(),
                            strict_source: strict,
                            ..Default::default()
                        }
                        .into(),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
            let mut r = runtime.lock().unwrap();
            r.replace_workspace(next).unwrap();
            let table = r.state().read_scope(project, factory).unwrap();
            assert_eq!((r.state().revision(), table.solve_version()), (0, 0));
            assert_eq!(table.strict_source(), strict);
        };
        let jobs = SolveJobs::<bool>::default();
        let strict = |s: &SolveSnapshot| Ok(s.frame().strict_source);
        for setting in [false, true] {
            replace(&runtime, setting);
            let result = jobs.run_numeric(key, &take, strict).await.unwrap();
            assert_eq!(result, (setting, 0));
        }
        replace(&runtime, false);
        let other = runtime.clone();
        let result = jobs
            .run_numeric(key, &take, move |s| {
                if !s.frame().strict_source {
                    replace(&other, true);
                }
                strict(s)
            })
            .await
            .unwrap();
        assert_eq!(result, (true, 0));
    }

    #[tokio::test]
    async fn reorder_mid_solve_and_duplicate_add_reuse_prices_while_repricing_invalidates() {
        use metatorio_core::DualVar;
        use metatorio_runtime::{ExternalInputAction as Change, ExternalPrice};
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::<usize>::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let action =
            move |change| AppMessage::edit(project, factory, ScopeAction::ExternalInput(change));
        let price = move |cost| {
            action(Change::SetPrices {
                prices: vec![
                    ExternalPrice {
                        resource: DualVar::electricity().into(),
                        penalty: cost,
                    },
                    ExternalPrice {
                        resource: DualVar::heat().into(),
                        penalty: 2.0,
                    },
                ],
            })
        };
        let id = {
            let mut r = runtime.lock().unwrap();
            r.dispatch(price(5.0)).unwrap();
            r.state()
                .read_scope(project, factory)
                .unwrap()
                .external_input_id(1)
                .unwrap()
        };
        let frozen = task_fn(&runtime, project, factory)()
            .unwrap()
            .resolve()
            .unwrap();
        let run = || {
            let calls = calls.clone();
            let transient = runtime.clone();
            jobs.run_numeric(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    let i = calls.fetch_add(1, Ordering::SeqCst);
                    if i == 0 {
                        let mut r = transient.lock().unwrap();
                        r.dispatch(action(Change::Reorder {
                            input: id,
                            position: 0,
                        }))
                        .unwrap();
                    }
                    Ok(i)
                },
            )
        };
        let revision = frozen.revision;
        assert_eq!(run().await.unwrap(), (0, revision + 1));
        {
            let mut r = runtime.lock().unwrap();
            assert!(frozen.current(&r));
            let again = r
                .dispatch(action(Change::add(DualVar::electricity(), 999.0)))
                .unwrap();
            assert!(!again.changed);
            assert_eq!(again.existing_external_input.unwrap().penalty, 5.0);
        }
        assert_eq!(run().await.unwrap(), (0, revision + 1));
        runtime.lock().unwrap().dispatch(price(8.0)).unwrap();
        assert_eq!(run().await.unwrap(), (1, revision + 2));
        assert!(!frozen.current(&runtime.lock().unwrap()));
        runtime.lock().unwrap().undo().unwrap();
        assert_eq!(run().await.unwrap(), (2, revision + 3));
        assert!(!frozen.current(&runtime.lock().unwrap()));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_plan_never_runs_against_a_different_configuration_after_aba() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let transient = runtime.clone();
        let original = runtime
            .lock()
            .unwrap()
            .state()
            .export_project(project)
            .unwrap();
        let jobs = SolveJobs::for_auto_plan();
        let task = runtime
            .lock()
            .unwrap()
            .factory_task(project, factory)
            .unwrap();
        let snapshot = jobs
            .prepare_write((project, factory), task, move |snapshot| {
                let mut r = transient.lock().unwrap();
                r.dispatch(AppMessage::edit(
                    project,
                    factory,
                    ScopeAction::SetStrictSource { strict: true },
                ))
                .unwrap();
                r.undo().unwrap();
                Ok(snapshot)
            })
            .await
            .unwrap();
        let mut r = runtime.lock().unwrap();
        assert_eq!(snapshot.revision + 2, r.state().revision());
        let restored = r.state().export_project(project).unwrap();
        assert_eq!(restored, original);
        let before = r.state().checkpoint();
        assert!(
            snapshot
                .publish(&mut r, &[] as &[metatorio_runtime::analysis::PlanColumn])
                .is_err()
        );
        assert_eq!(before, r.state().checkpoint());
    }
}
