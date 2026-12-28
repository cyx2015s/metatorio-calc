//! Stable document addresses. LP variables and virtual mechanisms use their
//! own ID schemes and never pass through this file or edit boundary.

use super::{AppDocument, Edit, ProjectDocument, RuntimeError, RuntimeState};
use std::collections::{BTreeSet, HashSet};
use std::iter::once;

const JS_MAX: u64 = (1 << 53) - 1;
// An externally chosen high-water mark must not exhaust the allocator.
// Preserve even the last safe JS integer. The upper half of the range
// reserves individual addresses instead of advancing past every gap.
// Thus a file alone can never skip over the last 2^52 available slots.
const SPARSE: u64 = 1 << 52;

// Ordinary and located scopes have the same document-address structure.
// The file boundary reserves keys in the same order as scope duplication.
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

    // Generated addresses must skip all explicit IDs, including those
    // that only occur in snapshots retained by undo/redo.
    pub(super) fn reserve_document(&mut self, document: &AppDocument) {
        self.reserve(document.projects.iter().flat_map(project_ids));
    }

    // All live addresses are below the cursor or in the sparse set. Undo
    // restores the World, never the allocator. The converse is false:
    // reservations may cover gaps, closed projects or abandoned branches.
    // For distinct inputs, return the number still needing a live lookup.
    fn reserve(&mut self, ids: impl Iterator<Item = u64>) -> usize {
        let before = self.next;
        let mut pending = 0;
        for id in ids {
            // Use the cursor *before* this unordered batch for every ID.
            if id < before {
                pending += 1;
            } else if id < SPARSE {
                self.next = self.next.max(id + 1);
            } else if id <= JS_MAX && !std::sync::Arc::make_mut(&mut self.sparse).insert(id) {
                pending += 1;
            }
        }
        pending
    }

    // Every valid incoming address is reserved before generating a single
    // replacement. Removing a claim on first use catches sibling collisions.
    // Memory is proportional to supplied IDs, not the open document.
    fn claimable_ids<I: Iterator<Item = u64>>(
        &mut self,
        incoming: impl Iterator<Item = u64>,
        live: impl FnOnce() -> I,
    ) -> HashSet<u64> {
        let mut available: HashSet<_> = incoming.filter(|id| (1..=JS_MAX).contains(id)).collect();
        let mut pending = self.reserve(available.iter().copied());
        if pending == 0 {
            return available;
        }
        for id in live() {
            if available.remove(&id) {
                pending -= 1;
                if pending == 0 {
                    break;
                }
            }
        }
        available
    }

    pub(super) fn allocate<T: From<u64>>(&mut self) -> T {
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
        document: AppDocument,
        notices: Vec<crate::Diagnostic>,
    ) -> Result<(), RuntimeError> {
        if document.projects.len() != 1 {
            return Err(RuntimeError::InvalidOperation("旧版工程必须包含一个项目"));
        }
        let index = self.world.project_ids().count();
        self.import_projects(document)?;
        if !notices.is_empty() {
            let id = self.world.project_ids().nth(index).expect("legacy import");
            self.import_notices.entry(id).or_default().extend(notices);
        }
        Ok(())
    }

    /// Append projects. Preserve valid, unoccupied addresses. Copying an
    /// already-open project gives its entire subtree new identities.
    /// Consume the decoded document so remapping IDs can mutate uniquely
    /// owned mechanic rows in place, without detaching their CoW storage.
    pub fn import_projects(&mut self, mut imported: AppDocument) -> Result<(), RuntimeError> {
        if imported.projects.is_empty() {
            return Ok(());
        }
        let mut annotations = Vec::with_capacity(imported.projects.len());
        for p in &mut imported.projects {
            annotations.push(p.validate_persisted()?);
            self.inspection_registry().bind_project(p)?;
        }
        let mut edit = self.transaction();
        let mut available = edit.claimable_ids(imported.projects.iter().flat_map(project_ids));
        let mut live: HashSet<_> = edit.world.project_ids().collect();
        // File bindings and legacy unguarded commands can outlive even
        // a discarded history branch. Never reissue its project address.
        for (mut project, bindings) in imported.projects.into_iter().zip(annotations) {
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
            bindings.rebase(&mut project);
            project.migrate_major_quality();
            let notices = super::import::normalize_flows(&mut project);
            if !notices.is_empty() {
                edit.notices.push((project.id, notices));
            }
            edit.add_project(project);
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
        let bindings = project.validate_persisted()?;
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
        bindings.rebase(&mut project);
        edit.add_project(project);
        edit.commit(outcome, "新建规划项目")
    }
}
impl Edit<'_> {
    pub(super) fn allocate_id<T: From<u64>>(&mut self) -> T {
        self.ids.allocate()
    }

    fn claimable_ids(&mut self, incoming: impl Iterator<Item = u64>) -> HashSet<u64> {
        self.ids.claimable_ids(incoming, || self.world.stable_ids())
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Definition, SettingField, fields};

    #[test]
    fn only_possible_collisions_need_to_visit_live_addresses() {
        let mut ids = IdSpace::default();
        let live = [1, 1, 7, 9, SPARSE + 1];
        ids.reserve(live.into_iter());

        // No address in this batch was ever reserved. The order of the
        // batch must not make a smaller fresh address look like a collision.
        let fresh = [99, SPARSE + 3, 10, 10, JS_MAX, 0, JS_MAX + 1];
        let mut visited = 0;
        let kept = ids.claimable_ids(fresh.into_iter(), || {
            live.into_iter().inspect(|_| visited += 1)
        });
        assert_eq!(kept, HashSet::from([10, 99, SPARSE + 3, JS_MAX]));
        assert_eq!(visited, 0);

        // Old DTOs may share a numeric ID across kinds. Encountering the
        // same number twice must not use up the check for a different ID.
        let mixed = [7, 7, 1, 101, SPARSE + 4];
        let kept = ids.claimable_ids(mixed.into_iter(), || {
            live.into_iter().inspect(|_| visited += 1)
        });
        assert_eq!(kept, HashSet::from([101, SPARSE + 4]));
        assert_eq!(visited, 3);
    }

    #[test]
    fn claims_match_full_scan_across_sparse_boundary_and_history() {
        let mut state = RuntimeState::default();
        let file: AppDocument = serde_json::from_value(serde_json::json!({
            "projects": [{"id": JS_MAX, "factories": [{"id": 7}],
                "universes": [{"id": SPARSE + 1, "mechanics": [{"id": SPARSE}]}]}]
        }))
        .unwrap();
        state.import_projects(file.clone()).unwrap();
        state.undo().unwrap();
        state.redo().unwrap();
        state.undo().unwrap();
        state.import_projects(file).unwrap();
        let project = &state.world.export().projects[0];
        assert_eq!(project.id.0, 8); // discarded branch keeps its project address
        assert_eq!(project.factories[0].id.0, 7);
        assert_eq!(project.universes[0].id.0, SPARSE + 1);
        let live: HashSet<_> = state.world.stable_ids().collect();
        assert_eq!(live, HashSet::from([8, 7, SPARSE + 1, SPARSE]));

        // Include holes, stale reservations and addresses below, equal to
        // and above the cursor before and after it enters the sparse range.
        let values = [
            0,
            2,
            7,
            8,
            9,
            SPARSE - 1,
            SPARSE,
            SPARSE + 1,
            SPARSE + 2,
            JS_MAX,
            JS_MAX + 1,
            u64::MAX,
        ];
        for next in [9, SPARSE, SPARSE + 3] {
            assert_eq!(state.ids.next, next);
            for a in values {
                for b in values {
                    let expected: HashSet<_> = [a, b]
                        .into_iter()
                        .filter(|id| (1..=JS_MAX).contains(id) && !live.contains(id))
                        .collect();
                    let mut edit = state.transaction();
                    assert_eq!(
                        edit.claimable_ids([a, b, a].into_iter()),
                        expected,
                        "cursor {next}, addresses {a}, {b}"
                    );
                }
            }
            match next {
                9 => {
                    state.ids.reserve(once(SPARSE - 1));
                }
                SPARSE => assert_eq!(state.allocate_id::<u64>(), SPARSE + 2),
                _ => {}
            }
        }
    }

    #[test]
    fn private_publishers_check_marker_identity_before_assigning_ids_or_notices() {
        // A foreign registry may reuse a built-in key and even its payload.
        struct Other;
        impl SettingField for Other {
            type Value = bool;
            const DEFINITION: Definition<bool> = fields::AllAccessible::DEFINITION;
        }
        let mut factory = crate::FactoryDocument::default();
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
        assert!(state.import_legacy(legacy, vec![notice]).is_err());
        assert_eq!(state, before);
    }
}
