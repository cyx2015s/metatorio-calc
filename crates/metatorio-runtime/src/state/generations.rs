//! The document owns values and stable file IDs. This volatile index owns
//! lifetimes. A published revision doubles as a generation: no per-row
//! tokens travel with a large document. A handle read at r is valid iff
//! the addressed slot and its dependencies have not advanced past r.
//!
//! Observe committed *values*, including undo/redo, imports and repairs.
//! Inferring changes from a list of commands misses indirect writes.
use super::{RuntimeState, sync};
use crate::analysis::AnalysisScope;
use crate::{
    AppDocument, AppMessage, ApplicationAction, Diagnostic, ExternalInputId, FactoryAction,
    FactoryId, MechanicId, MechanicListAction, ProjectDocument, ProjectId, TargetExpression,
    TargetExpressionId, TargetId, TargetTermId, UniverseAction, UniverseId,
};
use std::collections::{BTreeMap, HashMap};

/// Last publication that changed the numerical inputs of each live scope.
/// A metadata edit or pure reorder keeps its previous solution. A round trip
/// via undo, including two changes a client did not see, still invalidates it.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct SolveGenerations {
    pub factories: Vec<(ProjectId, FactoryId, u64)>,
    pub universes: Vec<(ProjectId, UniverseId, u64)>,
}

// The documents store UI order. Compare by stable ID only on the cold
// path where an input list actually changed.
pub(super) fn ordered<T, K: Ord>(entries: &[T], key: impl Fn(&T) -> K) -> Vec<&T> {
    let mut refs: Vec<_> = entries.iter().collect();
    refs.sort_unstable_by_key(|v| key(v));
    refs
}

// Editing a name must not rebuild a possibly large target map. On a
// reorder, equal rows by ID are necessary but the sums can still differ.
fn same_targets<F: metatorio_solver::ItemIdent>(
    a: &[crate::FlowTarget<F>],
    b: &[crate::FlowTarget<F>],
) -> bool {
    a == b
        || (a.len() == b.len()
            && ordered(a, |x| x.id) == ordered(b, |x| x.id)
            && crate::solve::inputs::targets(a) == crate::solve::inputs::targets(b))
}

fn same_expressions<F: metatorio_solver::ItemIdent>(
    a: &[TargetExpression<F>],
    b: &[TargetExpression<F>],
) -> bool {
    a == b
        || (a.len() == b.len()
            && ordered(a, |x| x.id)
                .iter()
                .zip(ordered(b, |x| x.id))
                .all(|(a, b)| {
                    a.id == b.id
                        && a.constant == b.constant
                        && ordered(&a.terms, |x| x.id) == ordered(&b.terms, |x| x.id)
                        && crate::solve::inputs::expression(a).coefficients
                            == crate::solve::inputs::expression(b).coefficients
                }))
}

/// Old, unguarded commands and file bindings also use ProjectId. Reserve
/// issued project addresses for this session, including discarded history
/// branches. A vacant slot keeps no document, scope or row state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Generations(BTreeMap<ProjectId, Option<Box<Project>>>);

#[derive(Clone, Debug, Default, PartialEq)]
struct Project {
    changed: u64,
    solve: u64,
    inputs: u64,
    // A detached field masks changes to the project default, except
    // when the pending edit is about to restore that very default.
    defaults: BTreeMap<crate::SettingKey, u64>,
    factories: BTreeMap<FactoryId, Scope>,
    universes: BTreeMap<UniverseId, Scope>,
}

/// Document IDs are stable within their own tables. A legacy price,
/// target, expression term and mechanic can all have the same integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Entry {
    Mechanic(MechanicId),
    Input(ExternalInputId),
    Target(TargetId),
    Constant(TargetExpressionId),
    Term(TargetExpressionId, TargetTermId),
}

