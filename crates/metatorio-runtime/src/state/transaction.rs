//! A command owns an isolated CoW branch of the live World. Only recording a
//! successful edit can publish that branch, the reserved file IDs and notices.
use super::*;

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
            ids: self.ids.clone(),
            rev: self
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
    pub(super) fn record(mut self, label: &'static str) -> &'a mut RuntimeState {
        if self.world.finish_edit() {
            self.row = None;
        }
        self.publish(label)
    }

    // Components outside the file schema can publish a frame without
    // normalizing old file versions or invalidating numerical caches.
    pub(super) fn publish(self, label: &'static str) -> &'a mut RuntimeState {
        let state = self.state;
        state.views.advance(state.history.key(), self.rev);
        state
            .history
            .record(&self.world, self.row, self.focus, label, self.rev);
        state.world = self.world;
        state.ids = self.ids;
        state.revision = self.rev;
        if let Some(id) = self.closed {
            state.dirty_projects.remove(&id);
        }
        state.import_notices.extend(self.notices);
        state
    }
}
