//! Quality references belong to a scope, not a particular catalog or a
//! previous solve. Count names, not ranks. Disabled rows and zero-weight
//! terms have explicit references too, even when no LP column uses them.
use super::*;
use crate::document::LocatedExternalInput;
use crate::settings::{Setting, SettingField};
use consistency::quality::{Layer, Scan};
use metatorio_core::{DualVar, LocatedDualVar};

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

    fn rows(w: &World, entities: impl IntoIterator<Item = Entity>) -> Self {
        let local = mechanism::reader(w);
        let cargo = rows::cargo_reader(w);
        let mut counts = Self::default();
        for entity in entities {
            if let Some(item) = cargo(entity) {
                counts.add(&item.quality);
            } else {
                let data = local(entity).expect("mechanic without local or cargo components");
                for id in data.references().quality_ids() {
                    counts.add(&id.quality);
                }
            }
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

/// For replacement of one existing entity, including undo and redo.
/// Inspect the actual installed components on both sides of the write.
/// Never lose a second mention of the same quality when removing the first.
pub(super) fn replace_row<T>(
    w: &mut World,
    scope: Entity,
    id: Entity,
    write: impl FnOnce(&mut World) -> T,
) -> T {
    let before = Counts::rows(w, [id]);
    let result = write(w);
    let after = Counts::rows(w, [id]);
    // Temperature edits, toggles and moves between surfaces usually keep
    // exactly the same references. Do not detach the scope's CoW page.
    if before != after {
        let refs = w.get_mut::<QualityRefs>(scope).expect("unindexed factory");
        let counts = &mut Arc::make_mut(&mut refs.mechanics).0;
        for (name, n) in after.0 {
            *counts.entry(name).or_default() += n;
        }
        for (name, n) in before.0 {
            let count = counts.get_mut(&name).expect("uncounted row quality");
            *count -= n;
            if *count == 0 {
                counts.remove(&name);
            }
        }
    }
    result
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
