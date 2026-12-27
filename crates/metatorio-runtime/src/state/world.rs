//! Authoritative domain storage. Stable file IDs and sibling order live
//! beside their components. Entity handles and revision stamps are local
//! to one session and never enter a project file or a worker snapshot.
use super::*;
use crate::settings::{InspectionRegistry, InspectionSettings};
use crate::{UniverseDocument, UniverseId, settings::builtin_settings};
use metatorio_ecs::{Entity, EntityLinks, EntityMap, World};
use std::{collections::BTreeMap, sync::OnceLock};

pub mod read;
mod tree;
use tree::*;
mod quality;
mod rows;
pub use rows::Enabled;
mod guard;
pub(super) use guard::ordered;
pub use guard::{Generations, SolveGenerations};
use guard::{same_expressions, same_targets};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChildOf(pub Entity);
impl EntityLinks for ChildOf {
    fn remap(&self, map: &EntityMap) -> Option<Self> {
        map.get(self.0).map(Self)
    }
}

#[derive(Clone)]
struct Schema {
    version: u32,
    needs_update: bool,
}
impl From<&AppDocument> for Schema {
    fn from(doc: &AppDocument) -> Self {
        Self {
            version: doc.schema_version,
            needs_update: doc.schema_version != doc.required_schema_version(),
        }
    }
}
#[derive(Clone)]
struct Title(String);

/// The last revision of the actual value, independent of its position.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Changed(pub u64);

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Dependencies {
    inputs: u64,
    solve: u64,
    planning: u64,
}

#[derive(Default, Clone, PartialEq, Eq)]
struct Defaults(BTreeMap<crate::SettingKey, u64>);

fn stored<T: Clone + Default + Send + Sync + 'static>(w: &mut World, id: Entity) -> &mut T {
    if w.get::<T>(id).is_none() {
        w.insert(id, T::default());
    }
    w.get_mut::<T>(id).unwrap()
}
fn invalidation(w: &mut World, id: Entity) -> &mut Dependencies {
    stored(w, id)
}
fn invalidate(w: &mut World, id: Entity, rev: u64) {
    if rev != 0 {
        w.insert(id, Changed(rev));
        w.insert(
            id,
            Dependencies {
                inputs: rev,
                solve: rev,
                planning: rev,
            },
        );
    }
}
fn set_default_revision(w: &mut World, id: Entity, key: crate::SettingKey, rev: u64) {
    stored::<Defaults>(w, id).0.insert(key, rev);
}
fn scope_index(w: &World, project: Entity, scope: AnalysisScope) -> Option<(usize, Entity)> {
    match scope {
        AnalysisScope::Factory(id) => lookup(w, project, id),
        AnalysisScope::Universe(id) => lookup(w, project, id),
    }
}
fn scope_id(w: &World, project: Entity, scope: AnalysisScope) -> Option<Entity> {
    Some(scope_index(w, project, scope)?.1)
}

#[derive(Clone)]
pub(super) struct DocumentWorld {
    w: World,
    root: Entity,
    // Read snapshots and edits are part of the same publication lifetime.
    // Cloning the runtime creates a new one.
    instance: u64,
    // Project IDs also address open file bindings. Never reuse even a
    // closed ID from a discarded branch for another import.
    issued: Arc<BTreeSet<ProjectId>>,
    frames: OnceLock<Arc<Generations>>,
}

