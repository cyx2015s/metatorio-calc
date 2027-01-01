//! Shared coefficients for ordinary, located and fully enumerated models.

use std::collections::HashMap;

use super::linear::WeightsByKind;
use super::{BudgetUsage, Candidate, PlanEntry, RuntimeError, analysis_error};
use crate::ExpandedVarId;
use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, Location, mechanic::MechanicRefs};
use metatorio_factorio_project::budget::{Budget, Indicator, Measure};
use metatorio_factorio_project::{FactoryFrame, MechanicId, ProductionEntry};
use metatorio_production::IndexKey;
use metatorio_production::{
    BalanceModel, ProblemSize, ProductionSolution,
    analysis::{Limit, Metric, Model},
};
use metatorio_solver::EditSession;

use metatorio_core::resource::{FlowView, Resource};

const WATTS_PER_MW: f64 = 1e6;
/// A physical-column metric may put a price or a bound on a selectable
/// temperature. Index the referenced keys once, even for many planets. A
/// supply measurement prices existing sources and never requests a step.
#[derive(Default)]
pub(crate) struct MeasuredGrades<'a>(
    metatorio_solver::AIndexMap<Option<&'a Location>, Vec<&'a DualVar>>,
);

impl<'a> MeasuredGrades<'a> {
    pub(crate) fn locations(&self) -> impl Iterator<Item = &'a Location> + '_ {
        self.0.keys().filter_map(|k| *k)
    }
    pub(crate) fn includes_local(&self) -> bool {
        self.0.contains_key(&None)
    }
    pub(crate) fn saved(limits: &'a [Budget]) -> Self {
        Self::new(limits.iter().map(|b| &b.metric))
    }

    pub(super) fn new(metrics: impl Iterator<Item = &'a Indicator>) -> Self {
        let mut flows = Self::default();
        for metric in metrics {
            for site in metric.locations() {
                flows.0.entry(Some(site)).or_default();
            }
            let Indicator::Linear(definition) = metric else {
                continue;
            };
            for term in &definition.terms {
                flows.0.entry(term.location.as_ref()).or_default();
                if !term.dimensions.is_empty() {
                    continue;
                }
                let key = match &term.measure {
                    Measure::NetInput(key) if key.is::<port::HeatAt>() => key,
                    Measure::NetInput(key) | Measure::NetOutput(key)
                        if key
                            .get::<port::Fluid>()
                            .is_some_and(|f| f.temperature[0] == f.temperature[1]) =>
                    {
                        key
                    }
                    _ => continue,
                };
                flows.0.entry(term.location.as_ref()).or_default().push(key);
            }
        }
        flows
    }

    pub(crate) fn at<'s>(&'s self, site: Option<&'s Location>) -> &'s [&'s DualVar] {
        self.0.get(&site).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Build the evaluator once before walking the columns. The analysis objective,
/// budget rows and quotes for additional recipes use exactly the same function.
pub(crate) struct Evaluator<'a> {
    kind: &'a Indicator,
    weights: Option<Box<WeightsByKind<'a>>>,
}

impl<'a> Evaluator<'a> {
    pub(crate) fn new(kind: &'a Indicator) -> Self {
        let weights = match kind {
            Indicator::Linear(metric) => Some(Box::new(WeightsByKind::new(metric))),
            _ => None,
        };
        Self { kind, weights }
    }

