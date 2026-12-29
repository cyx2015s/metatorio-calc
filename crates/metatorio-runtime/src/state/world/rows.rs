//! The two kinds of factory share the same document operations. Native
//! Factorio coefficients and candidate expansion stay in metatorio-core.
use super::*;
mod numerical;
use crate::solve::{FactoryFrame, ProductionFrame, UniverseFrame};
mod persisted;
pub(super) use persisted::check_numbers;
mod transfer;
use crate::document::{FactoryDocument, UniverseDocument, UniverseMechanicEntry};
use crate::document::{FrozenRows, MechanicRows};
use metatorio_core::{DualVar, LocatedDualVar};
use read::{ReadContent, ReadRow};
pub(crate) use transfer::ProjectDraft;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Enabled(pub bool);

impl Node for MechanicEntry {
    type Id = MechanicId;
    fn key(&self) -> Self::Id {
        self.id
    }
    fn put(&self, w: &mut World, id: Entity, _: Entity, _: u64) {
        ReadRow::local_row(self.id, self.enabled, self.mechanic.components()).put(w, id);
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
            LocatedMechanic::RocketExport(cargo) => {
                (&cargo.location, ReadContent::RocketExport(&cargo.item))
            }
            LocatedMechanic::OrbitalDrop(cargo) => {
                (&cargo.location, ReadContent::OrbitalDrop(&cargo.item))
            }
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
        ReadRow::located(self.id, self.enabled, &self.mechanic).put(w, id);
    }
    fn read(w: &World, id: Entity) -> Self {
        read::row_reader(w)(id).universe_entry()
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

impl<F: Clone + PartialEq + Send + Sync + 'static> Leaf for ExternalInput<F> {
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

// Installation and new edits share the same initial components. No complete
// file DTO or computed frame is needed to create a table.
fn finish_scope<M: Clone + Send + Sync + 'static>(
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
    w.insert(id, FrozenRows::<M>::default());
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

    fn new_scope<K: Key>(&mut self, parent: Entity, key: K, title: String) -> Entity {
        let w = &mut self.world.w;
        let id = spawn_key(w, parent, key, self.rev);
        w.insert(id, Title(title));
        w.insert(id, Constraints::default());
        link::<K>(w, parent, id, None);
        self.touch(parent);
        id
    }

    pub(in crate::state) fn new_factory(
        &mut self,
        parent: Entity,
        key: FactoryId,
        name: String,
        template: FactoryTemplate,
    ) -> Vec<MechanicId> {
        let id = self.new_scope(parent, key, non_empty(name, "Unnamed factory"));
        let rev = self.rev;
        let w = &mut self.world.w;
        w.insert(
            id,
            crate::FactoryEnvironment {
                planet: Some("nauvis".into()),
                ..Default::default()
            },
        );
        let mut created = Vec::new();
        if matches!(template, FactoryTemplate::DefaultMechanics) {
            let mut order = Vec::new();
            for kind in MechanicKind::ALL {
                let key = self.ids.allocate();
                let fields = kind.defaults().expect("registered template");
                order.push(ReadRow::local_row(key, true, fields).spawn(w, id, rev));
                created.push(key);
            }
            set_order::<MechanicId>(w, id, order);
        }
        finish_scope::<MechanicEntry>(w, id, parent, rev, &Default::default(), &Default::default());
        created
    }

    pub(in crate::state) fn new_universe(&mut self, parent: Entity, key: UniverseId, name: String) {
        let id = self.new_scope(parent, key, non_empty(name, "Unnamed universe"));
        finish_scope::<UniverseMechanicEntry>(
            &mut self.world.w,
            id,
            parent,
            self.rev,
            &Default::default(),
            &Default::default(),
        );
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
impl<
    M: Node<Id = MechanicId> + Clone + Send + Sync + 'static,
    F: metatorio_solver::IndexKey + Send + Sync + 'static,
> Contents<'_, M, F>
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
        install(w, id, self.mechanics, rev);
        install(w, id, self.external_inputs, rev);
        install(w, id, self.targets, rev);
        install(w, id, self.target_expressions, rev);
        finish_scope::<M>(w, id, parent, rev, self.overrides, self.inspectors);
    }

    /// Reissue file IDs in legacy allocation order after duplicating a
    /// subtree. The World has already rebound all entity references and
    /// copied every extension column. Only file IDs and caches remain.
    fn rekey(w: &mut World, id: Entity, ids: &mut ids::IdSpace, rev: u64) {
        rekey_table::<TargetId>(w, id, ids, rev, |w, e, key, _| {
            w.get_mut::<FlowTarget<F>>(e).unwrap().id = key;
        });
        rekey_table::<TargetExpressionId>(w, id, ids, rev, |w, e, _, ids| {
            rekey_table::<TargetTermId>(w, e, ids, rev, |w, t, key, _| {
                w.get_mut::<TargetTerm<F>>(t).unwrap().id = key;
            });
        });
        rekey_table::<ExternalInputId>(w, id, ids, rev, |w, e, key, _| {
            w.get_mut::<ExternalInput<F>>(e).unwrap().id = key;
        });
        rekey_table::<MechanicId>(w, id, ids, rev, |_, _, _, _| {});
        w.insert(id, FrozenRows::<M>::default());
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
    fn duplicate_scope<T: Key>(
        &mut self,
        p: ProjectId,
        s: AnalysisScope,
    ) -> Result<(T, Entity), RuntimeError>
    where
        T: From<u64>,
    {
        let source = self.world.owner(p, Some(s))?;
        let w = &mut self.world.w;
        let mut group = vec![source];
        T::children(w, source, &mut group);
        let copies = w.duplicate_group(&group).expect("live scope tree");
        let id = copies.get(source).unwrap();
        let project = part::<ChildOf>(w, id).0;
        let key: T = self.ids.allocate();
        w.insert(id, key);
        w.get_mut::<Title>(id).unwrap().0.push_str(" copy");
        invalidate(w, id, self.rev);
        link::<T>(w, project, id, None);
        self.touch(project);
        Ok((key, id))
    }

    pub(in crate::state) fn clone_factory(
        &mut self,
        p: ProjectId,
        f: FactoryId,
    ) -> Result<FactoryId, RuntimeError> {
        let (key, id) = self.duplicate_scope::<FactoryId>(p, AnalysisScope::Factory(f))?;
        Contents::<MechanicEntry, DualVar>::rekey(&mut self.world.w, id, &mut self.ids, self.rev);
        Ok(key)
    }

    pub(in crate::state) fn clone_universe(
        &mut self,
        p: ProjectId,
        u: UniverseId,
    ) -> Result<UniverseId, RuntimeError> {
        let (key, id) = self.duplicate_scope::<UniverseId>(p, AnalysisScope::Universe(u))?;
        Contents::<UniverseMechanicEntry, LocatedDualVar>::rekey(
            &mut self.world.w,
            id,
            &mut self.ids,
            self.rev,
        );
        Ok(key)
    }
}

impl<I, S, M: Send + Sync + 'static, F: metatorio_solver::IndexKey + Send + Sync + 'static>
    ProductionFrame<I, S, M, F>
{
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
        let target = w.reader::<FlowTarget<F>>();
        let term = w.reader::<TargetTerm<F>>();
        let targets = nodes::<TargetId>(w, id).map(|e| target(e).expect("committed target"));
        targets.eq(&self.targets)
            && nodes::<TargetExpressionId>(w, id)
                .zip(&self.target_expressions)
                .all(|(e, expr)| {
                    *part::<TargetExpressionId>(w, e) == expr.id
                        && part::<Constant>(w, e).0 == expr.constant
                        && nodes::<TargetTermId>(w, e)
                            .map(|t| term(t).expect("committed term"))
                            .eq(&expr.terms)
                })
            && self.same_prices(live)
            && (part::<FrozenRows<M>>(w, id).shares(&self.mechanics)
                || self
                    .mechanics
                    .iter()
                    .zip(live.rows())
                    .all(|(m, row)| same_row(m, row)))
    }

    fn same_prices(&self, live: read::ReadScope<'_>) -> bool {
        let price = live.w.reader::<ExternalInput<F>>();
        let rows = || {
            nodes::<ExternalInputId>(live.w, live.id).map(|e| price(e).expect("committed price"))
        };
        if rows().eq(&self.external_inputs) {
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

impl read::ReadScope<'_> {
    pub(crate) fn matches_factory(self, draft: &FactoryFrame) -> bool {
        self.w.get::<FactoryId>(self.id) == Some(&draft.id)
            && self.factory_environment() == Some(&draft.environment)
            && draft.matches(self, |m, row| {
                m.id == row.id
                    && m.enabled == row.enabled
                    && row.local() == Some(m.mechanic.components())
            })
    }

    pub(crate) fn matches_universe(self, draft: &UniverseFrame) -> bool {
        self.w.get::<UniverseId>(self.id) == Some(&draft.id)
            && draft.matches(self, |m, row| {
                m.id == row.id && m.enabled == row.enabled && row.matches_located(&m.mechanic)
            })
    }
}

fn inspectors(w: &World, project: Entity) -> Arc<InspectionRegistry> {
    part::<Arc<InspectionRegistry>>(w, part::<ChildOf>(w, project).0).clone()
}

/// Slice the ordered entity IDs *before* decoding components. The editor
/// and its pages use identical role names, including explicit null values.
/// Only a whole-file read can populate the frozen file-entry cache.
struct TableRead<'a> {
    world: &'a World,
    owner: Entity,
    window: std::ops::Range<usize>,
}

impl<'a> read::ReadScope<'a> {
    /// The range applies to each collection separately. A target
    /// expression and its terms always remain together.
    pub fn editor_page(self, window: std::ops::Range<usize>) -> impl serde::Serialize + 'a {
        TableRead {
            world: self.w,
            owner: self.id,
            window,
        }
    }
}

impl serde::Serialize for TableRead<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let rows = self.editor_rows();
        if self.world.get::<FactoryId>(self.owner).is_some() {
            self.factory_with(rows).serialize(serializer)
        } else {
            self.universe_with(rows).serialize(serializer)
        }
    }
}