impl DocumentWorld {
    fn next_instance() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("document instance exhausted")
    }

    pub(super) fn with_inspectors(doc: &AppDocument, registry: Arc<InspectionRegistry>) -> Self {
        let mut w = World::default();
        let root = w.spawn();
        w.insert(root, registry);
        w.insert(root, Schema::from(doc));
        reconcile(&mut w, root, &[], &doc.projects, 0);
        Self {
            w,
            root,
            instance: Self::next_instance(),
            issued: Arc::new(doc.projects.iter().map(|p| p.id).collect()),
            frames: OnceLock::new(),
        }
    }
    pub(super) fn inspectors(&self) -> &Arc<InspectionRegistry> {
        part(&self.w, self.root)
    }
    pub(super) fn attach_inspectors(
        &mut self,
        doc: &AppDocument,
        registry: Arc<InspectionRegistry>,
    ) {
        // A new host can activate previously opaque inputs. Reject guards
        // and pending work from the old host, but keep live entity handles.
        self.instance = Self::next_instance();
        self.w.insert(self.root, registry.clone());
        let projects: Vec<_> = nodes::<ProjectId>(&self.w, self.root).collect();
        for (owner, project) in projects.into_iter().zip(&doc.projects) {
            registry.write(&mut self.w, owner, None, &project.inspection_settings);
            let children: Vec<_> = nodes::<FactoryId>(&self.w, owner)
                .chain(nodes::<UniverseId>(&self.w, owner))
                .collect();
            let options = project
                .factories
                .iter()
                .map(|f| &f.inspection_settings)
                .chain(project.universes.iter().map(|u| &u.inspection_settings));
            for (id, layer) in children.into_iter().zip(options) {
                registry.write(&mut self.w, id, Some(owner), layer);
            }
        }
    }

    pub(super) fn export(&self) -> AppDocument {
        AppDocument {
            schema_version: part::<Schema>(&self.w, self.root).version,
            projects: materialize(&self.w, self.root),
        }
    }

    pub(super) fn needs_schema_update(&self) -> bool {
        part::<Schema>(&self.w, self.root).needs_update
    }
    pub(super) fn issued(&self, id: ProjectId) -> bool {
        self.issued.contains(&id)
    }
    pub(super) fn owner(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
    ) -> Result<Entity, RuntimeError> {
        let p = self
            .project(project)
            .ok_or(RuntimeError::ProjectNotFound(project))?;
        let Some(s) = scope else { return Ok(p) };
        scope_id(&self.w, p, s).ok_or_else(|| match s {
            AnalysisScope::Factory(factory) => RuntimeError::FactoryNotFound { project, factory },
            AnalysisScope::Universe(universe) => {
                RuntimeError::UniverseNotFound { project, universe }
            }
        })
    }

    pub(super) fn resolve(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
        store: Option<&PrototypeStore>,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        use crate::settings::{Setting, fields::QualityLimit};
        let owner = self.owner(project, scope)?;
        let mut effective = builtin_settings().resolve(&self.w, owner)?;
        effective.extensions = self.inspectors().resolve(&self.w, owner)?;
        if let Some(store) = store {
            let owns = scope.is_some()
                && matches!(
                    self.w.get::<Setting<QualityLimit>>(owner),
                    Some(Setting::Own(_))
                );
            effective = self
                .increases(project, store.quality_order())?
                .apply(store, scope, owns, effective);
        }
        Ok(effective)
    }

    fn project(&self, id: ProjectId) -> Option<Entity> {
        Some(lookup(&self.w, self.root, id)?.1)
    }
    fn scope(&self, p: ProjectId, s: AnalysisScope) -> Option<Entity> {
        scope_id(&self.w, self.project(p)?, s)
    }

    /// Structural transactions and history jumps reconcile stable keys,
    /// preserving handles and independent extension columns on survivors.
    pub(super) fn publish(&mut self, before: &AppDocument, after: &AppDocument, rev: u64) {
        self.frames.take();
        Arc::make_mut(&mut self.issued).extend(after.projects.iter().map(|p| p.id));
        if before
            .projects
            .iter()
            .map(|p| p.id)
            .ne(after.projects.iter().map(|p| p.id))
        {
            self.w.insert(self.root, Changed(rev));
        }
        self.w.insert(self.root, Schema::from(after));
        reconcile(
            &mut self.w,
            self.root,
            &before.projects,
            &after.projects,
            rev,
        );
    }

    pub(super) fn row(&self, p: ProjectId, s: AnalysisScope, key: MechanicId) -> Option<row::Row> {
        let w = &self.w;
        let (project, owner) = lookup(w, self.root, p)?;
        let (scope, table) = scope_index(w, owner, s)?;
        let (index, id) = lookup(w, table, key)?;
        let pos = row::Position {
            project,
            scope,
            index,
        };
        Some(match s {
            AnalysisScope::Factory(_) => row::Row::Factory(pos, MechanicEntry::read(w, id)),
            AnalysisScope::Universe(_) => {
                row::Row::Universe(pos, crate::UniverseMechanicEntry::read(w, id))
            }
        })
    }

    pub(super) fn quality_verified(
        &self,
        row: &row::Row,
        before: &AppDocument,
        order: &[String],
    ) -> bool {
        if order.len() < 2 {
            return true;
        }
        if row.changes_quality(before, order) {
            return false;
        }
        let project = row.project(before);
        self.increases(project.id, order)
            .is_ok_and(|q| q.is_empty())
    }

    /// Replace exactly one row and publish its actual component values.
    pub(super) fn publish_row(
        &mut self,
        row: &row::Row,
        before: &AppDocument,
        rev: u64,
    ) -> row::Row {
        self.frames.take();
        let (project, scope, key) = row.identity(before);
        let (row::Row::Factory(pos, _) | row::Row::Universe(pos, _)) = row;
        let owner = at(&self.w, self.root, pos.project, project);
        let parent = match scope {
            AnalysisScope::Factory(f) => at(&self.w, owner, pos.scope, f),
            AnalysisScope::Universe(u) => at(&self.w, owner, pos.scope, u),
        };
        let id = at(&self.w, parent, pos.index, key);
        let w = &mut self.w;
        for changed in [owner, parent, id] {
            w.insert(changed, Changed(rev));
        }
        invalidation(w, parent).solve = rev;
        quality::replace_row(w, parent, id, |w| match row {
            row::Row::Factory(pos, v) => {
                let old = &before.projects[pos.project].factories[pos.scope].mechanics[pos.index];
                v.put(w, id, parent, Some(old), rev);
                row::Row::Factory(*pos, MechanicEntry::read(w, id))
            }
            row::Row::Universe(pos, v) => {
                let old = &before.projects[pos.project].universes[pos.scope].mechanics[pos.index];
                v.put(w, id, parent, Some(old), rev);
                row::Row::Universe(*pos, crate::UniverseMechanicEntry::read(w, id))
            }
        })
    }

    fn ordered_nodes(&self) -> Vec<Entity> {
        let mut out = Vec::new();
        collect::<ProjectDocument>(&self.w, self.root, &mut out);
        out.push(self.root);
        out
    }
    fn versions(&self, id: Entity) -> (Option<&Changed>, Option<&Dependencies>, Option<&Defaults>) {
        (self.w.get(id), self.w.get(id), self.w.get(id))
    }
}
impl DocumentWorld {
    pub(super) fn independent(&self) -> Self {
        let (w, remap) = self.w.restored_after(&World::default());
        Self {
            w,
            root: remap.resolve(self.root),
            instance: Self::next_instance(),
            ..self.clone()
        }
    }
}
impl PartialEq for DocumentWorld {
    fn eq(&self, other: &Self) -> bool {
        self.inspectors().equivalent(other.inspectors())
            && self.issued == other.issued
            && self.export() == other.export()
            && self
                .ordered_nodes()
                .into_iter()
                .map(|e| self.versions(e))
                .eq(other.ordered_nodes().into_iter().map(|e| other.versions(e)))
    }
}
impl fmt::Debug for DocumentWorld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentWorld")
            .field("root", &self.root)
            .field("issued", &self.issued)
            .finish_non_exhaustive()
    }
}