impl Entry {
    // Relative positions, bulk replacements, and operations that read
    // several rows still require a guard spanning the entire scope.
    fn factory(action: &FactoryAction) -> Option<Self> {
        use crate::{
            ExternalInputAction as Price, TargetAction as Target, TargetExpressionAction as Expr,
        };
        Some(match action {
            FactoryAction::Mechanic { mechanic, .. }
            | FactoryAction::MechanicList(
                MechanicListAction::SetEnabled { mechanic, .. }
                | MechanicListAction::Clone { mechanic }
                | MechanicListAction::Remove { mechanic },
            ) => Self::Mechanic(*mechanic),
            FactoryAction::ExternalInput(
                Price::SetPenalty { input, .. }
                | Price::SetFlow { input, .. }
                | Price::Remove { input },
            ) => Self::Input(*input),
            FactoryAction::Target(
                Target::SetAmount { target, .. }
                | Target::SetFlow { target, .. }
                | Target::Remove { target },
            ) => Self::Target(*target),
            FactoryAction::TargetExpression(Expr::SetConstant { expression, .. }) => {
                Self::Constant(*expression)
            }
            FactoryAction::TargetExpression(
                Expr::SetTermCoefficient {
                    expression, term, ..
                }
                | Expr::SetTermFlow {
                    expression, term, ..
                }
                | Expr::RemoveTerm { expression, term },
            ) => Self::Term(*expression, *term),
            _ => return None,
        })
    }

