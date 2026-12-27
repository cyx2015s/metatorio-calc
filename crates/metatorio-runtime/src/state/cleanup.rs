//! The solver has already certified this selection against the frozen inputs.
//! Query the live order first. A no-op must not detach a document buffer,
//! drop the redo branch or request a save. Disabled rows and transports
//! remain part of the list, even if they have no production components.
use super::*;
use std::collections::HashSet;

struct Cleanup<'a> {
    action: CleanupAction,
    used: &'a HashMap<MechanicId, f64>,
    witnesses: HashSet<MechanicId>,
}

impl Cleanup<'_> {
    fn rate(&self, id: MechanicId) -> f64 {
        self.used.get(&id).copied().unwrap_or_default()
    }

    fn keep(&self, id: MechanicId) -> bool {
        // A small positive rate still carries a real physical dependency.
        self.rate(id) != 0.0 || self.witnesses.contains(&id)
    }

    fn compare(&self, a: MechanicId, b: MechanicId) -> std::cmp::Ordering {
        let (a, b) = (self.rate(a), self.rate(b));
        if a == b {
            std::cmp::Ordering::Equal
        } else {
            b.total_cmp(&a)
        }
    }

    fn changes(&self, mut ids: impl Iterator<Item = MechanicId>) -> bool {
        match self.action {
            CleanupAction::RemoveUnused | CleanupAction::RemoveUnsolvable => {
                ids.any(|id| !self.keep(id))
            }
            CleanupAction::SortBySolutionRate => {
                !ids.is_sorted_by(|a, b| self.compare(*a, *b).is_le())
            }
        }
    }
}

impl RuntimeState {
    pub(crate) fn apply_cleanup_retaining(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        action: CleanupAction,
        used: &HashMap<MechanicId, f64>,
        witnesses: &[MechanicId],
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let cleanup = Cleanup {
            action,
            used,
            witnesses: witnesses.iter().copied().collect(),
        };
        if !cleanup.changes(self.ordered_mechanic_ids(project, target)?) {
            return self.finish(Outcome::none());
        }
        let mut edit = self.transaction();
        edit.filter_rows(project, target, |entries| match action {
            CleanupAction::RemoveUnused | CleanupAction::RemoveUnsolvable => {
                entries.retain(|(_, id)| cleanup.keep(*id))
            }
            CleanupAction::SortBySolutionRate => entries.sort_by(|a, b| cleanup.compare(a.1, b.1)),
        })?;
        let mut outcome = Outcome::meta(project);
        let label = match target {
            AnalysisScope::Factory(id) => {
                outcome.factory = Some(id);
                "清理机制"
            }
            AnalysisScope::Universe(id) => {
                outcome.universe = Some(id);
                "清理宇宙机制"
            }
        };
        edit.commit_writeback(outcome, label, store)
    }
}
