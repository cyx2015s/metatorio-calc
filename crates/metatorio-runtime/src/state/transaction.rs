//! A command owns an isolated CoW branch of the live World. Only recording a
//! successful edit can publish that branch, the reserved file IDs and notices.
use super::*;
use history::{Delta, Effect};

pub(super) struct Edit<'a> {
    pub(super) state: &'a mut RuntimeState,
    pub(super) world: DocumentWorld,
    pub(super) ids: ids::IdSpace,
    pub(super) rev: u64,
    pub(super) focus: Option<HistoryFocus>,
    pub(super) row: Option<row::Address>,
    pub(super) notices: Vec<(ProjectId, Vec<crate::Diagnostic>)>,
    pub(super) closed: Option<ProjectId>,
    pub(super) settings_changed: Option<ProjectId>,
}

impl RuntimeState {
    pub(super) fn transaction(&mut self) -> Edit<'_> {
        Edit {
            world: self.world.clone(),
            ids: self.session.ids.clone(),
            rev: self
                .session
                .revision
                .checked_add(1)
                .expect("session revision exhausted"),
            focus: None,
            row: None,
            notices: Vec::new(),
            closed: None,
            settings_changed: None,
            state: self,
        }
    }
}

impl<'a> Edit<'a> {
    pub(super) fn record(
        self,
        label: &'static str,
        project: Option<ProjectId>,
    ) -> &'a mut RuntimeState {
        // Only value edits within a single row can emit a delta. Structural
        // and settings edits already require a complete boundary projection.
        let delta = self.row.map_or(Delta::Full, Delta::Row);
        self.publish(
            label,
            delta,
            project.map_or(Effect::Workspace, Effect::Edit),
        )
    }

    pub(super) fn publish(
        self,
        label: &'static str,
        delta: Delta,
        effect: Effect,
    ) -> &'a mut RuntimeState {
        let state = self.state;
        let clean_closed = self
            .closed
            .filter(|id| !state.session.dirty_projects.remove(id));
        state.history.record(
            &self.world,
            self.rev,
            history::Entry {
                label,
                delta,
                effect,
                focus: self.focus,
            },
            clean_closed,
        );
        state.world = self.world;
        state.session.ids = self.ids;
        state.session.revision = self.rev;
        state.session.import_notices.extend(self.notices);
        state
    }
}
