//! Optimistic edits using a session, published revision and game generation.
//! These are concurrency checks, not authentication or permissions.
use super::Runtime;
use crate::{AppMessage, Diagnostic, DispatchResult, ProjectId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    hash::{BuildHasher, RandomState},
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Distinguish different runtimes even in release builds. A process nonce
/// also keeps a reconnected editor from reusing handles across restarts.
#[derive(Debug)]
pub(super) struct Session(pub(super) String);

impl Default for Session {
    fn default() -> Self {
        static PROCESS: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(0u8));
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(format!("{:016x}-{number}", *PROCESS))
    }
}

/// Capture this with the values shown to the user, before any async work.
/// Submit the original guard unchanged, even if a newer snapshot arrived.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditGuard {
    pub session: String,
    pub project: ProjectId,
    pub revision: u64,
    pub context_generation: u64,
}

impl Runtime {
    /// Raw, uncommitted documents remain readable. An empty session keeps
    /// their drafts invalid even if the caller restores the original bytes.
    pub fn edit_guard(&self, project: ProjectId) -> Result<EditGuard, crate::RuntimeError> {
        let document = self.state.project(project)?;
        Ok(EditGuard {
            session: if self.state.project_is_published(document) {
                self.session.0.clone()
            } else {
                String::new()
            },
            project,
            revision: self.state.revision,
            context_generation: self.edit_generation(document),
        })
    }

    pub fn check_edit(&self, expected: &EditGuard, message: &AppMessage) -> Result<(), Diagnostic> {
        if self.session.0 != expected.session
            || self
                .state
                .project(expected.project)
                .map(|document| self.edit_generation(document))
                .ok()
                != Some(expected.context_generation)
        {
            return Err(Diagnostic::new(
                "stale-edit",
                "当前会话或游戏数据已更换，请重新打开编辑器",
            ));
        }
        self.state
            .check_generation(expected.project, expected.revision, message)
    }

    /// Validate and reduce without releasing the write borrow. No history,
    /// effects or cache invalidation when an old editor tries to commit.
    pub fn dispatch_checked(
        &mut self,
        expected: &EditGuard,
        message: AppMessage,
    ) -> Result<DispatchResult, Diagnostic> {
        self.check_edit(expected, &message)?;
        if let AppMessage::DisableIncompatible {
            project,
            target,
            mechanics,
        } = &message
        {
            let store = self.context_arc(*project)?;
            return self
                .state
                .disable_incompatible(&store, *project, *target, mechanics)
                .map_err(Into::into);
        }
        self.dispatch(message).map_err(Into::into)
    }
}
