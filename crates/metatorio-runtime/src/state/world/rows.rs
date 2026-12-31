//! The two kinds of factory share the same document operations. Native
//! Factorio coefficients and candidate expansion stay in metatorio-core.
use super::*;
use crate::flow::{FlowKey, Resource};
mod numerical;
use crate::solve::{FactoryFrame, ProductionFrame, UniverseFrame};
mod persisted;
pub(super) use persisted::check_numbers;
mod transfer;
use crate::document::{FactoryDocument, StoredScope, UniverseDocument, UniverseMechanicEntry};
use crate::document::{FrozenRows, MechanicRows};
use metatorio_core::{DualVar, LocatedDualVar};
use read::{ReadContent, ReadRow};
pub(crate) use transfer::ProjectDraft;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Enabled(pub bool);

impl<'a> From<&'a MechanicEntry> for ReadRow<'a> {
    fn from(entry: &'a MechanicEntry) -> Self {
        Self::local_row(entry.id, entry.enabled, entry.mechanic.components())
    }
}

impl<'a> From<&'a UniverseMechanicEntry> for ReadRow<'a> {
    fn from(entry: &'a UniverseMechanicEntry) -> Self {
        Self::located(entry.id, entry.enabled, &entry.mechanic)
    }
}

impl Node for MechanicEntry {
    type Id = MechanicId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        ReadRow::from(self).put(w, id);
    }
    fn read(w: &World, id: Entity) -> Self {
        read::row_reader(w)(id).factory_entry()
    }
}

impl<'a> ReadContent<'a> {
    pub(crate) fn from_located(value: &'a LocatedMechanic) -> (&'a Location, Self) {
        match value {
            LocatedMechanic::Local(local) => (
                &local.location,
                ReadContent::Local(local.mechanic.components()),
            ),
            LocatedMechanic::Cargo(cargo) => (
                &cargo.location,
                ReadContent::Cargo(cargo.transport, &cargo.item, &cargo.platform),
            ),
        }
    }
}
impl<'a> ReadRow<'a> {
    pub(crate) fn located(id: MechanicId, enabled: bool, value: &'a LocatedMechanic) -> Self {
        let (location, content) = ReadContent::from_located(value);
        Self {
            id,
            enabled,
            location: Some(location),
            content,
        }
    }
}

impl Node for UniverseMechanicEntry {
    type Id = MechanicId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        ReadRow::from(self).put(w, id);
    }
    fn read(w: &World, id: Entity) -> Self {
        read::row_reader(w)(id).universe_entry()
    }
}

// The parent supplies the namespace. Every ID occurs only in its key
// column. Editing a quantity never copies a resource or its strings.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Amount(pub(super) f64);
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Penalty(pub(super) f64);
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Coefficient(pub(super) f64);

fn frozen_flow<F: FlowKey>(w: &World, id: Entity) -> F {
    let r = part::<Resource>(w, id);
    F::from_site(r.location.as_ref(), &r.flow).expect("validated resource coordinates")
}

impl<F: FlowKey> Node for ExternalInput<F> {
    type Id = ExternalInputId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, self.flow.resource());
        w.insert(id, Penalty(self.penalty));
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            flow: frozen_flow(w, id),
            penalty: part::<Penalty>(w, id).0,
        }
    }
}
impl<F: FlowKey> Node for FlowTarget<F> {
    type Id = TargetId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, self.flow.resource());
        w.insert(id, Amount(self.amount));
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            flow: frozen_flow(w, id),
            amount: part::<Amount>(w, id).0,
        }
    }
}
impl<F: FlowKey> Node for TargetTerm<F> {
    type Id = TargetTermId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, self.flow.resource());
        w.insert(id, Coefficient(self.coefficient));
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            flow: frozen_flow(w, id),
            coefficient: part::<Coefficient>(w, id).0,
        }
    }
}
#[derive(Clone, PartialEq)]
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

impl<F: FlowKey> Node for TargetExpression<F> {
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
}

#[derive(Default, Clone, PartialEq)]
pub(in crate::state) struct Constraints {
    pub(in crate::state) strict_source: bool,
    pub(in crate::state) strict_sink: bool,
    pub(in crate::state) budgets: Vec<crate::analysis::Budget>,
}

fn setup_project(
    w: &mut World,
    id: Entity,
    rev: u64,
    settings: &crate::ProjectSettings,
    planning: &crate::document::PlanningPreferences,
    inspection: &InspectionSettings,
) {
    invalidate(w, id, rev);
    builtin_settings()
        .install_project(w, id, settings, planning)
        .expect("project role");
    inspectors(w, id).write(w, id, None, inspection);
}

