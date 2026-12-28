//! The ordered game inputs at one committed scope. No file metadata, editor
//! hierarchy or unresolved setting layers enter a model. Solvers receive only
//! the compiled balances. Trials replace a row set without copying the order.
use crate::{
    FactoryId, MechanicEntry, UniverseId, UniverseMechanicEntry,
    analysis::Budget,
    document::{ExternalInput, FlowTarget, LocatedExternalInput, MechanicRows, TargetExpression},
};
use metatorio_core::{DualVar, LocatedDualVar, Location};
use std::{collections::BTreeSet, ops::Deref, sync::Arc};

/// These vectors preserve order, including repeated direct demands. The
/// identifiers are retained for analysis and publication, never LP keys.
#[derive(Clone, Debug)]
pub struct Requirements<P, F> {
    pub targets: Vec<FlowTarget<F>>,
    pub target_expressions: Vec<TargetExpression<F>>,
    pub external_inputs: Vec<P>,
    pub budgets: Vec<Budget>,
}

/// Both scope kinds share the same requirement and row storage. Freeze these
/// independently so a support probe can borrow the original requirements.
#[derive(Clone, Debug)]
pub struct ProductionFrame<I, S, M, P, F> {
    pub id: I,
    pub environment: S,
    pub mechanics: MechanicRows<M>,
    pub strict_source: bool,
    pub strict_sink: bool,
    pub requirements: Arc<Requirements<P, F>>,
}

impl<I, S, M, P, F> Deref for ProductionFrame<I, S, M, P, F> {
    type Target = Requirements<P, F>;
    fn deref(&self) -> &Self::Target {
        &self.requirements
    }
}

// A detached trial may replace rows or change its RHS. Only a private
// capture made by Runtime can authorize the publication of a solution.
impl<I, S, M, P: Clone, F: Clone> std::ops::DerefMut for ProductionFrame<I, S, M, P, F> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.requirements)
    }
}

impl<I: Default, S: Default, M, P, F> Default for ProductionFrame<I, S, M, P, F> {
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

/// Physical inputs of an ordinary factory. File-only legacy preferences
/// are neither ECS environment data nor part of a numerical cache key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FactoryEnvironment {
    pub planet: Option<String>,
    pub surface: Option<String>,
}

/// Physical sites that still exist at replay even though their establishing
/// rows need not appear among the columns being priced (e.g. disabled rows).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UniverseEnvironment {
    pub(crate) retained: BTreeSet<Location>,
}

pub type FactoryFrame =
    ProductionFrame<FactoryId, FactoryEnvironment, MechanicEntry, ExternalInput, DualVar>;
pub type UniverseFrame = ProductionFrame<
    UniverseId,
    UniverseEnvironment,
    UniverseMechanicEntry,
    LocatedExternalInput,
    LocatedDualVar,
>;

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
