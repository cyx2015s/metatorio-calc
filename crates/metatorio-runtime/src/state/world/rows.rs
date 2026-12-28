//! The two kinds of factory share the same document operations. Native
//! Factorio coefficients and candidate expansion stay in metatorio-core.
use super::*;
mod numerical;
mod persisted;
use crate::document::{FrozenRows, MechanicRows};
use crate::document::{LocatedExternalInput, UniverseMechanicEntry};
use metatorio_core::{DualVar, LocatedDualVar, OrbitalCargoMechanic};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Enabled(pub bool);

impl Node for MechanicEntry {
    type Id = MechanicId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, Enabled(self.enabled));
        mechanism::write(w, id, &self.mechanic);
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
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, Enabled(self.enabled));
        use mechanism::{Item, Transport};
        // Node::put initializes a fresh entity. Row edits and plan selection
        // never retag a local entity as a shipment or vice versa.
        let location = match &self.mechanic {
            LocatedMechanic::Local(local) => {
                mechanism::write(w, id, &local.mechanic);
                &local.location
            }
            LocatedMechanic::RocketExport(cargo) => {
                w.insert(id, Transport::RocketExport);
                w.insert(id, Item::new(cargo.item.clone()));
                &cargo.location
            }
            LocatedMechanic::OrbitalDrop(cargo) => {
                w.insert(id, Transport::OrbitalDrop);
                w.insert(id, Item::new(cargo.item.clone()));
                &cargo.location
            }
        };
        w.insert(id, location.clone());
    }
    fn read(w: &World, id: Entity) -> Self {
        use mechanism::{Item, Transport};
        let location = part::<Location>(w, id);
        let cargo = || OrbitalCargoMechanic {
            location: location.clone(),
            item: part::<Item>(w, id).value().clone(),
        };
        let mechanic = match w.get::<Transport>(id) {
            None => LocatedMechanic::Local(LocalLocatedMechanic {
                location: location.clone(),
                mechanic: mechanism::read(w, id),
            }),
            Some(Transport::RocketExport) => LocatedMechanic::RocketExport(cargo()),
            Some(Transport::OrbitalDrop) => LocatedMechanic::OrbitalDrop(cargo()),
        };
        Self {
            id: *part(w, id),
            enabled: part::<Enabled>(w, id).0,
            mechanic,
        }
    }
}

pub(in crate::state) trait Leaf:
    Clone + PartialEq + Send + Sync + 'static
{
    type Key: Key;
    fn key(&self) -> Self::Key;
}
impl<T: Leaf> Node for T {
    type Id = T::Key;
    fn key(&self) -> Self::Id {
        Leaf::key(self)
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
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
pub(super) struct Constant(pub(super) f64);

impl read::ReadScope<'_> {
    /// Read the expression at its displayed position, even for duplicate file IDs.
    pub fn expression_constant(self, index: usize) -> Option<f64> {
        let id = *order::<TargetExpressionId>(self.w, self.id).get(index)?;
        Some(part::<Constant>(self.w, id).0)
    }

    pub fn term_count(self, expression: usize) -> Option<usize> {
        let id = *order::<TargetExpressionId>(self.w, self.id).get(expression)?;
        Some(order::<TargetTermId>(self.w, id).len())
    }
}

impl<F: Clone + PartialEq + Send + Sync + 'static> Node for TargetExpression<F> {
    type Id = TargetExpressionId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, rev: u64) {
        w.insert(id, Constant(self.constant));
        install(w, id, &self.terms, rev);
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
}

#[derive(Clone, PartialEq)]
pub(in crate::state) struct Constraints {
    pub(in crate::state) strict_source: bool,
    pub(in crate::state) strict_sink: bool,
    pub(in crate::state) budgets: Vec<crate::analysis::Budget>,
}

/// Both scopes have the same four tables, with distinct flow and row
/// types. Import and publication comparisons use the same field bindings.
struct Contents<'a, M, P, F> {
    name: &'a str,
    strict_source: bool,
    strict_sink: bool,
    budgets: &'a [crate::analysis::Budget],
    overrides: &'a crate::LocalSettings,
    inspectors: &'a InspectionSettings,
    mechanics: &'a MechanicRows<M>,
    external_inputs: &'a [P],
    targets: &'a [FlowTarget<F>],
    target_expressions: &'a [TargetExpression<F>],
}
impl<
    M: Node<Id = MechanicId> + Clone + Send + Sync + 'static,
    P: Leaf<Key = ExternalInputId>,
    F: metatorio_solver::IndexKey + Send + Sync + 'static,
