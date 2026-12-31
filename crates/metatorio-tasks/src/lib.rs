//! 同步调用树共享协作取消信号。可选的宿主功能负责异步任务和结果保留。
//!
//! 作用域刻意限定在线程局部存储：派生的新线程必须自行安装克隆后的令牌。
//! 函数返回或 panic 时自动恢复原作用域。
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(feature = "host")]
mod group;
#[cfg(feature = "host")]
pub use group::{Running, Tasks};

thread_local! {
    static CURRENT: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Cancellation {
    requested: AtomicBool,
    #[cfg(feature = "host")]
    wake: tokio::sync::Notify,
}

#[derive(Clone, Default)]
pub struct CancellationToken(Arc<Cancellation>);

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.requested.store(true, Ordering::Release);
        #[cfg(feature = "host")]
        self.0.wake.notify_waiters();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.requested.load(Ordering::Acquire)
    }

    /// Wake a queued host operation as well as any cooperative workers.
    #[cfg(feature = "host")]
    pub async fn cancelled(&self) {
        // notify_waiters covers notifications after creation, before first poll.
        let notified = self.0.wake.notified();
        if !self.is_cancelled() {
            notified.await;
        }
    }

    pub fn scope<T>(&self, compute: impl FnOnce() -> T) -> T {
        struct Restore(Option<CancellationToken>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.with(|slot| {
                    slot.replace(self.0.take());
                });
            }
        }
        let _restore = Restore(CURRENT.with(|slot| slot.replace(Some(self.clone()))));
        compute()
    }
}

/// Capture the calling thread's cancellation handle before dispatching
/// parallel work. Worker threads do not inherit the thread-local scope.
pub fn current_token() -> Option<CancellationToken> {
    CURRENT.with(|slot| slot.borrow().clone())
}

/// An interrupted call has not produced a final result.
pub fn check_cancelled() -> Result<(), String> {
    if CURRENT.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }) {
        Err("task cancelled; no terminal status established".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_scopes_restore_after_return_and_panic() {
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        cancelled.scope(|| {
            assert!(check_cancelled().is_err());
            CancellationToken::default().scope(|| assert!(check_cancelled().is_ok()));
            assert!(check_cancelled().is_err());
            let _ =
                std::panic::catch_unwind(|| CancellationToken::default().scope(|| panic!("test")));
            assert!(check_cancelled().is_err());
        });
        assert!(check_cancelled().is_ok());
    }
}
