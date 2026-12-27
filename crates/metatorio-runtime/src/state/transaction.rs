//! A transaction owns unpublished work. Existing bulk reducers can edit
//! a copy-on-write document, and a single production edit stages just
//! one row from its entity. Neither path hands a mutable snapshot to a
//! client. Failed actions discard temporary values and ID reservations.
use super::*;
use std::ops::{Deref, DerefMut};

pub(super) struct Working(Arc<AppDocument>);
impl Deref for Working {
    type Target = AppDocument;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for Working {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

pub(super) struct Edit<'a> {
    pub(super) state: &'a mut RuntimeState,
    pub(super) document: Working,
    pub(super) ids: ids::IdSpace,
    row: Option<row::Row>,
}
impl Deref for Edit<'_> {
    type Target = RuntimeState;
    fn deref(&self) -> &Self::Target {
        self.state
    }
}

impl RuntimeState {
    pub(super) fn transaction(&mut self) -> Edit<'_> {
        Edit {
            document: Working(self.history.shared()),
            ids: self.ids.clone(),
            row: None,
            state: self,
        }
    }

    /// Current committed read model for files, UI and worker requests.
    /// Mutable access to the document is confined to transactions.
    ///
    /// ```compile_fail
    /// let mut state = metatorio_runtime::RuntimeState::default();
    /// state.document().projects.clear();
    /// ```
    pub fn document(&self) -> &AppDocument {
        self.history.current()
    }
}

impl<'a> Edit<'a> {
    pub(super) fn stage_row(
        &mut self,
        project: ProjectId,
        scope: AnalysisScope,
        key: MechanicId,
    ) -> Result<&mut row::Row, RuntimeError> {
        debug_assert!(
            self.row.is_none() && Arc::ptr_eq(&self.document.0, &self.state.history.shared())
        );
        let row = self
            .state
            .world
            .row(project, scope, key)
            .ok_or(match scope {
                AnalysisScope::Factory(factory) => RuntimeError::MechanicNotFound {
                    project,
                    factory,
                    mechanic: key,
                },
                AnalysisScope::Universe(universe) => RuntimeError::UniverseMechanicNotFound {
                    project,
                    universe,
                    mechanic: key,
                },
            })?;
        Ok(self.row.insert(row))
    }

    /// A proposed row can require changes to defaults, e.g. restoring the
    /// implicit quality floor of an old offline project. Promote such edits
    /// to structural transactions before doing the dependent repairs.
    pub(super) fn needs_reconciliation(&mut self, store: &PrototypeStore) -> bool {
        let Some(row) = self.row.as_ref() else {
            return true;
        };
        let before = &*self.document;
        if !row.changes_quality(before, store.quality_order())
            && !row.project(before).has_implicit_quality(store)
        {
            return false;
        }
        self.row.take().unwrap().swap(&mut self.document);
        true
    }

    pub(super) fn record(self, label: &'static str) -> &'a mut RuntimeState {
        let Self {
            state,
            mut document,
            ids,
            mut row,
        } = self;
        // A raw Rust import may request a higher schema than needed.
        // Normalize it on the first actual edit, including row edits.
        if state.world.needs_schema_update()
            && let Some(mut update) = row.take()
        {
            update.swap(&mut document);
        }
        let rev = state.next_revision();
        state.ids = ids;
        let before = state.history.current();
        let row = row.or_else(|| {
            document.update_schema_version();
            row::Row::between(before, &document)
        });
        let change = match row {
            Some(row) => {
                // Let the history reuse its buffer unless a real reader
                // is holding it. An edit's temporary borrow is not a pin.
                drop(document);
                let published = state.world.publish_row(&row, before, rev);
                history::Change::Row(published)
            }
            None => {
                state.world.publish(before, &document, rev);
                // This is the normalized input just installed. Freeze the
                // transaction's buffer as the new read-only history entry.
                history::Change::Full(document.0)
            }
        };
        state.history.record(change, label, rev);
        state
    }
}