> Contents<'_, M, P, F>
{
    fn install(&self, w: &mut World, id: Entity, parent: Entity, rev: u64) {
        w.insert(id, Title(self.name.to_owned()));
        w.insert(
            id,
            Constraints {
                strict_source: self.strict_source,
                strict_sink: self.strict_sink,
                budgets: self.budgets.to_vec(),
            },
        );
        invalidate(w, id, rev);
        builtin_settings()
            .write_scope(w, id, parent, self.overrides)
            .expect("validated scoped settings");
        inspectors(w, parent).write(w, id, Some(parent), self.inspectors);
        install(w, id, self.mechanics, rev);
        install(w, id, self.external_inputs, rev);
        install(w, id, self.targets, rev);
        install(w, id, self.target_expressions, rev);
        w.insert(id, FrozenRows::<M>::default());
        quality::rebuild(w, id, true, true);
    }

    /// Cold comparison for an editable draft or a scope touched since
    /// capture. Match by position even when imported IDs repeat. Never
    /// materialize a second document or run a display provider here.
    fn matches(
        &self,
        live: read::ReadScope<'_>,
        same_row: impl Fn(&M, read::ReadRow<'_>) -> bool,
    ) -> bool {
        let (w, id) = (live.w, live.id);
        if live.name() != self.name
            || live.strict_source() != self.strict_source
            || live.strict_sink() != self.strict_sink
            || live.budgets() != self.budgets
            || live.len() != self.mechanics.len()
            || live.external_input_count() != self.external_inputs.len()
            || live.target_count() != self.targets.len()
            || live.expression_count() != self.target_expressions.len()
            || !builtin_settings().same_plan_layer(w, id, self.overrides)
        {
            return false;
        }
        let target = w.reader::<FlowTarget<F>>();
        let term = w.reader::<TargetTerm<F>>();
        let targets = nodes::<TargetId>(w, id).map(|e| target(e).expect("committed target"));
        targets.eq(self.targets)
            && nodes::<TargetExpressionId>(w, id)
                .zip(self.target_expressions)
                .all(|(e, expr)| {
                    *part::<TargetExpressionId>(w, e) == expr.id
                        && part::<Constant>(w, e).0 == expr.constant
                        && nodes::<TargetTermId>(w, e)
                            .map(|t| term(t).expect("committed term"))
                            .eq(&expr.terms)
                })
            && self.same_prices(live)
            && (part::<FrozenRows<M>>(w, id).shares(self.mechanics)
                || self
                    .mechanics
                    .iter()
                    .zip(live.rows())
                    .all(|(m, row)| same_row(m, row)))
    }

    fn same_prices(&self, live: read::ReadScope<'_>) -> bool {
        let price = live.w.reader::<P>();
        let rows = || {
            nodes::<ExternalInputId>(live.w, live.id).map(|e| price(e).expect("committed price"))
        };
        if rows().eq(self.external_inputs) {
            return true;
        }
        // Visual order never sets a price. Only sort borrowed rows in
        // the uncommon case where the two sequences actually differ.
        let mut current: Vec<_> = rows().collect();
        let mut saved: Vec<_> = self.external_inputs.iter().collect();
        current.sort_unstable_by_key(|&p| Leaf::key(p));
        saved.sort_unstable_by_key(|&p| Leaf::key(p));
        current == saved
    }

    /// Reissue file IDs in legacy allocation order after duplicating a
    /// subtree. The World has already rebound all entity references and
    /// copied every extension column. Only file IDs and caches remain.
    fn rekey(w: &mut World, id: Entity, ids: &mut ids::IdSpace, rev: u64)
    where
        P: crate::supply::Entry + Send + Sync + 'static,
    {
        rekey_table::<TargetId>(w, id, ids, rev, |w, e, key, _| {
            w.get_mut::<FlowTarget<F>>(e).unwrap().id = key;
        });
        rekey_table::<TargetExpressionId>(w, id, ids, rev, |w, e, _, ids| {
            rekey_table::<TargetTermId>(w, e, ids, rev, |w, t, key, _| {
                w.get_mut::<TargetTerm<F>>(t).unwrap().id = key;
            });
        });
        rekey_table::<ExternalInputId>(w, id, ids, rev, |w, e, key, _| {
            *w.get_mut::<P>(e).unwrap().id_mut() = key;
        });
        rekey_table::<MechanicId>(w, id, ids, rev, |_, _, _, _| {});
        w.insert(id, FrozenRows::<M>::default());
    }

    fn collect(w: &World, id: Entity, out: &mut Vec<Entity>) {
        collect::<M>(w, id, out);
        collect::<P>(w, id, out);
        collect::<FlowTarget<F>>(w, id, out);
        collect::<TargetExpression<F>>(w, id, out);
    }
}

fn rekey_table<K: Key + From<u64>>(
    w: &mut World,
    parent: Entity,
    ids: &mut ids::IdSpace,
    rev: u64,
    rewrite: impl Fn(&mut World, Entity, K, &mut ids::IdSpace),
) {
    let rows = order::<K>(w, parent).to_vec();
    for &id in &rows {
        let key: K = ids.allocate();
        w.insert(id, key);
        w.insert(id, Changed(rev));
        rewrite(w, id, key, ids);
    }
    set_order::<K>(w, parent, rows);
}

impl Edit<'_> {
    fn duplicate_scope<T: Node>(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
    ) -> Result<(T::Id, Entity), RuntimeError>
    where
        T::Id: From<u64>,
    {
        let source = self.world.owner(p, Some(s))?;
        let w = &mut self.world.w;
        let mut group = vec![source];
        T::children(w, source, &mut group);
        let copies = w.duplicate_group(&group).expect("live scope tree");
        let id = copies.get(source).unwrap();
        let project = part::<ChildOf>(w, id).0;
        let key: T::Id = self.ids.allocate();
        w.insert(id, key);
        w.get_mut::<Title>(id).unwrap().0.push_str(" copy");
        invalidate(w, id, self.rev);
        link::<T::Id>(w, project, id, None);
        self.touch(project);
        Ok((key, id))
    }

    pub(in crate::state) fn clone_factory(
        &mut self,
        p: ProjectId,
        f: FactoryId,
    ) -> Result<FactoryId, RuntimeError> {
        let (key, id) = self.duplicate_scope::<FactoryDocument>(p, AnalysisScope::Factory(f))?;
        Contents::<MechanicEntry, ExternalInput, DualVar>::rekey(
            &mut self.world.w,
            id,
            &mut self.ids,
            self.rev,
        );
        Ok(key)
    }

    pub(in crate::state) fn clone_universe(
        &mut self,
        p: ProjectId,
        u: UniverseId,
    ) -> Result<UniverseId, RuntimeError> {
        let (key, id) = self.duplicate_scope::<UniverseDocument>(p, AnalysisScope::Universe(u))?;
        Contents::<UniverseMechanicEntry, LocatedExternalInput, LocatedDualVar>::rekey(
            &mut self.world.w,
            id,
            &mut self.ids,
            self.rev,
        );
        Ok(key)
    }
}

