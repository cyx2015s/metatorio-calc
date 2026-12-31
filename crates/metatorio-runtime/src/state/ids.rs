//! Stable document addresses. LP variables and virtual mechanisms use their
//! own ID schemes and never pass through this file or edit boundary.

use super::{AppDocument, DocumentWorld, Edit, ProjectDocument, RuntimeError, RuntimeState};
use crate::StoredScope;
use std::collections::{BTreeSet, HashSet};
use std::iter::once;

const JS_MAX: u64 = (1 << 53) - 1;
// An externally chosen high-water mark must not exhaust the allocator.
// Preserve even the last safe JS integer. The upper half of the range
// reserves individual addresses instead of advancing past every gap.
// Thus a file alone can never skip over the last 2^52 available slots.
const SPARSE: u64 = 1 << 52;

// Only the file decoder needs to reserve externally chosen numbers. A
// generated key must not occupy a later sibling's still-unread number.
fn project_ids(project: &ProjectDocument) -> impl Iterator<Item = u64> + '_ {
    macro_rules! keys {
        ($scopes:expr) => {
            $scopes.flat_map(|table| {
                once(table.id.0)
                    .chain(table.targets.iter().map(|r| r.id.0))
                    .chain(
                        table.target_expressions.iter().flat_map(|expr| {
                            once(expr.id.0).chain(expr.terms.iter().map(|t| t.id.0))
                        }),
                    )
                    .chain(table.external_inputs.iter().map(|r| r.id.0))
                    .chain(table.mechanics.iter().map(|r| r.id.0))
            })
        };
    }
    once(project.id.0)
        .chain(keys!(project.factories()))
        .chain(keys!(project.universes()))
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

    // Allocation is monotone across undo. No collision check ever needs to
    // visit an unrelated live project or force its row columns into memory.
    fn reserve(&mut self, ids: impl Iterator<Item = u64>) {
        for id in ids {
            if id < SPARSE {
                self.next = self.next.max(id + 1);
            } else if id <= JS_MAX && id >= self.next {
                std::sync::Arc::make_mut(&mut self.sparse).insert(id);
            }
        }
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
    /// Only files need JavaScript-safe nonzero numbers. An open project's
    /// root can never alias an earlier session address. Its children, on
    /// the other hand, already have a fresh parent namespace.
    pub(super) fn check(
        &mut self,
        project: &mut ProjectDocument,
        ids: &mut IdSpace,
        importing: Option<&DocumentWorld>,
    ) -> Option<crate::Diagnostic> {
        let mut first = None;
        let mut count = 0;
        let mut repair = |kind: &'static str, id: u64, duplicate: bool| {
            if duplicate {
                count += 1;
                first.get_or_insert((kind, id));
            }
            if duplicate || (importing.is_some() && !(1..=JS_MAX).contains(&id)) {
                Some(ids.allocate::<u64>())
            } else {
                None
            }
        };
        if let Some(new) = repair("项目", project.id.0, !self.projects.insert(project.id.0)) {
            project.id.0 = new;
        }
        // Index mutably only on actual repairs. A valid shared mechanic
        // buffer should not be detached during a second import.
        macro_rules! table {
            ($rows:expr,$kind:literal) => {{
                let mut seen = HashSet::new();
                for i in 0..$rows.len() {
                    let id = $rows[i].id.0;
                    let duplicate = $rows.len() > 1 && !seen.insert(id);
                    if let Some(new) = repair($kind, id, duplicate) {
                        $rows[i].id.0 = new;
                    }
                }
            }};
        }
        macro_rules! contents {
            ($scope:ident, $name:literal, $duplicate:ident) => {{
                if let Some(new) = repair($name, $scope.id.0, $duplicate) {
                    $scope.id.0 = new;
                }
                table!($scope.targets, "目标");
                table!($scope.target_expressions, "目标表达式");
                for expression in &mut $scope.target_expressions {
                    table!(expression.terms, "目标项");
                }
                table!($scope.external_inputs, "外供");
                table!($scope.mechanics, "生产单元");
            }};
        }
        let mut scopes = HashSet::with_capacity(project.scopes.len());
        for stored in &mut project.scopes {
            let duplicate = !scopes.insert(stored.id());
            match stored {
                StoredScope::Factory(f) => contents!(f, "工厂", duplicate),
                StoredScope::Universe(u) => contents!(u, "宇宙工厂", duplicate),
            }
        }
        if importing.is_some_and(|host| host.issued(project.id)) {
            project.id = ids.allocate();
        }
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

    /// Append projects. Reopening a file changes the root address, not the
    /// stable row keys named by its annotations and external tools.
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
        edit.ids.reserve_document(&imported);
        let mut siblings = Siblings::default();
        for (mut project, bindings) in imported.projects.into_iter().zip(annotations) {
            let warning = siblings.check(&mut project, &mut edit.ids, Some(&edit.world));
            bindings.rebase(&mut project);
            if migrate {
                project.migrate_major_quality();
            }
            let mut notices = super::import::normalize_flows(&mut project, imported.origin);
            if let Some(warning) = warning {
                notices.insert(0, warning);
            }
            notices.append(&mut legacy_notices);
            if !notices.is_empty() {
                edit.notices.push((project.id, notices));
            }
            edit.add_project(project);
        }
        edit.record("导入项目", None);
        Ok(())
    }
}
impl Edit<'_> {
    pub(super) fn allocate_id<T: From<u64>>(&mut self) -> T {
        self.ids.allocate()
    }

    /// A caller has already resolved the parent and checked this key
    /// against that parent's table. No other table can claim it.
    pub(super) fn assign_edit_id<K: From<u64> + Into<u64> + Copy>(&mut self, requested: K) -> K {
        let n = requested.into();
        if (1..=JS_MAX).contains(&n) {
            self.ids.reserve(once(n));
            requested
        } else {
            self.ids.allocate()
        }
    }

    /// Reserve the entire new expression before assigning any missing ID.
    /// Its child keys are local to it; the expression itself is a sibling
    /// of other expressions, never of one of its own terms.
    pub(super) fn expression_ids(
        &mut self,
        parent: &mut crate::TargetExpressionId,
        terms: &mut [crate::TargetTermId],
    ) {
        self.ids
            .reserve(once(parent.0).chain(terms.iter().map(|k| k.0)));
        if !(1..=JS_MAX).contains(&parent.0) {
            *parent = self.ids.allocate();
        }
        let mut seen = HashSet::new();
        for key in terms {
            if !(1..=JS_MAX).contains(&key.0) || !seen.insert(*key) {
                *key = self.ids.allocate();
            }
        }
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
        let mut factory = crate::FactoryDocument::default();
        factory
            .overrides
            .set(crate::SettingValue::new::<Other>(true));
        let project = ProjectDocument {
            scopes: vec![factory.into()],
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
