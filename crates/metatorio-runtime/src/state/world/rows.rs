//! The two kinds of factory share the same document operations. Native
//! Factorio coefficients and candidate expansion stay in metatorio-core.
use super::*;
use crate::document::{LocatedExternalInput, UniverseMechanicEntry};
use metatorio_core::{DualVar, LocatedDualVar, OrbitalCargoMechanic};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Enabled(pub bool);

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Place {
    Local(Location),
    Export(OrbitalCargoMechanic),
    Drop(OrbitalCargoMechanic),
}

pub(super) fn cargo_reader<'a>(
    w: &'a World,
) -> impl Fn(Entity) -> Option<&'a metatorio_core::IdWithQuality> + 'a {
    let place = w.reader::<Place>();
    move |id| match place(id)? {
        Place::Export(cargo) | Place::Drop(cargo) => Some(&cargo.item),
        Place::Local(_) => None,
    }
}

impl Node for MechanicEntry {
    type Id = MechanicId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, old: Option<&Self>, _: u64) {
        w.insert(id, Enabled(self.enabled));
        if old.is_none_or(|v| v.mechanic != self.mechanic) {
            mechanism::write(w, id, &self.mechanic);
        }
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            enabled: part::<Enabled>(w, id).0,
            mechanic: mechanism::read(w, id),
        }
    }
}
impl Node for UniverseMechanicEntry {
    type Id = MechanicId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, old: Option<&Self>, _: u64) {
        w.insert(id, Enabled(self.enabled));
        if old.is_some_and(|v| v.mechanic == self.mechanic) {
            return;
        }
        let place = match &self.mechanic {
            LocatedMechanic::Local(local) => {
                mechanism::write(w, id, &local.mechanic);
                Place::Local(local.location.clone())
            }
            LocatedMechanic::RocketExport(cargo) => Place::Export(cargo.clone()),
            LocatedMechanic::OrbitalDrop(cargo) => Place::Drop(cargo.clone()),
        };
        if !matches!(place, Place::Local(_)) && matches!(w.get::<Place>(id), Some(Place::Local(_)))
        {
            mechanism::clear(w, id);
        }
        w.insert(id, place);
    }
    fn read(w: &World, id: Entity) -> Self {
        let mechanic = match part::<Place>(w, id) {
            Place::Local(location) => LocatedMechanic::Local(LocalLocatedMechanic {
                location: location.clone(),
                mechanic: mechanism::read(w, id),
            }),
            Place::Export(cargo) => LocatedMechanic::RocketExport(cargo.clone()),
            Place::Drop(cargo) => LocatedMechanic::OrbitalDrop(cargo.clone()),
        };
        Self {
            id: *part(w, id),
            enabled: part::<Enabled>(w, id).0,
            mechanic,
        }
    }
}

pub(super) trait Leaf: Clone + PartialEq + Send + Sync + 'static {
    type Key: Key;
    fn key(&self) -> Self::Key;
}
impl<T: Leaf> Node for T {
    type Id = T::Key;
    fn key(&self) -> Self::Id {
        Leaf::key(self)
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: Option<&Self>, _: u64) {
        w.insert(id, self.clone());
    }
    fn read(w: &World, id: Entity) -> Self {
        part::<Self>(w, id).clone()
    }
}

impl Leaf for ExternalInput {
    type Key = ExternalInputId;
    fn key(&self) -> Self::Key {
        self.id
    }
}
impl Leaf for LocatedExternalInput {
    type Key = ExternalInputId;
    fn key(&self) -> Self::Key {
        self.id
    }
}
impl<F: Clone + PartialEq + Send + Sync + 'static> Leaf for FlowTarget<F> {
    type Key = TargetId;
    fn key(&self) -> Self::Key {
        self.id
    }
}
impl<F: Clone + PartialEq + Send + Sync + 'static> Leaf for TargetTerm<F> {
    type Key = TargetTermId;
    fn key(&self) -> Self::Key {
        self.id
    }
}