impl FactoryDocument {
    fn table_data(&self) -> Contents<'_, MechanicEntry, ExternalInput, DualVar> {
        Contents {
            name: &self.name,
            strict_source: self.strict_source,
            strict_sink: self.strict_sink,
            budgets: &self.budgets,
            overrides: &self.overrides,
            inspectors: &self.inspection_settings,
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
            name: &self.name,
            strict_source: self.strict_source,
            strict_sink: self.strict_sink,
            budgets: &self.budgets,
            overrides: &self.overrides,
            inspectors: &self.inspection_settings,
            mechanics: &self.mechanics,
            external_inputs: &self.external_inputs,
            targets: &self.targets,
            target_expressions: &self.target_expressions,
        }
    }
}

impl read::ReadScope<'_> {
    pub(crate) fn matches_factory(self, draft: &FactoryDocument) -> bool {
        self.w.get::<FactoryId>(self.id) == Some(&draft.id)
            && self.factory_settings() == Some(&draft.settings)
            && draft.table_data().matches(self, |m, row| {
                m.id == row.id
                    && m.enabled == row.enabled
                    && row.local() == Some(m.mechanic.components())
            })
    }

    pub(crate) fn matches_universe(self, draft: &UniverseDocument) -> bool {
        self.w.get::<UniverseId>(self.id) == Some(&draft.id)
            && draft.table_data().matches(self, |m, row| {
                m.id == row.id && m.enabled == row.enabled && row.matches_located(&m.mechanic)
            })
    }
}

fn inspectors(w: &World, project: Entity) -> Arc<InspectionRegistry> {
    part::<Arc<InspectionRegistry>>(w, part::<ChildOf>(w, project).0).clone()
}

/// A bounded read uses the same serializer and header fields as a file.
/// Slice the four ordered tables before decoding components. Expression
/// terms stay together, and partial mechanic lists never enter FrozenRows.
struct TableRead<'a> {
    world: &'a World,
    owner: Entity,
    window: Option<std::ops::Range<usize>>,
}

