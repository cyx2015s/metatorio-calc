//! Only presentation data lives here. The host, not the optional decoder,
//! owns references so it can copy, delete and restore rows without a plugin.
use super::*;
use crate::document::{
    AnnotationRow, RowAnnotationKind, SavedRowAnnotation, annotations::check_key,
};
use crate::solve::strict_input;
use std::cell::OnceCell;

/// Presentation metadata owned by a tool. Use a namespace and a permanent
/// schema version (e.g. `quality.review@1`). References to rows belong in
/// [RowAnnotation::links], never in the payload. This API is not an input
/// to any numerical model. Decoders run only when the tool reads or edits.
pub trait DisplayAnnotation: Serialize + serde::de::DeserializeOwned + PartialEq {
    const KEY: &'static str;
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowAnnotation<T> {
    pub value: T,
    /// Within the same project, possibly another scope. A removed target
    /// leaves a hole so later links do not shift or bind to a reused ID.
    pub links: Vec<Option<Entity>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Stored {
    json: Arc<str>,
    links: Vec<Option<Entity>>,
}

/// Sparse World component of an annotated mechanic. Numerical rows, ordinary
/// session-only components and the overwhelming majority of entities have
/// no copy of these values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowAnnotations(Arc<BTreeMap<String, Stored>>);

impl RowAnnotations {
    /// Allows a client to show that more annotations exist even when it
    /// cannot interpret a particular extension's payload.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

fn row_parent(w: &World, row: Entity) -> Result<(Entity, Entity), RuntimeError> {
    if w.get::<MechanicId>(row).is_none() {
        return Err(RuntimeError::InvalidOperation(
            "行标记只能引用当前工作区中仍存在的机制行",
        ));
    }
    let scope = part::<ChildOf>(w, row).0;
    Ok((scope, part::<ChildOf>(w, scope).0))
}

impl read::ReadSnapshot {
    pub fn row_annotation<T: DisplayAnnotation>(
        &self,
        row: Entity,
    ) -> Result<Option<RowAnnotation<T>>, RuntimeError> {
        let w = self.world();
        row_parent(w, row)?;
        check_key(T::KEY)?;
        let Some(item) = w
            .get::<RowAnnotations>(row)
            .and_then(|notes| notes.0.get(T::KEY))
        else {
            return Ok(None);
        };
        Ok(Some(RowAnnotation {
            value: strict_input(&item.json)?,
            links: item
                .links
                .iter()
                .map(|link| link.filter(|e| w.contains(*e)))
                .collect(),
        }))
    }
}

fn encode<T: DisplayAnnotation>(value: &T) -> Result<String, RuntimeError> {
    let json = serde_json::to_string(value)
        .map_err(|err| RuntimeError::InvalidValue(format!("行标记 {}：{err}", T::KEY)))?;
    // In particular, serde_json can convert Some(NaN) to null, which a
    // decoder of Option<f64> would silently read back as None.
    if strict_input::<T>(&json)? != *value {
        return Err(RuntimeError::InvalidValue(format!(
            "行标记 {} 无法无损写入 JSON",
            T::KEY
        )));
    }
    Ok(json)
}

impl RuntimeState {
    /// Set or remove one tool's annotation, guarded by a pinned World.
    /// A full document delta carries the new file data. Existing LP results
    /// are untouched, but stale destructive plans cannot erase a fresh note.
    pub fn set_row_annotation<T: DisplayAnnotation>(
        &mut self,
        base: &read::ReadSnapshot,
        row: Entity,
        next: Option<RowAnnotation<T>>,
    ) -> Result<DispatchResult, RuntimeError> {
        if !base.is_current(self) {
            return Err(RuntimeError::InvalidOperation("行标记基于过期的工作区快照"));
        }
        let w = base.world();
        let (owner, project) = row_parent(w, row)?;
        let project_id = *part::<ProjectId>(w, project);
        // Refuse to discard an incompatible payload under a reused version.
        let old = base.row_annotation::<T>(row)?;
        let next = if let Some(note) = next {
            let json = encode(&note.value)?;
            if let Some(before) = &old
                && before.links == note.links
                && before.value == note.value
                && encode(&before.value)? == json
            {
                return self.finish(Outcome::none());
            }
            Some(Stored {
                json: json.into(),
                links: note.links,
            })
        } else if old.is_none() {
            return self.finish(Outcome::none());
        } else {
            None
        };
        let mut edit = self.transaction();
        // Undo can reintroduce a removed link. Stamp both sides of the edit,
        // including targets in other scopes, but focus the annotation owner.
        let links = old
            .iter()
            .flat_map(|v| &v.links)
            .chain(next.iter().flat_map(|v| &v.links));
        for &link in links.flatten() {
            let (target, p) = row_parent(w, link)?;
            if p != project {
                return Err(RuntimeError::InvalidOperation("行标记不支持跨项目引用"));
            }
            edit.protect_note(link, target);
        }
        let mut notes = w.get::<RowAnnotations>(row).cloned().unwrap_or_default();
        if let Some(item) = next {
            Arc::make_mut(&mut notes.0).insert(T::KEY.into(), item);
        } else {
            Arc::make_mut(&mut notes.0).remove(T::KEY);
        }
        if notes.0.is_empty() {
            edit.ecs_mut().remove::<RowAnnotations>(row);
        } else {
            edit.ecs_mut().insert_linked(row, notes);
        }
        edit.protect_note(row, owner);
        edit.focus = Some(HistoryFocus {
            project: Some(project_id),
            factory: w.get::<FactoryId>(owner).copied(),
            universe: w.get::<UniverseId>(owner).copied(),
        });
        edit.commit(Outcome::meta(project_id), "编辑设备行标记")
    }
}

impl Edit<'_> {
    fn protect_note(&mut self, row: Entity, scope: Entity) {
        self.touch(row);
        invalidation(&mut self.world.w, scope).planning = self.rev;
    }
}

impl EntityLinks for RowAnnotations {
    fn remap(&self, map: &EntityMap) -> Option<Self> {
        let mut result = None;
        for (key, item) in self.0.iter() {
            for (i, link) in item.links.iter().enumerate() {
                if let Some(next) = link.and_then(|id| map.get(id)) {
                    let notes = result.get_or_insert_with(|| self.clone());
                    Arc::make_mut(&mut notes.0).get_mut(key).unwrap().links[i] = Some(next);
                }
            }
        }
        result
    }
}

pub(super) fn present(w: &World) -> bool {
    w.iter::<RowAnnotations>().next().is_some()
}

fn scopes(w: &World, project: Entity) -> impl Iterator<Item = Entity> {
    nodes::<FactoryId>(w, project).chain(nodes::<UniverseId>(w, project))
}

fn target(w: &World, scope: Entity) -> AnalysisScope {
    match w.get::<FactoryId>(scope) {
        Some(id) => AnalysisScope::Factory(*id),
        None => AnalysisScope::Universe(*part(w, scope)),
    }
}

// The first occurrence has an O(1) lookup. Build an index only if an
// annotation refers to a repeated leaf. Even a legacy file in which every
// row has the same ID requires only one extra pass per project.
fn repeated(w: &World, project: Entity) -> impl Iterator<Item = (Entity, AnnotationRow)> {
    scopes(w, project).flat_map(move |scope| {
        let mut counts = HashMap::new();
        let target = target(w, scope);
        nodes::<MechanicId>(w, scope).filter_map(move |row| {
            let mechanic = *part::<MechanicId>(w, row);
            if lookup(w, scope, mechanic).expect("row in scope").1 == row {
                return None;
            }
            let occurrence = counts.entry(mechanic).or_insert(0);
            *occurrence += 1;
            Some((
                row,
                AnnotationRow {
                    target,
                    mechanic,
                    occurrence: *occurrence,
                },
            ))
        })
    })
}

pub(super) fn load(w: &mut World, project: Entity, annotations: &[SavedRowAnnotation]) {
    let others = OnceCell::<HashMap<AnnotationRow, Entity>>::new();
    let entity = |w: &World, row: AnnotationRow| {
        let scope = scope_id(w, project, row.target).expect("validated annotation scope");
        if row.occurrence == 0 {
            return lookup(w, scope, row.mechanic).expect("validated owner").1;
        }
        others.get_or_init(|| repeated(w, project).map(|(id, a)| (a, id)).collect())[&row]
    };
    for note in annotations {
        let row = entity(w, note.owner);
        let links = note.links.iter().map(|a| a.map(|v| entity(w, v))).collect();
        if w.get::<RowAnnotations>(row).is_none() {
            w.insert_linked(row, RowAnnotations::default());
        }
        let notes = w.get_mut::<RowAnnotations>(row).unwrap();
        Arc::make_mut(&mut notes.0).insert(
            note.key.clone(),
            Stored {
                json: note.json.as_str().into(),
                links,
            },
        );
    }
}

pub(super) fn save(w: &World, project: Entity) -> Vec<SavedRowAnnotation> {
    let mut out = Vec::new();
    if !present(w) {
        return out;
    }
    let others = OnceCell::<HashMap<Entity, AnnotationRow>>::new();
    let address = |row: Entity| {
        let mechanic = *w.get::<MechanicId>(row)?;
        let scope = part::<ChildOf>(w, row).0;
        let first = lookup(w, scope, mechanic).expect("row in scope").1;
        Some(if first == row {
            AnnotationRow {
                target: target(w, scope),
                mechanic,
                occurrence: 0,
            }
        } else {
            others.get_or_init(|| repeated(w, project).collect())[&row]
        })
    };
    let notes = w.reader::<RowAnnotations>();
    for scope in scopes(w, project) {
        for row in nodes::<MechanicId>(w, scope) {
            let Some(all) = notes(row) else { continue };
            let owner = address(row).expect("live annotated row");
            for (key, item) in all.0.iter() {
                out.push(SavedRowAnnotation {
                    kind: RowAnnotationKind::Display,
                    owner,
                    key: key.clone(),
                    json: item.json.to_string(),
                    links: item.links.iter().map(|e| e.and_then(address)).collect(),
                });
            }
        }
    }
    out
}