impl RuntimeState {
    /// Materialize just the requested project from the live columns for
    /// storage or transfer. This never serializes session entity handles.
    pub fn export_project(&self, project: ProjectId) -> Result<ProjectDocument, RuntimeError> {
        let id = self
            .project_entity(project)
            .ok_or(RuntimeError::ProjectNotFound(project))?;
        Ok(ProjectDocument::read(self.world(), id))
    }

    pub(crate) fn document_instance(&self) -> u64 {
        self.world.instance
    }

    pub(crate) fn planning_version(&self, p: ProjectId, s: AnalysisScope) -> Option<u64> {
        self.world.planning(p, s)
    }
    pub(crate) fn solve_version(&self, p: ProjectId, s: AnalysisScope) -> Option<u64> {
        self.world.solve(p, s)
    }
    /// Live document storage. Mutations are exclusive to transactions.
    pub fn world(&self) -> &World {
        &self.world.w
    }
    pub fn project_entity(&self, project: ProjectId) -> Option<Entity> {
        self.world.project(project)
    }
    pub fn scope_entity(&self, project: ProjectId, scope: AnalysisScope) -> Option<Entity> {
        self.world.scope(project, scope)
    }

    fn settings_owner(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
    ) -> Result<Entity, RuntimeError> {
        self.world.owner(project, scope)
    }
    /// Borrow one live field without copying an entire planning profile.
    /// A field's stored value can be lower than a loaded catalog's implicit
    /// quality floor. Calculations use `resolved_inputs` for the latter.
    pub fn setting<F: crate::settings::SettingField>(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
    ) -> Result<&F::Value, RuntimeError> {
        crate::settings::Setting::<F>::resolve(self.world(), self.settings_owner(project, scope)?)
    }

    pub fn resolved_settings(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        self.world.resolve(project, scope, None)
    }
    /// Find a direct child in a typed stable ID namespace.
    pub fn child_entity<K: Copy + Eq + std::hash::Hash + Send + Sync + 'static>(
        &self,
        parent: Entity,
        key: K,
    ) -> Option<Entity> {
        Some(lookup(self.world(), parent, key)?.1)
    }
    /// Stable IDs in the live sibling order, including disabled and cargo
    /// rows. Sparse column order can differ after a drag or an undo.
    pub(super) fn ordered_mechanic_ids(
        &self,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Result<impl Iterator<Item = MechanicId> + '_, RuntimeError> {
        let parent = self.settings_owner(project, Some(target))?;
        let id = self.world().reader::<MechanicId>();
        Ok(nodes::<MechanicId>(self.world(), parent)
            .map(move |e| *id(e).expect("mechanic without a stable ID")))
    }

    /// Query the same machine, module, fuel and temperature roles used
    /// for ordinary and located production. Cargo has no local roles.
    pub fn production(
        &self,
        id: Entity,
    ) -> Option<metatorio_core::mechanic::MechanicComponents<'_>> {
        mechanism::query(self.world(), id)
    }
}
