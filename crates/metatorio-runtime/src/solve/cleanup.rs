//! Solve and certify deletion against one immutable snapshot. The reducer
//! receives real rates and a separate list of protected zero-load IDs.

use super::{Runtime, RuntimeError, check_solve_cancelled};
use crate::FactorySnapshot;
use metatorio_factorio_engine::{Usage, usage};
use metatorio_factorio_project::{
    DispatchResult,
    message::{CleanupAction, RuntimeCommand},
};

pub struct PreparedCleanup {
    snapshot: FactorySnapshot,
    action: CleanupAction,
    usage: Usage,
}

impl FactorySnapshot {
    /// Run off the state lock. Sorting never removes anything and needs no
    /// additional verification. Preserve the document's actual source mode.
    pub fn prepare_cleanup(self, action: CleanupAction) -> Result<PreparedCleanup, RuntimeError> {
        check_solve_cancelled()?;
        let removing = action != CleanupAction::SortBySolutionRate;
        let usage = usage(
            &self.factory_inputs(),
            &self.edit_sessions().factory,
            removing,
        )?;
        Ok(PreparedCleanup {
            snapshot: self,
            action,
            usage,
        })
    }
}

impl PreparedCleanup {
    /// Check the exact target and its project inputs again under the editor lock.
    pub fn apply(
        self,
        runtime: &mut Runtime,
    ) -> Result<(DispatchResult, Option<usize>), RuntimeError> {
        check_solve_cancelled()?;
        if !self.snapshot.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "清理期间工厂、项目或游戏数据已变化，已放弃清理",
            ));
        }
        let count = (!self.usage.witnesses.is_empty()).then_some(self.usage.witnesses.len());
        let (inputs, target) = self.snapshot.inputs();
        let project = inputs.project;
        let mut written = runtime.state.apply_cleanup_retaining(
            project,
            target,
            self.action,
            &self.usage.rates,
            &self.usage.witnesses,
            Some(&inputs.store),
        )?;
        // A protected witness may be the only idle column. Report it without
        // creating a spurious history entry or modifying the document.
        if count.is_some() && !written.changed {
            written
                .commands
                .push(RuntimeCommand::Recompute { project, target });
        }
        Ok((written, count))
    }
}
