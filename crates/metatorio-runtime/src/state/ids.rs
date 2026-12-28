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

/// An edit address is unique among siblings of the same type. Reusing a
/// number in a different expression, scope or project is unambiguous.
#[derive(Default)]
pub(super) struct Siblings {
    projects: HashSet<u64>,
}

impl Siblings {
    /// Direct DTOs preserve the first occurrence, including zero. A file
    /// import passes None: its existing workspace-wide allocation pass will
    /// assign fresh IDs. Only ambiguities *within* the source warrant a
    /// warning, never a collision with another open file.
    pub(super) fn check(
        &mut self,
        project: &mut ProjectDocument,
        mut direct: Option<&mut IdSpace>,
    ) -> Option<crate::Diagnostic> {
        let mut first = None;
        let mut count = 0usize;
        let mut duplicate = |kind: &'static str, id: &mut u64| {
            count += 1;
            first.get_or_insert((kind, *id));
            if let Some(ids) = direct.as_deref_mut() {
                *id = ids.allocate();
            }
        };
        if !self.projects.insert(project.id.0) {
            duplicate("项目", &mut project.id.0);
        }
        // Index mutably only when rekeying. An iterator over &mut
        // MechanicRows would detach a valid shared table in its entirety.
        macro_rules! table {
            ($rows:expr, $kind:literal) => {
                if $rows.len() > 1 {
                    let mut seen = HashSet::with_capacity($rows.len());
                    for i in 0..$rows.len() {
                        if !seen.insert($rows[i].id.0) {
                            duplicate($kind, &mut $rows[i].id.0);
                        }
                    }
                }
            };
        }
        macro_rules! scopes {
            ($scopes:expr, $kind:literal) => {
                table!($scopes, $kind);
                for scope in &mut $scopes {
                    table!(scope.targets, "目标");
                    table!(scope.target_expressions, "目标表达式");
                    for expression in &mut scope.target_expressions {
                        table!(expression.terms, "目标项");
                    }
                    table!(scope.external_inputs, "外供");
                    table!(scope.mechanics, "生产单元");
                }
            };
        }
        scopes!(project.factories, "工厂");
        scopes!(project.universes, "宇宙工厂");
        let (kind, id) = first?;
        Some(crate::Diagnostic::new(
            "remapped-duplicate-id",
            format!(
                "项目「{}」有 {count} 个同级编号重复，首处为{kind} #{id}。已重新分配编号，请核对后另存，原文件保留。",
                project.name
            ),
        ))
    }
}

impl RuntimeState {
    /// Reserve an address for a pending import. Reservations outlive undo
    /// and are deliberately independent of transient World handles.
    pub fn allocate_id<T: From<u64>>(&mut self) -> T {
        self.session.ids.allocate()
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
        self.append(document, notices)
    }

    /// Append projects. Preserve valid, unoccupied addresses. Copying an
    /// already-open project gives its entire subtree new identities.
    /// Consume the decoded document so remapping IDs can mutate uniquely
    /// owned mechanic rows in place, without detaching their CoW storage.
    pub fn import_projects(&mut self, imported: AppDocument) -> Result<(), RuntimeError> {
        self.append(imported, Vec::new())
    }

    fn append(
        &mut self,
        mut imported: AppDocument,
        mut legacy_notices: Vec<crate::Diagnostic>,
    ) -> Result<(), RuntimeError> {
        // Only the single-project pre-document reader can supply these.
        debug_assert!(legacy_notices.is_empty() || imported.projects.len() == 1);
        imported.check_version()?;
        let migrate = imported.check_legacy_quality()?;
        if imported.projects.is_empty() {
            return Ok(());
        }
        let mut annotations = Vec::with_capacity(imported.projects.len());
        for p in &mut imported.projects {
            annotations.push(p.validate_persisted()?);
            self.inspection_registry().bind_project(p)?;
        }
        let mut edit = self.transaction();
        let mut count = 0;
        let mut available = edit.claimable_ids(
            imported
                .projects
                .iter()
                .flat_map(project_ids)
                .inspect(|_| count += 1),
        );
        // A complete set of global claims proves sibling uniqueness too.
        let mut siblings = (available.len() != count).then(Siblings::default);
        let mut live: HashSet<_> = edit.world.project_ids().collect();
        // File bindings and legacy unguarded commands can outlive even
        // a discarded history branch. Never reissue its project address.
        for (mut project, bindings) in imported.projects.into_iter().zip(annotations) {
            let warning = siblings.as_mut().and_then(|s| s.check(&mut project, None));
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
            if migrate {
                project.migrate_major_quality();
            }
            let mut notices = super::import::normalize_flows(&mut project, imported.schema_version);
            if let Some(warning) = warning {
                notices.insert(0, warning);
            }
            notices.append(&mut legacy_notices);
            // The host protects the original whenever any migration reports
            // an issue. Even an otherwise lossless upgrade would prevent
            // earlier installations from opening an automatically saved file.
            if notices.is_empty() && imported.schema_version < crate::CURRENT_SCHEMA_VERSION {
                notices.push(crate::Diagnostic::new("format-upgrade",format!(
                    "项目「{}」来自旧版工程。当前格式为版本 {}，旧软件无法打开。已保护原件，请另存副本。",
                    project.name,crate::CURRENT_SCHEMA_VERSION
                )));
            }
            if !notices.is_empty() {
                edit.notices.push((project.id, notices));
            }
            edit.add_project(project);
        }
        edit.record("导入项目");
        Ok(())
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
            assert_eq!(state.session.ids.next, next);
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
                    state.session.ids.reserve(once(SPARSE - 1));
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
        let before = state.checkpoint();
        let mut host = crate::Runtime::new();
        host.install_context(
            "game".into(),
            metatorio_data::store::PrototypeStore::load(&serde_json::json!({})).unwrap(),
        )
        .unwrap();
        let invalid = host.new_project_task("game").unwrap().build(
            "name".into(),
            "factory".into(),
            crate::FactoryTemplate::Empty,
            |project, f| {
                vec![crate::AppMessage::Settings {
                    project,
                    target: Some(f.into()),
                    action: crate::SettingAction::replace::<Other>(true),
                }]
            },
        );
        assert!(invalid.is_err());
        assert!(
            RuntimeState::new(AppDocument {
                projects: vec![project.clone()],
                ..Default::default()
            })
            .is_err()
        );
        assert_eq!(state.checkpoint(), before);
        let legacy = AppDocument {
            projects: vec![project],
            ..Default::default()
        };
        let notice = crate::Diagnostic::new("migration", "old");
        assert!(state.import_legacy(legacy, vec![notice]).is_err());
        assert_eq!(state.checkpoint(), before);
    }
}