impl<'a> TableRead<'a> {
    fn full(world: &'a World, owner: Entity) -> Self {
        Self {
            world,
            owner,
            window: 0..usize::MAX,
        }
    }

    fn selected<K: Key>(&self) -> impl ExactSizeIterator<Item = Entity> + '_ {
        let children = order::<K>(self.world, self.owner);
        children
            .get(self.window.start..self.window.end.min(children.len()))
            .unwrap_or_default()
            .iter()
            .copied()
    }

    fn rows<T: Node>(&self) -> Vec<T> {
        self.selected::<T::Id>()
            .map(|e| T::read(self.world, e))
            .collect()
    }

    fn editor_rows(&self) -> MechanicRows<crate::editor::ProductionRow> {
        self.selected::<MechanicId>()
            .map(read::row_reader(self.world))
            .map(read::ReadRow::editor_row)
            .collect()
    }

    fn factory_with<R>(&self, mechanics: MechanicRows<R>) -> crate::document::FactoryContent<R> {
        let (w, id) = (self.world, self.owner);
        let c = part::<Constraints>(w, id);
        crate::document::FactoryContent {
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("factory settings"),
            inspection_settings: InspectionSettings::read(w, id),
            id: *part(w, id),
            settings: {
                let site = part::<crate::FactoryEnvironment>(w, id);
                crate::FactorySettings {
                    planet: site.planet.clone(),
                    surface: site.surface.clone(),
                    debug: w.get::<LegacyDebug>(id).is_some(),
                    legacy_major_quality: String::new(),
                }
            },
            mechanics,
            external_inputs: self.rows(),
            targets: self.rows(),
            target_expressions: self.rows(),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
        }
    }

    fn universe_with<R>(&self, mechanics: MechanicRows<R>) -> crate::document::UniverseContent<R> {
        let (w, id) = (self.world, self.owner);
        let c = part::<Constraints>(w, id);
        crate::document::UniverseContent {
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("universe settings"),
            inspection_settings: InspectionSettings::read(w, id),
            id: *part(w, id),
            mechanics,
            external_inputs: self.rows(),
            targets: self.rows(),
            target_expressions: self.rows(),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
        }
    }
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
        let crate::FactorySettings {
            planet,
            surface,
            debug,
            legacy_major_quality,
        } = &self.settings;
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
        self.table_data().install(w, id, parent, rev);
    }
    fn read(w: &World, id: Entity) -> Self {
        TableRead::full(w, id).factory_with(read::frame::freeze_rows(
            w,
            id,
            false,
            read::ReadRow::factory_entry,
        ))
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
        TableRead::full(w, id).universe_with(read::frame::freeze_rows(
            w,
            id,
            false,
            read::ReadRow::universe_entry,
        ))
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
        install(w, id, &self.factories, rev);
        install(w, id, &self.universes, rev);
        annotations::load(w, id, &self.row_annotations);
    }

    fn read(w: &World, id: Entity) -> Self {
        read_project(w, id, materialize(w, id), materialize(w, id))
    }
}

