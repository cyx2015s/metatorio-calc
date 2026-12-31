//! Independent rows on the restricted master. A delayed family fixes site,
//! operation, machine and qualities. Purchases and generators are seed
//! columns. Charge signed flow measurements at each site.

use super::{
    Algorithm, BalanceModel, Failure, HighsColumnGenMaster, PriceRound, PricingGroup,
    pricing::price_using,
};
use crate::analysis::{Budget, Candidate, Indicator, metrics::Evaluator};
use crate::document::OrbitalTransportCosts;
use crate::flow::FlowKey as Key;
use crate::solve::stocks::{Lookup, Stock, StockBook};
use crate::universe::routes::{LinkId, RouteIndex};
use metatorio_core::{Context, DualVar, Location, dimensions::Dimensions};
use metatorio_production::{FlowSpec, column_gen::SideRow};
use metatorio_solver::study::{metric_penalty, metric_scale};
use metatorio_solver::{AIndexMap, CompensatedSum, IndexKey, Sparse as Flow, matrix::Phase};
use std::borrow::Cow;

/// The full analysis LP rescales very small costs as one objective.
/// Never compare a delayed charge to a differently scaled seed.
pub(super) fn check_price(value: f64) -> Result<(), String> {
    if !value.is_finite() || (value != 0. && value.abs() < 1e-7) {
        return Err("小额或异常成本需要完整模型的目标缩放".into());
    }
    Ok(())
}

/// Dense only over (family, budget), never (combination, budget).
#[derive(Default)]
pub(super) struct GroupRows<'a> {
    width: usize,
    coefficients: Vec<f64>,
    meters: Vec<Meter<'a>>,
    rates: AIndexMap<(Option<Location>, Dimensions), SiteRates>,
    first_route: usize,
    cost_rows: Vec<usize>,
}

// Per site and flow, the rows contributing to the local shadow price.
// No per-loadout copies or tests in the inner pricing loop.
type SiteRates = AIndexMap<DualVar, Vec<(usize, [f64; 2])>>;

struct Meter<'a> {
    row: usize,
    scale: f64,
    evaluator: Evaluator<'a>,
}

/// A single dual solution and its prices for all sites. Keep the original
/// shadow prices for verifying the columns selected under folded prices.
pub(super) struct Quote<'a> {
    rows: &'a GroupRows<'a>,
    material: &'a Flow<Stock>,
    side: &'a [f64],
    pub objective: Objective,
    adjustments: Vec<f64>,
    algorithm: &'a dyn Algorithm,
    costs: &'a OrbitalTransportCosts,
}

/// In Phase I only the direct cost vanishes. The complete original
/// cost still occurs in each active cost row. Never let its shadow charge
/// increase the tolerance used to certify a partial search.
#[derive(Clone, Copy)]
pub(super) struct Objective {
    pub phase: Phase,
    pub factor: f64,
}

impl Objective {
    pub fn direct(&self, cost: f64) -> f64 {
        if self.phase == Phase::Cost { cost } else { 0. }
    }

    #[cfg(test)]
    pub fn uncapped(feasibility: bool) -> Self {
        if feasibility {
            Self {
                phase: Phase::Feasibility,
                factor: 0.,
            }
        } else {
            Self {
                phase: Phase::Cost,
                factor: 1.,
            }
        }
    }
}

