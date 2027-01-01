//! Serialized work per address. Readers recheck their input version before
//! publishing. A user-requested write runs once against its original capture.
use metatorio_tasks::CancellationToken;
use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// A waiter and a running worker each keep the same key alive. Retiring
/// a cached result or dropping the caller cannot split a busy key in two.
pub struct KeyLocks<K, T = ()> {
    slots: Mutex<HashMap<K, Weak<AsyncMutex<T>>>>,
}

impl<K, T> Default for KeyLocks<K, T> {
    fn default() -> Self {
        Self {
            slots: Mutex::default(),
        }
    }
}

impl<K: Eq + Hash, T: Default> KeyLocks<K, T> {
    pub async fn lock(&self, key: K) -> OwnedMutexGuard<T> {
        let queue = {
            let mut slots = self.slots.lock().unwrap();
            if let Some(queue) = slots.get(&key).and_then(Weak::upgrade) {
                queue
            } else {
                slots.retain(|_, queue| queue.strong_count() != 0);
                let queue = Arc::new(AsyncMutex::new(T::default()));
                slots.insert(key, Arc::downgrade(&queue));
                queue
            }
        };
        queue.lock_owned().await
    }
}

/// The input can own a frozen document. Only its version and the worker's
/// output enter the cache. Versions must cover the lifetime of the source.
pub struct Snapshot<T, V> {
    pub input: T,
    pub version: V,
}

const MAX_ROUNDS: usize = 3;
const RECENT_RESULTS: usize = 8;
type Cached<V, R> = Option<(V, R)>;
type Recent<K, V, R> = VecDeque<(K, Arc<AsyncMutex<Cached<V, R>>>)>;

/// Use one scheduler per computation. Different keys run concurrently.
pub struct Jobs<K, V, R> {
    keys: KeyLocks<K, Cached<V, R>>,
    recent: Mutex<Recent<K, V, R>>,
    timeout: Duration,
}

impl<K, V, R> Jobs<K, V, R> {
    pub fn new(timeout: Duration) -> Self {
        Self {
            keys: KeyLocks::default(),
            recent: Mutex::default(),
            timeout,
        }
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }
}

impl<K: Clone + Eq + Hash, V: Send + 'static, R: Send + 'static> Jobs<K, V, R> {
    /// Whether a validated result was retained. A new read must still
    /// check the version, including when this returns true.
    pub fn has_result(&self, key: &K) -> bool {
        self.recent
            .lock()
            .unwrap()
            .iter()
            .any(|(old, _)| old == key)
    }

    fn remember(&self, key: K, slot: OwnedMutexGuard<Cached<V, R>>) {
        let retired = {
            let mut recent = self.recent.lock().unwrap();
            let prior = if let Some(i) = recent.iter().position(|(old, _)| *old == key) {
                recent.remove(i)
            } else if recent.len() == RECENT_RESULTS {
                recent.pop_front()
            } else {
                None
            };
            recent.push_back((key, OwnedMutexGuard::mutex(&slot).clone()));
            prior
        };
        // Never destroy a result under the recency lock.
        drop(slot);
        drop(retired);
    }

    async fn reserve(&self, key: K) -> Result<OwnedMutexGuard<Cached<V, R>>, String> {
        tokio::time::timeout(self.timeout, self.keys.lock(key))
            .await
            .map_err(|_| "任务排队超时，同一对象的前次任务尚未退出，请稍后重试".to_owned())
    }

    async fn work<T: Send + 'static>(
        &self,
        slot: OwnedMutexGuard<Cached<V, R>>,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> Result<(OwnedMutexGuard<Cached<V, R>>, T), String> {
        struct CancelOnDrop(CancellationToken);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let token = CancellationToken::default();
        let _cancel = CancelOnDrop(token.clone());
        // A blocking worker may outlive a timeout or an aborted caller.
        // Transfer the guard to the worker until it actually returns.
        let handle = tokio::task::spawn_blocking(move || (slot, token.scope(task)));
        tokio::time::timeout(self.timeout, handle)
            .await
            .map_err(|_| format!("任务超时（{:?}），已请求取消，请稍后重试", self.timeout))?
            .map_err(|error| format!("后台任务异常：{error}"))
    }

    /// Execute exactly once, without reading or populating the cache.
    pub async fn run_once<T: Send + 'static, E: From<String> + Send + 'static>(
        &self,
        key: K,
        task: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        let slot = self.reserve(key).await?;
        let (_, result) = self.work(slot, task).await?;
        result
    }

