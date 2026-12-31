//! Shared coefficients for ordinary, located and fully enumerated models.

use std::collections::{HashMap, HashSet};

use metatorio_core::dual_var::role as port;
use metatorio_core::{DualVar, IdWithQuality, Location, mechanic::MechanicRefs};
use metatorio_production::{
    BalanceModel, ProblemSize, ProductionSolution,
    analysis::{Limit, Metric, Model},
};
use metatorio_solver::{EditSession, IndexKey};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::linear::{LinearIndicator, WeightsByKind, validate_definitions};
use super::{BudgetUsage, Candidate, Measure, PlanEntry, RuntimeError, analysis_error};
use crate::{ExpandedVarId, MechanicEntry, MechanicId, solve::ProductionFrame};

use crate::flow::{FlowView as Key, Resource};
use crate::solve::stocks::Lookup;

const WATTS_PER_MW: f64 = 1e6;

/// Cost includes soft-budget penalties, external cost includes supply charges only.
/// Power counts gross electrical load in MW without generation. Machines count
/// continuous equivalents of primary equipment. Pollutants have distinct units.
/// Supply measures actual external columns per second (MW for energy). Linear
/// indicators are versioned definitions evaluated on expanded columns in Rust.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Indicator {
    Cost,
    ExternalCost,
    Power,
    Machines,
    Machine(
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        #[cfg_attr(feature = "specta", specta(type = IdWithQuality))]
        IdWithQuality,
    ),
    Pollution(String),
    Supply(
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        #[cfg_attr(feature = "specta", specta(type = Resource))]
        Resource,
    ),
    Linear(Box<LinearIndicator>),
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub metric: Indicator,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// None = hard. Otherwise, price per unit outside the interval.
    pub penalty: Option<f64>,
}

/// Requests must spell out which bound is being set. A positional record
/// such as ["cost", 13, null, null] otherwise installs a lower bound even
/// though the frontier is normally used to set upper bounds. Keep the
/// historical Budget decoder for saved documents. Forward the original map
/// so duplicate fields cannot collapse before Budget checks them.
pub(crate) fn requested_budgets<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Vec<Budget>, D::Error> {
    use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
    struct Named(Budget);
    impl<'de> Deserialize<'de> for Named {
        fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
            struct Record;
            impl<'de> Visitor<'de> for Record {
                type Value = Named;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("预算对象，请用 min 或 max 指明下限或上限")
                }

                fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Named, M::Error> {
                    Budget::deserialize(MapAccessDeserializer::new(map)).map(Named)
                }
            }
            input.deserialize_map(Record)
        }
    }
    Vec::<Named>::deserialize(input).map(|items| items.into_iter().map(|item| item.0).collect())
}