#[derive(Clone)]
struct Constant(f64);
impl<F: Clone + PartialEq + Send + Sync + 'static> Node for TargetExpression<F> {
    type Id = TargetExpressionId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, old: Option<&Self>, rev: u64) {
        w.insert(id, Constant(self.constant));
        reconcile(w, id, old.map_or(&[][..], |v| &v.terms), &self.terms, rev);
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            constant: part::<Constant>(w, id).0,
            terms: materialize(w, id),
        }
    }
    fn children(w: &World, id: Entity, items: &mut Vec<Entity>) {
        collect::<TargetTerm<F>>(w, id, items);
    }
    // A term edit does not invalidate an editor of the constant.
    fn changed(&self, old: &Self) -> bool {
        self.constant != old.constant
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Constraints {
    pub(super) strict_source: bool,
    pub(super) strict_sink: bool,
    pub(super) budgets: Vec<crate::analysis::Budget>,
}

/// Both scopes have the same four tables, with distinct flow and row
/// types. This is the entire shape shared by import, export and disposal.
struct Contents<'a, M, P, F> {
    mechanics: &'a [M],
    external_inputs: &'a [P],
    targets: &'a [FlowTarget<F>],
    target_expressions: &'a [TargetExpression<F>],
}
impl<
    M: Node<Id = MechanicId>,
    P: Node<Id = ExternalInputId>,
    F: metatorio_solver::ItemIdent + Send + Sync + 'static,
> Contents<'_, M, P, F>
{
    fn put(&self, w: &mut World, id: Entity, old: Option<Self>, rev: u64) -> bool {
        let old = old.unwrap_or(Self {
            mechanics: &[],
            external_inputs: &[],
            targets: &[],
            target_expressions: &[],
        });
        let rows_changed = !std::ptr::eq(old.mechanics, self.mechanics)
            && reconcile(w, id, old.mechanics, self.mechanics, rev);
        let prices_changed = reconcile(w, id, old.external_inputs, self.external_inputs, rev);
        let targets_changed = reconcile(w, id, old.targets, self.targets, rev);
        let expressions_changed =
            reconcile(w, id, old.target_expressions, self.target_expressions, rev);
        quality::rebuild(
            w,
            id,
            rows_changed,
            prices_changed || targets_changed || expressions_changed,
        );
        rows_changed
            || prices_changed
            || !same_targets(old.targets, self.targets)
            || !same_expressions(old.target_expressions, self.target_expressions)
    }
    fn collect(w: &World, id: Entity, out: &mut Vec<Entity>) {
        collect::<M>(w, id, out);
        collect::<P>(w, id, out);
        collect::<FlowTarget<F>>(w, id, out);
        collect::<TargetExpression<F>>(w, id, out);
    }
}

impl FactoryDocument {
    fn table_data(&self) -> Contents<'_, MechanicEntry, ExternalInput, DualVar> {
        Contents {
            mechanics: &self.mechanics,
            external_inputs: &self.external_inputs,
            targets: &self.targets,
            target_expressions: &self.target_expressions,
        }
    }
}

impl UniverseDocument {
    fn table_data(
        &self,
    ) -> Contents<'_, UniverseMechanicEntry, LocatedExternalInput, LocatedDualVar> {
        Contents {
            mechanics: &self.mechanics,
            external_inputs: &self.external_inputs,
            targets: &self.targets,
            target_expressions: &self.target_expressions,
        }
    }
}

fn put_header(
    w: &mut World,
    id: Entity,
    parent: Entity,
    name: &str,
    constraints: Constraints,
    overrides: &crate::LocalSettings,
    rev: u64,
) {
    w.insert(id, Title(name.to_owned()));
    let prev = w.insert(id, constraints);
    if prev.as_ref() != w.get::<Constraints>(id) {
        invalidate(w, id, rev);
    }
    builtin_settings()
        .write_scope(w, id, parent, overrides)
        .expect("validated scoped settings");
}

fn inspectors(w: &World, project: Entity) -> Arc<InspectionRegistry> {
    part::<Arc<InspectionRegistry>>(w, part::<ChildOf>(w, project).0).clone()
}

impl Node for FactoryDocument {
    type Id = FactoryId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, parent: Entity, old: Option<&Self>, rev: u64) {
        let constraints = Constraints {
            strict_source: self.strict_source,
            strict_sink: self.strict_sink,
            budgets: self.budgets.clone(),
        };
        put_header(w, id, parent, &self.name, constraints, &self.overrides, rev);
        inspectors(w, parent).write(w, id, Some(parent), &self.inspection_settings);
        if old.is_none_or(|o| o.settings != self.settings) {
            w.insert(id, self.settings.clone());
            invalidate(w, id, rev);
        }
        if self.table_data().put(w, id, old.map(Self::table_data), rev) && rev != 0 {
            invalidation(w, id).solve = rev;
        }
    }
    fn read(w: &World, id: Entity) -> Self {
        let c = part::<Constraints>(w, id);
        Self {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            settings: part::<crate::document::FactorySettings>(w, id).clone(),
            mechanics: materialize::<MechanicEntry>(w, id).into(),
            external_inputs: materialize(w, id),
            targets: materialize(w, id),
            target_expressions: materialize(w, id),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("factory settings"),
            inspection_settings: InspectionSettings::read(w, id),
        }
    }
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        Contents::<MechanicEntry, ExternalInput, DualVar>::collect(w, id, out);
    }
}