    /// Capture only after getting the key. Return the latest validated
    /// capture with the answer, even if newer display data shared a version.
    pub async fn read<T: Send + 'static, E: From<String> + Send + 'static>(
        &self,
        key: K,
        mut capture: impl FnMut() -> Result<Snapshot<T, V>, E> + Send,
        compute: impl Fn(T) -> Result<R, E> + Send + Sync + 'static,
    ) -> Result<(R, T), E>
    where
        V: Eq,
        R: Clone,
    {
        let mut slot = self.reserve(key.clone()).await?;
        let compute = Arc::new(compute);
        let mut current = capture()?;
        for _ in 0..MAX_ROUNDS {
            if let Some((version, result)) = &*slot
                && version == &current.version
            {
                let result = result.clone();
                self.remember(key, slot);
                return Ok((result, current.input));
            }
            let task = compute.clone();
            let Snapshot { input, version } = current;
            let (returned, result) = self.work(slot, move || task(input)).await?;
            slot = returned;
            let result = result?;
            current = capture()?;
            if version == current.version {
                let previous = slot.replace((version, result.clone()));
                self.remember(key, slot);
                drop(previous);
                return Ok((result, current.input));
            }
        }
        Err("计算期间输入持续变化，已丢弃过期结果，请重试"
            .to_owned()
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn snapshot(input: usize) -> Result<Snapshot<usize, usize>, String> {
        Ok(Snapshot {
            input,
            version: input,
        })
    }

    #[tokio::test]
    async fn readers_share_the_current_result_but_never_an_error_or_a_write() {
        let jobs = Jobs::new(Duration::from_secs(10));
        let version = Arc::new(AtomicUsize::new(1));
        let capture = || snapshot(version.load(Ordering::SeqCst));
        assert!(
            jobs.read(0, capture, |_| Err("offline".into()))
                .await
                .is_err()
        );
        let worker = version.clone();
        let first = jobs.read(0, capture, move |input| {
            worker.store(2, Ordering::SeqCst);
            Ok(input * 2)
        });
        let second = jobs.read(0, capture, |_| panic!("duplicate work"));
        let (a, b) = tokio::join!(biased; first, second);
        assert_eq!(a.unwrap(), (4, 2));
        assert_eq!(b.unwrap(), (4, 2));
        assert_eq!(jobs.run_once(0, || Ok::<_, String>(9)).await.unwrap(), 9);
        let hit = jobs.read(0, capture, |_| panic!("write evicted a valid read"));
        assert_eq!(hit.await.unwrap(), (4, 2));
    }

    #[tokio::test]
    async fn a_hit_retains_its_result_and_releases_the_lru_value() {
        let jobs = Jobs::new(Duration::from_secs(10));
        let mut values = Vec::new();
        for key in 0..RECENT_RESULTS {
            let (value, _) = jobs
                .read(key, || snapshot(key), |v| Ok(Arc::new(v)))
                .await
                .unwrap();
            values.push(Arc::downgrade(&value));
        }
        jobs.read(0, || snapshot(0), |_| panic!("cache miss"))
            .await
            .unwrap();
        jobs.read(RECENT_RESULTS, || snapshot(0), |v| Ok(Arc::new(v)))
            .await
            .unwrap();
        assert!(values[0].upgrade().is_some());
        assert!(values[1].upgrade().is_none());
        drop(jobs);
        assert!(values.iter().all(|v| v.upgrade().is_none()));
    }

    #[tokio::test]
    async fn cancellation_and_eviction_cannot_split_a_busy_key() {
        for abort in [true, false] {
            let timeout = if abort {
                Duration::from_secs(10)
            } else {
                Duration::from_millis(250)
            };
            let jobs = Arc::new(Jobs::new(timeout));
            let read = |key| jobs.read(key, || snapshot(1), Ok);
            read(0).await.unwrap();
            let (started, running) = tokio::sync::oneshot::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let worker = jobs.clone();
            let caller = tokio::spawn(async move {
                worker
                    .run_once(0, move || {
                        let _ = started.send(metatorio_tasks::current_token().unwrap());
                        wait.recv().map_err(|e| e.to_string())
                    })
                    .await
            });
            let token = running.await.unwrap();
            if abort {
                caller.abort();
                assert!(caller.await.unwrap_err().is_cancelled());
            } else {
                assert!(caller.await.unwrap().is_err());
            }
            assert!(token.is_cancelled());
            // The worker is still unwinding. Other keys can run and evict
            // its old result, but a new capture on this key must wait.
            for key in 1..=RECENT_RESULTS {
                read(key).await.unwrap();
            }
            let captures = AtomicUsize::new(0);
            let retry = jobs.read(
                0,
                || {
                    captures.fetch_add(1, Ordering::SeqCst);
                    snapshot(2)
                },
                Ok,
            );
            tokio::pin!(retry);
            tokio::select! {
                biased;
                _ = &mut retry => panic!("started before the previous worker exited"),
                _ = std::future::ready(()) => {}
            }
            assert_eq!(captures.load(Ordering::SeqCst), 0);
            release.send(()).unwrap();
            assert_eq!(retry.await.unwrap(), (2, 2));
        }
    }
}
