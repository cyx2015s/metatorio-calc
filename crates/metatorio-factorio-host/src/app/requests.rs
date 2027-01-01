//! Idempotency shared by MCP dispatch and background plan submission.
//! A request waiting on a particular attempt must learn how *that* attempt
//! ended, even if another caller reused the key before the waiter resumed.
use crate::host::{FactorioHost, WorkspaceId};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

// A replay can contain an entire solve. Share it between the FIFO and any
// waiters, copying the wire value only after releasing the cache mutex.
type Receipt = Arc<(Value, bool)>;

/// Keys are shared across tools. A stale retry must not perform an edit
/// on a new document, nor can one tool return another tool's wire reply.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestKind {
    Dispatch,
    AutoPlan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct RequestSource {
    pub workspace: WorkspaceId,
    pub kind: RequestKind,
}

struct Entry<T> {
    source: RequestSource,
    value: T,
}

#[derive(Default)]
struct Entries {
    pending: HashMap<String, Entry<watch::Sender<Option<Receipt>>>>,
    ready: HashMap<String, Entry<Receipt>>,
    completed: VecDeque<String>,
}

#[derive(Default)]
pub(crate) struct DispatchCache(Mutex<Entries>);

enum Reservation {
    Ready(Receipt),
    Wait(watch::Receiver<Option<Receipt>>),
    Proceed,
    Conflict,
    Unavailable,
}

impl DispatchCache {
    const CAPACITY: usize = 256;

    fn reserve_for(&self, key: &str, source: RequestSource) -> Reservation {
        let Ok(mut cache) = self.0.lock() else {
            return Reservation::Unavailable;
        };
        if let Some(reply) = cache.ready.get(key) {
            return if reply.source == source {
                Reservation::Ready(reply.value.clone())
            } else {
                Reservation::Conflict
            };
        }
        if let Some(attempt) = cache.pending.get(key) {
            return if attempt.source == source {
                // Subscribe while we still know which attempt owns the key.
                Reservation::Wait(attempt.value.subscribe())
            } else {
                Reservation::Conflict
            };
        }
        let (value, _) = watch::channel(None);
        cache
            .pending
            .insert(key.to_owned(), Entry { source, value });
        Reservation::Proceed
    }

    fn complete(&self, key: &str, payload: Value, is_error: bool) {
        let reply = Arc::new((payload, is_error));
        let (attempt, evicted) = {
            let Ok(mut cache) = self.0.lock() else { return };
            let Some((key, attempt)) = cache.pending.remove_entry(key) else {
                return;
            };
            cache.ready.insert(
                key.clone(),
                Entry {
                    source: attempt.source,
                    value: reply.clone(),
                },
            );
            cache.completed.push_back(key);
            // Only completed requests count towards the bound. A long-running
            // operation gets the same replay window as a fast one.
            let evicted = if cache.completed.len() > Self::CAPACITY {
                let oldest = cache.completed.pop_front().expect("nonempty FIFO");
                cache.ready.remove(&oldest)
            } else {
                None
            };
            (attempt.value, evicted)
        };
        // No wakeups or potentially expensive payload drops under the lock.
        let _ = attempt.send(Some(reply));
        drop(evicted);
    }

    fn release(&self, key: &str) {
        let abandoned = self
            .0
            .lock()
            .ok()
            .and_then(|mut cache| cache.pending.remove(key));
        // Dropping without sending tells subscribers they can try again.
        drop(abandoned);
    }
}

pub(crate) enum Claimed {
    Replay(Value, bool),
    Own(RequestClaim),
    Busy,
    Conflict,
    Unavailable,
}

/// Only the owner may settle an attempt. The caller decides whether an error
/// represents a committed write (finish) or a rejected request (drop).
pub(crate) struct RequestClaim {
    host: Arc<dyn FactorioHost>,
    key: Option<String>,
}

impl RequestClaim {
    pub(crate) fn finish(&mut self, payload: Value, is_error: bool) {
        if let Some(key) = self.key.take() {
            self.host
                .state()
                .dispatch_cache
                .complete(&key, payload, is_error);
        }
    }
}

