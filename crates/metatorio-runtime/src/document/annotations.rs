//! A project file can describe links into either kind of factory. In
//! memory, annotations and links exist only on the corresponding entities.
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
                counts.entry((row.target, row.mechanic)).or_insert(0u32);
            }
        }
        let mut bindings = Self::default();
        let mut scopes = HashSet::new();
        let mut scan = |target, index: usize, rows: &mut dyn Iterator<Item = MechanicId>| {
            if !scopes.insert(target) && counts.keys().any(|&(s, _)| s == target) {
                return Err(RuntimeError::InvalidValue(format!(
                    "行标记引用了重复的工厂 {target:?}"
                )));
            }
            for (j, mechanic) in rows.enumerate() {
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
            }
            Ok(())
        };
        for (i, scope) in project.factories.iter().enumerate() {
            scan(
                scope.id.into(),
                i,
                &mut scope.mechanics.iter().map(|m| m.id),
            )?;
        }
        for (i, scope) in project.universes.iter().enumerate() {
            scan(
                scope.id.into(),
                i,
                &mut scope.mechanics.iter().map(|m| m.id),
            )?;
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
                let (target, mechanic) = match row.target {
                    AnalysisScope::Factory(_) => {
                        let f = &project.factories[scope];
                        (f.id.into(), f.mechanics[index].id)
                    }
                    AnalysisScope::Universe(_) => {
                        let u = &project.universes[scope];
                        (u.id.into(), u.mechanics[index].id)
                    }
                };
                *row = AnnotationRow {
                    target,
                    mechanic,
                    occurrence: 0,
                };
            }
        }
    }
}