impl<'b> GroupRows<'b> {
    pub fn quote<'a, K: Key, V: IndexKey>(
        &'a self,
        round: &'a PriceRound<Stock, V>,
        algorithm: &'a dyn Algorithm,
        costs: &'a OrbitalTransportCosts,
    ) -> Result<Quote<'a>, Failure<K>> {
        let side = &round.side;
        if self.width != side.len() {
            return Err(Failure::invalid("预算对偶价格不完整"));
        }
        Ok(Quote {
            rows: self,
            material: &round.material,
            side,
            objective: self
                .objective(round.phase(), side)
                .map_err(Failure::unsupported)?,
            adjustments: self.adjustments(side).map_err(Failure::backend)?,
            algorithm,
            costs,
        })
    }

    fn objective(&self, phase: Phase, duals: &[f64]) -> Result<Objective, String> {
        let mut sum = CompensatedSum::default();
        if phase == Phase::Cost {
            sum.add(1.);
        }
        for &i in &self.cost_rows {
            sum.add(-duals[i]);
        }
        let factor = sum.value();
        // A binding minimum can pay for a column independently of every
        // material price. Local and cargo searches both handle that sign.
        if !factor.is_finite() {
            return Err("总成本的边际价格超出浮点范围".into());
        }
        Ok(Objective { phase, factor })
    }

    /// Bind only the family-constant part up front. The same evaluator
    /// supplies the true coefficients for seeds and admitted loadouts.
    pub fn compile<'a, V: IndexKey + Copy>(
        stocks: &StockBook,
        budgets: &'b [Budget],
        routes: &RouteIndex,
        seed: &BalanceModel<Stock, V>,
        origin: impl Fn(&V) -> Result<Option<Candidate<'a>>, String>,
        groups: impl Iterator<Item = (Option<&'a Location>, &'a PricingGroup<'a>)> + Clone,
    ) -> Result<(Vec<SideRow<Stock, V>>, Self), String> {
        if budgets.is_empty() {
            return Ok((vec![], Self::default()));
        }
        let mut meters = Vec::new();
        let mut rates = AIndexMap::<_, SiteRates>::default();
        let mut cost_rows = Vec::new();
        Budget::validate_all(budgets).map_err(|e| e.to_string())?;
        seed.sources
            .values()
            .chain(seed.sinks.values())
            .chain(seed.flows.values().map(|s| &s.cost))
            .copied()
            .try_for_each(check_price)?;
        let width = budgets.len();
        let first_route = groups.clone().count();
        let families = first_route
            .checked_add(routes.all_links().len())
            .ok_or("预算矩阵过大")?;
        let mut classes = None;
        let mut coefficients = vec![0.; width.checked_mul(families).ok_or("预算矩阵过大")?];
        let sites: metatorio_solver::AIndexSet<_> = groups
            .clone()
            .map(|(site, _)| (site, Dimensions::empty()))
            .chain(
                routes
                    .fixed_materials()
                    .map(|(key, _)| (key.location.as_ref(), &key.dimensions)),
            )
            .collect();
        let mut rows = Vec::with_capacity(width);
        for (i, budget) in budgets.iter().enumerate() {
            metatorio_tasks::check_cancelled()?;
            budget
                .metric
                .check_supplies(stocks, &seed.sources)
                .map_err(|e| e.to_string())?;
            // A cost row is one copy of the original objective in
            // native units. The master also includes every paid slack
            // and delayed column. No dense copies of those costs here.
            if budget.metric == Indicator::Cost {
                for bound in budget.min.into_iter().chain(budget.max) {
                    check_price(bound)?;
                }
                cost_rows.push(i);
                rows.push(SideRow {
                    min: budget.min,
                    max: budget.max,
                    cost_weight: 1.,
                    ..Default::default()
                });
                continue;
            }
            let evaluator = Evaluator::new(&budget.metric);
            let mut slopes = AIndexMap::default();
            evaluator.visit_rates(sites.iter().copied(), |site, dims, key, both| {
                let at = (site.cloned(), dims.clone());
                slopes.insert((at.clone(), key.clone()), both);
                // Each parcel debits either the public weight or a private
                // grade, never both. Only physical debits count for a budget.
                if key.is::<metatorio_core::dual_var::role::RocketWeightCapacity>() && both[0] != 0.
                {
                    let values = classes.get_or_insert_with(|| {
                        routes
                            .items
                            .values()
                            .filter_map(|item| {
                                item.debit.class().map(crate::solve::rockets::freight)
                            })
                            .collect::<metatorio_solver::AIndexSet<_>>()
                    });
                    for grade in values.iter() {
                        slopes.insert((at.clone(), grade.clone()), [both[0], 0.]);
                    }
                }
            });
            let mut activities = Flow::default();
            for (id, spec) in &seed.flows {
                let amount = match origin(id)? {
                    Some(activity) => evaluator.coefficient(stocks, activity, spec),
                    None => evaluator.conversion(stocks, spec),
                }
                .map_err(|e| e.to_string())?;
                if amount != 0. {
                    activities.insert(*id, amount);
                }
            }
            let mut supplies: Flow<_> = seed
                .sources
                .iter()
                .filter_map(|(key, cost)| {
                    let c = evaluator.supply(&stocks.read(key), *cost);
                    (c != 0.).then(|| (*key, c))
                })
                .collect();
            let mut smallest = 0f64;
            let mut largest = 0f64;
            for ((location, group), chunk) in
                groups.clone().zip(coefficients.chunks_exact_mut(width))
            {
                if !slopes.is_empty() && group.has_pending() {
                    group.measure_pending(location, &evaluator, |value| {
                        if value != 0. {
                            if smallest == 0. || value.abs() < smallest {
                                smallest = value.abs();
                            }
                            largest = largest.max(value.abs());
                        }
                    })?;
                }
                chunk[i] = evaluator.equipment(location, group.template.references());
            }
            for id in routes.all_links() {
                let (at, fields) = routes.descriptor(id);
                coefficients[(first_route + id.0) * width + i] =
                    evaluator.equipment(Some(at), fields);
            }
            let scale = metric_scale(
                activities
                    .values()
                    .chain(supplies.values())
                    .chain(coefficients.iter().skip(i).step_by(width))
                    .copied()
                    .chain([smallest, largest]),
            );
            for c in activities
                .values_mut()
                .chain(supplies.values_mut())
                .chain(coefficients.iter_mut().skip(i).step_by(width))
            {
                *c *= scale;
                if !c.is_finite() || (*c != 0. && (c.abs() <= 1e-9 || c.abs() >= 1e15)) {
                    return Err("预算系数跨度过大".into());
                }
            }
            let min = budget.min.map(|v| v * scale);
            let max = budget.max.map(|v| v * scale);
            if min
                .into_iter()
                .chain(max)
                .any(|v| !v.is_finite() || (v != 0. && v.abs() < 1e-7))
            {
                return Err("缩放后的预算边界需要完整模型复核".into());
            }
            let penalty = metric_penalty(budget.penalty, scale).map_err(|e| e.to_string())?;
            if let Some(price) = penalty {
                check_price(price)?;
            }
            if !slopes.is_empty() {
                for ((site, key), weights) in slopes {
                    let scaled = weights.map(|w| w * scale);
                    for (w, v) in weights.into_iter().zip(scaled) {
                        if !v.is_finite() || (v == 0. && w != 0.) {
                            return Err(format!("{key:?} 预算权重超出浮点范围"));
                        }
                    }
                    rates
                        .entry(site)
                        .or_default()
                        .entry(key)
                        .or_default()
                        .push((i, scaled));
                }
                meters.push(Meter {
                    row: i,
                    scale,
                    evaluator,
                });
            }
            rows.push(SideRow {
                min,
                max,
                penalty,
                activities,
                supplies,
                cost_weight: 0.,
            });
        }
        Ok((
            rows,
            Self {
                width,
                first_route,
                coefficients,
                meters,
                rates,
                cost_rows,
            },
        ))
    }

    /// Contribution to c - A'π. Only c vanishes in Phase I.
    fn adjustments(&self, duals: &[f64]) -> Result<Vec<f64>, String> {
        if self.width == 0 {
            return Ok(vec![]);
        }
        self.coefficients
            .chunks_exact(self.width)
            .map(|column| {
                let mut sum = CompensatedSum::default();
                for (&c, &p) in column.iter().zip(duals) {
                    sum.add(-c * p);
                }
                if !sum.value().is_finite() {
                    return Err("预算检验数溢出".into());
                }
                Ok(sum.value())
            })
            .collect()
    }
}