impl Drop for RequestClaim {
    fn drop(&mut self) {
        if let Some(key) = &self.key {
            self.host.state().dispatch_cache.release(key);
        }
    }
}

// A final, unseen value still wins if the sender has already closed.
// No value means the previous owner abandoned this exact attempt.
async fn settled(mut attempt: watch::Receiver<Option<Receipt>>) -> Option<Receipt> {
    attempt.changed().await.ok()?;
    attempt.borrow().clone()
}

pub(crate) async fn claim_request_id(
    host: &Arc<dyn FactorioHost>,
    request_id: &str,
    source: RequestSource,
) -> Claimed {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let reply = match host.state().dispatch_cache.reserve_for(request_id, source) {
            Reservation::Conflict => return Claimed::Conflict,
            Reservation::Unavailable => return Claimed::Unavailable,
            Reservation::Ready(reply) => reply,
            Reservation::Proceed => {
                return Claimed::Own(RequestClaim {
                    host: host.clone(),
                    key: Some(request_id.to_owned()),
                });
            }
            Reservation::Wait(attempt) => {
                // Switching owners does not restart the original timeout.
                if Instant::now() >= deadline {
                    return Claimed::Busy;
                }
                match timeout_at(deadline, settled(attempt)).await {
                    Ok(Some(reply)) => reply,
                    Ok(None) => continue,
                    Err(_) => return Claimed::Busy,
                }
            }
        };
        let (payload, is_error) = Arc::unwrap_or_clone(reply);
        return Claimed::Replay(payload, is_error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    impl DispatchCache {
        fn reserve(&self, key: &str) -> Reservation {
            static SOURCE: std::sync::LazyLock<RequestSource> =
                std::sync::LazyLock::new(|| RequestSource {
                    workspace: metatorio_runtime::Runtime::new().workspace_id(),
                    kind: RequestKind::Dispatch,
                });
            self.reserve_for(key, *SOURCE)
        }

        fn get(&self, key: &str) -> Option<(Value, bool)> {
            let reply = self.0.lock().unwrap().ready.get(key)?.value.clone();
            Some(Arc::unwrap_or_clone(reply))
        }

        fn start(&self, key: &str) {
            assert!(matches!(self.reserve(key), Reservation::Proceed));
        }
    }

    // Poll exactly once after forcing the interleaving; no timers or racing tasks.
    fn poll(attempt: watch::Receiver<Option<Receipt>>) -> Option<Receipt> {
        let mut cx = Context::from_waker(Waker::noop());
        match std::pin::pin!(settled(attempt)).as_mut().poll(&mut cx) {
            Poll::Ready(result) => result,
            Poll::Pending => panic!("waiter lost the completion of its original owner"),
        }
    }

    /// 幂等缓存：同一 request_id 回放上次载荷、失败释放占位、超容量淘汰最早的。
    #[test]
    fn dispatch_cache_replays_and_evicts() {
        let cache = DispatchCache::default();
        assert!(cache.get("a").is_none());
        // 第一个请求拿到处理权，第二个同 id 只能等——并发去重的关键。
        assert!(matches!(cache.reserve("a"), Reservation::Proceed));
        assert!(matches!(cache.reserve("a"), Reservation::Wait(_)));
        cache.complete("a", serde_json::json!({ "revision": 1 }), false);
        let (payload, is_error) = cache.get("a").expect("应命中");
        assert_eq!(payload["revision"], 1);
        assert!(!is_error);

        // 失败/取消：撤掉占位、不记录结果，同 id 可以再来一次。
        assert!(matches!(cache.reserve("b"), Reservation::Proceed));
        cache.release("b");
        assert!(cache.get("b").is_none(), "失败不记录结果");
        assert!(
            matches!(cache.reserve("b"), Reservation::Proceed),
            "释放后应能重新处理"
        );

        for index in 0..DispatchCache::CAPACITY {
            let key = format!("k{index}");
            cache.reserve(&key);
            cache.complete(&key, serde_json::json!({}), false);
        }
        assert!(cache.get("a").is_none(), "最早的条目应被淘汰");
    }

    #[test]
    fn a_different_caller_never_subscribes_to_a_matching_number() {
        let cache = DispatchCache::default();
        let source = RequestSource {
            workspace: metatorio_runtime::Runtime::new().workspace_id(),
            kind: RequestKind::Dispatch,
        };
        let tool = RequestSource {
            kind: RequestKind::AutoPlan,
            ..source
        };
        let replacement = RequestSource {
            workspace: metatorio_runtime::Runtime::new().workspace_id(),
            ..source
        };
        assert!(matches!(
            cache.reserve_for("x", source),
            Reservation::Proceed
        ));
        for other in [tool, replacement] {
            assert!(matches!(
                cache.reserve_for("x", other),
                Reservation::Conflict
            ));
        }
        cache.complete("x", Value::Null, false);
        for other in [tool, replacement] {
            assert!(matches!(
                cache.reserve_for("x", other),
                Reservation::Conflict
            ));
        }
        assert!(matches!(
            cache.reserve_for("x", source),
            Reservation::Ready(_)
        ));
    }

    #[test]
    fn in_flight_requests_cannot_evict_a_new_receipt() {
        let cache = DispatchCache::default();
        cache.start("first");
        for i in 0..DispatchCache::CAPACITY {
            cache.start(&format!("slow-{i}"));
        }
        cache.complete("first", Value::Null, false);
        assert!(matches!(cache.reserve("first"), Reservation::Ready(_)));
        assert!(matches!(cache.reserve("slow-0"), Reservation::Wait(_)));
    }

    #[test]
    fn fifo_is_ordered_by_completion_not_registration() {
        let cache = DispatchCache::default();
        cache.start("long");
        for i in 0..DispatchCache::CAPACITY - 1 {
            let key = format!("fast-{i}");
            cache.start(&key);
            cache.complete(&key, Value::Null, false);
        }
        cache.complete("long", Value::Null, false);
        cache.start("last");
        cache.complete("last", Value::Null, false);
        assert!(cache.get("fast-0").is_none());
        assert!(cache.get("fast-1").is_some());
        assert!(cache.get("long").is_some());
    }

    #[test]
    fn released_and_reclaimed_before_waiter_first_poll() {
        let cache = DispatchCache::default();
        cache.start("same");
        let Reservation::Wait(first) = cache.reserve("same") else {
            panic!()
        };
        cache.release("same");
        cache.start("same");
        // The new owner is still running. Waiting on the old notification
        // after it was delivered would block until the entire 120s deadline.
        assert!(poll(first).is_none());
        let Reservation::Wait(second) = cache.reserve("same") else {
            panic!()
        };
        cache.complete("same", Value::from(2), false);
        assert_eq!(*poll(second).unwrap(), (Value::from(2), false));
    }

    #[test]
    fn completion_and_abandonment_wake_waiters_outside_the_cache_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::Wake;

        #[derive(Default)]
        struct Probe {
            cache: DispatchCache,
            unlocked: AtomicBool,
        }
        impl Wake for Probe {
            fn wake(self: Arc<Self>) {
                self.unlocked
                    .store(self.cache.0.try_lock().is_ok(), Ordering::Relaxed);
            }
        }

        for completed in [true, false] {
            let probe = Arc::new(Probe::default());
            let cache = &probe.cache;
            cache.start("same");
            let Reservation::Wait(attempt) = cache.reserve("same") else {
                panic!()
            };
            let mut pending = std::pin::pin!(settled(attempt));
            let waker = Waker::from(probe.clone());
            assert!(
                pending
                    .as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            if completed {
                cache.complete("same", Value::Null, false);
            } else {
                cache.release("same");
            }
            assert!(probe.unlocked.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn delayed_waiter_receives_its_own_committed_failure_after_eviction() {
        let cache = DispatchCache::default();
        cache.start("same");
        let Reservation::Wait(first) = cache.reserve("same") else {
            panic!()
        };
        cache.complete("same", Value::from(1), true);
        for i in 0..DispatchCache::CAPACITY {
            let key = format!("later-{i}");
            cache.start(&key);
            cache.complete(&key, Value::Null, false);
        }
        cache.start("same");
        cache.complete("same", Value::from(2), false);
        assert_eq!(*poll(first).unwrap(), (Value::from(1), true));
        assert_eq!(cache.get("same"), Some((Value::from(2), false)));
    }
}
