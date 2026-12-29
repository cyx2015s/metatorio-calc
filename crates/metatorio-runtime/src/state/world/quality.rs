//! Quality references belong to a scope, not a particular catalog or a
//! previous solve. Count names, not ranks. Disabled machines remain
//! configured. Zero-weight terms impose no minimum quality.
use super::*;
use crate::flow::FlowKey;
use crate::settings::{Setting, SettingField};
mod levels;
use levels::{Layer, Scan};
use metatorio_core::{DualVar, LocatedDualVar, ProcessKey, mechanic::MechanicRefs};

fn row_refs<'a>(w: &'a World) -> impl Fn(Entity) -> MechanicRefs<'a> {
    let local = mechanism::reader(w);
    let item = w.reader::<mechanism::Item>();
    move |entity| match local(entity) {
        Some(roles) => roles.references(),
        None => MechanicRefs {
            item: Some(item(entity).expect("cargo item").value()),
            ..Default::default()
        },
    }
}

#[derive(Clone, Default, PartialEq)]
struct Counts<K = String>(BTreeMap<K, usize>);

impl<K: Ord> Counts<K> {
    fn add<Q: Ord + ?Sized + ToOwned<Owned = K>>(&mut self, key: &Q)
    where
        K: std::borrow::Borrow<Q>,
    {
        if let Some(count) = self.0.get_mut(key) {
            *count += 1;
        } else {
            self.0.insert(key.to_owned(), 1);
        }
    }

    fn subtract<Q: Ord + ?Sized>(&mut self, key: &Q, n: usize)
    where
        K: std::borrow::Borrow<Q>,
    {
        let count = self.0.get_mut(key).expect("uncounted reference");
        *count -= n;
        if *count == 0 {
            self.0.remove(key);
        }
    }

    fn adjust(dst: &mut Arc<Self>, before: Self, after: Self)
    where
        K: Clone,
    {
        if before == after {
            return;
        }
        let counts = Arc::make_mut(dst);
        for (key, n) in after.0 {
            *counts.0.entry(key).or_default() += n;
        }
        for (key, n) in before.0 {
            counts.subtract(&key, n);
        }
    }
}

// Keep only identities here. Reinstalling a catalog may change a mode's
// ports without an edit, and a saved project may be examined offline.
#[derive(Default, PartialEq)]
struct Rows {
    grades: Counts,
    processes: Counts<ProcessKey>,
}

impl Rows {
    fn read(w: &World, entities: impl IntoIterator<Item = Entity>) -> Self {
        Self::count(entities.into_iter().map(row_refs(w)))
    }

    fn count<'a>(rows: impl Iterator<Item = MechanicRefs<'a>>) -> Self {
        let mut counts = Self::default();
        for row in rows {
            for id in row.quality_ids() {
                counts.grades.add(id.quality.as_str());
            }
            if let Some(key) = row.process {
                counts.processes.add(key);
            }
        }
        counts
    }
}

// Independent CoW sets: an edit to modules must not detach the process
// index or the references on targets and supplies.
#[derive(Clone, Default)]
struct QualityRefs {
    mechanics: Arc<Counts>,
    processes: Arc<Counts<ProcessKey>>,
    flows: Arc<Counts>,
}

impl QualityRefs {
    fn level(&self, store: &PrototypeStore) -> usize {
        let order = store.quality_order();
        // Missing choices remain editable. The solve and plan checks give
        // their precise diagnostic. Never infer a grade from opaque JSON.
        let modes = self
            .processes
            .0
            .keys()
            .filter_map(|key| key.get(store).ok())
            .flat_map(|mode| mode.grades());
        self.mechanics
            .0
            .keys()
            .chain(self.flows.0.keys())
            .map(String::as_str)
            .chain(modes)
            .map(|name| consistency::level(order, name))
            .max()
            .unwrap_or(0)
    }
}

fn flow_counts<F: FlowKey>(w: &World, scope: Entity) -> Counts {
    let mut counts = Counts::default();
    let mut add = |flow: &F| {
        if let Some(name) = consistency::flow_quality(flow.flow()) {
            counts.add(name);
        }
    };
    for target in nodes::<TargetId>(w, scope) {
        add(&part::<FlowTarget<F>>(w, target).flow);
    }
    for expr in nodes::<TargetExpressionId>(w, scope) {
        for term in nodes::<TargetTermId>(w, expr) {
            if let Some(flow) = part::<TargetTerm<F>>(w, term).active_flow() {
                add(flow);
            }
        }
    }
    for input in nodes::<ExternalInputId>(w, scope) {
        add(&part::<ExternalInput<F>>(w, input).flow);
    }
    counts
}

/// After reconciling the affected tables, read the installed components.
/// A reorder with identical values does not change the multiset.
pub(super) fn rebuild(w: &mut World, scope: Entity, rows_changed: bool, flows_changed: bool) {
    let new = w.get::<QualityRefs>(scope).is_none();
    if new || rows_changed {
        let rows = Rows::read(w, nodes::<MechanicId>(w, scope));
        let refs = stored::<QualityRefs>(w, scope);
        refs.mechanics = Arc::new(rows.grades);
        refs.processes = Arc::new(rows.processes);
    }
    if new || flows_changed {
        let flows = if w.get::<FactoryId>(scope).is_some() {
            flow_counts::<DualVar>(w, scope)
        } else {
            flow_counts::<LocatedDualVar>(w, scope)
        };
        stored::<QualityRefs>(w, scope).flows = Arc::new(flows);
    }
}

