//! The ordered game inputs at one committed scope. No file metadata, editor
//! hierarchy or unresolved setting layers enter a model. Solvers receive only
//! the compiled balances. Trials replace a row set without copying the order.
use crate::{
    FactoryId, ProductionEntry,
    analysis::Budget,
    document::{ExternalInput, FlowTarget, MechanicRows, TargetExpression},
};
use metatorio_core::{Location, Resource};
use std::{collections::BTreeSet, ops::Deref, sync::Arc};

/// These vectors preserve order, including repeated direct demands. The
/// identifiers are retained for analysis and publication, never LP keys.
#[derive(Clone, Debug)]
pub struct Requirements<F> {
    pub targets: Vec<FlowTarget<F>>,
    pub target_expressions: Vec<TargetExpression<F>>,
    pub external_inputs: Vec<ExternalInput<F>>,
    pub budgets: Vec<Budget>,
}

/// Both scope kinds share the same requirement and row storage. Freeze these
/// independently so a support probe can borrow the original requirements.
#[derive(Clone, Debug)]
pub struct ProductionFrame<I, S, M, F> {
    pub id: I,
    pub environment: S,
    pub discover_sites: bool,
    pub(crate) retained: BTreeSet<Location>,
    pub mechanics: MechanicRows<M>,
    pub strict_source: bool,
    pub strict_sink: bool,
    pub requirements: Arc<Requirements<F>>,
}

impl<I, S, M, F> Deref for ProductionFrame<I, S, M, F> {
    type Target = Requirements<F>;
    fn deref(&self) -> &Self::Target {
        &self.requirements
    }
}

// A detached trial may replace rows or change its RHS. Only a private
// capture made by Runtime can authorize the publication of a solution.
impl<I, S, M, F: Clone> std::ops::DerefMut for ProductionFrame<I, S, M, F> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.requirements)
    }
}

impl<I: Default, S: Default, M, F> Default for ProductionFrame<I, S, M, F> {
    fn default() -> Self {
        Self {
            id: I::default(),
            environment: S::default(),
            discover_sites: false,
            retained: Default::default(),
            mechanics: Vec::new().into(),
            strict_source: false,
            strict_sink: false,
            requirements: Arc::new(Requirements {
                targets: Vec::new(),
                target_expressions: Vec::new(),
                external_inputs: Vec::new(),
                budgets: Vec::new(),
            }),
        }
    }
}

pub use metatorio_core::planet::FactoryEnvironment;

pub type FactoryFrame = ProductionFrame<FactoryId, FactoryEnvironment, ProductionEntry, Resource>;

impl FactoryFrame {
    /// Preserve the destination set of disabled or excluded activities
    /// only when they will actually survive publication.
    pub(crate) fn planned(&self, rows: MechanicRows<ProductionEntry>, preserve: bool) -> Self {
        let mut retained = BTreeSet::new();
        if preserve {
            retained.clone_from(&self.retained);
            retained.extend(
                self.mechanics
                    .iter()
                    .flat_map(|r| r.mechanic.sites().cloned()),
            );
        }
        Self {
            mechanics: rows,
            retained,
            strict_source: true,
            ..self.clone()
        }
    }
}

/// Identity and the cold comparison used when an edit changed only display
/// data. Every frozen table (also when used by an independent numerical
/// query) checks the same installation, stamps and source header.
pub trait CapturedTable {
    fn scope(&self) -> crate::analysis::AnalysisScope;
    fn matches_source(&self, live: crate::state::read::ReadScope<'_>) -> bool;
}

impl FactoryFrame {
    /// Resolve relative postings for this calculation only. The rows kept
    /// in the World retain their original omission across edits and saves.
    pub(crate) fn bound(&self) -> std::borrow::Cow<'_, Self> {
        let Some(home) = self.environment.default_location() else {
            return std::borrow::Cow::Borrowed(self);
        };
        let mut out = self.clone();
        if self
            .mechanics
            .iter()
            .any(|m| m.mechanic.location().is_none())
        {
            for row in &mut out.mechanics {
                if let crate::analysis::PlanColumn::Local { location, .. } = &mut row.mechanic {
                    location.get_or_insert_with(|| home.clone());
                }
            }
        }
        let r = Arc::make_mut(&mut out.requirements);
        for flow in r
            .targets
            .iter_mut()
            .map(|t| &mut t.flow)
            .chain(
                r.target_expressions
                    .iter_mut()
                    .flat_map(|x| x.terms.iter_mut().map(|t| &mut t.flow)),
            )
            .chain(r.external_inputs.iter_mut().map(|t| &mut t.flow))
        {
            flow.location.get_or_insert_with(|| home.clone());
        }
        for budget in &mut r.budgets {
            budget.metric.bind_default(&home);
        }
        std::borrow::Cow::Owned(out)
    }
}
