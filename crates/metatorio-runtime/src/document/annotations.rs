//! A project file can describe links into either kind of factory. In
//! memory, annotations and links exist only on the corresponding entities.
use super::StoredScope;
use crate::{MechanicId, ProjectDocument, RuntimeError, analysis::AnalysisScope};
use std::collections::{HashMap, HashSet};

metatorio_json::json_string_enum! {
    /// No default. An unknown or numerical effect cannot be downgraded to a note.
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum RowAnnotationKind {
        Display,
    }
}

metatorio_json::json_record! {
    /// File address within one project. Occurrence counts only siblings
    /// with the same mechanic ID, starting at zero even for a unique ID.
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct AnnotationRow {
        pub target: AnalysisScope,
        pub mechanic: MechanicId,
        pub occurrence: u32,
    }
}

metatorio_json::json_record! {
    /// Only the payload is opaque. The host owns and relocates all links,
    /// including those belonging to an extension not installed here.
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SavedRowAnnotation {
        pub kind: RowAnnotationKind,
        pub owner: AnnotationRow,
        pub key: String,
        pub json: String,
        pub links: Vec<Option<AnnotationRow>>,
    }
}

pub(crate) fn check_key(key: &str) -> Result<(), RuntimeError> {
    if crate::settings::versioned_name(key) {
        return Ok(());
    }
    Err(RuntimeError::InvalidValue(format!(
        "行标记 {key} 需要命名空间和正整数版本，例如 equipment.review@1"
    )))
}

/// Resolve before import can reassign stable IDs. Positions are valid only
/// during this one boundary operation. The World never looks up a live link
/// through an index into a possibly reordered table.
#[derive(Default)]
pub(crate) struct RowBindings(HashMap<AnnotationRow, (usize, usize)>);

impl RowBindings {
    pub(crate) fn check(project: &ProjectDocument) -> Result<Self, RuntimeError> {
        if project.row_annotations.is_empty() {
            return Ok(Self::default());
        }
        let mut keys = HashSet::new();
        let mut counts = HashMap::new();
        let mut referenced = HashMap::new();
        for (i, annotation) in project.row_annotations.iter().enumerate() {
            let at = |reason: &dyn std::fmt::Display| {
                RuntimeError::InvalidValue(format!(
                    "项目 #{} row_annotations[{i}] {}：{reason}",
                    project.id.0, annotation.key
                ))
            };
            check_key(&annotation.key).map_err(|e| at(&e))?;
            if !keys.insert((annotation.owner, &annotation.key)) {
                return Err(at(&"同一行的标记重复"));
            }
            crate::solve::strict_input::<serde_json::Value>(&annotation.json)
                .map_err(|e| at(&e))?;
            for row in std::iter::once(&annotation.owner).chain(annotation.links.iter().flatten()) {
                referenced.insert(row.target, false);
                counts.entry((row.target, row.mechanic)).or_insert(0u32);
            }
        }
        let mut bindings = Self::default();
        for (index, scope) in project.scopes.iter().enumerate() {
            let target = scope.id();
            let Some(seen) = referenced.get_mut(&target) else {
                continue;
            };
            if *seen {
                return Err(RuntimeError::InvalidValue(format!(
                    "行标记引用了重复的工厂 {target:?}"
                )));
            }
            *seen = true;
            let mut bind = |j, mechanic| {
                if let Some(n) = counts.get_mut(&(target, mechanic)) {
                    bindings.0.insert(
                        AnnotationRow {
                            target,
                            mechanic,
                            occurrence: *n,
                        },
                        (index, j),
                    );
                    *n += 1;
                }
            };
            match scope {
                StoredScope::Factory(f) => {
                    for (i, row) in f.mechanics.iter().enumerate() {
                        bind(i, row.id);
                    }
                }
                StoredScope::Universe(u) => {
                    for (i, row) in u.mechanics.iter().enumerate() {
                        bind(i, row.id);
                    }
                }
            }
        }
        for (i, annotation) in project.row_annotations.iter().enumerate() {
            for row in std::iter::once(&annotation.owner).chain(annotation.links.iter().flatten()) {
                if !bindings.0.contains_key(row) {
                    return Err(RuntimeError::InvalidValue(format!(
                        "项目 #{} row_annotations[{i}] {} 的引用不存在：{row:?}",
                        project.id.0, annotation.key
                    )));
                }
            }
        }
        Ok(bindings)
    }

    /// Import and draft publication give each row a distinct ID.
    pub(crate) fn rebase(self, project: &mut ProjectDocument) {
        for note in &mut project.row_annotations {
            for row in std::iter::once(&mut note.owner).chain(note.links.iter_mut().flatten()) {
                let (scope, index) = self.0[row];
                let scope = &project.scopes[scope];
                let mechanic = match scope {
                    StoredScope::Factory(f) => f.mechanics[index].id,
                    StoredScope::Universe(u) => u.mechanics[index].id,
                };
                *row = AnnotationRow {
                    target: scope.id(),
                    mechanic,
                    occurrence: 0,
                };
            }
        }
    }
}
