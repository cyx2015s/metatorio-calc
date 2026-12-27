//! Stable document addresses. LP variables and virtual mechanisms use their
//! own ID schemes and never pass through this file or edit boundary.

use super::{
    AppDocument, Edit, FactoryDocument, ProjectDocument, RuntimeError, RuntimeState,
    validate_project_settings,
};
use crate::document::UniverseDocument;
use std::collections::{BTreeSet, HashSet};
use std::iter::once;

const JS_MAX: u64 = (1 << 53) - 1;
// An externally chosen high-water mark must not exhaust the allocator.
// Preserve even the last safe JS integer. The upper half of the range
// reserves individual addresses instead of advancing past every gap.
// Thus a file alone can never skip over the last 2^52 available slots.
const SPARSE: u64 = 1 << 52;

// Ordinary and located scopes have the same document-address structure.
// Use one field inventory for the read pass, remapping and deep copies.
macro_rules! scope_ids {
    ($scope:ident) => { scope_ids!($scope, iter,) };
    (&mut $scope:ident) => { scope_ids!($scope, iter_mut, &mut) };
    ($scope:ident, $iter:ident, $($borrow:tt)*) => {
        once($($borrow)* $scope.id.0)
            .chain($scope.targets.$iter().map(|t| $($borrow)* t.id.0))
            .chain($scope.target_expressions.$iter().flat_map(|e| {
                once($($borrow)* e.id.0)
                    .chain(e.terms.$iter().map(|t| $($borrow)* t.id.0))
            }))
            .chain($scope.external_inputs.$iter().map(|i| $($borrow)* i.id.0))
            .chain($scope.mechanics.$iter().map(|m| $($borrow)* m.id.0))
    };
}

fn project_ids(project: &ProjectDocument) -> impl Iterator<Item = u64> + '_ {
    once(project.id.0)
        .chain(project.factories.iter().flat_map(|f| scope_ids!(f)))
        .chain(project.universes.iter().flat_map(|u| scope_ids!(u)))
}