impl Quote<'_> {
    /// The unmodified production and budget duals. A cost row charges the
    /// original cost even while the feasibility objective is active.
    pub(super) fn reduced(
        &self,
        spec: &FlowSpec<Stock>,
        side: &[f64],
    ) -> Result<f64, &'static str> {
        if side.len() != self.side.len() {
            return Err("预算系数与预算对偶价格不匹配");
        }
        let mut rc = CompensatedSum::default();
        rc.add(self.objective.direct(spec.cost));
        for &i in &self.rows.cost_rows {
            rc.add(-self.side[i] * spec.cost);
        }
        for (key, &rate) in &spec.coefficients {
            if let Some(&price) = self.material.get(key) {
                rc.add(-rate * price);
            }
        }
        for (&rate, &price) in side.iter().zip(self.side) {
            rc.add(-rate * price);
        }
        let r = rc.value();
        if r.is_finite() {
            Ok(r)
        } else {
            Err("工作点检验数溢出")
        }
    }

    /// A factory is one site without a location tag. Universes pass one
    /// disjoint group range per site, with the same dual and objective.
    pub fn price_site<K: Key>(
        &self,
        prices: super::pricing::Bids,
        first: usize,
        groups: &[PricingGroup],
        ctx: &Context,
    ) -> Result<Vec<(usize, usize, f64)>, Failure<K>> {
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        let offsets = if self.rows.width == 0 {
            &[][..]
        } else {
            self.adjustments
                .get(first..first + groups.len())
                .ok_or_else(|| Failure::invalid("预算价格与候选组不匹配"))?
        };
        // With nonnegative costs there is no improving local column at
        // zero prices. A load tariff, a machine minimum or a negative
        // effective cost factor can each invalidate that certificate.
        if self.objective.factor >= 0.
            && prices.values().all(|v| *v == super::PortPrice::default())
            && offsets.iter().all(|v| *v == 0.)
        {
            return Ok(Vec::new());
        }
        price_using(
            self.algorithm,
            groups,
            ctx,
            self.costs,
            &prices,
            self.objective,
            offsets,
        )
        .map_err(Failure::pricing)
    }

    /// Form one sparse bid per address and direction before *any* kernel
    /// visits the market. A binding shipment quota can be the sole bid
    /// on a previously unseen inventory row.
    pub fn fold_rates<'b>(
        &'b self,
        prices: &mut super::transport::Prices<'b>,
    ) -> Result<(), String> {
        for ((site, dimensions), rates) in &self.rows.rates {
            let market = prices.at(site.as_ref(), dimensions);
            for (key, terms) in rates {
                let bid = market.entry(key.clone()).or_default();
                for (sign, slope) in [&mut bid.input, &mut bid.output].into_iter().enumerate() {
                    let mut sum = CompensatedSum::default();
                    sum.add(*slope);
                    for &(row, weight) in terms {
                        let dual = self.side[row];
                        let v = dual * weight[sign];
                        if !v.is_finite() || (v == 0. && dual != 0. && weight[sign] != 0.) {
                            return Err(format!("{key:?} 预算的边际价格超出浮点范围"));
                        }
                        sum.add(v);
                    }
                    *slope = sum.value();
                    if !slope.is_finite() {
                        return Err(format!("{key:?} 预算的合计边际价格超出浮点范围"));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn route_adjustments(&self) -> &[f64] {
        &self.adjustments[self.rows.first_route..]
    }
    pub fn route_fixed(&self, id: LinkId) -> &[f64] {
        self.fixed(self.rows.first_route + id.0)
    }
    pub fn fixed(&self, group: usize) -> &[f64] {
        &self.rows.coefficients[group * self.rows.width..(group + 1) * self.rows.width]
    }

    /// Re-evaluate only the metered rows of admitted columns, in the
    /// original physical model. This is also an independent check of the
    /// folded price against the unfolded dual in either phase.
    pub fn append<K: Key, V: IndexKey>(
        &self,
        stocks: &StockBook,
        master: &mut HighsColumnGenMaster<Stock, V>,
        id: V,
        fixed: &[f64],
        origin: Candidate<'_>,
        spec: FlowSpec<Stock>,
    ) -> Result<(), Failure<K>> {
        let mut side = Cow::Borrowed(fixed);
        if !self.rows.meters.is_empty() || !self.rows.cost_rows.is_empty() {
            for meter in &self.rows.meters {
                side.to_mut()[meter.row] = meter.scale
                    * meter
                        .evaluator
                        .coefficient(stocks, origin, &spec)
                        .map_err(Failure::invalid)?;
            }
            let rc = self.reduced(&spec, &side).map_err(Failure::backend)?;
            // Admission has already passed its stopping threshold. The
            // scalar scan uses a cost lower bound, so a new threshold from
            // the *full* cost could incorrectly reject a real improvement.
            if rc >= 0. {
                return Err(Failure::unsupported(
                    "预算检验数在实际生产列上未通过复核".into(),
                ));
            }
        }
        master
            .add_flow_with_side_rows(id, spec.coefficients, spec.cost, &side)
            .map_err(|e| Failure::assembly("追加生产列失败", e))
    }
}