/// A typed frozen vector is needed only at the native calculation boundary.
/// A World edit invalidates the cache of its actual owner.
pub(super) fn reset_rows(w: &mut World, id: Entity) {
    match scope_key(w, id) {
        AnalysisScope::Factory(_) => {
            w.insert(id, FrozenRows::<MechanicEntry>::default());
        }
        AnalysisScope::Universe(_) => {
            w.insert(id, FrozenRows::<UniverseMechanicEntry>::default());
        }
    }
}

// Installation and new edits share the same initial components. No complete
// file DTO or computed frame is needed to create a table.
fn finish_scope(
    w: &mut World,
    id: Entity,
    parent: Entity,
    rev: u64,
    overrides: &crate::LocalSettings,
    inspection: &InspectionSettings,
) {
    invalidate(w, id, rev);
    builtin_settings()
        .write_scope(w, id, parent, overrides)
        .expect("validated scoped settings");
    inspectors(w, parent).write(w, id, Some(parent), inspection);
    reset_rows(w, id);
    quality::rebuild(w, id, true, true);
}

impl Edit<'_> {
    pub(in crate::state) fn new_project_entity(
        &mut self,
        key: ProjectId,
        name: String,
        context: Option<String>,
    ) -> Entity {
        let DocumentWorld {
            w, root, issued, ..
        } = &mut self.world;
        let project = spawn_key(w, *root, key, self.rev);
        w.insert(project, Title(name));
        w.insert(project, CatalogId(context));
        setup_project(
            w,
            project,
            self.rev,
            &Default::default(),
            &Default::default(),
            &Default::default(),
        );
        link::<ProjectId>(w, *root, project, None);
        Arc::make_mut(issued).insert(key);
        w.insert(*root, Changed(self.rev));
        project
    }

    fn new_scope(&mut self, parent: Entity, key: AnalysisScope, title: String) -> Entity {
        let w = &mut self.world.w;
        let id = spawn_key(w, parent, key, self.rev);
        w.insert(id, Title(title));
        w.insert(id, Constraints::default());
        link::<AnalysisScope>(w, parent, id, None);
        finish_scope(
            w,
            id,
            parent,
            self.rev,
            &Default::default(),
            &Default::default(),
        );
        self.touch(parent);
        id
    }

    pub(in crate::state) fn new_factory(&mut self, parent: Entity, key: FactoryId, name: String) {
        let id = self.new_scope(parent, key.into(), non_empty(name, "Unnamed factory"));
        self.world.w.insert(
            id,
            crate::FactoryEnvironment {
                planet: Some("nauvis".into()),
                ..Default::default()
            },
        );
    }

    pub(in crate::state) fn new_universe(&mut self, parent: Entity, key: UniverseId, name: String) {
        self.new_scope(parent, key.into(), non_empty(name, "Unnamed universe"));
    }
}

/// Borrowed table contents at the file boundary.
struct Contents<'a, M, F> {
    name: &'a str,
    strict_source: bool,
    strict_sink: bool,
    budgets: &'a [crate::analysis::Budget],
    overrides: &'a crate::LocalSettings,
    inspectors: &'a InspectionSettings,
    mechanics: &'a MechanicRows<M>,
    external_inputs: &'a [ExternalInput<F>],
    targets: &'a [FlowTarget<F>],
    target_expressions: &'a [TargetExpression<F>],
}
impl<M: Node<Id = MechanicId> + Clone + Send + Sync + 'static, F: FlowKey> Contents<'_, M, F> {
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
        install(w, id, self.mechanics, rev);
        install(w, id, self.external_inputs, rev);
        install(w, id, self.targets, rev);
        install(w, id, self.target_expressions, rev);
        finish_scope(w, id, parent, rev, self.overrides, self.inspectors);
    }
}

/// Reissue file IDs in legacy allocation order after duplicating a
/// subtree. The World has already rebound all entity references and
/// copied every extension column. Only file IDs and caches remain.
fn rekey_scope(w: &mut World, id: Entity, ids: &mut ids::IdSpace, rev: u64) {
    rekey_table::<TargetId>(w, id, ids, rev);
    rekey_children::<TargetExpressionId>(w, id, ids, rev, |w, e, ids| {
        rekey_table::<TargetTermId>(w, e, ids, rev);
    });
    rekey_table::<ExternalInputId>(w, id, ids, rev);
    rekey_table::<MechanicId>(w, id, ids, rev);
    reset_rows(w, id);
}

fn rekey_table<K: Key + From<u64>>(
    w: &mut World,
    parent: Entity,
    ids: &mut ids::IdSpace,
    rev: u64,
) {
    rekey_children::<K>(w, parent, ids, rev, |_, _, _| {});
}