impl<'a> read::ReadScope<'a> {
    pub(crate) fn numerical_factory(self) -> FactoryDocument {
        TableRead::full(self.w, self.id).numerical_factory()
    }

    pub(crate) fn numerical_universe(self) -> UniverseDocument {
        TableRead::full(self.w, self.id).numerical_universe()
    }

    /// Only a serialization capability is returned. A partial table is
    /// not a valid solver input, import or undo checkpoint.
    pub fn document_page(self, range: std::ops::Range<usize>) -> impl serde::Serialize + 'a {
        TableRead {
            world: self.w,
            owner: self.id,
            window: Some(range),
        }
    }
}

impl serde::Serialize for TableRead<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.world.get::<FactoryId>(self.owner).is_some() {
            self.factory().serialize(serializer)
        } else {
            self.universe().serialize(serializer)
        }
    }
}

impl<'a> TableRead<'a> {
    fn full(world: &'a World, owner: Entity) -> Self {
        Self {
            world,
            owner,
            window: None,
        }
    }

    fn rows<T: Node>(&self) -> Vec<T> {
        let Some(range) = &self.window else {
            return materialize(self.world, self.owner);
        };
        let children = order::<T::Id>(self.world, self.owner);
        children
            .get(range.start..range.end.min(children.len()))
            .unwrap_or_default()
            .iter()
            .map(|&e| T::read(self.world, e))
            .collect()
    }

    fn mechanics<T: Node<Id = MechanicId> + Send + Sync + 'static>(
        &self,
    ) -> crate::document::MechanicRows<T> {
        if self.window.is_some() {
            return self.rows().into();
        }
        part::<FrozenRows<T>>(self.world, self.owner).get(|| self.rows())
    }
    fn factory(&self) -> FactoryDocument {
        let (w, id) = (self.world, self.owner);
        FactoryDocument {
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("factory settings"),
            inspection_settings: InspectionSettings::read(w, id),
            ..self.numerical_factory()
        }
    }

    fn numerical_factory(&self) -> FactoryDocument {
        let (w, id) = (self.world, self.owner);
        let c = part::<Constraints>(w, id);
        FactoryDocument {
            id: *part(w, id),
            name: String::new(),
            settings: part::<crate::document::FactorySettings>(w, id).clone(),
            mechanics: self.mechanics(),
            external_inputs: self.rows(),
            targets: self.rows(),
            target_expressions: self.rows(),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
        }
    }

    fn universe(&self) -> UniverseDocument {
        let (w, id) = (self.world, self.owner);
        UniverseDocument {
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("universe settings"),
            inspection_settings: InspectionSettings::read(w, id),
            ..self.numerical_universe()
        }
    }

    fn numerical_universe(&self) -> UniverseDocument {
        let (w, id) = (self.world, self.owner);
        let c = part::<Constraints>(w, id);
        UniverseDocument {
            id: *part(w, id),
            mechanics: self.mechanics(),
            external_inputs: self.rows(),
            targets: self.rows(),
            target_expressions: self.rows(),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
            name: String::new(),
            overrides: Default::default(),
            inspection_settings: Default::default(),
        }
    }
}

impl Node for FactoryDocument {
    type Id = FactoryId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, parent: Entity, rev: u64) {
        w.insert(id, self.settings.clone());
        self.table_data().install(w, id, parent, rev);
    }
    fn read(w: &World, id: Entity) -> Self {
        TableRead::full(w, id).factory()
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
    fn put(&self, w: &mut World, id: Entity, parent: Entity, rev: u64) {
        self.table_data().install(w, id, parent, rev);
    }
    fn read(w: &World, id: Entity) -> Self {
        TableRead::full(w, id).universe()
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
    fn put(&self, w: &mut World, id: Entity, _: Entity, rev: u64) {
        w.insert(id, Title(self.name.clone()));
        w.insert(id, CatalogId(self.context_id.clone()));
        invalidate(w, id, rev);
        let fields = builtin_settings();
        fields
            .install_project(w, id, &self.settings, &self.planning)
            .expect("project role");
        inspectors(w, id).write(w, id, None, &self.inspection_settings);
        install(w, id, &self.factories, rev);
        install(w, id, &self.universes, rev);
        annotations::load(w, id, &self.row_annotations);
    }

    fn read(w: &World, id: Entity) -> Self {
        let settings = builtin_settings().project(w, id).expect("project settings");
        Self {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            context_id: part::<CatalogId>(w, id).0.clone(),
            settings: settings.settings,
            planning: settings.planning,
            row_annotations: annotations::save(w, id),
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