/// Optimistic edits compare the same named bounds as an analysis preview.
pub(crate) fn expected_budgets<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Vec<Budget>>, D::Error> {
    #[derive(Deserialize)]
    struct Expected(#[serde(deserialize_with = "requested_budgets")] Vec<Budget>);

    Option::<Expected>::deserialize(input).map(|guard| guard.map(|x| x.0))
}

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

/// Identity for constraints and axes only. Preserve the original
/// document for optimistic edit guards, history and serialization.
#[derive(PartialEq, Eq, Hash)]
pub(super) enum Meter<'a> {
    Purchase(
        (
            Option<&'a Location>,
            &'a DualVar,
            &'a metatorio_core::dimensions::Dimensions,
        ),
    ),
    Other(&'a Indicator),
}

impl Indicator {
    pub(crate) fn bind_default(&mut self, home: &Location) {
        match self {
            Self::Supply(r) => {
                r.location.get_or_insert_with(|| home.clone());
            }
            Self::Linear(linear) => {
                for t in &mut linear.terms {
                    t.location.get_or_insert_with(|| home.clone());
                }
            }
            _ => {}
        }
    }

    pub(super) fn meter(&self) -> Meter<'_> {
        match self {
            Self::Supply(resource) => Meter::Purchase(resource.supply_key()),
            other => Meter::Other(other),
        }
    }

    /// Only an explicit supply term needs that location's natural sources.
    /// A power, recipe or product measurement does not create external inputs.
    pub(crate) fn locations(&self) -> impl Iterator<Item = &Location> {
        self.site_terms().map(|(site, _)| site)
    }
    pub(crate) fn supply_locations(&self) -> impl Iterator<Item = &Location> {
        self.site_terms()
            .filter_map(|(site, supply)| supply.then_some(site))
    }

    fn site_terms(&self) -> impl Iterator<Item = (&Location, bool)> {
        let (direct, terms) = match self {
            Self::Supply(resource) => (resource.location.as_ref(), &[][..]),
            Self::Linear(definition) => (None, definition.terms.as_slice()),
            _ => (None, &[][..]),
        };
        direct
            .into_iter()
            .map(|site| (site, true))
            .chain(terms.iter().filter_map(|term| {
                Some((
                    term.location.as_ref()?,
                    matches!(term.measure, Measure::Supply(_)),
                ))
            }))
    }
    pub(crate) fn check_supplies<K: IndexKey>(
        &self,
        book: &impl Lookup<K>,
        available: &metatorio_solver::Sparse<K>,
    ) -> Result<(), RuntimeError> {
        let kind = self;
        use Indicator::*;
        if let Supply(r) = kind
            && !available.keys().any(|i| book.read(i).matches_supply(r))
        {
            return Err(RuntimeError::InvalidValue(
                "所选流没有外部供给列，请检查地点和外部输入".into(),
            ));
        }
        if let Linear(definition) = kind {
            let mut keys = None;
            for term in &definition.terms {
                if let Measure::Supply(flow) = &term.measure {
                    let sources = keys.get_or_insert_with(|| {
                        available
                            .keys()
                            .map(|k| {
                                let p = book.read(k);
                                (p.location, p.flow.supply_key().1, p.dimensions)
                            })
                            .collect::<HashSet<_>>()
                    });
                    if !sources.contains(&(term.location.as_ref(), flow, &term.dimensions)) {
                        return Err(RuntimeError::InvalidValue(format!(
                            "指标 {} 所选流没有外部供给列：{:?} {flow:?}",
                            definition.id, term.location
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Budget {
    // Preserve finite legacy drafts. A linear definition, on the other hand,
    // has always required structural and scope checks at the file boundary.
    pub(crate) fn validate_persisted(budgets: &[Self]) -> Result<(), RuntimeError> {
        if budgets
            .iter()
            .any(|b| matches!(b.metric, Indicator::Linear(_)))
        {
            Self::validate_all(budgets)?;
            return Ok(());
        }
        for (i, budget) in budgets.iter().enumerate() {
            budget
                .check_storage()
                .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?;
        }
        Ok(())
    }

    fn check_storage(&self) -> Result<(), RuntimeError> {
        for (key, value) in [
            ("min", self.min),
            ("max", self.max),
            ("penalty", self.penalty),
        ] {
            if value.is_some_and(|n| !n.is_finite()) {
                return Err(RuntimeError::InvalidValue(format!(
                    "预算 {key} 必须是有限数"
                )));
            }
        }
        if let Indicator::Supply(r) = &self.metric {
            crate::validate::persisted_flow(&r.flow)?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), RuntimeError> {
        self.check_storage()?;
        if let Indicator::Linear(metric) = &self.metric {
            metric.validate()?;
        }
        if matches!(&self.metric, Indicator::Pollution(name) if name.trim().is_empty()) {
            return Err(RuntimeError::InvalidValue("请指定排放物".into()));
        }
        if self.min.is_none() && self.max.is_none()
            || self.min.zip(self.max).is_some_and(|(lo, hi)| lo > hi)
            || self.penalty.is_some_and(|v| v <= 0.)
            || self.penalty.is_some() && self.metric == Indicator::Cost
        {
            return Err(RuntimeError::InvalidValue(
                "预算须有有限且有序的边界。罚值须为正，总成本只能设置硬预算".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_edit(
        current: &[Self],
        expected: Option<&[Self]>,
        budgets: &[Self],
    ) -> Result<(), RuntimeError> {
        if expected.is_some_and(|old| old != current) {
            return Err(RuntimeError::Diagnostic(Box::new(crate::Diagnostic::new(
                "stale-budgets",
                "预算已被其他操作修改，请核对最新预算后再保存",
            ))));
        }
        Self::validate_all(budgets)
    }

    pub(crate) fn validate_all(budgets: &[Budget]) -> Result<(), RuntimeError> {
        validate_definitions(budgets.iter().map(|b| &b.metric))?;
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
        let mut intervals = HashMap::<_, (Option<(usize, f64)>, Option<(usize, f64)>)>::new();
        for (i, b) in budgets.iter().enumerate() {
            b.validate()
                .map_err(|e| RuntimeError::InvalidValue(format!("预算 {}：{e}", i + 1)))?;
            if b.penalty.is_some() {
                continue;
            }
            let (lower, upper) = intervals.entry(b.metric.meter()).or_default();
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
            .any(|v| (v - value).abs() <= 1e-7 * v.abs().max(value.abs()));
        BudgetUsage {
            value,
            excess,
            charge: excess * self.penalty.unwrap_or_default(),
            tight,
        }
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

    pub(crate) fn coefficient<'o, K: IndexKey>(
        &self,
        book: &impl Lookup<K>,
        origin: impl Into<Option<Candidate<'o>>>,
        spec: &metatorio_production::FlowSpec<K>,
    ) -> Result<f64, RuntimeError> {
        use Indicator::*;
        match self.kind {
            Cost => Ok(spec.cost),
            ExternalCost | Supply(_) => Ok(0.),
            _ => self.measured_rate(
                origin
                    .into()
                    .map(|m: Candidate<'_>| (m.activity.references(), m.location)),
                spec.coefficients.iter().map(|(k, &v)| (book.read(k), v)),
            ),
        }
    }

    /// Internal transfers (cooling, combustion, compatible fuels) cannot
    /// satisfy a budget on actual production or draw. A combustion edge may
    /// still own emissions that were explicitly split away from the burner.
    pub(crate) fn conversion<K: IndexKey>(
        &self,
        book: &impl Lookup<K>,
        spec: &metatorio_production::FlowSpec<K>,
    ) -> Result<f64, RuntimeError> {
        if matches!(self.kind, Indicator::Pollution(_) | Indicator::Linear(_))
            && spec
                .coefficients
                .keys()
                .any(|k| book.read(k).flow.internal())
        {
            let emissions = spec
                .coefficients
                .iter()
                .filter(|(k, _)| book.read(k).flow.is::<port::Pollution>())
                .map(|(k, &rate)| (book.read(k), rate));
            return self.measured_rate(None, emissions);
        }
        Ok(0.)
    }

    /// Measure the port after aggregation at its complete address.
    pub(crate) fn measured_rate<'f>(
        &self,
        local: Option<(MechanicRefs<'_>, Option<&Location>)>,
        flows: impl Iterator<Item = (crate::solve::stocks::Port<'f>, f64)>,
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

    pub(crate) fn supply<K: Key>(&self, k: &K, cost: f64) -> f64 {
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

/// Frames built from a catalogue use dense IDs. Resolve directly in that
/// slice instead of hashing a second copy of every candidate. For sparse
/// document IDs, index references to the real rows and project on demand.
pub(super) struct Columns<'a>(Box<dyn Fn(MechanicId) -> Option<Candidate<'a>> + 'a>);

impl<'a> Columns<'a> {
    pub fn of<I, S, M: 'a, K>(frame: &'a ProductionFrame<I, S, MechanicEntry<M>, K>) -> Self
    where
        M: PlanEntry,
    {
        let rows: &'a [_] = &frame.mechanics;
        if rows
            .iter()
            .enumerate()
            .all(|(i, row)| row.id.0 == i as u64 + 1)
        {
            return Self(Box::new(move |id| {
                let row = rows.get(usize::try_from(id.0.checked_sub(1)?).ok()?)?;
                row.enabled.then(|| row.mechanic.candidate())
            }));
        }
        let enabled: HashMap<_, _> = rows
            .iter()
            .filter(|r| r.enabled)
            .map(|r| (r.id, &r.mechanic))
            .collect();
        Self(Box::new(move |id| {
            enabled.get(&id).copied().map(PlanEntry::candidate)
        }))
    }

    fn resolve(&self, id: MechanicId) -> Result<Candidate<'a>, RuntimeError> {
        (self.0)(id).ok_or_else(|| {
            RuntimeError::InvalidValue(format!("预算引用了不存在或未启用的机制 #{}", id.0))
        })
    }

    pub fn get(&self, column: &ExpandedVarId) -> Option<(MechanicId, Candidate<'a>)> {
        let id = column.mechanic()?;
        Some((
            id,
            (self.0)(id).expect("expanded column references an enabled row"),
        ))
    }
}
pub(super) use metatorio_production::analysis::LimitRows as BudgetRows;

type BudgetSolution<K> = (ProductionSolution<K, ExpandedVarId>, Vec<BudgetUsage>);

impl Columns<'_> {
    pub fn metric<K: Key + IndexKey>(
        &self,
        model: &Model<K, ExpandedVarId>,
        kind: &Indicator,
    ) -> Result<Metric, RuntimeError> {
        project_metric(&(), model, kind, |id| self.resolve(id), |id| Some(id))
    }

    pub fn constrain<K: Key + IndexKey>(
        &self,
        model: &mut Model<K, ExpandedVarId>,
        budgets: &[Budget],
    ) -> Result<Vec<BudgetRows>, RuntimeError> {
        self.constrain_projected(model, budgets, |id| Some(id))
    }

    pub(super) fn constrain_projected<K: Key + IndexKey, C: IndexKey>(
        &self,
        model: &mut Model<K, C>,
        budgets: &[Budget],
        native: impl Fn(&C) -> Option<&ExpandedVarId>,
    ) -> Result<Vec<BudgetRows>, RuntimeError> {
        apply_limits(&(), model, budgets, |id| self.resolve(id), native)
    }
}

fn project_metric<'a, K: IndexKey, C: IndexKey>(
    book: &impl Lookup<K>,
    model: &Model<K, C>,
    kind: &Indicator,
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    native: impl Fn(&C) -> Option<&ExpandedVarId>,
) -> Result<Metric, RuntimeError> {
    if *kind == Indicator::Cost {
        return Ok(model.cost());
    }
    kind.check_supplies(book, &model.data().sources)?;
    let evaluator = Evaluator::new(kind);
    let mut count = 0usize;
    model.try_metric(
        |id, spec| {
            if count.is_multiple_of(4096) {
                crate::solve::check_solve_cancelled()?;
            }
            count += 1;
            let origin = match native(id) {
                // Native conversions are internal bookkeeping. A boundary
                // column, in contrast, has physical flows but no machine.
                Some(key) => match key.mechanic() {
                    Some(id) => Some(origin(id)?),
                    None => return evaluator.conversion(book, spec),
                },
                None => None,
            };
            evaluator.coefficient(book, origin, spec)
        },
        |k, c| Ok(evaluator.supply(&book.read(k), c)),
        |e| RuntimeError::InvalidValue(e.to_string()),
    )
}

fn apply_limits<'a, K: IndexKey, C: IndexKey>(
    book: &impl Lookup<K>,
    model: &mut Model<K, C>,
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
                metric: project_metric(book, model, &b.metric, &origin, &native)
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

fn solve<'a, K: IndexKey>(
    book: &impl Lookup<K>,
    problem: BalanceModel<K, ExpandedVarId>,
    budgets: &[Budget],
    pairs: &[[ExpandedVarId; 2]],
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    readout: Readout<'_>,
    mut progress: impl FnMut(ProblemSize),
) -> Result<BudgetSolution<K>, RuntimeError> {
    let mut model = Model::new(problem).map_err(analysis_error)?;
    let metrics = apply_limits(book, &mut model, budgets, origin, |id| Some(id))?;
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
            crate::solve::check_solve_cancelled()?;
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

pub(crate) fn solve_document_budgets<'a, I, S, M: 'a, K: IndexKey, F>(
    book: &impl Lookup<K>,
    problem: BalanceModel<K, ExpandedVarId>,
    frame: &'a ProductionFrame<I, S, MechanicEntry<M>, F>,
    pairs: &[[ExpandedVarId; 2]],
    session: Option<&EditSession>,
) -> Result<BudgetSolution<K>, RuntimeError>
where
    M: PlanEntry,
{
    let columns = Columns::of(frame);
    solve(
        book,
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
pub(crate) fn solve_candidate_budgets<'a, K: IndexKey>(
    book: &impl Lookup<K>,
    problem: BalanceModel<K, ExpandedVarId>,
    budgets: &[Budget],
    pairs: &[[ExpandedVarId; 2]],
    origin: impl Fn(MechanicId) -> Result<Candidate<'a>, RuntimeError>,
    progress: impl FnMut(ProblemSize),
) -> Result<ProductionSolution<K, ExpandedVarId>, RuntimeError> {
    solve(
        book,
        problem,
        budgets,
        pairs,
        origin,
        Readout::Candidates,
        progress,
    )
    .map(|(solution, _)| solution)
}