fn rekey_children<K: Key + From<u64>>(
    w: &mut World,
    parent: Entity,
    ids: &mut ids::IdSpace,
    rev: u64,
    rewrite: impl Fn(&mut World, Entity, &mut ids::IdSpace),
) {
    let rows = order::<K>(w, parent).to_vec();
    for &id in &rows {
        let key: K = ids.allocate();
        w.insert(id, key);
        w.insert(id, Changed(rev));
        rewrite(w, id, ids);
    }
    set_order::<K>(w, parent, rows);
}

impl Edit<'_> {
    pub(in crate::state) fn clone_scope(
        &mut self,
        p: ProjectId,
        scope: AnalysisScope,
    ) -> Result<AnalysisScope, RuntimeError> {
        let source = self.world.owner(p, Some(scope))?;
        let w = &mut self.world.w;
        let mut group = vec![source];
        AnalysisScope::children(w, source, &mut group);
        let copies = w.duplicate_group(&group).expect("live scope tree");
        let id = copies.get(source).unwrap();
        let project = part::<ChildOf>(w, id).0;
        let key = match scope {
            AnalysisScope::Factory(_) => AnalysisScope::Factory(self.ids.allocate()),
            AnalysisScope::Universe(_) => AnalysisScope::Universe(self.ids.allocate()),
        };
        w.insert(id, key);
        w.get_mut::<Title>(id).unwrap().0.push_str(" copy");
        invalidate(w, id, self.rev);
        link::<AnalysisScope>(w, project, id, None);
        rekey_scope(w, id, &mut self.ids, self.rev);
        self.touch(project);
        Ok(key)
    }
}

impl<I, S, M: Send + Sync + 'static, F: FlowKey> ProductionFrame<I, S, M, F> {
    fn matches(
        &self,
        live: read::ReadScope<'_>,
        same_row: impl Fn(&M, read::ReadRow<'_>) -> bool,
    ) -> bool {
        let (w, id) = (live.w, live.id);
        if live.strict_source() != self.strict_source
            || live.strict_sink() != self.strict_sink
            || live.budgets() != self.budgets
            || live.len() != self.mechanics.len()
            || live.external_input_count() != self.external_inputs.len()
            || live.target_count() != self.targets.len()
            || live.expression_count() != self.target_expressions.len()
        {
            return false;
        }
        nodes::<TargetId>(w, id).zip(&self.targets).all(|(e, t)| {
            *part::<TargetId>(w, e) == t.id
                && part::<Amount>(w, e).0 == t.amount
                && matches_resource(w, e, &t.flow)
        }) && nodes::<TargetExpressionId>(w, id)
            .zip(&self.target_expressions)
            .all(|(e, expr)| {
                *part::<TargetExpressionId>(w, e) == expr.id
                    && part::<Constant>(w, e).0 == expr.constant
                    && same_terms(w, e, &expr.terms)
            })
            && self.same_prices(live)
            && (part::<FrozenRows<M>>(w, id).shares(&self.mechanics)
                || self
                    .mechanics
                    .iter()
                    .zip(live.rows())
                    .all(|(m, row)| same_row(m, row)))
    }

    // A cached matrix uses the original column order. A solve receipt may
    // outlive a display reorder, but each purchase still has to match once.
    fn ordered_prices_match(&self, live: read::ReadScope<'_>) -> bool {
        nodes::<ExternalInputId>(live.w, live.id)
            .zip(&self.external_inputs)
            .all(|(e, p)| *part::<ExternalInputId>(live.w, e) == p.id && same_price(live.w, e, p))
    }

    fn same_prices(&self, live: read::ReadScope<'_>) -> bool {
        if self.ordered_prices_match(live) {
            return true;
        }
        let mut seen = vec![false; self.external_inputs.len()];
        self.external_inputs.iter().all(|p| {
            lookup(live.w, live.id, p.id).is_some_and(|(i, e)| {
                !std::mem::replace(&mut seen[i], true) && same_price(live.w, e, p)
            })
        })
    }
}

fn matches_resource(w: &World, e: Entity, key: &impl FlowKey) -> bool {
    let r = part::<Resource>(w, e);
    r.location.as_ref() == key.location() && &r.flow == key.flow()
}
fn same_price<F: FlowKey>(w: &World, e: Entity, p: &ExternalInput<F>) -> bool {
    part::<Penalty>(w, e).0 == p.penalty && matches_resource(w, e, &p.flow)
}
fn same_terms<F: FlowKey>(w: &World, e: Entity, terms: &[TargetTerm<F>]) -> bool {
    let children = order::<TargetTermId>(w, e);
    children.len() == terms.len()
        && children.iter().zip(terms).all(|(&t, row)| {
            *part::<TargetTermId>(w, t) == row.id
                && part::<Coefficient>(w, t).0 == row.coefficient
                && matches_resource(w, t, &row.flow)
        })
}

