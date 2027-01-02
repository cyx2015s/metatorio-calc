//! One editable table. Only the file reader knows about historical table kinds.
use super::*;
use metatorio_core::resource::Resource;
use metatorio_data::store::PrototypeGroup;
mod numerical;
use metatorio_factorio_model::FactoryFrame;
pub(super) use metatorio_factorio_model::validate::check_numbers;
mod transfer;
use crate::document::FactoryDocument;
use metatorio_factorio_model::{FrozenRows, ProductionEntry};
use read::ReadRow;
pub use transfer::ProjectDraft;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Enabled(pub bool);

impl<'a> From<&'a ProductionEntry> for ReadRow<'a> {
    fn from(entry: &'a ProductionEntry) -> Self {
        Self {
            id: entry.id,
            enabled: entry.enabled,
            location: entry.mechanic.location(),
            content: entry.mechanic.components(),
        }
    }
}

impl Node for ProductionEntry {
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

// The parent supplies the namespace. Every ID occurs only in its key
// column. Editing a quantity never copies a resource or its strings.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Amount(pub(super) f64);
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Penalty(pub(super) f64);
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Coefficient(pub(super) f64);

impl Node for ExternalInput<Resource> {
    type Id = ExternalInputId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, self.flow.clone());
        w.insert(id, Penalty(self.penalty));
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            flow: part::<Resource>(w, id).clone(),
            penalty: part::<Penalty>(w, id).0,
        }
    }
}
impl Node for FlowTarget<Resource> {
    type Id = TargetId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, self.flow.clone());
        w.insert(id, Amount(self.amount));
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            flow: part::<Resource>(w, id).clone(),
            amount: part::<Amount>(w, id).0,
        }
    }
}
impl Node for TargetTerm<Resource> {
    type Id = TargetTermId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        w.insert(id, self.flow.clone());
        w.insert(id, Coefficient(self.coefficient));
    }
    fn read(w: &World, id: Entity) -> Self {
        Self {
            id: *part(w, id),
            flow: part::<Resource>(w, id).clone(),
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

impl Node for TargetExpression<Resource> {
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
    pub(in crate::state) discover_sites: bool,
    pub(in crate::state) strict_source: bool,
    pub(in crate::state) strict_sink: bool,
    pub(in crate::state) budgets: Vec<metatorio_factorio_model::budget::Budget>,
}

fn setup_project(
    w: &mut World,
    id: Entity,
    rev: u64,
    settings: &crate::ProjectSettings,
    planning: &metatorio_factorio_model::PlanningPreferences,
    inspection: &InspectionSettings,
) {
    invalidate_inventory(w, id, rev);
    builtin_settings()
        .install_project(w, id, settings, planning)
        .expect("project role");
    inspectors(w, id).write(w, id, None, inspection);
}

/// A typed frozen vector is needed only at the native calculation boundary.
/// A World edit invalidates the cache of its actual owner.
pub(super) fn reset_rows(w: &mut World, id: Entity) {
    w.insert(id, FrozenRows::<ProductionEntry>::default());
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

    pub(in crate::state) fn new_factory(
        &mut self,
        parent: Entity,
        key: FactoryId,
        name: String,
        store: Option<&PrototypeStore>,
    ) {
        let w = &mut self.world.w;
        let id = spawn_key(w, parent, key, self.rev);
        w.insert(id, Title(non_empty(name, "Unnamed factory")));
        w.insert(id, Constraints::default());
        w.insert(
            id,
            metatorio_factorio_model::FactoryEnvironment {
                location: store
                    .is_none_or(|catalog| catalog.get(PrototypeGroup::Planet, "nauvis").is_some())
                    .then(|| metatorio_core::Location::planet("nauvis")),
                ..Default::default()
            },
        );
        link::<FactoryId>(w, parent, id, None);
        finish_scope(
            w,
            id,
            parent,
            self.rev,
            &Default::default(),
            &Default::default(),
        );
        self.touch(parent);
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
        scope: FactoryId,
    ) -> Result<FactoryId, RuntimeError> {
        let source = self.world.owner(p, Some(scope))?;
        let w = &mut self.world.w;
        let mut group = vec![source];
        FactoryId::children(w, source, &mut group);
        let copies = w.duplicate_group(&group).expect("live scope tree");
        let id = copies.get(source).unwrap();
        let project = part::<ChildOf>(w, id).0;
        let key: FactoryId = self.ids.allocate();
        w.insert(id, key);
        w.get_mut::<Title>(id).unwrap().0.push_str(" copy");
        invalidate(w, id, self.rev);
        link::<FactoryId>(w, project, id, None);
        rekey_scope(w, id, &mut self.ids, self.rev);
        self.touch(project);
        Ok(key)
    }
}

impl read::ReadScope<'_> {
    pub(crate) fn matches_source(self, frame: &FactoryFrame) -> bool {
        let (w, id) = (self.w, self.id);
        if self.key() != frame.id
            || self.factory_environment() != &frame.environment
            || self.discover_sites() != frame.discover_sites
            || self.strict_source() != frame.strict_source
            || self.strict_sink() != frame.strict_sink
            || self.budgets() != frame.budgets
            || self.len() != frame.mechanics.len()
            || self.external_input_count() != frame.external_inputs.len()
            || self.target_count() != frame.targets.len()
            || self.expression_count() != frame.target_expressions.len()
        {
            return false;
        }
        nodes::<TargetId>(w, id).zip(&frame.targets).all(|(e, t)| {
            *part::<TargetId>(w, e) == t.id
                && part::<Amount>(w, e).0 == t.amount
                && part::<Resource>(w, e) == &t.flow
        }) && nodes::<TargetExpressionId>(w, id)
            .zip(&frame.target_expressions)
            .all(|(e, expr)| {
                *part::<TargetExpressionId>(w, e) == expr.id
                    && part::<Constant>(w, e).0 == expr.constant
                    && same_terms(w, e, &expr.terms)
            })
            && self.same_prices(frame)
            && (part::<FrozenRows<ProductionEntry>>(w, id).shares(&frame.mechanics)
                || frame.mechanics.iter().zip(self.rows()).all(|(m, row)| {
                    m.id == row.id
                        && m.enabled == row.enabled
                        && m.mechanic.location() == row.location
                        && m.mechanic.components() == row.content
                }))
    }

    // A cached matrix uses the original column order. A solve receipt may
    // outlive a display reorder, but each purchase still has to match once.
    fn ordered_prices_match(self, frame: &FactoryFrame) -> bool {
        nodes::<ExternalInputId>(self.w, self.id)
            .zip(&frame.external_inputs)
            .all(|(e, p)| *part::<ExternalInputId>(self.w, e) == p.id && same_price(self.w, e, p))
    }

    fn same_prices(self, frame: &FactoryFrame) -> bool {
        if self.ordered_prices_match(frame) {
            return true;
        }
        let mut seen = vec![false; frame.external_inputs.len()];
        frame.external_inputs.iter().all(|p| {
            lookup(self.w, self.id, p.id).is_some_and(|(i, e)| {
                !std::mem::replace(&mut seen[i], true) && same_price(self.w, e, p)
            })
        })
    }
}

fn same_price(w: &World, e: Entity, p: &ExternalInput<Resource>) -> bool {
    part::<Penalty>(w, e).0 == p.penalty && part::<Resource>(w, e) == &p.flow
}
fn same_terms(w: &World, e: Entity, terms: &[TargetTerm<Resource>]) -> bool {
    let children = order::<TargetTermId>(w, e);
    children.len() == terms.len()
        && children.iter().zip(terms).all(|(&t, row)| {
            *part::<TargetTermId>(w, t) == row.id
                && part::<Coefficient>(w, t).0 == row.coefficient
                && part::<Resource>(w, t) == &row.flow
        })
}

fn inspectors(w: &World, project: Entity) -> Arc<InspectionRegistry> {
    part::<Arc<InspectionRegistry>>(w, part::<ChildOf>(w, project).0).clone()
}

// A historical display preference, preserved only to round-trip old
// projects. New factories need no value or column for it.
#[derive(Clone, Copy)]
struct LegacyDebug;

impl Node for FactoryDocument {
    type Id = FactoryId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, parent: Entity, rev: u64) {
        debug_assert!(
            self.settings.legacy_major_quality.is_empty(),
            "unmigrated quality"
        );
        w.insert(id, self.settings.environment());
        if self.settings.debug {
            w.insert(id, LegacyDebug);
        }
        w.insert(id, Title(self.name.clone()));
        w.insert(
            id,
            Constraints {
                discover_sites: self.discover_sites,
                strict_source: self.strict_source,
                strict_sink: self.strict_sink,
                budgets: self.budgets.clone(),
            },
        );
        install(w, id, &self.mechanics, rev);
        install(w, id, &self.external_inputs, rev);
        install(w, id, &self.targets, rev);
        install(w, id, &self.target_expressions, rev);
        finish_scope(
            w,
            id,
            parent,
            rev,
            &self.overrides,
            &self.inspection_settings,
        );
    }
    fn read(w: &World, id: Entity) -> Self {
        let c = part::<Constraints>(w, id);
        let site = part::<metatorio_factorio_model::FactoryEnvironment>(w, id);
        let planet = site
            .location
            .as_ref()
            .filter(|l| l.site().is_none())
            .and_then(|l| l.planet_name());
        Self {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("committed scope settings"),
            inspection_settings: InspectionSettings::read(w, id),
            settings: crate::FactorySettings {
                location: site.location.clone().filter(|_| planet.is_none()),
                planet: planet.map(str::to_owned),
                surface: site.surface.clone(),
                debug: w.get::<LegacyDebug>(id).is_some(),
                legacy_major_quality: String::new(),
            },
            discover_sites: c.discover_sites,
            mechanics: read::frame::freeze_rows(w, id, false),
            external_inputs: materialize(w, id),
            targets: materialize(w, id),
            target_expressions: materialize(w, id),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
        }
    }
}

#[derive(Clone)]
pub(super) struct CatalogId(pub(super) Option<String>);
pub(super) use metatorio_factorio_catalog::processes::ProjectPlans;

impl Node for ProjectDocument {
    type Id = ProjectId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, rev: u64) {
        w.insert(id, Title(self.name.clone()));
        w.insert(id, CatalogId(self.context_id.clone()));
        if let Some(plans) = &self.process_plans {
            w.insert(id, plans.clone());
        }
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
        read_project(
            w,
            id,
            materialize(w, id),
            w.get::<ProjectPlans>(id).cloned(),
        )
    }
}

pub(super) fn read_project<T, P>(
    w: &World,
    id: Entity,
    scopes: Vec<T>,
    process_plans: Option<P>,
) -> crate::document::ProjectContent<T, P> {
    let settings = builtin_settings().project(w, id).expect("project settings");
    crate::document::ProjectContent {
        id: *part(w, id),
        name: part::<Title>(w, id).0.clone(),
        context_id: part::<CatalogId>(w, id).0.clone(),
        process_plans,
        settings: settings.settings,
        planning: settings.planning,
        row_annotations: annotations::save(w, id),
        inspection_settings: InspectionSettings::read(w, id),
        scopes,
    }
}
