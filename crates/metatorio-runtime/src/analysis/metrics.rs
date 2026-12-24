//! Shared coefficients for ordinary, located and fully enumerated models.

use std::collections::HashMap;

use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, LocatedMechanic, Location, Mechanic};
use metatorio_solver::{
    EditSession, ItemIdent, ProblemSize, SolverData, SolverSolution,
    analysis::{Metric, Model},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{BudgetUsage, PlanColumn, RuntimeError, analysis_error};
use crate::{
    ExpandedVarId, FactoryDocument, MechanicId, UniverseDocument, universe::UniverseVarId,
};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Resource {
    pub location: Option<Location>,
    pub flow: DualVar,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Indicator {
    /// Existing cost, including any penalties on soft budgets.
    Cost,
    /// External supply penalties only.
    ExternalCost,
    /// Gross electrical load in MW. Generation is excluded.
    Power,
    /// Continuous equivalents of physical production equipment.
    Machines,
    Machine(IdWithQuality),
    /// Keep pollutants in different units separate.
    Pollution(String),
    /// Actual external column, quantities/s, energy in MW.
    Supply(Resource),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Budget {
    pub metric: Indicator,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// None = hard. Otherwise, price per unit outside the interval.
    pub penalty: Option<f64>,
}

impl Budget {
    pub fn validate(&self) -> Result<(), RuntimeError> {
        if matches!(&self.metric, Indicator::Pollution(name) if name.trim().is_empty()) {
            return Err(RuntimeError::InvalidValue("请指定排放物".into()));
        }
        if self.min.is_none() && self.max.is_none()
            || self.min.into_iter().chain(self.max).any(|v| !v.is_finite())
            || self.min.zip(self.max).is_some_and(|(lo, hi)| lo > hi)
            || self.penalty.is_some_and(|v| !v.is_finite() || v <= 0.)
            || self.penalty.is_some() && self.metric == Indicator::Cost
        {
            return Err(RuntimeError::InvalidValue(
                "预算须有有限且有序的边界。罚值须为正，总成本只能设置硬预算".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_all(budgets: &[Budget]) -> Result<(), RuntimeError> {
        // A lower bound on a cost that itself includes slack would allow the
        // solver to buy artificial excess, breaking the visible penalty audit.
        if budgets.iter().any(|b| b.penalty.is_some())
            && budgets
                .iter()
                .any(|b| b.metric == Indicator::Cost && b.min.is_some())
        {
            return Err(RuntimeError::InvalidValue(
                "有软预算时总成本只能设置上限，避免虚增超限罚值".into(),
            ));
        }
        // Reject contradictory hard intervals without invoking a backend.
        let mut intervals =
            HashMap::<&Indicator, (Option<(usize, f64)>, Option<(usize, f64)>)>::new();
        for (i, b) in budgets.iter().enumerate() {
            b.validate()
                .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?;
            if b.penalty.is_some() {
                continue;
            }
            let (lower, upper) = intervals.entry(&b.metric).or_default();
            if let Some(lo) = b.min
                && lower.is_none_or(|(_, old)| lo > old)
            {
                *lower = Some((i + 1, lo));
            }
            if let Some(hi) = b.max
                && upper.is_none_or(|(_, old)| hi < old)
            {
                *upper = Some((i + 1, hi));
            }
            if let (Some((l, lo)), Some((u, hi))) = (*lower, *upper)
                && lo > hi
            {
                return Err(RuntimeError::InvalidValue(format!(
                    "预算 {l} 的下限 {lo} 超过预算 {u} 的上限 {hi}"
                )));
            }
        }
        Ok(())
    }

    pub(super) fn usage(&self, value: f64) -> BudgetUsage {
        let excess = self.min.map_or(0., |lo| (lo - value).max(0.))
            + self.max.map_or(0., |hi| (value - hi).max(0.));
        let tight = self
            .min
            .into_iter()
            .chain(self.max)
            .any(|v| (v - value).abs() <= 1e-7 * v.abs().max(1.));
        BudgetUsage {
            value,
            excess,
            charge: excess * self.penalty.unwrap_or_default(),
            tight,
        }
    }
}

pub(super) trait Key: ItemIdent {
    fn flow(&self) -> &DualVar;
    fn location(&self) -> Option<&Location>;
    fn resource(&self) -> Resource {
        Resource {
            location: self.location().cloned(),
            flow: self.flow().clone(),
        }
    }
    fn supply_resource(&self) -> Resource {
        let mut resource = self.resource();
        if resource.flow == DualVar::HeatSupply {
            resource.flow = DualVar::Heat;
        }
        resource
    }
    fn matches(&self, r: &Resource) -> bool {
        self.location() == r.location.as_ref()
            && (self.flow() == &r.flow
                || (*self.flow() == DualVar::HeatSupply && r.flow == DualVar::Heat))
    }
}
impl Key for DualVar {
    fn flow(&self) -> &DualVar {
        self
    }
    fn location(&self) -> Option<&Location> {
        None
    }
}
impl Key for LocatedDualVar {
    fn flow(&self) -> &DualVar {
        &self.flow
    }
    fn location(&self) -> Option<&Location> {
        Some(&self.location)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Origin<'a> {
    Factory(&'a Mechanic),
    Universe(&'a LocatedMechanic),
}

impl<'a> Origin<'a> {
    pub(super) fn local(self) -> Option<(&'a Mechanic, Option<&'a Location>)> {
        match self {
            Self::Factory(m) => Some((m, None)),
            Self::Universe(LocatedMechanic::Local(m)) => Some((&m.mechanic, Some(&m.location))),
            _ => None,
        }
    }
    fn machine(self) -> Option<&'a IdWithQuality> {
        match self.local()?.0 {
            Mechanic::Recipe(r) => Some(&r.machine),
            Mechanic::Mining(m) => Some(&m.machine),
            Mechanic::TileExtract(m) => Some(&m.machine),
            Mechanic::Generator(m) => Some(&m.generator),
            Mechanic::Boiler(m) => Some(&m.boiler),
            Mechanic::Reactor(m) | Mechanic::FusionReactor(m) => Some(&m.reactor),
            Mechanic::FusionGenerator(m) => Some(&m.generator),
            Mechanic::Solar(m) => Some(&m.solar_panel),
            _ => None,
        }
    }
    /// The same activity coefficient prices new columns and builds budget rows.
    pub(super) fn coefficient<K: Key>(
        self,
        spec: &metatorio_solver::FlowSpec<K>,
        kind: &Indicator,
    ) -> f64 {
        use Indicator::*;
        match kind {
            Power => spec
                .coefficients
                .iter()
                .filter(|(k, v)| matches!(k.flow(), DualVar::Electricity) && **v < 0.)
                .map(|(_, v)| -v / 1e6)
                .sum(),
            Pollution(name) => spec
                .coefficients
                .iter()
                .filter(|(k, _)| matches!(k.flow(),DualVar::Pollution{name:n} if n==name))
                .map(|(_, v)| *v)
                .sum(),
            Machines => f64::from(self.machine().is_some()),
            Machine(m) => f64::from(self.machine() == Some(m)),
            Cost => spec.cost,
            ExternalCost | Supply(_) => 0.,
        }
    }

    pub(super) fn owned(self) -> PlanColumn {
        match self {
            Self::Factory(m) => PlanColumn::Factory(m.clone()),
            Self::Universe(m) => PlanColumn::Universe(m.clone()),
        }
    }
}

pub(super) struct Columns<'a, R>(pub HashMap<R, (MechanicId, Origin<'a>)>);

impl<'a> Columns<'a, ExpandedVarId> {
    pub fn factory(doc: &'a FactoryDocument) -> Self {
        Self(
            doc.mechanics
                .iter()
                .filter(|m| m.enabled)
                .map(|e| {
                    (
                        ExpandedVarId::Mechanic(e.id),
                        (e.id, Origin::Factory(&e.mechanic)),
                    )
                })
                .collect(),
        )
    }
}
impl<'a> Columns<'a, UniverseVarId> {
    pub fn universe(doc: &'a UniverseDocument, ids: &HashMap<UniverseVarId, MechanicId>) -> Self {
        let by_id: HashMap<_, _> = doc.mechanics.iter().map(|m| (m.id, &m.mechanic)).collect();
        Self(
            ids.iter()
                .map(|(&var, &id)| (var, (id, Origin::Universe(by_id[&id]))))
                .collect(),
        )
    }
}
/// Remember the actual row positions. Cost budgets are added last, after
/// slack penalties have been included in the objective.
pub(super) struct BudgetRows {
    pub metric: Metric,
    pub min: Option<usize>,
    pub max: Option<usize>,
}

type BudgetSolution<K, R> = (SolverSolution<K, R>, Vec<BudgetUsage>);

impl<R: ItemIdent> Columns<'_, R> {
    pub fn metric<K: Key>(
        &self,
        model: &Model<K, R>,
        kind: &Indicator,
    ) -> Result<Metric, RuntimeError> {
        use Indicator::*;
        if let Supply(r) = kind
            && !model.data().sources.keys().any(|i| i.matches(r))
        {
            return Err(RuntimeError::InvalidValue(
                "所选流没有外部供给列，请检查地点和外部输入".into(),
            ));
        }
        if *kind == Cost {
            return Ok(model.cost());
        }
        Ok(model.metric(
            |id, spec| {
                let Some(&(_, origin)) = self.0.get(id) else {
                    return 0.;
                };
                origin.coefficient(spec, kind)
            },
            |k, c| match kind {
                ExternalCost => c,
                Supply(r) if k.matches(r) => {
                    if k.flow().is_energy() {
                        1e-6
                    } else {
                        1.
                    }
                }
                _ => 0.,
            },
        ))
    }

    pub fn constrain<K: Key>(
        &self,
        model: &mut Model<K, R>,
        budgets: &[Budget],
    ) -> Result<Vec<BudgetRows>, RuntimeError> {
        Budget::validate_all(budgets)?;
        // Penalties must already be in the objective when a cost bound is built.
        let mut metrics = Vec::with_capacity(budgets.len());
        for (i, b) in budgets.iter().enumerate() {
            metrics.push(BudgetRows {
                metric: self
                    .metric(model, &b.metric)
                    .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?,
                min: None,
                max: None,
            });
        }
        let mut next = 0;
        for is_cost in [false, true] {
            for (rows, b) in metrics.iter_mut().zip(budgets) {
                if (b.metric == Indicator::Cost) != is_cost {
                    continue;
                }
                if is_cost {
                    rows.metric = model.cost();
                }
                if let Some(lo) = b.min {
                    model
                        .limit(&rows.metric, true, lo, b.penalty)
                        .map_err(analysis_error)?;
                    rows.min = Some(next);
                    next += 1;
                }
                if let Some(hi) = b.max {
                    model
                        .limit(&rows.metric, false, hi, b.penalty)
                        .map_err(analysis_error)?;
                    rows.max = Some(next);
                    next += 1;
                }
            }
        }
        Ok(metrics)
    }

    fn solve<K: Key>(
        &self,
        problem: SolverData<K, R>,
        budgets: &[Budget],
        session: Option<&EditSession>,
        mut progress: impl FnMut(ProblemSize),
    ) -> Result<BudgetSolution<K, R>, RuntimeError> {
        let mut model = Model::new(problem).map_err(analysis_error)?;
        let metrics = self.constrain(&mut model, budgets)?;
        progress(model.size());
        match model.solve(session) {
            Ok(solution) => {
                let usage = budgets
                    .iter()
                    .zip(metrics)
                    .map(|(b, m)| b.usage(m.metric.value(&solution)))
                    .collect();
                Ok((model.decode(solution), usage))
            }
            Err(e) => {
                crate::solve::check_solve_cancelled()?;
                Ok((
                    SolverSolution::NotSolved {
                        no_provider: vec![],
                        no_consumer: vec![],
                        description: analysis_error(e).to_string(),
                    },
                    vec![],
                ))
            }
        }
    }
}

pub(crate) fn solve_factory_budgets(
    problem: SolverData<DualVar, ExpandedVarId>,
    doc: &FactoryDocument,
    session: Option<&EditSession>,
) -> Result<BudgetSolution<DualVar, ExpandedVarId>, RuntimeError> {
    Columns::factory(doc).solve(problem, &doc.budgets, session, |_| {})
}

pub(crate) fn solve_candidate_budgets(
    problem: SolverData<DualVar, ExpandedVarId>,
    candidates: &[Mechanic],
    budgets: &[Budget],
    progress: impl FnMut(ProblemSize),
) -> Result<SolverSolution<DualVar, ExpandedVarId>, RuntimeError> {
    let cols = Columns(
        candidates
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let id = MechanicId(i as u64);
                (ExpandedVarId::Mechanic(id), (id, Origin::Factory(m)))
            })
            .collect(),
    );
    cols.solve(problem, budgets, None, progress)
        .map(|(solution, _)| solution)
}

pub(crate) fn solve_universe_budgets(
    problem: SolverData<LocatedDualVar, UniverseVarId>,
    doc: &UniverseDocument,
    ids: &HashMap<UniverseVarId, MechanicId>,
    session: Option<&EditSession>,
    progress: impl FnMut(ProblemSize),
) -> Result<BudgetSolution<LocatedDualVar, UniverseVarId>, RuntimeError> {
    Columns::universe(doc, ids).solve(problem, &doc.budgets, session, progress)
}