impl FactoryDocument {
    fn table_data(&self) -> Contents<'_, MechanicEntry, DualVar> {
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
    fn table_data(&self) -> Contents<'_, UniverseMechanicEntry, LocatedDualVar> {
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

impl crate::solve::CapturedTable for FactoryFrame {
    fn scope(&self) -> AnalysisScope {
        self.id.into()
    }
    fn matches_source(&self, live: read::ReadScope<'_>) -> bool {
        live.key() == self.scope()
            && live.factory_environment() == Some(&self.environment)
            && self.matches(live, |m, row| {
                m.id == row.id
                    && m.enabled == row.enabled
                    && row.local() == Some(m.mechanic.components())
            })
    }
}

impl crate::solve::CapturedTable for UniverseFrame {
    fn scope(&self) -> AnalysisScope {
        self.id.into()
    }
    fn matches_source(&self, live: read::ReadScope<'_>) -> bool {
        live.key() == self.scope()
            && self.matches(live, |m, row| {
                m.id == row.id && m.enabled == row.enabled && row.matches_located(&m.mechanic)
            })
    }
}

fn inspectors(w: &World, project: Entity) -> Arc<InspectionRegistry> {
    part::<Arc<InspectionRegistry>>(w, part::<ChildOf>(w, project).0).clone()
}

// A historical display preference, preserved only to round-trip old
// projects. New factories need no value or column for it.
#[derive(Clone, Copy)]
struct LegacyDebug;

impl Node for StoredScope {
    type Id = AnalysisScope;
    fn key(&self) -> AnalysisScope {
        self.id()
    }
    fn put(&self, w: &mut World, id: Entity, parent: Entity, rev: u64) {
        match self {
            Self::Factory(table) => {
                let crate::FactorySettings {
                    planet,
                    surface,
                    debug,
                    legacy_major_quality,
                } = &table.settings;
                debug_assert!(legacy_major_quality.is_empty(), "unmigrated quality");
                w.insert(
                    id,
                    crate::FactoryEnvironment {
                        planet: planet.clone(),
                        surface: surface.clone(),
                    },
                );
                if *debug {
                    w.insert(id, LegacyDebug);
                }
                table.table_data().install(w, id, parent, rev);
            }
            Self::Universe(table) => table.table_data().install(w, id, parent, rev),
        }
    }
    fn read(w: &World, id: Entity) -> Self {
        let c = part::<Constraints>(w, id);
        let name = part::<Title>(w, id).0.clone();
        let overrides = builtin_settings()
            .overrides(w, id)
            .expect("committed scope settings");
        let inspection_settings = InspectionSettings::read(w, id);
        match scope_key(w, id) {
            AnalysisScope::Factory(factory) => {
                let site = part::<crate::FactoryEnvironment>(w, id);
                Self::Factory(FactoryDocument {
                    id: factory,
                    name,
                    overrides,
                    inspection_settings,
                    settings: crate::FactorySettings {
                        planet: site.planet.clone(),
                        surface: site.surface.clone(),
                        debug: w.get::<LegacyDebug>(id).is_some(),
                        legacy_major_quality: String::new(),
                    },
                    mechanics: read::frame::freeze_rows(w, id, false, ReadRow::factory_entry),
                    external_inputs: materialize(w, id),
                    targets: materialize(w, id),
                    target_expressions: materialize(w, id),
                    strict_source: c.strict_source,
                    strict_sink: c.strict_sink,
                    budgets: c.budgets.clone(),
                })
            }
            AnalysisScope::Universe(universe) => Self::Universe(UniverseDocument {
                id: universe,
                name,
                overrides,
                inspection_settings,
                mechanics: read::frame::freeze_rows(w, id, false, ReadRow::universe_entry),
                external_inputs: materialize(w, id),
                targets: materialize(w, id),
                target_expressions: materialize(w, id),
                strict_source: c.strict_source,
                strict_sink: c.strict_sink,
                budgets: c.budgets.clone(),
            }),
        }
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
        setup_project(
            w,
            id,
            rev,
            &self.settings,
            &self.planning,
            &self.inspection_settings,
        );
        install(w, id, &self.scopes, rev);
        annotations::load(w, id, &self.row_annotations);
    }

    fn read(w: &World, id: Entity) -> Self {
        read_project(w, id, materialize(w, id))
    }
}

pub(super) fn read_project<T>(
    w: &World,
    id: Entity,
    scopes: Vec<T>,
) -> crate::document::ProjectContent<T> {
    let settings = builtin_settings().project(w, id).expect("project settings");
    crate::document::ProjectContent {
        id: *part(w, id),
        name: part::<Title>(w, id).0.clone(),
        context_id: part::<CatalogId>(w, id).0.clone(),
        settings: settings.settings,
        planning: settings.planning,
        row_annotations: annotations::save(w, id),
        inspection_settings: InspectionSettings::read(w, id),
        scopes,
    }
}
