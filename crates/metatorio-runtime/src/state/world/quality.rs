//! Quality references belong to a scope, not a particular catalog or a
//! previous solve. Count names, not ranks. Disabled rows and zero-weight
//! terms have explicit references too, even when no LP column uses them.
use super::*;
use crate::document::LocatedExternalInput;
use crate::settings::{Setting, SettingField};
use consistency::quality::{Layer, Scan};
use metatorio_core::{DualVar, LocatedDualVar, mechanic::MechanicRefs};

fn row_refs<'a>(w: &'a World) -> impl Fn(Entity) -> MechanicRefs<'a> {
    let local = mechanism::reader(w);
    let cargo = rows::cargo_reader(w);
    move |entity| match cargo(entity) {
        Some(item) => MechanicRefs {
            item: Some(item),
            ..Default::default()
        },
        None => local(entity)
            .expect("mechanic without local or cargo components")
            .references(),
    }
}

#[derive(Clone, Default, PartialEq)]
struct Counts(BTreeMap<Box<str>, usize>);

impl Counts {
    fn add(&mut self, name: &str) {
        if let Some(count) = self.0.get_mut(name) {
            *count += 1;
        } else {
            self.0.insert(name.into(), 1);
        }
    }

    fn subtract(&mut self, name: &str, n: usize) {
        let count = self.0.get_mut(name).expect("uncounted quality");
        *count -= n;
        if *count == 0 {
            self.0.remove(name);
        }
    }

    fn rows(w: &World, entities: impl IntoIterator<Item = Entity>) -> Self {
        Self::count(entities.into_iter().map(row_refs(w)))
    }

    fn count<'a>(rows: impl Iterator<Item = MechanicRefs<'a>>) -> Self {
        let mut counts = Self::default();
        for id in rows.flat_map(MechanicRefs::quality_ids) {
            counts.add(&id.quality);
        }
        counts
    }
}

// Keep target and source updates independent from the large machine list.
#[derive(Clone, Default)]
struct QualityRefs {
    mechanics: Arc<Counts>,
    flows: Arc<Counts>,
}

impl QualityRefs {
    fn level(&self, order: &[String]) -> usize {
        self.mechanics
            .0
            .keys()
            .chain(self.flows.0.keys())
            .map(|name| consistency::level(order, name))
            .max()
            .unwrap_or(0)
    }
}

fn flow_counts<F: Send + Sync + 'static, P: Send + Sync + 'static>(
    w: &World,
    scope: Entity,
    base: impl Fn(&F) -> &DualVar,
    external: impl Fn(&P) -> &F,
) -> Counts {
    let mut counts = Counts::default();
    let mut add = |flow: &F| {
        if let Some(name) = consistency::flow_quality(base(flow)) {
            counts.add(name);
        }
    };
    for target in nodes::<TargetId>(w, scope) {
        add(&part::<FlowTarget<F>>(w, target).flow);
    }
    for expr in nodes::<TargetExpressionId>(w, scope) {
        for term in nodes::<TargetTermId>(w, expr) {
            add(&part::<TargetTerm<F>>(w, term).flow);
        }
    }
    for input in nodes::<ExternalInputId>(w, scope) {
        add(external(part(w, input)));
    }
    counts
}

/// After reconciling the affected tables, read the installed components.
/// A reorder with identical values does not change the multiset.
pub(super) fn rebuild(w: &mut World, scope: Entity, rows_changed: bool, flows_changed: bool) {
    let new = w.get::<QualityRefs>(scope).is_none();
    if new || rows_changed {
        let rows = Counts::rows(w, nodes::<MechanicId>(w, scope));
        stored::<QualityRefs>(w, scope).mechanics = Arc::new(rows);
    }
    if new || flows_changed {
        let flows = if w.get::<FactoryId>(scope).is_some() {
            flow_counts::<DualVar, ExternalInput>(w, scope, |f| f, |e| &e.flow)
        } else {
            flow_counts::<LocatedDualVar, LocatedExternalInput>(w, scope, |f| &f.flow, |e| &e.flow)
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
    adjust(w, scope, Counts::default(), Counts::rows(w, [id]));
}
pub(super) fn remove_row(w: &mut World, scope: Entity, id: Entity) {
    adjust(w, scope, Counts::rows(w, [id]), Counts::default());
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
    adjust(w, scope, Counts::count(once(old)), Counts::count(once(new)));
}

fn adjust(w: &mut World, scope: Entity, before: Counts, after: Counts) {
    // Temperature edits, toggles and moves between surfaces usually keep
    // exactly the same references. Do not detach the scope's CoW page.
    if before != after {
        let refs = w.get_mut::<QualityRefs>(scope).expect("unindexed factory");
        let counts = Arc::make_mut(&mut refs.mechanics);
        for (name, n) in after.0 {
            *counts.0.entry(name).or_default() += n;
        }
        for (name, n) in before.0 {
            counts.subtract(&name, n);
        }
    }
}

struct LiveLayer<'a>(&'a World, Entity);
impl Layer for LiveLayer<'_> {
    fn own<F: SettingField>(&self) -> Option<&F::Value> {
        match part::<Setting<F>>(self.0, self.1) {
            Setting::Own(value) => Some(value),
            Setting::Inherit(parent) => {
                debug_assert_eq!(part::<ChildOf>(self.0, self.1).0, *parent);
                None
            }
        }
    }
}

pub(super) fn increases(w: &World, project: Entity, order: &[String]) -> consistency::Increases {
    if order.len() < 2 {
        return consistency::Increases::default();
    }
    let mut scan = Scan::new(order, &LiveLayer(w, project));
    let scopes = nodes::<FactoryId>(w, project)
        .map(|e| (AnalysisScope::Factory(*part(w, e)), e))
        .chain(nodes::<UniverseId>(w, project).map(|e| (AnalysisScope::Universe(*part(w, e)), e)));
    for (scope, id) in scopes {
        scan.scope(scope, &LiveLayer(w, id), || {
            part::<QualityRefs>(w, id).level(order)
        });
    }
    scan.result
}

impl DocumentWorld {
    pub(in crate::state) fn increases(
        &self,
        project: ProjectId,
        order: &[String],
    ) -> Result<consistency::Increases, RuntimeError> {
        let id = self
            .project(project)
            .ok_or(RuntimeError::ProjectNotFound(project))?;
        Ok(increases(&self.w, id, order))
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
        let mut required = self.world.increases(p, order)?;
        let old = &self.state.world;
        if self.world.context(p) == old.context(p)
            && let Ok(prior) = old.increases(p, order)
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
                Setting::<QualityLimit>::Own(Some(order[above].clone())),
            );
        }
        self.settings_changed = Some(p);
        Ok(true)
    }
}

impl DocumentWorld {
    pub(super) fn implicit_quality(
        &self,
        p: ProjectId,
        store: &PrototypeStore,
    ) -> consistency::ImplicitQuality {
        use crate::settings::fields::QualityLimit;
        let Ok(required) = self.increases(p, store.quality_order()) else {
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
