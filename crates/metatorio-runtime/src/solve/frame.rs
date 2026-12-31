//! The ordered game inputs at one committed scope. No file metadata, editor
//! hierarchy or unresolved setting layers enter a model. Solvers receive only
//! the compiled balances. Trials replace a row set without copying the order.
use crate::{
    FactoryId, MechanicEntry, UniverseId, UniverseMechanicEntry,
    analysis::Budget,
    document::{ExternalInput, FlowTarget, MechanicRows, TargetExpression},
};
use metatorio_core::{DualVar, LocatedDualVar, Location};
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

/// Physical sites that still exist at replay even though their establishing
/// rows need not appear among the columns being priced (e.g. disabled rows).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UniverseEnvironment {
    pub(crate) retained: BTreeSet<Location>,
}

pub type FactoryFrame = ProductionFrame<FactoryId, FactoryEnvironment, MechanicEntry, DualVar>;
pub type UniverseFrame =
    ProductionFrame<UniverseId, UniverseEnvironment, UniverseMechanicEntry, LocatedDualVar>;

impl UniverseFrame {
    /// The published plan keeps existing rows only under the game's preserve
    /// policy. In that case their planets remain explicit sites, including
    /// rows with no active LP load. Trial rows contribute their own locations.
    pub(crate) fn planned(
        &self,
        rows: MechanicRows<UniverseMechanicEntry>,
        preserve: bool,
    ) -> Self {
        let mut environment = UniverseEnvironment::default();
        if preserve {
            environment.retained.clone_from(&self.environment.retained);
            for row in &self.mechanics {
                let loc = row.mechanic.location();
                if !environment.retained.contains(loc) {
                    environment.retained.insert(loc.clone());
                }
            }
        }
        Self {
            id: self.id,
            environment,
            mechanics: rows,
            strict_source: true,
            strict_sink: self.strict_sink,
            requirements: self.requirements.clone(),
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
