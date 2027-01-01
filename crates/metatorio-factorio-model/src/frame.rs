//! The ordered game inputs at one committed scope. No file metadata, editor
//! hierarchy or unresolved setting layers enter a model. Solvers receive only
//! the compiled balances. Trials replace a row set without copying the order.
use crate::{
    ExternalInput, FactoryId, FlowTarget, MechanicRows, ProductionEntry, TargetExpression,
    budget::Budget,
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
    /// Additional inventory locations established by rows omitted from a numerical frame.
    pub retained_sites: BTreeSet<Location>,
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
    pub fn planned(&self, rows: MechanicRows<ProductionEntry>, preserve: bool) -> Self {
        let mut retained_sites = BTreeSet::new();
        if preserve {
            retained_sites.clone_from(&self.retained_sites);
            retained_sites.extend(
                self.mechanics
                    .iter()
                    .flat_map(|r| r.mechanic.sites().cloned()),
            );
        }
        Self {
            mechanics: rows,
            retained_sites,
            strict_source: true,
            ..self.clone()
        }
    }
}

impl FactoryFrame {
    /// Resolve relative postings for this calculation only. The rows kept
    /// in the World retain their original omission across edits and saves.
    pub fn bound(&self) -> std::borrow::Cow<'_, Self> {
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

mod sites;
use crate::{MechanicId, RuntimeError};
use metatorio_core::PlanColumn;
use metatorio_data::store::PrototypeStore;
use metatorio_sparse::Sparse;
pub use sites::SourceSites;
use std::collections::HashMap;
// File import repairs duplicate IDs, but a caller can supply a table directly.
// The LP and reports address only enabled rows. A draft must never replace
// a real column's cost, location or budget coefficients in this index.
pub fn enabled_by_id(
    rows: &[ProductionEntry],
) -> Result<HashMap<MechanicId, &PlanColumn>, RuntimeError> {
    let mut index = HashMap::with_capacity(rows.len());
    for row in rows {
        let (id, enabled, row) = (row.id, row.enabled, &row.mechanic);
        if enabled && index.insert(id, row).is_some() {
            return Err(RuntimeError::InvalidValue(format!(
                "启用的机制编号 #{} 重复，无法唯一对应求解用量和预算，请为这些机制分配不同编号",
                id.0
            )));
        }
    }
    Ok(index)
}

impl FactoryFrame {
    /// Borrow the same row view as the live World. No projection back to
    /// document or reconstruction of component values during planning.
    pub fn enabled_rows(&self) -> impl Iterator<Item = &ProductionEntry> {
        self.mechanics.iter().filter(|entry| entry.enabled)
    }

    pub fn balance_keys(&self) -> impl Iterator<Item = &Resource> {
        self.external_inputs
            .iter()
            .map(|p| &p.flow)
            .chain(self.targets.iter().map(|t| &t.flow))
            .chain(
                self.target_expressions
                    .iter()
                    .flat_map(|e| e.active_terms())
                    .map(|t| &t.flow),
            )
    }
    /// Materialize only enabled physical rows. Multiple active bindings
    /// of one identifier would make load and budget attribution ambiguous.
    pub fn enabled_by_id(&self) -> Result<HashMap<MechanicId, &PlanColumn>, RuntimeError> {
        enabled_by_id(&self.mechanics)
    }
}
impl FactoryFrame {
    /// Settlement must use the same implicit supplies and explicit price
    /// overrides as assembly, including sites mentioned only by a budget.
    pub fn source_prices<'a>(
        &self,
        store: &PrototypeStore,
        accessibility: &metatorio_core::Accessibility,
        metrics: impl IntoIterator<Item = &'a crate::budget::Indicator>,
        extra_sites: &[Location],
    ) -> Result<Sparse<Resource>, crate::RuntimeError> {
        let mut locations =
            SourceSites::frame(store, self, metrics).locations(store, accessibility);
        locations.0.extend(extra_sites.iter().cloned());
        crate::supply::source_prices(
            &self.external_inputs,
            sites::natural_sources(store, locations),
        )
    }
}

impl FactoryFrame {
    /// Sites mentioned by the actual table, including retained and addressed
    /// ports, before adding reachable or explicitly measured locations.
    pub fn inventory_sites<'a>(
        &'a self,
        store: &'a PrototypeStore,
    ) -> impl Iterator<Item = &'a Location> {
        self.mechanics
            .iter()
            .flat_map(|e| e.mechanic.inventory_sites(store))
            .chain(&self.retained_sites)
            .chain(self.balance_keys().filter_map(|f| f.location.as_ref()))
    }
}