    pub(crate) fn coefficient<'o, 'key>(
        &self,
        origin: impl Into<Option<Candidate<'o>>>,
        cost: f64,
        terms: impl Iterator<Item = (&'key Resource, f64)>,
    ) -> Result<f64, RuntimeError> {
        use Indicator::*;
        match self.kind {
            Cost => Ok(cost),
            ExternalCost | Supply(_) => Ok(0.),
            _ => self.measured_rate(
                origin
                    .into()
                    .map(|m: Candidate<'_>| (m.activity.references(), m.location)),
                terms,
            ),
        }
    }

    /// Internal transfers (cooling, combustion, compatible fuels) cannot
    /// satisfy a budget on actual production or draw. A combustion edge may
    /// still own emissions that were explicitly split away from the burner.
    pub(crate) fn conversion<'key>(
        &self,
        terms: impl Iterator<Item = (&'key Resource, f64)> + Clone,
    ) -> Result<f64, RuntimeError> {
        if matches!(self.kind, Indicator::Pollution(_) | Indicator::Linear(_))
            && terms.clone().any(|(k, _)| k.flow.internal())
        {
            let emissions = terms.filter(|(k, _)| k.flow.is::<port::Pollution>());
            return self.measured_rate(None, emissions);
        }
        Ok(0.)
    }

    /// Measure the port after aggregation at its complete address.
    pub(crate) fn measured_rate<'f>(
        &self,
        local: Option<(MechanicRefs<'_>, Option<&Location>)>,
        flows: impl Iterator<Item = (&'f Resource, f64)>,
    ) -> Result<f64, RuntimeError> {
        use Indicator::*;
        Ok(match self.kind {
            Power => flows
                .filter(|(p, v)| p.flow.is::<port::Electricity>() && *v < 0.)
                .map(|(_, v)| -v / WATTS_PER_MW)
                .sum(),
            Pollution(name) => flows
                .filter(|(p, _)| {
                    p.flow
                        .get::<port::Pollution>()
                        .is_some_and(|p| p.name == *name)
                })
                .map(|(_, v)| v)
                .sum(),
            Machines | Machine(_) => {
                local.map_or(0., |(fields, site)| self.equipment(site, fields))
            }
            Linear(_) => return self.weights.as_ref().unwrap().activity(local, flows),
            Cost | ExternalCost | Supply(_) => {
                return Err(RuntimeError::InvalidOperation(
                    "费用和外供指标需要完整成本或供给列",
                ));
            }
        })
    }

    /// Fold directional prices at complete addresses. A finite set
    /// of pre-expanded columns can instead use its original coefficients.
    #[cfg(feature = "highs")]
    pub(crate) fn visit_rates<'s>(
        &self,
        sites: impl Iterator<
            Item = (
                Option<&'s Location>,
                &'s metatorio_core::dimensions::Dimensions,
            ),
        >,
        mut emit: impl FnMut(
            Option<&Location>,
            &metatorio_core::dimensions::Dimensions,
            &DualVar,
            [f64; 2],
        ),
    ) {
        match self.kind {
            Indicator::Power => {
                let flow = DualVar::electricity();
                for (site, dims) in sites {
                    emit(site, dims, &flow, [-1. / WATTS_PER_MW, 0.]);
                }
            }
            Indicator::Pollution(name) => {
                let flow = DualVar::pollution(name.clone());
                for (site, dims) in sites {
                    emit(site, dims, &flow, [1., 1.]);
                }
            }
            Indicator::Linear(metric) => {
                let weights = self.weights.as_ref().unwrap();
                for term in &metric.terms {
                    if let Measure::NetInput(key) | Measure::NetOutput(key) = &term.measure {
                        let site = term.location.as_ref();
                        if let Some(pair) = weights.slopes(site, &term.dimensions, key) {
                            emit(site, &term.dimensions, key, pair);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Part independent of module loadout. Any rate-dependent remainder
    /// must also be priced before accepting a delayed column.
    pub(crate) fn equipment(&self, location: Option<&Location>, fields: MechanicRefs<'_>) -> f64 {
        match self.kind {
            Indicator::Machines => f64::from(fields.machine.is_some()),
            Indicator::Machine(m) => f64::from(fields.machine == Some(m)),
            Indicator::Linear(_) => self
                .weights
                .as_ref()
                .unwrap()
                .equipment(location, fields)
                .value(),
            _ => 0.,
        }
    }

    pub(crate) fn supply(&self, k: &Resource, cost: f64) -> f64 {
        match self.kind {
            Indicator::ExternalCost => cost,
            Indicator::Supply(r) if k.matches_supply(r) => {
                if k.flow().is_energy() {
                    1e-6
                } else {
                    1.
                }
            }
            Indicator::Linear(_) => self.weights.as_ref().unwrap().supply(k),
            _ => 0.,
        }
    }
}

/// Enumerated columns use consecutive IDs. User rows can have gaps.
pub(super) struct Columns<'a> {
    rows: &'a [ProductionEntry],
    positions: Option<HashMap<MechanicId, usize>>,
}
impl<'a> Columns<'a> {
    pub fn of(frame: &'a FactoryFrame) -> Self {
        let rows = &frame.mechanics;
        let dense = rows.iter().enumerate().all(|(i, r)| r.id.0 == i as u64 + 1);
        let positions = (!dense).then(|| {
            rows.iter()
                .enumerate()
                .filter(|(_, r)| r.enabled)
                .map(|(i, r)| (r.id, i))
                .collect()
        });
        Self { rows, positions }
    }
    fn candidate(&self, id: MechanicId) -> Option<Candidate<'a>> {
        let index = match &self.positions {
            None => usize::try_from(id.0.checked_sub(1)?).ok()?,
            Some(by_id) => *by_id.get(&id)?,
        };
        let row = self.rows.get(index)?;
        row.enabled.then(|| row.mechanic.candidate())
    }
    fn resolve(&self, id: MechanicId) -> Result<Candidate<'a>, RuntimeError> {
        self.candidate(id).ok_or_else(|| {
            RuntimeError::InvalidValue(format!("预算引用了不存在或未启用的机制 #{}", id.0))
        })
    }

    pub fn get(&self, column: &ExpandedVarId) -> Option<(MechanicId, Candidate<'a>)> {
        let id = column.mechanic()?;
        Some((
            id,
            self.candidate(id)
                .expect("expanded column references an enabled row"),
        ))
    }
}
pub(super) use metatorio_production::analysis::LimitRows as BudgetRows;

type BudgetSolution = (
    ProductionSolution<Resource, ExpandedVarId>,
    Vec<BudgetUsage>,
);

impl Columns<'_> {
    pub fn metric(
        &self,
        model: &Model<Resource, ExpandedVarId>,
        kind: &Indicator,
    ) -> Result<Metric, RuntimeError> {
        project_metric(model, kind, |id| self.resolve(id), |id| Some(id))
    }

    pub fn constrain(
        &self,
        model: &mut Model<Resource, ExpandedVarId>,
        budgets: &[Budget],
    ) -> Result<Vec<BudgetRows>, RuntimeError> {
        self.constrain_projected(model, budgets, |id| Some(id))
    }

    pub(super) fn constrain_projected<C: IndexKey>(
        &self,
        model: &mut Model<Resource, C>,
        budgets: &[Budget],
        native: impl Fn(&C) -> Option<&ExpandedVarId>,
    ) -> Result<Vec<BudgetRows>, RuntimeError> {
        apply_limits(model, budgets, |id| self.resolve(id), native)
    }
}

fn project_metric<'a, C: IndexKey>(
    model: &Model<Resource, C>,
    kind: &Indicator,
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    native: impl Fn(&C) -> Option<&ExpandedVarId>,
) -> Result<Metric, RuntimeError> {
    if *kind == Indicator::Cost {
        return Ok(model.cost());
    }
    kind.check_supplies(&model.data().sources)?;
    let evaluator = Evaluator::new(kind);
    let mut count = 0usize;
    model.try_metric(
        |id, spec| {
            if count.is_multiple_of(4096) {
                metatorio_factorio_project::check_solve_cancelled()?;
            }
            count += 1;
            let origin = match native(id) {
                // Native conversions are internal bookkeeping. A boundary
                // column, in contrast, has physical flows but no machine.
                Some(key) => match key.mechanic() {
                    Some(id) => Some(origin(id)?),
                    None => return evaluator.conversion(spec.terms()),
                },
                None => None,
            };
            evaluator.coefficient(origin, spec.cost, spec.terms())
        },
        |k, c| Ok(evaluator.supply(k, c)),
        |e| RuntimeError::InvalidValue(e.to_string()),
    )
}

fn apply_limits<'a, C: IndexKey>(
    model: &mut Model<Resource, C>,
    budgets: &[Budget],
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    native: impl Fn(&C) -> Option<&ExpandedVarId>,
) -> Result<Vec<BudgetRows>, RuntimeError> {
    Budget::validate_all(budgets)?;
    let mut limits = Vec::with_capacity(budgets.len());
    for (i, b) in budgets.iter().enumerate() {
        limits.push(if b.metric == Indicator::Cost {
            Limit::Cost {
                min: b.min,
                max: b.max,
            }
        } else {
            Limit::Linear {
                metric: project_metric(model, &b.metric, &origin, &native)
                    .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?,
                min: b.min,
                max: b.max,
                penalty: b.penalty,
            }
        });
    }
    model.constrain_all(limits).map_err(analysis_error)
}

enum Readout<'a> {
    Document(Option<&'a EditSession>),
    Candidates,
}

fn solve<'a>(
    problem: BalanceModel<Resource, ExpandedVarId>,
    budgets: &[Budget],
    pairs: &[[ExpandedVarId; 2]],
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    readout: Readout<'_>,
    mut progress: impl FnMut(ProblemSize),
) -> Result<BudgetSolution, RuntimeError> {
    let mut model = Model::new(problem).map_err(analysis_error)?;
    let metrics = apply_limits(&mut model, budgets, origin, |id| Some(id))?;
    progress(model.size());
    let session = match readout {
        Readout::Document(session) => session,
        Readout::Candidates => None,
    };
    match model.select_face(pairs, session) {
        Ok(point) if matches!(readout, Readout::Candidates) => {
            Ok((model.decode_support(point), vec![]))
        }
        Ok(solution) => {
            let usage = budgets
                .iter()
                .zip(metrics)
                .map(|(b, m)| b.usage(m.metric.value(&solution)))
                .collect();
            Ok((model.decode(solution), usage))
        }
        Err(e) => {
            metatorio_factorio_project::check_solve_cancelled()?;
            let (no_provider, no_consumer) = model.into_missing_directions(&e);
            Ok((
                ProductionSolution::NotSolved {
                    reason: (&e).into(),
                    no_provider,
                    no_consumer,
                    description: analysis_error(e).to_string(),
                },
                vec![],
            ))
        }
    }
}

pub(crate) fn solve_document_budgets(
    problem: BalanceModel<Resource, ExpandedVarId>,
    frame: &FactoryFrame,
    pairs: &[[ExpandedVarId; 2]],
    session: Option<&EditSession>,
) -> Result<BudgetSolution, RuntimeError> {
    let columns = Columns::of(frame);
    solve(
        problem,
        &frame.budgets,
        pairs,
        |id| columns.resolve(id),
        Readout::Document(session),
        |_| {},
    )
}

/// Dense catalogue IDs are resolved by the same checked accessor used
/// for materialization. No second index of every candidate is needed.
pub(crate) fn solve_candidate_budgets<'a>(
    problem: BalanceModel<Resource, ExpandedVarId>,
    budgets: &[Budget],
    pairs: &[[ExpandedVarId; 2]],
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    progress: impl FnMut(ProblemSize),
) -> Result<ProductionSolution<Resource, ExpandedVarId>, RuntimeError> {
    solve(
        problem,
        budgets,
        pairs,
        origin,
        Readout::Candidates,
        progress,
    )
    .map(|(solution, _)| solution)
}