pub(super) fn change_flow(
    w: &mut World,
    scope: Entity,
    old: Option<&DualVar>,
    new: Option<&DualVar>,
) {
    let old = old.and_then(consistency::flow_quality);
    let new = new.and_then(consistency::flow_quality);
    if old != new {
        let refs = w.get_mut::<QualityRefs>(scope).expect("unindexed factory");
        let counts = Arc::make_mut(&mut refs.flows);
        if let Some(name) = old {
            counts.subtract(name, 1);
        }
        if let Some(name) = new {
            counts.add(name);
        }
    }
}

pub(super) fn add_row(w: &mut World, scope: Entity, id: Entity) {
    adjust(w, scope, Rows::default(), Rows::read(w, [id]));
}
pub(super) fn remove_row(w: &mut World, scope: Entity, id: Entity) {
    adjust(w, scope, Rows::read(w, [id]), Rows::default());
}

/// A setting unrelated to modules (including a compatible machine
/// change) must not traverse the full module and beacon configuration.
/// Shared slots in the two World frames are necessarily unchanged.
pub(super) fn change_row(previous: &World, w: &mut World, scope: Entity, id: Entity) {
    let mut old = row_refs(previous)(id);
    let mut new = row_refs(w)(id);
    if old
        .modules
        .zip(new.modules)
        .is_some_and(|(a, b)| std::ptr::eq(a, b))
    {
        old.modules = None;
        new.modules = None;
    }
    adjust(w, scope, Rows::count(once(old)), Rows::count(once(new)));
}

fn adjust(w: &mut World, scope: Entity, before: Rows, after: Rows) {
    // Temperature edits and moves between surfaces need not detach any page.
    if before != after {
        let refs = w.get_mut::<QualityRefs>(scope).expect("unindexed factory");
        Counts::adjust(&mut refs.mechanics, before.grades, after.grades);
        Counts::adjust(&mut refs.processes, before.processes, after.processes);
    }
}

fn increases(w: &World, project: Entity, store: &PrototypeStore) -> consistency::Increases {
    let order = store.quality_order();
    if order.len() < 2 {
        return consistency::Increases::default();
    }
    let mut scan = Scan::new(order, &Layer(w, project));
    let scopes = nodes::<FactoryId>(w, project)
        .map(|e| (AnalysisScope::Factory(*part(w, e)), e))
        .chain(nodes::<UniverseId>(w, project).map(|e| (AnalysisScope::Universe(*part(w, e)), e)));
    for (scope, id) in scopes {
        scan.scope(scope, &Layer(w, id), || {
            part::<QualityRefs>(w, id).level(store)
        });
    }
    scan.result
}

impl DocumentWorld {
    pub(in crate::state) fn increases(
        &self,
        project: ProjectId,
        store: &PrototypeStore,
    ) -> Result<consistency::Increases, RuntimeError> {
        let id = self
            .project(project)
            .ok_or(RuntimeError::ProjectNotFound(project))?;
        Ok(increases(&self.w, id, store))
    }
}

// Offline files may contain an implicit ceiling. Persist the prior floor
// only while the user has not changed this limit or its owner.
impl Edit<'_> {
    pub(in crate::state) fn apply_quality_floor(
        &mut self,
        p: ProjectId,
        store: &PrototypeStore,
    ) -> Result<bool, RuntimeError> {
        use crate::settings::fields::QualityLimit;
        let order = store.quality_order();
        if order.len() < 2 {
            return Ok(false);
        }
        let mut required = self.world.increases(p, store)?;
        let old = &self.state.world;
        if self.world.context(p) == old.context(p)
            && let Ok(prior) = old.increases(p, store)
        {
            if self.setting::<QualityLimit>(p, None)?
                == self.state.setting::<QualityLimit>(p, None)?
            {
                required.shared = required.shared.max(prior.shared);
            }
            for (scope, above) in prior.local {
                let Some(owner) = self.world.scope(p, scope) else {
                    continue;
                };
                if !matches!(
                    self.ecs().get::<Setting<QualityLimit>>(owner),
                    Some(Setting::Own(_))
                ) || self.setting::<QualityLimit>(p, Some(scope))?
                    != self.state.setting::<QualityLimit>(p, Some(scope))?
                {
                    continue;
                }
                if let Some((_, current)) = required.local.iter_mut().find(|(s, _)| *s == scope) {
                    *current = (*current).max(above);
                } else {
                    required.local.push((scope, above));
                }
            }
        }
        if required.is_empty() {
            return Ok(false);
        }
        if required.shared > 0 {
            self.set_default::<QualityLimit>(p, Some(order[required.shared].clone()))?;
        }
        for (scope, above) in required.local {
            let owner = self.world.owner(p, Some(scope))?;
            self.ecs_mut().insert_linked(
                owner,
                Setting::<QualityLimit>::own(Some(order[above].clone())),
            );
        }
        self.settings_changed = Some(p);
        Ok(true)
    }
}

impl DocumentWorld {
    pub(in crate::state) fn implicit_quality(
        &self,
        p: ProjectId,
        store: &PrototypeStore,
    ) -> consistency::ImplicitQuality {
        use crate::settings::fields::QualityLimit;
        let Ok(required) = self.increases(p, store) else {
            return Default::default();
        };
        let mut out = consistency::ImplicitQuality {
            shared: required.shared,
            ..Default::default()
        };
        let mut add = |scope, level| match scope {
            AnalysisScope::Factory(f) => {
                out.factories.insert(f, level);
            }
            AnalysisScope::Universe(u) => {
                out.universes.insert(u, level);
            }
        };
        if required.shared > 0 {
            for scope in self.scope_ids(p) {
                let e = self.scope(p, scope).expect("live scope");
                if matches!(
                    self.w.get::<Setting<QualityLimit>>(e),
                    Some(Setting::Inherit(_))
                ) {
                    add(scope, required.shared);
                }
            }
        }
        for (scope, above) in required.local {
            add(scope, above);
        }
        out
    }
}