impl Node for UniverseDocument {
    type Id = UniverseId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, parent: Entity, old: Option<&Self>, rev: u64) {
        let constraints = Constraints {
            strict_source: self.strict_source,
            strict_sink: self.strict_sink,
            budgets: self.budgets.clone(),
        };
        put_header(w, id, parent, &self.name, constraints, &self.overrides, rev);
        inspectors(w, parent).write(w, id, Some(parent), &self.inspection_settings);
        if self.table_data().put(w, id, old.map(Self::table_data), rev) && rev != 0 {
            invalidation(w, id).solve = rev;
        }
    }
    fn read(w: &World, id: Entity) -> Self {
        let c = part::<Constraints>(w, id);
        Self {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            mechanics: materialize::<UniverseMechanicEntry>(w, id).into(),
            external_inputs: materialize(w, id),
            targets: materialize(w, id),
            target_expressions: materialize(w, id),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("universe settings"),
            inspection_settings: InspectionSettings::read(w, id),
        }
    }
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        Contents::<UniverseMechanicEntry, LocatedExternalInput, LocatedDualVar>::collect(
            w, id, out,
        );
    }
}

#[derive(Clone)]
pub(super) struct CatalogId(pub(super) Option<String>);
impl Node for ProjectDocument {
    type Id = ProjectId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, old: Option<&Self>, rev: u64) {
        w.insert(id, Title(self.name.clone()));
        if old.is_none_or(|o| o.context_id != self.context_id) {
            w.insert(id, CatalogId(self.context_id.clone()));
            invalidate(w, id, rev);
        }
        let fields = builtin_settings();
        fields
            .install_project(w, id, &self.settings, &self.planning)
            .expect("project role");
        inspectors(w, id).write(w, id, None, &self.inspection_settings);
        reconcile(
            w,
            id,
            old.map_or(&[][..], |o| &o.factories),
            &self.factories,
            rev,
        );
        reconcile(
            w,
            id,
            old.map_or(&[][..], |o| &o.universes),
            &self.universes,
            rev,
        );
        let Some(before) = old else { return };
        let defaults = fields.changes(before, None, self, None);
        for change in &defaults {
            set_default_revision(w, id, change.key, rev);
        }
        // An owner switch invalidates a draft even if the numerical value
        // did not move. An overridden project setting is invisible here.
        let mut observe =
            |scope: AnalysisScope, prev: &crate::LocalSettings, current: &crate::LocalSettings| {
                if defaults.is_empty() && prev == current {
                    return;
                }
                let e = scope_id(w, id, scope).expect("installed scope");
                for change in fields.changes(before, Some(prev), self, Some(current)) {
                    w.insert(e, Changed(rev));
                    let deps = invalidation(w, e);
                    deps.inputs = rev;
                    if change.value_changed && change.impact.solve() {
                        deps.solve = rev;
                    }
                    if change.value_changed && change.impact.planning() {
                        deps.planning = rev;
                    }
                }
            };
        let factories = before
            .factories
            .iter()
            .map(|v| (v.id, &v.overrides))
            .collect::<HashMap<_, _>>();
        let universes = before
            .universes
            .iter()
            .map(|v| (v.id, &v.overrides))
            .collect::<HashMap<_, _>>();
        for f in &self.factories {
            if let Some(old) = factories.get(&f.id) {
                observe(AnalysisScope::Factory(f.id), old, &f.overrides);
            }
        }
        for u in &self.universes {
            if let Some(old) = universes.get(&u.id) {
                observe(AnalysisScope::Universe(u.id), old, &u.overrides);
            }
        }
    }
    fn read(w: &World, id: Entity) -> Self {
        let settings = builtin_settings().project(w, id).expect("project settings");
        Self {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            context_id: part::<CatalogId>(w, id).0.clone(),
            settings: settings.settings,
            planning: settings.planning,
            inspection_settings: InspectionSettings::read(w, id),
            factories: materialize(w, id),
            universes: materialize(w, id),
        }
    }
    fn children(w: &World, id: Entity, out: &mut Vec<Entity>) {
        collect::<FactoryDocument>(w, id, out);
        collect::<UniverseDocument>(w, id, out);
    }
}
