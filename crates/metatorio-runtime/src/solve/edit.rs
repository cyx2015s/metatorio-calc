//! Optimistic edits using a session, published revision and game generation.
//! These are concurrency checks, not authentication or permissions.
use super::{Runtime, WorkspaceId};
use metatorio_factorio_model::{Diagnostic, ProjectId};
use metatorio_factorio_project::{AppMessage, DispatchResult};
use schemars::JsonSchema;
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
pub(super) struct Session(u64);

impl Default for Session {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("runtime instance exhausted"),
        )
    }
}

metatorio_json::json_record! {
    /// Capture this with the values shown to the user, before any async work.
    /// Submit the original guard unchanged, even if a newer snapshot arrived.
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Debug, PartialEq, Eq, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    pub struct EditGuard {
        pub session: String,
        pub project: ProjectId,
        pub revision: u64,
        pub context_generation: u64,
    }
}

impl WorkspaceId {
    /// The same opaque identity used in document sync, guards and events.
    /// Generate it from the captured workspace, even after a replacement.
    pub fn wire_session(self) -> String {
        static PROCESS: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(0u8));
        let WorkspaceId { host, world } = self;
        format!("{:016x}-{host}-{world}", *PROCESS)
    }
}

impl Runtime {
    // Replacing a workspace keeps the same host session and its
    // installed stores. Both lifetimes must match for an asynchronous edit.
    /// Local lifetime of the host and its document. Neither a project ID
    /// nor a revision alone identifies the workspace of an asynchronous job.
    pub fn workspace_id(&self) -> WorkspaceId {
        WorkspaceId {
            host: self.session.0,
            world: self.state.document_instance(),
        }
    }

    /// Undo and redo depend on the entire history, including changes in other
    /// projects. The last project may already be gone.
    pub fn check_history_cursor(&self, session: &str, revision: u64) -> Result<(), Diagnostic> {
        if self.state.revision() != revision || self.workspace_id().wire_session() != session {
            return Err(Diagnostic::new(
                "stale-edit",
                "撤销或重做记录已更改，请核对最新记录后重试",
            ));
        }
        Ok(())
    }

    /// All guards refer to committed versions in this runtime.
    pub fn edit_guard(
        &self,
        project: ProjectId,
    ) -> Result<EditGuard, metatorio_factorio_model::RuntimeError> {
        let binding = self.state.project_context(project)?;
        Ok(EditGuard {
            session: self.workspace_id().wire_session(),
            project,
            revision: self.state.revision(),
            context_generation: self.edit_generation(binding),
        })
    }

    pub fn check_edit(&self, expected: &EditGuard, message: &AppMessage) -> Result<(), Diagnostic> {
        if self.workspace_id().wire_session() != expected.session
            || self
                .state
                .project_context(expected.project)
                .map(|binding| self.edit_generation(binding))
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
