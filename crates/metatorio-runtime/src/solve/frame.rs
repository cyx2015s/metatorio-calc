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
#[derive(Clone, Debug, Default)]
pub struct Requirements {
    pub targets: Vec<FlowTarget<Resource>>,
    pub target_expressions: Vec<TargetExpression<Resource>>,
    pub external_inputs: Vec<ExternalInput<Resource>>,
    pub budgets: Vec<Budget>,
}

/// Planning may replace the rows while sharing the original requirements.
#[derive(Clone, Debug, Default)]
pub struct FactoryFrame {
    pub id: FactoryId,
    pub environment: FactoryEnvironment,
    pub discover_sites: bool,
    pub(crate) retained: BTreeSet<Location>,
    pub mechanics: MechanicRows<ProductionEntry>,
    pub strict_source: bool,
    pub strict_sink: bool,
    pub requirements: Arc<Requirements>,
}

impl Deref for FactoryFrame {
    type Target = Requirements;
    fn deref(&self) -> &Self::Target {
        &self.requirements
    }
}

impl std::ops::DerefMut for FactoryFrame {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.requirements)
    }
}

pub use metatorio_core::planet::FactoryEnvironment;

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
                row.mechanic.location.get_or_insert_with(|| home.clone());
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