fn read_project<F, U>(
    w: &World,
    id: Entity,
    factories: Vec<crate::document::FactoryContent<F>>,
    universes: Vec<crate::document::UniverseContent<U>>,
) -> crate::document::ProjectContent<F, U> {
    let settings = builtin_settings().project(w, id).expect("project settings");
    crate::document::ProjectContent {
        id: *part(w, id),
        name: part::<Title>(w, id).0.clone(),
        context_id: part::<CatalogId>(w, id).0.clone(),
        settings: settings.settings,
        planning: settings.planning,
        row_annotations: annotations::save(w, id),
        inspection_settings: InspectionSettings::read(w, id),
        factories,
        universes,
    }
}

impl DocumentWorld {
    /// A live document is never round-tripped through its disk representation.
    pub(in crate::state) fn editor_document(&self) -> crate::editor::EditorDocument {
        let w = &self.w;
        let table = |id| TableRead::full(w, id);
        let projects = nodes::<ProjectId>(w, self.root)
            .map(|id| {
                let factories = nodes::<FactoryId>(w, id)
                    .map(table)
                    .map(|t| t.factory_with(t.editor_rows()))
                    .collect();
                let universes = nodes::<UniverseId>(w, id)
                    .map(table)
                    .map(|t| t.universe_with(t.editor_rows()))
                    .collect();
                read_project(w, id, factories, universes)
            })
            .collect();
        crate::editor::EditorDocument {
            projects,
            ..Default::default()
        }
    }
}
