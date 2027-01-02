//! Authoritative domain storage. Stable file IDs and sibling order live
//! beside their components. Entity handles and revision stamps are local
//! to one session and never enter a project file or a worker snapshot.
use super::*;
use crate::settings::builtin_settings;
use crate::settings::{InspectionRegistry, InspectionSettings};
use metatorio_ecs::{Entity, EntityLinks, EntityMap, World};
use std::collections::BTreeMap;

mod annotations;
pub use annotations::{DisplayAnnotation, RowAnnotation, RowAnnotations};
pub(super) mod flows;
mod plan;
pub use plan::PlacementPolicy;
mod production;
mod proposal;
pub mod read;
mod restore;
mod tree;
mod write;
use tree::*;
mod quality;
mod rows;
pub use rows::Enabled;
pub use rows::ProjectDraft;
mod guard;
mod inventory;
pub use guard::SolveGenerations;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChildOf(pub Entity);
impl EntityLinks for ChildOf {
    fn remap(&self, map: &EntityMap) -> Option<Self> {
        map.get(self.0).map(Self)
    }
}

#[derive(Clone, PartialEq)]
struct Title(String);

/// The last revision of the actual value, independent of its position.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Changed(pub u64);

/// Identity of a file-editable project revision. Unlike Changed, it is
/// restored verbatim by history. An imported project starts at zero.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) struct Content(u64);

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Dependencies {
    /// Changes to a provider's project input, independent of planning settings.
    inventory: u64,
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
        invalidate_inputs(w, id, rev);
    }
}
fn invalidate_inventory(w: &mut World, id: Entity, rev: u64) {
    invalidate(w, id, rev);
    if rev != 0 {
        invalidation(w, id).inventory = rev;
    }
}
fn invalidate_inputs(w: &mut World, id: Entity, rev: u64) {
    if rev != 0 {
        let d = invalidation(w, id);
        d.inputs = rev;
        d.solve = rev;
        d.planning = rev;
    }
}
fn set_default_revision(w: &mut World, id: Entity, key: crate::SettingKey, rev: u64) {
    stored::<Defaults>(w, id).0.insert(key, rev);
}
fn scope_key(w: &World, scope: Entity) -> FactoryId {
    *part(w, scope)
}

/// The complete address is one component and the sibling key. The project
/// has one order even if two tables use the same numeric ID.
fn scope_nodes(
    w: &World,
    project: Entity,
) -> impl ExactSizeIterator<Item = (FactoryId, Entity)> + '_ {
    let keys = w.reader::<FactoryId>();
    nodes::<FactoryId>(w, project).map(move |e| (*keys(e).expect("scope key"), e))
}
fn scope_id(w: &World, project: Entity, scope: FactoryId) -> Option<Entity> {
    Some(lookup(w, project, scope)?.1)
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
}

impl DocumentWorld {
    fn next_instance() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("document instance exhausted")
    }

    pub(super) fn empty(registry: Arc<InspectionRegistry>) -> Self {
        let mut w = World::default();
        let root = w.spawn();
        w.insert(root, registry);
        Self {
            w,
            root,
            instance: Self::next_instance(),
            issued: Arc::default(),
        }
    }

    /// Install the initial, validated file before the first checkpoint.
    pub(super) fn mount(&mut self, projects: &[ProjectDocument]) {
        install(&mut self.w, self.root, projects, 0);
        self.issued = Arc::new(projects.iter().map(|p| p.id).collect());
    }
    pub(super) fn inspectors(&self) -> &Arc<InspectionRegistry> {
        part(&self.w, self.root)
    }
    fn export_project(&self, project: ProjectId) -> Result<ProjectDocument, RuntimeError> {
        Ok(ProjectDocument::read(&self.w, self.owner(project, None)?))
    }
    pub(super) fn export(&self) -> AppDocument {
        AppDocument::from_projects(materialize(&self.w, self.root))
    }

    pub(super) fn issued(&self, id: ProjectId) -> bool {
        self.issued.contains(&id)
    }
    pub(super) fn owner(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
    ) -> Result<Entity, RuntimeError> {
        let p = self
            .project(project)
            .ok_or(RuntimeError::ProjectNotFound(project))?;
        let Some(s) = scope else { return Ok(p) };
        scope_id(&self.w, p, s).ok_or(RuntimeError::FactoryNotFound {
            project,
            factory: s,
        })
    }

    pub(super) fn resolve(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
        store: Option<&PrototypeStore>,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        let (owner, mut effective) = self.production_inputs(project, scope, store)?;
        effective.extensions = self.inspectors().resolve(&self.w, owner)?;
        Ok(effective)
    }

    // Plan publication compares production inputs under the host lock.
    // Display providers may run arbitrary Clone/Serialize implementations.
    fn production_inputs(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
        store: Option<&PrototypeStore>,
    ) -> Result<(Entity, crate::ResolvedSettings), RuntimeError> {
        let owner = self.owner(project, scope)?;
        let mut effective = builtin_settings().resolve(&self.w, owner)?;
        if let Some(store) = store
            && let Some(limit) = self.raised_limit(project, scope, owner, store)?
        {
            effective.settings.quality_limit = Some(limit.to_owned());
        }
        Ok((owner, effective))
    }

    // An explicit local null also owns its floor. Inheriting scopes share
    // the project's floor, including references in sibling factories.
    fn raised_limit<'a>(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
        owner: Entity,
        store: &'a PrototypeStore,
    ) -> Result<Option<&'a str>, RuntimeError> {
        use crate::settings::{Setting, fields::QualityLimit};
        let local = scope.filter(|_| {
            matches!(
                self.w.get::<Setting<QualityLimit>>(owner),
                Some(Setting::Own(_))
            )
        });
        let level = self.increases(project, store)?.floor(local);
        Ok((level > 0).then(|| store.quality_order()[level].as_str()))
    }

    pub(super) fn content(&self, id: ProjectId) -> Option<Content> {
        Some(
            self.w
                .get::<Content>(self.project(id)?)
                .copied()
                .unwrap_or_default(),
        )
    }

    pub(super) fn authored(
        &mut self,
        project: ProjectId,
        revision: u64,
    ) -> Result<(), RuntimeError> {
        let entity = self.owner(project, None)?;
        self.w.insert(entity, Content(revision));
        Ok(())
    }

    fn project(&self, id: ProjectId) -> Option<Entity> {
        Some(lookup(&self.w, self.root, id)?.1)
    }
    fn scope(&self, p: ProjectId, s: FactoryId) -> Option<Entity> {
        scope_id(&self.w, self.project(p)?, s)
    }

    pub(super) fn row_update(&self, key: row::Address, base: u64) -> Option<DocumentUpdate> {
        let rows = read::ReadScope::at(self, self.scope(key.0, key.1)?);
        row::update(rows, key, base)
    }

    pub(super) fn snapshot_id(&self) -> DocumentId {
        DocumentId {
            root: self.root,
            storage: self.w.snapshot_id(),
            instance: self.instance,
            issued: self.issued.clone(),
        }
    }

    pub(super) fn new_branch_instance(&mut self) {
        self.instance = Self::next_instance();
    }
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

