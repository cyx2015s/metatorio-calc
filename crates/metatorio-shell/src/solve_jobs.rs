//! 求解任务调度：把长求解移出 `Mutex<Runtime>`。
//!
//! 背景：`execute_command` 里的 `Recompute` / `AutoPlan` 会占用 runtime 锁
//! 数毫秒到上百秒，期间 MCP 工具调用、GUI 的其它交互、甚至只读快照全部排队。
//! 求解本身只依赖一份[快照](metatorio_runtime::SolveSnapshot)（原型仓库 +
//! 依赖图 + 项目/工厂文档 + 可达性），因此可以脱离锁在后台线程上跑。
//!
//! 本模块提供的就是这层调度，语义为：
//!
//! - **同 `(project, factory)` 串行、不同工厂并行**：每个键一把异步锁，
//!   求解在 `spawn_blocking` 上执行，不持有 runtime 锁。
//! - 普通只读求解在获得键锁后捕获输入。数值输入变化才重试。
//!   文档读取仍以全局版本为准。两种结果不能交叉复用。
//! - 自动规划和清理固定提交时的输入，由写回入口核对生命周期。
//! - 失败结果不缓存（避免一次瞬时失败被后续请求反复命中）。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::Duration;

use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    FactoryId, ProjectId, SolveSnapshot,
    analysis::AnalysisScope,
    solve::{FixedSnapshot, InputVersion, SnapshotTask, WorkspaceId},
};
use metatorio_solver::control::CancellationToken;
use tokio::sync::{Mutex, OwnedMutexGuard};

/// 求解的调度键：一个工厂的求解彼此无关，因此按工厂并行。
/// Numerical queues have a specific ID type. The combined planning queue
/// carries the tagged scope, including when both tables contain ID 1.
pub type SolveKey<K = FactoryId> = (ProjectId, K);

/// 求解期间文档最多重算几轮（防止持续编辑导致的活锁）。
const MAX_ROUNDS: usize = 3;

// One scheduler per purpose. A result includes every production row and
// balance. Bound the idle working set independently of project lifetimes.
const RECENT_RESULTS: usize = 8;

type Queue<R> = Mutex<Slot<R>>;

/// 每键一份的求解槽位。
struct Slot<R> {
    /// 上次成功求解的身份与结果。
    last: Option<Cached<R>>,
}

/// A reader of labels and a numerical solve may share an address. Only
/// numerical readers are allowed to reuse results across revisions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Basis {
    Document(InputVersion),
    Inputs(WorkspaceId, u64, u64),
    Untracked(InputVersion),
}

struct Cached<R> {
    basis: Basis,
    // Remember the allocation identity without keeping an unloaded
    // game alive for as long as this factory key exists.
    store: Weak<PrototypeStore>,
    result: R,
}

impl<R> Cached<R> {
    fn matches(&self, basis: Basis, store: &Arc<PrototypeStore>) -> bool {
        self.basis == basis && self.store.as_ptr() == Arc::as_ptr(store)
    }
}

/// 按字符串键串行化一段异步操作（「同一资源只加载一次」用）。
///
/// 例：两个并发请求要载入同一个游戏上下文时，只有一个真正读盘解析，
/// 另一个等它装好后直接返回。
#[derive(Default)]
pub struct KeyLocks {
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl KeyLocks {
    pub async fn lock(&self, key: String) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self
            .locks
            .lock()
            .await
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        lock.lock_owned().await
    }
}

/// 求解调度器（挂在 `AppState` 上，按用途各一份）。
///
/// `R` 是这次「求解」的产出：重算产 [`metatorio_runtime::SolveResult`]，自动规划产
/// `(快照, 候选机制)`（快照用于回写前的版本校验）。
pub struct SolveJobs<R, E = String, S = SolveSnapshot, K = FactoryId> {
    // A queued request and a running worker both own their queue. Losing
    // a place in the result cache must never split a live key in two.
    slots: Mutex<HashMap<SolveKey<K>, Weak<Queue<R>>>>,
    recent: std::sync::Mutex<VecDeque<Arc<Queue<R>>>>,
    /// 单次求解及键锁等待的上限：超时请求协作取消，旧任务退出前同键
    /// 重试不得开始。普通重算默认 120s，异步 auto_plan 默认
    /// 1800s；`METATORIO_SOLVE_TIMEOUT_MS` 可调。
    timeout: Duration,
    error: std::marker::PhantomData<fn() -> (E, S)>,
}