    fn universe(action: &UniverseAction) -> Option<Self> {
        use UniverseAction as U;
        Some(match action {
            U::Mechanic { mechanic, .. }
            | U::SetMechanicLocation { mechanic, .. }
            | U::SetMechanicEnabled { mechanic, .. }
            | U::SetLocalMechanic { mechanic, .. }
            | U::SetTransportItem { mechanic, .. }
            | U::RemoveMechanic { mechanic }
            | U::CloneMechanic { mechanic } => Self::Mechanic(*mechanic),
            U::SetExternalInputPenalty { input, .. }
            | U::SetExternalInputFlow { input, .. }
            | U::RemoveExternalInput { input } => Self::Input(*input),
            U::SetTargetAmount { target, .. }
            | U::SetTargetFlow { target, .. }
            | U::RemoveTarget { target } => Self::Target(*target),
            U::SetTargetExpressionConstant { expression, .. } => Self::Constant(*expression),
            U::SetTargetExpressionTermCoefficient {
                expression, term, ..
            }
            | U::SetTargetExpressionTermFlow {
                expression, term, ..
            }
            | U::RemoveTargetExpressionTerm { expression, term } => Self::Term(*expression, *term),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Scope {
    changed: u64,
    planning: u64,
    solve: u64,
    inputs: u64,
    // Only entries edited since creation or the last common invalidation.
    rows: HashMap<Entry, u64>,
}

impl Scope {
    fn replace_inputs(&mut self, revision: u64) {
        self.changed = revision;
        self.inputs = revision;
        self.rows.clear();
    }

    fn touch(&mut self, id: Entry, revision: u64) {
        self.changed = revision;
        if matches!(id, Entry::Mechanic(_)) {
            self.solve = revision;
        }
        self.rows.insert(id, revision);
    }

    fn generation(&self, row: Option<Entry>) -> u64 {
        match row {
            Some(id) => self.rows.get(&id).copied().unwrap_or(self.inputs),
            None => self.changed,
        }
    }

    // Replacing the owner changes who an editor can write to. Only an
    // effective change to a dependency invalidates an existing solution.
    fn observe_settings(
        &mut self,
        before: &ProjectDocument,
        after: &ProjectDocument,
        old: &crate::LocalSettings,
        new: &crate::LocalSettings,
        revision: u64,
    ) {
        let mut a = old.resolve(before);
        let b = new.resolve(after);
        if a != b || old != new {
            self.replace_inputs(revision);
        }
        if a.planning != b.planning {
            self.planning = revision;
        }
        a.settings.time_scale = b.settings.time_scale;
        if a.settings != b.settings
            || a.planning.ignore_surface_conditions != b.planning.ignore_surface_conditions
        {
            self.solve = revision;
        }
    }

    fn observe_expressions<F: PartialEq>(
        &mut self,
        before: &[TargetExpression<F>],
        after: &[TargetExpression<F>],
        revision: u64,
    ) {
        if before == after {
            return;
        }
        let mut previous: HashMap<_, _> = before.iter().map(|e| (e.id, e)).collect();
        for expression in after {
            let old = previous.remove(&expression.id);
            if old.is_none_or(|e| e.constant != expression.constant) {
                self.touch(Entry::Constant(expression.id), revision);
            }
            self.observe(
                old.map_or(&[][..], |e| &e.terms),
                &expression.terms,
                |term| Entry::Term(expression.id, term.id),
                revision,
            );
        }
        for expression in previous.values() {
            self.rows.remove(&Entry::Constant(expression.id));
            for term in &expression.terms {
                self.rows.remove(&Entry::Term(expression.id, term.id));
            }
        }
    }

    fn observe<T: PartialEq>(
        &mut self,
        before: &[T],
        after: &[T],
        id: impl Fn(&T) -> Entry,
        revision: u64,
    ) {
        if before.len() == after.len() && before.iter().zip(after).all(|(a, b)| id(a) == id(b)) {
            for (a, b) in before.iter().zip(after) {
                if a != b {
                    self.touch(id(b), revision);
                }
            }
            return;
        }
        self.changed = revision;
        // A move does not replace a row. Insertion, including re-insertion
        // on undo, gets a fresh generation even when the bytes are equal.
        let mut old: HashMap<_, _> = before.iter().map(|x| (id(x), x)).collect();
        for entry in after {
            let key = id(entry);
            if old.remove(&key) != Some(entry) {
                self.touch(key, revision);
            }
        }
        for key in old.keys() {
            if matches!(key, Entry::Mechanic(_)) {
                self.solve = revision;
            }
            self.rows.remove(key);
        }
    }
}

// The two kinds of factories have different row types but identical
// lifetime rules. Use the very same parent comparisons as document sync.
macro_rules! observe_scopes {
    ($slots:expr, $before:ident, $after:ident, $kind:ident, $defaults:ident, $same:ident, $rev:ident $(, $extra:ident)*) => {{
        let slots = &mut $slots;
        let mut previous: BTreeMap<_,_> = $before.$kind.iter().map(|s| (s.id, s)).collect();
        for new in &$after.$kind {
            let scope = slots.entry(new.id).or_default();
            let Some(old) = previous.remove(&new.id) else {
                *scope = Scope { changed: $rev, inputs: $rev, solve: $rev, ..Scope::default() };
                continue;
            };
            if $defaults || old.overrides != new.overrides {
                scope.observe_settings($before,$after,&old.overrides,&new.overrides,$rev);
            }
            if !sync::$same(old, new) {
                scope.changed = $rev;
                if old.strict_source != new.strict_source || old.strict_sink != new.strict_sink
                    || old.budgets != new.budgets
                    $(|| old.$extra != new.$extra)*
                {
                    scope.replace_inputs($rev);
                    scope.solve = $rev;
                } else {
                    // Reordering an ID-addressed row preserves its editor.
                    // The numeric comparison also sees cancellation in sums.
                    if !same_targets(&old.targets, &new.targets)
                        || !old.same_prices(new)
                        || !same_expressions(&old.target_expressions, &new.target_expressions)
                    {
                        scope.solve = $rev;
                    }
                    scope.observe(&old.targets,&new.targets,|t| Entry::Target(t.id),$rev);
                    scope.observe(&old.external_inputs,&new.external_inputs,|t| Entry::Input(t.id),$rev);
                    scope.observe_expressions(&old.target_expressions,&new.target_expressions,$rev);
                }
            }
            scope.observe(&old.mechanics, &new.mechanics, |m| Entry::Mechanic(m.id), $rev);
        }
        for id in previous.keys() { slots.remove(id); }
    }};
}

impl Project {
    fn observe(&mut self, before: Option<&ProjectDocument>, after: &ProjectDocument, rev: u64) {
        self.changed = rev;
        let Some(before) = before else {
            self.inputs = rev;
            self.solve = rev;
            return;
        };
        if before.context_id != after.context_id {
            self.inputs = rev;
            self.solve = rev;
        }
        let defaults = before.settings != after.settings || before.planning != after.planning;
        if defaults {
            for &field in crate::SettingKey::ALL {
                if field.changed(before, after) {
                    self.defaults.insert(field, rev);
                }
            }
        }
        observe_scopes!(
            self.factories,
            before,
            after,
            factories,
            defaults,
            same_factory,
            rev,
            settings
        );
        observe_scopes!(
            self.universes,
            before,
            after,
            universes,
            defaults,
            same_universe,
            rev
        );
    }

    fn generation(&self, message: &AppMessage) -> u64 {
        let scope = match message {
            AppMessage::Settings { target, .. }
            | AppMessage::DisableIncompatible { target, .. } => match target {
                AnalysisScope::Factory(id) => self.factories.get(id).map(|s| s.changed),
                AnalysisScope::Universe(id) => self.universes.get(id).map(|s| s.changed),
            },
            AppMessage::Factory {
                factory, action, ..
            } => self
                .factories
                .get(factory)
                .map(|s| s.generation(Entry::factory(action))),
            AppMessage::Universe {
                universe, action, ..
            } => self
                .universes
                .get(universe)
                .map(|s| s.generation(Entry::universe(action))),
            _ => Some(self.changed),
        };
        let mut generation = self.inputs.max(scope.unwrap_or_default());
        if let AppMessage::Settings {
            action: crate::SettingAction::Inherit { fields },
            ..
        } = message
        {
            for field in fields {
                if let Some(&changed) = self.defaults.get(field) {
                    generation = generation.max(changed);
                }
            }
        }
        generation
    }
}

impl Generations {
    pub(super) fn new(document: &AppDocument) -> Self {
        Self(
            document
                .projects
                .iter()
                .map(|p| (p.id, Some(Box::default())))
                .collect(),
        )
    }

    /// Lower bound on the revision for a row currently in the given scope.
    /// The view must still check membership (a deleted row has no editor).
    pub fn mechanic(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
        id: MechanicId,
    ) -> Option<u64> {
        let p = self.0.get(&project)?.as_ref()?;
        let scope = match scope {
            AnalysisScope::Factory(id) => p.factories.get(&id),
            AnalysisScope::Universe(id) => p.universes.get(&id),
        };
        Some(
            p.inputs
                .max(scope.map_or(0, |s| s.generation(Some(Entry::Mechanic(id))))),
        )
    }

    /// Lower bound on the revision for a numerical result. Installation
    /// and scope membership are checked separately by the consumer.
    pub fn solve(&self, project: ProjectId, scope: AnalysisScope) -> Option<u64> {
        let p = self.0.get(&project)?.as_ref()?;
        let scope = match scope {
            AnalysisScope::Factory(id) => p.factories.get(&id),
            AnalysisScope::Universe(id) => p.universes.get(&id),
        };
        Some(p.solve.max(scope.map_or(0, |s| s.solve)))
    }

    // Enumeration and preservation preferences change candidate selection
    // without invalidating the solution of an already committed line.
    pub fn planning(&self, project: ProjectId, scope: AnalysisScope) -> Option<u64> {
        let p = self.0.get(&project)?.as_ref()?;
        let slot = match scope {
            AnalysisScope::Factory(id) => p.factories.get(&id),
            AnalysisScope::Universe(id) => p.universes.get(&id),
        };
        Some(
            self.solve(project, scope)?
                .max(slot.map_or(0, |s| s.planning)),
        )
    }

    pub(super) fn solve_generations(&self, document: &AppDocument) -> Option<SolveGenerations> {
        let mut versions = SolveGenerations::default();
        for p in &document.projects {
            for f in &p.factories {
                let generation = self.solve(p.id, AnalysisScope::Factory(f.id))?;
                versions.factories.push((p.id, f.id, generation));
            }
            for u in &p.universes {
                let generation = self.solve(p.id, AnalysisScope::Universe(u.id))?;
                versions.universes.push((p.id, u.id, generation));
            }
        }
        Some(versions)
    }

    pub(super) fn issued(&self, project: ProjectId) -> bool {
        self.0.contains_key(&project)
    }

    pub(super) fn publish_row(
        &mut self,
        row: &super::row::Row,
        document: &AppDocument,
        revision: u64,
    ) {
        let (id, scope, mechanic) = row.identity(document);
        let project = self
            .0
            .get_mut(&id)
            .and_then(Option::as_mut)
            .expect("a row replacement keeps the published project");
        project.changed = revision;
        let scope = match scope {
            AnalysisScope::Factory(f) => project.factories.entry(f).or_default(),
            AnalysisScope::Universe(u) => project.universes.entry(u).or_default(),
        };
        scope.touch(Entry::Mechanic(mechanic), revision);
    }

    // Imported and offline documents can be stricter on disk than the
    // effective shared ceiling. Undo/redo must not rewrite the document
    // to notify editors, planners and consumers of a numerical change.
    pub(super) fn publish_implicit_quality(
        &mut self,
        before: &ProjectDocument,
        after: &ProjectDocument,
        store: &metatorio_data::store::PrototypeStore,
        revision: u64,
    ) -> bool {
        let old = before.implicit_quality(store);
        let new = after.implicit_quality(store);
        if old == new {
            return false;
        }
        let slot = self
            .0
            .get_mut(&after.id)
            .and_then(Option::as_mut)
            .expect("published project");
        if old.shared != new.shared {
            slot.defaults
                .insert(crate::SettingKey::QualityLimit, revision);
        }
        let mut changed = false;
        let mut invalidate = |scope: &mut Scope| {
            scope.replace_inputs(revision);
            scope.solve = revision;
            changed = true;
        };
        for f in &after.factories {
            if old.factories.get(&f.id) != new.factories.get(&f.id) {
                invalidate(slot.factories.entry(f.id).or_default());
            }
        }
        for u in &after.universes {
            if old.universes.get(&u.id) != new.universes.get(&u.id) {
                invalidate(slot.universes.entry(u.id).or_default());
            }
        }
        changed
    }

    pub(super) fn publish(&mut self, before: &AppDocument, after: &AppDocument, revision: u64) {
        let mut old: BTreeMap<_, _> = before.projects.iter().map(|p| (p.id, p)).collect();
        for p in &after.projects {
            let previous = old.remove(&p.id);
            if previous != Some(p) {
                self.0
                    .entry(p.id)
                    .or_default()
                    .get_or_insert_with(Box::default)
                    .observe(previous, p, revision);
            }
        }
        for id in old.keys() {
            self.0.insert(*id, None);
        }
    }
}

impl RuntimeState {
    /// A native view captures one guard per project. Compare this project
    /// only, so the capture does not rescan every production row per guard.
    pub(crate) fn project_is_published(&self, project: &ProjectDocument) -> bool {
        self.history
            .current()
            .projects
            .iter()
            .find(|p| p.id == project.id)
            == Some(project)
    }

    pub(crate) fn check_generation(
        &self,
        project: ProjectId,
        revision: u64,
        message: &AppMessage,
    ) -> Result<(), Diagnostic> {
        let owner = match message {
            AppMessage::Application(
                ApplicationAction::SaveProject { project }
                | ApplicationAction::SaveProjectAs { project, .. }
                | ApplicationAction::CloseProject { project, .. }
                | ApplicationAction::DeleteProject { project, .. }
                | ApplicationAction::ReorderProject { project, .. },
            ) => Some(*project),
            _ => message.project(),
        };
        let slot = self.generations.0.get(&project).and_then(Option::as_ref);
        if owner != Some(project)
            || revision > self.revision
            || slot.is_none_or(|p| p.generation(message) > revision)
            || self.history.current() != &self.document
        {
            return Err(Diagnostic::new(
                "stale-edit",
                "编辑对象或依赖已更改，请核对最新内容后重试",
            ));
        }
        Ok(())
    }
}