fn reserve(next: &mut u64, sparse: &mut BTreeSet<u64>, ids: impl Iterator<Item = u64>) {
    for id in ids {
        if id < SPARSE {
            *next = (*next).max(id + 1);
        } else if id <= JS_MAX && id >= *next {
            sparse.insert(id);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct IdSpace {
    pub(super) next: u64,
    sparse: std::sync::Arc<BTreeSet<u64>>,
}
impl Default for IdSpace {
    fn default() -> Self {
        Self {
            next: 1,
            sparse: Default::default(),
        }
    }
}
impl IdSpace {
    // A direct DTO can reuse numbers across projects and kinds. A second
    // sibling owner of the same kind has no distinct edit/solve address.
    // Keep the first, and reserve *all* explicit IDs before repairing only
    // the ambiguous owners. Ordered leaf edits keep their exact positions.
    pub(super) fn for_document(document: &mut AppDocument) -> Self {
        let mut ids = Self::default();
        ids.reserve_document(document);
        ids.unique(document.projects.iter_mut().map(|p| &mut p.id.0));
        for project in &mut document.projects {
            ids.unique(project.factories.iter_mut().map(|f| &mut f.id.0));
            ids.unique(project.universes.iter_mut().map(|u| &mut u.id.0));
        }
        ids
    }

    fn unique<'a>(&mut self, keys: impl ExactSizeIterator<Item = &'a mut u64>) {
        if keys.len() < 2 {
            return;
        }
        let mut seen = HashSet::with_capacity(keys.len());
        for id in keys {
            if !seen.insert(*id) {
                *id = self.allocate();
            }
        }
    }

    // IDs issued before a snapshot was recorded (including a pending copy)
    // must not be reused on undo, redo or a subsequent import.
    pub(super) fn reserve_document(&mut self, document: &AppDocument) {
        reserve(
            &mut self.next,
            std::sync::Arc::make_mut(&mut self.sparse),
            document.projects.iter().flat_map(project_ids),
        );
    }

    fn allocate<T: From<u64>>(&mut self) -> T {
        if self.next >= SPARSE {
            while std::sync::Arc::make_mut(&mut self.sparse).remove(&self.next) {
                self.next += 1;
            }
            assert!(self.next <= JS_MAX, "document address space exhausted");
        }
        let id = self.next;
        self.next += 1;
        T::from(id)
    }
}

impl RuntimeState {
    /// Reserve an address for a pending import. Reservations outlive undo
    /// and are deliberately independent of transient World handles.
    pub fn allocate_id<T: From<u64>>(&mut self) -> T {
        self.ids.allocate()
    }

    /// The egui file format contains exactly one project. Record any
    /// lossy template choices against its assigned, session-local ID.
    pub(crate) fn import_legacy(
        &mut self,
        document: &AppDocument,
        notices: Vec<crate::Diagnostic>,
    ) -> Result<(), RuntimeError> {
        if document.projects.len() != 1 {
            return Err(RuntimeError::InvalidOperation("旧版工程必须包含一个项目"));
        }
        let index = self.document().projects.len();
        self.import_projects(document)?;
        if !notices.is_empty() {
            let id = self.document().projects[index].id;
            self.import_notices.entry(id).or_default().extend(notices);
        }
        Ok(())
    }

    /// Append projects. Preserve valid, unoccupied addresses. Copying an
    /// already-open project gives its entire subtree new identities.
    pub fn import_projects(&mut self, imported: &AppDocument) -> Result<(), RuntimeError> {
        if imported.projects.is_empty() {
            return Ok(());
        }
        let mut projects = imported.projects.clone();
        for p in &mut projects {
            validate_project_settings(p)?;
            self.inspection_registry().bind_project(p)?;
        }
        let mut edit = self.transaction();
        let mut available = edit.claimable_ids(imported.projects.iter().flat_map(project_ids));
        let mut live: HashSet<_> = edit.document.projects.iter().map(|p| p.id).collect();
        // File bindings and legacy unguarded commands can outlive even
        // a discarded history branch. Never reissue its project address.
        for mut project in projects {
            let copy = live.contains(&project.id);
            if copy || edit.world.issued(project.id) || !available.remove(&project.id.0) {
                project.id = edit.allocate_id();
            }
            live.insert(project.id);
            for id in project
                .factories
                .iter_mut()
                .flat_map(|f| scope_ids!(&mut f))
                .chain(
                    project
                        .universes
                        .iter_mut()
                        .flat_map(|u| scope_ids!(&mut u)),
                )
            {
                if copy || !available.remove(id) {
                    *id = edit.allocate_id();
                }
            }
            project.migrate_major_quality();
            let notices = crate::supply::normalize(&mut project);
            if !notices.is_empty() {
                edit.state.import_notices.insert(project.id, notices);
            }
            edit.document.projects.push(project);
        }
        edit.record("导入项目");
        Ok(())
    }

    /// Publish a validated draft. Every temporary ID is replaced, even
    /// when a particular number happens to be free in this session.
    pub(crate) fn publish_project(
        &mut self,
        mut project: ProjectDocument,
    ) -> Result<super::DispatchResult, RuntimeError> {
        validate_project_settings(&project)?;
        self.inspection_registry().bind_project(&mut project)?;
        let mut edit = self.transaction();
        project.id = edit.allocate_id();
        let mut outcome = super::Outcome::meta(project.id);
        let ids = &mut outcome.created;
        ids.project(project.id);
        for f in &mut project.factories {
            for id in scope_ids!(&mut f) {
                *id = edit.allocate_id();
            }
            ids.factory(f.id);
            ids.mechanics.extend(f.mechanics.iter().map(|m| m.id));
            ids.targets.extend(f.targets.iter().map(|t| t.id));
            ids.target_expressions
                .extend(f.target_expressions.iter().map(|e| e.id));
            ids.target_terms.extend(
                f.target_expressions
                    .iter()
                    .flat_map(|e| &e.terms)
                    .map(|t| t.id),
            );
            ids.external_inputs
                .extend(f.external_inputs.iter().map(|i| i.id));
        }
        edit.document.projects.push(project);
        edit.commit(outcome, "新建规划项目")
    }
}
impl Edit<'_> {
    pub(super) fn allocate_id<T: From<u64>>(&mut self) -> T {
        self.ids.allocate()
    }

    // Every valid incoming address is reserved before generating a single
    // replacement. Removing a claim on first use catches sibling collisions.
    // Memory is proportional to supplied IDs, not the open document.
    fn claimable_ids(&mut self, incoming: impl Iterator<Item = u64>) -> HashSet<u64> {
        let mut available: HashSet<_> = incoming.filter(|id| (1..=JS_MAX).contains(id)).collect();
        if !available.is_empty() {
            reserve(
                &mut self.ids.next,
                std::sync::Arc::make_mut(&mut self.ids.sparse),
                available.iter().copied(),
            );
            for id in self.document.projects.iter().flat_map(project_ids) {
                available.remove(&id);
                if available.is_empty() {
                    break;
                }
            }
        }
        available
    }

    pub(super) fn assign_edit_ids<'a>(&mut self, ids: impl Iterator<Item = &'a mut u64>) {
        let fields: Vec<_> = ids.collect();
        let mut available = self.claimable_ids(fields.iter().map(|id| **id));
        for id in fields {
            if !available.remove(id) {
                *id = self.allocate_id();
            }
        }
    }

    pub(super) fn clone_factory(&mut self, mut factory: FactoryDocument) -> FactoryDocument {
        for id in scope_ids!(&mut factory) {
            *id = self.allocate_id();
        }
        factory.name.push_str(" copy");
        factory
    }

    pub(super) fn clone_universe(&mut self, mut universe: UniverseDocument) -> UniverseDocument {
        for id in scope_ids!(&mut universe) {
            *id = self.allocate_id();
        }
        universe.name.push_str(" copy");
        universe
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Definition, SettingField, fields};

    #[test]
    fn private_publishers_check_marker_identity_before_assigning_ids_or_notices() {
        // A foreign registry may reuse a built-in key and even its payload.
        struct Other;
        impl SettingField for Other {
            type Value = bool;
            const DEFINITION: Definition<bool> = fields::AllAccessible::DEFINITION;
        }
        let mut factory = FactoryDocument::default();
        factory
            .overrides
            .set(crate::SettingValue::new::<Other>(true));
        let project = ProjectDocument {
            factories: vec![factory],
            ..Default::default()
        };
        let mut state = RuntimeState::default();
        let before = state.clone();
        assert!(state.publish_project(project.clone()).is_err());
        assert_eq!(state, before);
        let legacy = AppDocument {
            projects: vec![project],
            ..Default::default()
        };
        let notice = crate::Diagnostic::new("migration", "old");
        assert!(state.import_legacy(&legacy, vec![notice]).is_err());
        assert_eq!(state, before);
    }
}