/// Both file allocation and component generations matter for a rollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DocumentId {
    storage: metatorio_ecs::SnapshotId,
    root: Entity,
    instance: u64,
    issued: Arc<BTreeSet<ProjectId>>,
}

use std::fmt;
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
        self.world.export_project(project)
    }

    /// Last publication that touched this project or one of its descendants.
    /// Compare only within the same workspace. Undo and redo also advance it.
    pub fn project_revision(&self, project: ProjectId) -> Result<u64, RuntimeError> {
        let owner = self.world.owner(project, None)?;
        Ok(guard::changed(self.world(), owner))
    }

    // A snapshot taken before attaching this state must not authorize edits
    // in its new workspace. Keep entity storage, revisions and history intact.
    pub fn renew_document_instance(&mut self) {
        self.world.new_branch_instance();
    }

    pub fn document_instance(&self) -> u64 {
        self.world.instance
    }

    pub fn planning_version(&self, p: ProjectId, s: FactoryId) -> Option<u64> {
        self.world.planning(p, s)
    }
    pub fn solve_version(&self, p: ProjectId, s: FactoryId) -> Option<u64> {
        self.world.solve(p, s)
    }
    /// Live document storage. Mutations are exclusive to transactions.
    pub fn world(&self) -> &World {
        &self.world.w
    }
    pub fn project_entity(&self, project: ProjectId) -> Option<Entity> {
        self.world.project(project)
    }
    pub fn scope_entity(&self, project: ProjectId, scope: FactoryId) -> Option<Entity> {
        self.world.scope(project, scope)
    }

    fn settings_owner(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
    ) -> Result<Entity, RuntimeError> {
        self.world.owner(project, scope)
    }
    /// Borrow one live field without copying an entire planning profile.
    /// A field's stored value can be lower than a loaded catalog's implicit
    /// quality floor. Calculations use `resolved_inputs` for the latter.
    pub fn setting<F: crate::settings::SettingField>(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
    ) -> Result<&F::Value, RuntimeError> {
        crate::settings::Setting::<F>::resolve(self.world(), self.settings_owner(project, scope)?)
    }

    pub fn resolved_settings(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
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
        target: FactoryId,
    ) -> Result<impl Iterator<Item = MechanicId> + '_, RuntimeError> {
        let parent = self.settings_owner(project, Some(target))?;
        let id = self.world().reader::<MechanicId>();
        Ok(nodes::<MechanicId>(self.world(), parent)
            .map(move |e| *id(e).expect("mechanic without a stable ID")))
    }

    /// Borrow the roles on a production row, including item and peer
    /// bindings for routes without a machine. Other entities return None.
    pub fn production(
        &self,
        id: Entity,
    ) -> Option<metatorio_core::mechanic::MechanicComponents<'_>> {
        mechanism::query(self.world(), id)
    }
}
