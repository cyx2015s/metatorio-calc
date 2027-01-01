//! IDs are local to one host. The ID is reserved while a worker runs or
//! its result is available for a continuation. Never invoke user code
//! (including the last drop of a payload) while holding the registry lock.
use super::CancellationToken;
use std::{
    any::Any,
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};

type Payload = Arc<dyn Any + Send + Sync>;
const DUPLICATE: &str = "任务标识重复";
const CANCELLED: &str = "任务已取消";

#[derive(Default)]
struct State {
    active: HashMap<String, CancellationToken>,
    retained: VecDeque<(String, Payload)>,
}

impl State {
    fn release(&mut self, index: usize) -> Payload {
        let (id, value) = self.retained.remove(index).expect("located result");
        // A reader of this very result cannot publish a fresh continuation
        // after explicit release or eviction.
        if let Some(reader) = self.active.get(&id) {
            reader.cancel();
        }
        value
    }
}

/// A single cancellation namespace shared by interactive tools. Keeping a
/// result blocks unrelated re-use of its ID, but not a typed continuation.
#[derive(Default, Clone)]
pub struct Tasks(Arc<Mutex<State>>);

#[must_use]
pub struct Running<'a> {
    tasks: &'a Tasks,
    id: &'a str,
    token: CancellationToken,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.token.cancel();
        if let Ok(mut state) = self.tasks.0.lock() {
            state.active.remove(self.id);
        }
    }
}

impl Tasks {
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    fn lock(&self) -> Result<MutexGuard<'_, State>, String> {
        self.0.lock().map_err(|_| "任务锁已损坏".into())
    }

    /// Completed, retained results are idle until a page reader resumes.
    pub fn is_idle(&self) -> Result<bool, String> {
        Ok(self.lock()?.active.is_empty())
    }

    pub fn begin<'a>(&'a self, id: &'a str) -> Result<Running<'a>, String> {
        self.acquire::<()>(id, false).map(|(job, _)| job)
    }

    /// Atomically reserve a page request and pin the retained result, if any.
    /// A new request may use an unreserved ID. A retained result of another
    /// type is a collision, never an empty slot.
    pub fn resume<'a, T: Any + Send + Sync>(
        &'a self,
        id: &'a str,
    ) -> Result<(Running<'a>, Option<Arc<T>>), String> {
        self.acquire(id, true)
    }

    fn acquire<'a, T: Any + Send + Sync>(
        &'a self,
        id: &'a str,
        resume: bool,
    ) -> Result<(Running<'a>, Option<Arc<T>>), String> {
        if id.is_empty() || id.len() > 128 {
            return Err("无效的任务标识".into());
        }
        let mut state = self.lock()?;
        if state.active.contains_key(id) {
            return Err(DUPLICATE.into());
        }
        let saved = match state.retained.iter().find(|(key, _)| key == id) {
            Some((_, value)) if resume => {
                Some(value.clone().downcast::<T>().map_err(|_| DUPLICATE)?)
            }
            Some(_) => return Err(DUPLICATE.into()),
            None => None,
        };
        let token = CancellationToken::default();
        state.active.insert(id.into(), token.clone());
        Ok((
            Running {
                tasks: self,
                id,
                token,
            },
            saved,
        ))
    }

    /// Borrow the pinned data without consuming a one-shot result.
    pub fn get<T: Any + Send + Sync>(&self, id: &str) -> Result<Option<Arc<T>>, String> {
        let state = self.lock()?;
        Ok(state
            .retained
            .iter()
            .find(|(key, _)| key == id)
            .and_then(|(_, value)| value.clone().downcast().ok()))
    }

    /// Cancel an active job and release any pages with this ID. The ID
    /// stays reserved until the guard drops, even if the plugin ignores
    /// its cancellation token.
    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let mut state = self.lock()?;
        if let Some(token) = state.active.get(id) {
            token.cancel();
        }
        let retired = state
            .retained
            .iter()
            .position(|(key, _)| key == id)
            .map(|i| state.release(i));
        drop(state);
        drop(retired);
        Ok(())
    }
}

impl Running<'_> {
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    pub fn check(&self) -> Result<(), String> {
        if self.token.is_cancelled() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }

    /// Claim the result reserved by [Tasks::resume] after validating its
    /// contents. Dropping the guard without consuming permits another read.
    /// Cancellation or eviction invalidates the guard before ID reuse.
    pub fn consume(self) -> Result<(), String> {
        let mut state = self.tasks.lock()?;
        self.check()?;
        let i = state
            .retained
            .iter()
            .position(|(id, _)| id == self.id)
            .ok_or("任务没有保留结果")?;
        let retired = state.release(i);
        drop(state);
        drop(retired);
        Ok(())
    }

    /// Results of different types have independent FIFO limits. Callers
    /// choose their own limit and retain only successful first pages.
    pub fn retain<T: Any + Send + Sync>(&self, value: Arc<T>, limit: usize) -> Result<(), String> {
        if limit == 0 {
            return Err("保留的任务数量必须大于零".into());
        }
        let mut state = self.tasks.lock()?;
        self.check()?;
        if state.retained.iter().any(|(key, _)| key == self.id) {
            return Err(DUPLICATE.into());
        }
        let mut retired = Vec::new();
        while state.retained.iter().filter(|(_, v)| v.is::<T>()).count() >= limit {
            let i = state
                .retained
                .iter()
                .position(|(_, v)| v.is::<T>())
                .unwrap();
            retired.push(state.release(i));
        }
        state.retained.push_back((self.id.into(), value));
        drop(state);
        drop(retired);
        Ok(())
    }

    /// A cancelled call has no result, even if its worker finishes normally.
    pub async fn compute<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<T, String> {
        let token = self.token.clone();
        let result = tokio::task::spawn_blocking(move || {
            if token.is_cancelled() {
                None
            } else {
                Some(token.scope(work))
            }
        })
        .await
        .map_err(|e| format!("后台线程异常：{e}"))?;
        self.check()?;
        result.ok_or(CANCELLED)?.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