impl<R, E, S, K> Default for SolveJobs<R, E, S, K> {
    fn default() -> Self {
        Self {
            slots: Mutex::default(),
            recent: std::sync::Mutex::default(),
            timeout: solve_timeout_from_env(Duration::from_secs(120)),
            error: std::marker::PhantomData,
        }
    }
}

/// 默认求解等待上限（毫秒），可用 `METATORIO_SOLVE_TIMEOUT_MS` 覆盖。
fn solve_timeout_from_env(default: Duration) -> Duration {
    std::env::var("METATORIO_SOLVE_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(default)
}

impl<
    R: Clone + Send + 'static,
    E: From<String> + Send + 'static,
    S: Send + 'static,
    K: std::hash::Hash + Eq + Into<AnalysisScope> + Copy + Send + 'static,
> SolveJobs<R, E, S, K>
{
    /// MCP `auto_plan` 会立刻返回 running 状态；后台作业的排队/执行等待上限
    /// 高于普通同步重算。显式配置的超时时间仍然优先。
    pub fn for_auto_plan() -> Self {
        Self {
            slots: Mutex::default(),
            recent: std::sync::Mutex::default(),
            timeout: solve_timeout_from_env(Duration::from_secs(1800)),
            error: std::marker::PhantomData,
        }
    }
    /// 覆盖等待上限（`--solve-timeout-ms` 或测试用）。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    // Test hosts can observe the exact post-validation handoff without sleeps
    // or relying on the number of times a worker calls Host::state.
    #[cfg(test)]
    pub(crate) fn has_validated_result(&self, key: SolveKey<K>) -> bool {
        self.slots
            .try_lock()
            .ok()
            .and_then(|slots| slots.get(&key)?.upgrade())
            .is_some_and(|slot| slot.try_lock().is_ok_and(|s| s.last.is_some()))
    }

    /// 取某个工厂的键锁（不同键可并行）。
    async fn slot(&self, key: SolveKey<K>) -> Arc<Queue<R>> {
        let mut slots = self.slots.lock().await;
        slots.retain(|_, queue| queue.strong_count() != 0);
        if let Some(queue) = slots.get(&key).and_then(Weak::upgrade) {
            return queue;
        }
        let queue = Arc::new(Mutex::new(Slot { last: None }));
        slots.insert(key, Arc::downgrade(&queue));
        queue
    }

    // Only validated reads retain a queue after the final waiter leaves.
    // No await or acquisition of another key lock under the recency lock.
    fn remember(&self, slot: OwnedMutexGuard<Slot<R>>) {
        let queue = OwnedMutexGuard::mutex(&slot);
        let evicted = {
            let mut recent = self.recent.lock().unwrap();
            recent.retain(|old| !Arc::ptr_eq(old, queue));
            let retired = if recent.len() == RECENT_RESULTS {
                recent.pop_front()
            } else {
                None
            };
            recent.push_back(queue.clone());
            retired
        };
        drop(slot);
        drop(evicted);
    }

    async fn reserve(&self, key: SolveKey<K>) -> Result<OwnedMutexGuard<Slot<R>>, E> {
        let slot = self.slot(key).await;
        tokio::time::timeout(self.timeout, slot.lock_owned())
            .await
            .map_err(|_| E::from("求解排队超时：同一工厂的前次任务尚未退出，请稍后重试".into()))
    }

    async fn run_locked<T: Send + 'static>(
        &self,
        slot: OwnedMutexGuard<Slot<R>>,
        task: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<(OwnedMutexGuard<Slot<R>>, Result<T, E>), E> {
        let cancellation = CancellationToken::default();
        // Retain the key until the worker actually exits, including after an
        // aborted future or a timeout in a non-interruptible native call.
        struct CancelOnDrop(CancellationToken);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let _cancel_on_drop = CancelOnDrop(cancellation.clone());
        let handle = tokio::task::spawn_blocking(move || (slot, cancellation.scope(task)));
        match tokio::time::timeout(self.timeout, handle).await {
            Ok(joined) => joined.map_err(|error| E::from(format!("求解任务 join 失败: {error}"))),
            Err(_) => Err(format!(
                "求解超时（等待超过 {} 秒，已请求取消；退出前同键重试将等待）：请稍后重试，\
                 或先缩小目标 / 关闭自动规划后重算",
                self.timeout.as_secs()
            )
            .into()),
        }
    }

    /// Cleanup acts on the snapshot captured at dispatch. Never replay a
    /// destructive edit on newer input or put the edit in the result cache.
    pub(crate) async fn run_once<T: Send + 'static>(
        &self,
        key: SolveKey<K>,
        task: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        let slot = self.reserve(key).await?;
        let (_, result) = self.run_locked(slot, task).await?;
        result
    }

    /// Planning writes are bound to the displayed inputs. The plan and
    /// its snapshot move together and are checked under the publication
    /// lock. Never retry a write against another document or cache the
    /// entire prior project as part of a numerical solution.
    pub(crate) async fn plan<T: Send + 'static>(
        &self,
        key: SolveKey<K>,
        take: impl FnOnce() -> Result<SnapshotTask<S>, E> + Send,
        compute: impl FnOnce(FixedSnapshot<S>) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E>
    where
        E: From<metatorio_runtime::RuntimeError>,
    {
        let task = Self::checked(key, take()?)?;
        self.run_once(key, move || compute(task.resolve()?)).await
    }

    fn checked(key: SolveKey<K>, task: SnapshotTask<S>) -> Result<SnapshotTask<S>, E> {
        if task.scope_key() != Some((key.0, key.1.into())) {
            return Err(E::from("求解任务与队列的项目或工厂不一致".to_owned()));
        }
        Ok(task)
    }

    /// Cache one revision-sensitive computation per queue. Use a dedicated
    /// queue for each computation. Capture a task under the runtime lock;
    /// its projection runs off-lock, only on a cache miss. A detached DTO
    /// can have different rows under an unchanged revision and is ineligible.
    ///
    /// ```compile_fail
    /// use metatorio_runtime::{FactoryId,ProjectId,SolveSnapshot};
    /// use metatorio_shell::solve_jobs::SolveJobs;
    /// async fn detached(draft: SolveSnapshot) {
    ///     let jobs = SolveJobs::<bool>::default();
    ///     let key = (ProjectId(1), FactoryId(2));
    ///     jobs.run(key, || Ok(draft.clone()), |s| Ok(s.frame().strict_source)).await.unwrap();
    /// }
    /// ```
    pub async fn run<F, G>(&self, key: SolveKey<K>, take: F, compute: G) -> Result<R, E>
    where
        F: FnMut() -> Result<SnapshotTask<S>, E> + Send,
        G: Fn(&S) -> Result<R, E> + Send + Sync + 'static,
    {
        self.read(key, take, compute, |s| Basis::Document(s.version()))
            .await
            .map(|v| v.0)
    }

    /// The second return value is the document revision at which the
    /// numerical result was validated. Its game origin never changes.
    pub(crate) async fn run_numeric<F, G>(
        &self,
        key: SolveKey<K>,
        take: F,
        compute: G,
    ) -> Result<(R, u64), E>
    where
        F: FnMut() -> Result<SnapshotTask<S>, E> + Send,
        G: Fn(&S) -> Result<R, E> + Send + Sync + 'static,
    {
        self.read(key, take, compute, |task| match task.numerical_key() {
            Some((owner, generation, context)) => Basis::Inputs(owner, generation, context),
            None => Basis::Untracked(task.version()),
        })
        .await
    }

    // Inspect a request's provenance before deciding whether it needs a
    // worker. In particular, a cache hit or successful revalidation must
    // never build a factory projection or access the prototype graph.
    async fn read(
        &self,
        key: SolveKey<K>,
        mut take: impl FnMut() -> Result<SnapshotTask<S>, E> + Send,
        compute: impl Fn(&S) -> Result<R, E> + Send + Sync + 'static,
        basis: fn(&SnapshotTask<S>) -> Basis,
    ) -> Result<(R, u64), E> {
        let mut slot = self.reserve(key).await?;
        let compute = Arc::new(compute);
        let mut capture = || Self::checked(key, take()?);
        let mut snapshot = capture()?;
        for _ in 0..MAX_ROUNDS {
            let token = basis(&snapshot);
            if let Some(cached) = &slot.last
                && cached.matches(token, snapshot.store())
            {
                let result = cached.result.clone();
                self.remember(slot);
                return Ok((result, snapshot.version().revision));
            }
            let store = snapshot.store().clone();
            let task = compute.clone();
            let (returned, result) = self
                .run_locked(slot, move || {
                    let inputs = snapshot.resolve().map_err(|e| E::from(e.to_string()))?;
                    task(&inputs)
                })
                .await?;
            slot = returned;
            let result = result?;
            // Re-read while still holding the per-factory slot. A different
            // UI revision may still have the same input generation.
            snapshot = capture()?;
            if token == basis(&snapshot) && Arc::ptr_eq(&store, snapshot.store()) {
                if !matches!(token, Basis::Untracked(..)) {
                    let previous = slot.last.replace(Cached {
                        basis: token,
                        store: Arc::downgrade(&store),
                        result: result.clone(),
                    });
                    self.remember(slot);
                    drop(previous);
                }
                return Ok((result, snapshot.version().revision));
            }
        }
        Err(E::from(
            "求解期间文档持续变化，已丢弃过期结果，请重试".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use metatorio_runtime::message::{
        AppMessage, ApplicationAction, FactoryAction, FactoryTemplate, ProjectAction, ScopeAction,
        TableAction,
    };
    use metatorio_runtime::{ProjectId, Runtime, SolveResult, SolveStatus};

    /// 造一个带项目/工厂的最小 runtime（内置示例 dump）。
    fn demo_runtime() -> (StdMutex<Runtime>, ProjectId, FactoryId) {
        let dump: serde_json::Value =
            serde_json::from_str(crate::app::DEMO_DUMP).expect("内置示例 dump 应可解析");
        let mut runtime = Runtime::new();
        runtime.install_context(
            "demo".to_string(),
            PrototypeStore::load(&dump).expect("内置示例 dump 应可加载"),
        );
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
                    template: FactoryTemplate::Empty,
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

    fn working_set() -> (Arc<StdMutex<Runtime>>, Vec<SolveKey>) {
        let (runtime, project, _) = demo_runtime();
        let mut r = runtime.into_inner().unwrap();
        for i in 0..RECENT_RESULTS {
            r.dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: format!("extra-{i}"),
                    template: FactoryTemplate::Empty,
                },
            })
            .unwrap();
        }
        let keys = r
            .state()
            .read_project(project)
            .unwrap()
            .factories()
            .take(RECENT_RESULTS + 1)
            .map(|(factory, _)| (project, factory))
            .collect();
        (Arc::new(StdMutex::new(r)), keys)
    }

    #[tokio::test]
    async fn queued_snapshots_must_belong_to_their_scheduler_key() {
        let (runtime, keys) = working_set();
        let [a, b] = [keys[0], keys[1]];
        let jobs = SolveJobs::<FactoryId>::default();
        let right = task_fn(&runtime, a.0, a.1);
        let wrong = task_fn(&runtime, b.0, b.1);
        let id = |s: &SolveSnapshot| Ok(s.frame().id);
        assert!(jobs.run_numeric(a, &wrong, id).await.is_err());
        assert!(jobs.run(a, &wrong, id).await.is_err());
        assert!(!jobs.has_validated_result(a));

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
        assert!(!jobs.has_validated_result(a));
        assert_eq!(jobs.run_numeric(a, &right, id).await.unwrap().0, a.1);
        assert!(jobs.run_numeric(a, &wrong, id).await.is_err());

        let plans = SolveJobs::<(), metatorio_runtime::Diagnostic>::for_auto_plan();
        let result = plans
            .plan(a, || wrong().map_err(Into::into), |s| Ok(s.frame().id))
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn recent_results_retain_hits_and_release_the_least_recent_value() {
        struct DropProbe(Arc<AtomicUsize>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let (runtime, keys) = working_set();
        let jobs = SolveJobs::<Arc<DropProbe>>::default();
        let drops = Arc::new(AtomicUsize::new(0));
        let compute = |key: SolveKey| {
            let counter = drops.clone();
            jobs.run_numeric(key, task_fn(&runtime, key.0, key.1), move |_| {
                Ok(Arc::new(DropProbe(counter.clone())))
            })
        };
        let mut probes = Vec::new();
        for &key in &keys[..RECENT_RESULTS] {
            let (value, _) = compute(key).await.unwrap();
            probes.push(Arc::downgrade(&value));
        }
        let first = keys[0];
        let (hit, _) = jobs
            .run_numeric(first, task_fn(&runtime, first.0, first.1), |_| {
                panic!("the original inputs still match")
            })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&hit, &probes[0].upgrade().unwrap()));
        drop(hit);
        drop(compute(keys[RECENT_RESULTS]).await.unwrap());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(probes[0].upgrade().is_some());
        assert!(probes[1].upgrade().is_none());
        drop(jobs);
        assert_eq!(drops.load(Ordering::SeqCst), RECENT_RESULTS + 1);
    }

    #[tokio::test]
    async fn uncached_keys_leave_no_live_slots() {
        let jobs = SolveJobs::<()>::default();
        for n in 0..2 * RECENT_RESULTS {
            let key = (ProjectId(1), FactoryId(n as u64 + 1));
            jobs.run_once(key, || Ok(())).await.unwrap();
        }
        let slots = jobs.slots.lock().await;
        assert!(slots.len() <= 1);
        assert!(slots.values().all(|q| q.upgrade().is_none()));
    }

    #[tokio::test]
    async fn result_eviction_does_not_split_a_cancelled_worker_from_its_waiters() {
        let (runtime, keys) = working_set();
        let jobs = Arc::new(SolveJobs::<()>::default().with_timeout(Duration::from_secs(30)));
        let read =
            |key: SolveKey| jobs.run_numeric(key, task_fn(&runtime, key.0, key.1), |_| Ok(()));
        let first = keys[0];
        read(first).await.unwrap();
        let original = Arc::downgrade(&jobs.slot(first).await);

        // Abort the caller, leaving a non-preemptible worker holding the key.
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = jobs.clone();
        let caller = tokio::spawn(async move {
            worker
                .run_once(first, move || {
                    let _ = started.send(());
                    let _ = wait.recv();
                    Ok(())
                })
                .await
        });
        ready.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        let waiting = jobs.reserve(first);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("the first worker still owns the key"),
            _ = std::future::ready(()) => {}
        }

        for &key in &keys[1..] {
            read(key).await.unwrap();
        }
        let same = jobs.slot(first).await;
        assert!(Arc::ptr_eq(&same, &original.upgrade().unwrap()));
        assert!(
            !jobs
                .recent
                .lock()
                .unwrap()
                .iter()
                .any(|q| Arc::ptr_eq(q, &same))
        );
        assert!(same.try_lock().is_err());
        release.send(()).unwrap();
        let waiter = waiting.await.unwrap();
        assert!(Arc::ptr_eq(OwnedMutexGuard::mutex(&waiter), &same));
        assert!(jobs.slot(first).await.try_lock().is_err());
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
        let doc = serde_json::from_value(serde_json::json!({
            "projects":[{"id":1,"context_id":"demo","factories":[{"id":2}]}]
        }))
        .unwrap();
        let mut runtime = Runtime::with_document_and_inspectors(doc, registry).unwrap();
        runtime.install_context(
            "demo".into(),
            PrototypeStore::load(&serde_json::json!({})).unwrap(),
        );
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
                assert!(std::ptr::eq(
                    s.selected.extensions.value::<Probe>().unwrap(),
                    source.state().setting::<Probe>(key.0, None).unwrap()
                ));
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

    /// 一个假的「求解」：只计数并返回固定结果，避免测试真的跑 LP。
    fn fake_result(project: ProjectId, factory: FactoryId, tag: f64) -> SolveResult {
        SolveResult {
            revision: 0,
            project,
            factory,
            report: Default::default(),
            status: SolveStatus::Solved {
                cost: tag,
                mechanics: Vec::new(),
                flows: Vec::new(),
            },
        }
    }

    fn cost_of(result: &SolveResult) -> f64 {
        match &result.status {
            SolveStatus::Solved { cost, .. } => *cost,
            other => panic!("期望 Solved，得到 {other:?}"),
        }
    }

    #[tokio::test]
    async fn cleanup_neither_reuses_nor_replaces_an_ordinary_solve() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::<SolveResult>::default();
        let key = (project, factory);
        jobs.run(key, task_fn(&runtime, project, factory), move |_| {
            Ok(fake_result(project, factory, 7.))
        })
        .await
        .unwrap();
        for n in [1, 2] {
            assert_eq!(jobs.run_once(key, move || Ok(n)).await.unwrap(), n);
        }
        let solved = jobs
            .run(key, task_fn(&runtime, project, factory), |_| {
                panic!("the cached solve should still be valid")
            })
            .await
            .unwrap();
        assert_eq!(cost_of(&solved), 7.);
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
                    factories: vec![FactoryDocument {
                        id: factory,
                        name: "f".into(),
                        strict_source: strict,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
            let mut r = runtime.lock().unwrap();
            let owner = r.workspace_id();
            let store = r.context_arc(project).unwrap();
            r.replace_workspace(next).unwrap();
            assert_ne!(owner, r.workspace_id());
            assert!(Arc::ptr_eq(&store, &r.context_arc(project).unwrap()));
            let table = r
                .state()
                .read_scope(project, AnalysisScope::Factory(factory))
                .unwrap();
            assert_eq!((r.state().revision, table.solve_version()), (0, 0));
            assert_eq!(table.strict_source(), strict);
        };
        let jobs = SolveJobs::<bool>::default();
        let strict = |s: &SolveSnapshot| Ok(s.frame().strict_source);
        for setting in [false, true] {
            replace(&runtime, setting);
            assert_eq!(jobs.run(key, &take, strict).await.unwrap(), setting);
        }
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
    async fn cancelled_cleanup_holds_the_key_until_the_worker_exits() {
        let key = (ProjectId(1), FactoryId(2));
        let jobs = Arc::new(SolveJobs::<SolveResult>::default());
        let slot = jobs.slot(key).await;
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let (finished, cancelled) = tokio::sync::oneshot::channel();
        let worker = jobs.clone();
        let task = tokio::spawn(async move {
            worker
                .run_once(key, move || {
                    let _ = started.send(());
                    let _ = blocked.recv();
                    let _ = finished.send(metatorio_solver::control::check_cancelled().is_err());
                    Ok(())
                })
                .await
        });
        ready.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(
            slot.try_lock().is_err(),
            "aborting a future must not release a busy key"
        );
        release.send(()).unwrap();
        assert!(cancelled.await.unwrap());
        jobs.run_once(key, || Ok(())).await.unwrap();
    }

    /// 同一文档版本重复请求：只算一次。
    #[tokio::test]
    async fn reorder_mid_solve_and_duplicate_add_reuse_prices_while_repricing_invalidates() {
        use metatorio_core::DualVar;
        use metatorio_runtime::{ExternalInputAction as Change, ExternalPrice};
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::<usize>::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let action = move |change| AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Table(TableAction::ExternalInput(change)),
        };
        let price = move |cost| {
            action(Change::SetPrices {
                prices: vec![
                    ExternalPrice {
                        flow: DualVar::Electricity,
                        penalty: cost,
                    },
                    ExternalPrice {
                        flow: DualVar::Heat,
                        penalty: 2.0,
                    },
                ],
            })
        };
        let id = {
            let mut r = runtime.lock().unwrap();
            r.dispatch(price(5.0)).unwrap();
            r.state()
                .read_scope(project, AnalysisScope::Factory(factory))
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
            assert!(r.document_matches(&frozen));
            let again = r
                .dispatch(action(Change::add(DualVar::Electricity, 999.0)))
                .unwrap();
            assert!(!again.changed);
            assert_eq!(again.existing_external_input.unwrap().penalty, 5.0);
        }
        assert_eq!(run().await.unwrap(), (0, revision + 1));
        runtime.lock().unwrap().dispatch(price(8.0)).unwrap();
        assert_eq!(run().await.unwrap(), (1, revision + 2));
        assert!(!runtime.lock().unwrap().document_matches(&frozen));
        runtime.lock().unwrap().undo().unwrap();
        assert_eq!(run().await.unwrap(), (2, revision + 3));
        assert!(!runtime.lock().unwrap().document_matches(&frozen));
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
        let jobs = SolveJobs::<(), metatorio_runtime::Diagnostic>::for_auto_plan();
        let snapshot = jobs
            .plan(
                (project, factory),
                || {
                    runtime
                        .lock()
                        .unwrap()
                        .factory_task(project, factory)
                        .map_err(Into::into)
                },
                move |snapshot| {
                    let mut r = transient.lock().unwrap();
                    r.dispatch(AppMessage::edit(
                        project,
                        factory,
                        ScopeAction::SetStrictSource { strict: true },
                    ))
                    .unwrap();
                    r.undo().unwrap();
                    Ok(snapshot)
                },
            )
            .await
            .unwrap();
        let mut r = runtime.lock().unwrap();
        assert_eq!(snapshot.revision + 2, r.state().revision);
        let restored = r.state().export_project(project).unwrap();
        assert_eq!(restored, original);
        let before = r.state().clone();
        assert!(snapshot.publish(&mut r, Vec::new()).is_err());
        assert!(r.publish_plan(&snapshot, Vec::new()).is_err());
        assert_eq!(&before, r.state());
    }

    #[tokio::test]
    async fn identical_requests_reuse_the_cached_result() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::default();
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let counter = calls.clone();
            let result = jobs
                .run(
                    (project, factory),
                    task_fn(&runtime, project, factory),
                    move |_| {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Ok(fake_result(project, factory, 1.0))
                    },
                )
                .await
                .unwrap();
            assert_eq!(cost_of(&result), 1.0);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "同版本应只算一次");
    }

    /// 文档变化后必须重算。
    #[tokio::test]
    async fn new_revision_recomputes() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::default();
        let calls = Arc::new(AtomicUsize::new(0));

        let counter = calls.clone();
        jobs.run(
            (project, factory),
            task_fn(&runtime, project, factory),
            move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(fake_result(project, factory, 1.0))
            },
        )
        .await
        .unwrap();

        // 改文档 → revision 变化。
        {
            let mut runtime = runtime.lock().unwrap();
            runtime
                .dispatch(AppMessage::edit(
                    project,
                    factory,
                    ScopeAction::SetName {
                        name: "renamed".to_string(),
                    },
                ))
                .unwrap();
        }

        let counter = calls.clone();
        jobs.run(
            (project, factory),
            task_fn(&runtime, project, factory),
            move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(fake_result(project, factory, 2.0))
            },
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "新版本必须重算");
    }

    /// 并发请求同一个键：单飞，第二次命中缓存。
    #[tokio::test]
    async fn concurrent_requests_for_one_key_run_once() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = Arc::new(SolveJobs::<SolveResult>::default());
        let calls = Arc::new(AtomicUsize::new(0));

        let make_task = |jobs: Arc<SolveJobs<SolveResult>>, calls: Arc<AtomicUsize>| {
            let runtime = runtime.clone();
            tokio::spawn(async move {
                jobs.run(
                    (project, factory),
                    task_fn(&runtime, project, factory),
                    move |_| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(50));
                        Ok(fake_result(project, factory, 1.0))
                    },
                )
                .await
                .unwrap()
            })
        };
        let (a, b) = tokio::join!(
            make_task(jobs.clone(), calls.clone()),
            make_task(jobs, calls.clone())
        );
        assert_eq!(cost_of(&a.unwrap()), 1.0);
        assert_eq!(cost_of(&b.unwrap()), 1.0);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "并发同键应单飞");
    }

    /// 不同工厂的求解必须能真正并行（这正是「同时规划多个工厂」的前提）。
    #[tokio::test]
    async fn different_keys_solve_in_parallel() {
        let (runtime, project, factory_a) = demo_runtime();
        let factory_b = {
            let mut runtime = runtime.lock().unwrap();
            runtime
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::AddFactory {
                        name: "f2".to_string(),
                        template: FactoryTemplate::Empty,
                    },
                })
                .unwrap();
            runtime
                .state()
                .read_project(project)
                .unwrap()
                .factories()
                .nth(1)
                .unwrap()
                .0
        };
        let runtime = Arc::new(runtime);
        let jobs = Arc::new(SolveJobs::<SolveResult>::default());
        // 记录同时进行的求解数峰值：串行实现下峰值只会是 1。
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let make_task = |jobs: Arc<SolveJobs<SolveResult>>, factory: FactoryId| {
            let runtime = runtime.clone();
            let running = running.clone();
            let peak = peak.clone();
            tokio::spawn(async move {
                jobs.run(
                    (project, factory),
                    task_fn(&runtime, project, factory),
                    move |_| {
                        let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(100));
                        running.fetch_sub(1, Ordering::SeqCst);
                        Ok(fake_result(project, factory, 1.0))
                    },
                )
                .await
                .unwrap()
            })
        };
        let (a, b) = tokio::join!(
            make_task(jobs.clone(), factory_a),
            make_task(jobs, factory_b)
        );
        assert_eq!(cost_of(&a.unwrap()), 1.0);
        assert_eq!(cost_of(&b.unwrap()), 1.0);
        assert!(
            peak.load(Ordering::SeqCst) >= 2,
            "不同工厂应并行求解，实测峰值 {}",
            peak.load(Ordering::SeqCst)
        );
    }

    /// 求解期间文档被改动 → 再算一轮，返回新鲜结果。
    #[tokio::test]
    async fn document_change_during_solve_triggers_another_round() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::default();
        let calls = Arc::new(AtomicUsize::new(0));

        let counter = calls.clone();
        let editor = runtime.clone();
        let result = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        // 第一轮：模拟求解期间用户改了文档。
                        let mut runtime = editor.lock().unwrap();
                        runtime
                            .dispatch(AppMessage::edit(
                                project,
                                factory,
                                ScopeAction::SetName {
                                    name: "edited".to_string(),
                                },
                            ))
                            .unwrap();
                        Ok(fake_result(project, factory, 1.0))
                    } else {
                        Ok(fake_result(project, factory, 2.0))
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "文档变更应触发第二轮");
        assert_eq!(cost_of(&result), 2.0, "应返回最新一轮的结果");
    }

    /// 失控求解不能把调用方钉死：超过等待上限返回可重试错误。
    #[tokio::test]
    async fn long_solves_time_out_with_a_retryable_error() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::<SolveResult>::default().with_timeout(Duration::from_millis(50));
        let result = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    std::thread::sleep(Duration::from_millis(300));
                    Ok(fake_result(project, factory, 1.0))
                },
            )
            .await;
        let error = result.expect_err("超时应报错");
        assert!(error.contains("超时"), "错误应说明超时：{error}");
    }

    #[tokio::test]
    async fn timed_out_worker_keeps_key_until_exit_and_observes_cancellation() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::<SolveResult>::default().with_timeout(Duration::from_millis(50));
        let (stopped_tx, stopped_rx) = tokio::sync::oneshot::channel();
        let stopped_tx = Arc::new(StdMutex::new(Some(stopped_tx)));
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(StdMutex::new(release_rx));
        let result = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    while metatorio_solver::control::check_cancelled().is_ok() {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "worker did not observe cancellation"
                        );
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let _ = stopped_tx.lock().unwrap().take().unwrap().send(());
                    // Simulate a non-preemptible phase still unwinding after cancellation.
                    let _ = release_rx.lock().unwrap().recv();
                    Ok(fake_result(project, factory, 1.0))
                },
            )
            .await;
        assert!(result.unwrap_err().contains("超时"));
        tokio::time::timeout(Duration::from_secs(2), stopped_rx)
            .await
            .unwrap()
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let retry = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok(fake_result(project, factory, 2.0))
                },
            )
            .await;
        assert!(retry.unwrap_err().contains("排队超时"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        release_tx.send(()).unwrap();
        let result = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| Ok(fake_result(project, factory, 2.0)),
            )
            .await
            .unwrap();
        assert_eq!(cost_of(&result), 2.0, "cancelled result must not be cached");
    }

    #[tokio::test]
    async fn aborted_caller_cancels_its_worker() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = Arc::new(SolveJobs::<SolveResult>::default());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let started_tx = Arc::new(StdMutex::new(Some(started_tx)));
        let (stopped_tx, stopped_rx) = tokio::sync::oneshot::channel();
        let stopped_tx = Arc::new(StdMutex::new(Some(stopped_tx)));
        let task = tokio::spawn(async move {
            jobs.run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    let _ = started_tx.lock().unwrap().take().unwrap().send(());
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    while metatorio_solver::control::check_cancelled().is_ok() {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "worker did not observe cancellation"
                        );
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let _ = stopped_tx.lock().unwrap().take().unwrap().send(());
                    Err("cancelled".to_string())
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(2), started_rx)
            .await
            .unwrap()
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(2), stopped_rx)
            .await
            .unwrap()
            .unwrap();
    }

    /// 失败不缓存：下一次请求必须重新尝试。
    #[tokio::test]
    async fn failures_are_not_cached() {
        let (runtime, project, factory) = demo_runtime();
        let runtime = Arc::new(runtime);
        let jobs = SolveJobs::default();
        let calls = Arc::new(AtomicUsize::new(0));

        let counter = calls.clone();
        let first = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Err("boom".to_string())
                },
            )
            .await;
        assert!(first.is_err());

        let counter = calls.clone();
        let second = jobs
            .run(
                (project, factory),
                task_fn(&runtime, project, factory),
                move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(fake_result(project, factory, 1.0))
                },
            )
            .await
            .unwrap();
        assert_eq!(cost_of(&second), 1.0);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
