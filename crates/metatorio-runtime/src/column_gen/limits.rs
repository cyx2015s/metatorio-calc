//! Independent rows on the restricted master. A delayed family fixes site,
//! operation, machine and qualities. Purchases and generators are seed
//! columns. Charge signed flow measurements at each site.

use super::{Activity, BalanceModel, Failure, HighsColumnGenMaster, PricingGroup};
use crate::analysis::{
    Budget, Indicator,
    metrics::{Evaluator, Origin},
};
use crate::flow::FlowKey as Key;
use metatorio_core::{DualVar, Location};
use metatorio_production::{FlowSpec, column_gen::SideRow};
use metatorio_solver::study::{metric_penalty, metric_scale};
use metatorio_solver::{AIndexMap, CompensatedSum, IndexKey, Sparse as Flow, matrix::Phase};
use std::borrow::Cow;

pub(super) fn check(budgets: &[Budget]) -> Result<(), &'static str> {
    for budget in budgets {
        // A floor can make an expensive route profitable with no
        // material price to trigger it. The lazy route index is one-sided.
        if budget.metric == Indicator::Cost {
            if budget.min.is_some() {
                return Err("成本下限预算需要完整候选模型");
            }
        } else {
            Evaluator::new(&budget.metric).meter_key()?;
        }
    }
    Ok(())
}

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
    meters: AIndexMap<DualVar, Vec<Meter<'a>>>,
    ceilings: Vec<usize>,
}

struct Meter<'a> {
    row: usize,
    scale: f64,
    evaluator: Evaluator<'a>,
}

/// Original master prices, without the substitution made for pricing.
pub(super) struct Quote<'a, K> {
    pub material: &'a Flow<K>,
    pub side: &'a [f64],
    pub phase: Phase,
}

/// In Phase I only the direct cost vanishes. The complete original
/// cost still occurs in each active ceiling. Never let its shadow charge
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
    pub fn objective(&self, phase: Phase, duals: &[f64]) -> Result<Objective, String> {
        if self.width != duals.len() {
            return Err("预算对偶价格不完整".into());
        }
        let mut sum = CompensatedSum::default();
        if phase == Phase::Cost {
            sum.add(1.);
        }
        for &i in &self.ceilings {
            sum.add(-duals[i]);
        }
        let factor = sum.value();
        // A hard upper bound has nonpositive dual. A negative factor
        // invalidates sparse route discovery, including zero-priced sites.
        if !factor.is_finite() || factor < 0. {
            return Err("成本上限的边际价格无法用于稀疏运输定价".into());
        }
        Ok(Objective { phase, factor })
    }

    /// Bind only the family-constant part up front. The same evaluator
    /// supplies the true coefficients for seeds and admitted loadouts.
    pub fn compile<'a, K: Key, V: IndexKey + Copy>(
        budgets: &'b [Budget],
        seed: &BalanceModel<K, V>,
        origin: impl Fn(&V) -> Result<Option<Origin<'a>>, String>,
        groups: impl Iterator<Item = (Option<&'a Location>, &'a PricingGroup)> + Clone,
    ) -> Result<(Vec<SideRow<K, V>>, Self), String> {
        if budgets.is_empty() {
            return Ok((vec![], Self::default()));
        }
        let mut meters: AIndexMap<_, Vec<_>> = AIndexMap::default();
        let mut ceilings = Vec::new();
        Budget::validate_all(budgets).map_err(|e| e.to_string())?;
        seed.sources
            .values()
            .chain(seed.sinks.values())
            .chain(seed.flows.values().map(|s| &s.cost))
            .copied()
            .try_for_each(check_price)?;
        let width = budgets.len();
        let mut coefficients = vec![
            0.;
            width
                .checked_mul(groups.clone().count())
                .ok_or("预算矩阵过大")?
        ];
        let mut rows = Vec::with_capacity(width);
        for (i, budget) in budgets.iter().enumerate() {
            metatorio_tasks::check_cancelled()?;
            budget
                .metric
                .check_supplies(&seed.sources)
                .map_err(|e| e.to_string())?;
            // A ceiling is one copy of the original objective in
            // native units. The master also includes every paid slack
            // and delayed column. No dense copies of those costs here.
            if budget.metric == Indicator::Cost {
                if budget.min.is_some() {
                    return Err("成本下限预算需要完整候选模型".into());
                }
                if let Some(max) = budget.max {
                    check_price(max)?;
                }
                ceilings.push(i);
                rows.push(SideRow {
                    max: budget.max,
                    cost_weight: 1.,
                    ..Default::default()
                });
                continue;
            }
            let evaluator = Evaluator::new(&budget.metric);
            let meter = evaluator.meter_key()?;
            let mut activities = Flow::default();
            for (id, spec) in &seed.flows {
                let amount = evaluator
                    .coefficient(origin(id)?, spec)
                    .map_err(|e| e.to_string())?;
                if amount != 0. {
                    activities.insert(*id, amount);
                }
            }
            let mut supplies: Flow<_> = seed
                .sources
                .iter()
                .filter_map(|(key, cost)| {
                    let c = evaluator.supply(key, *cost);
                    (c != 0.).then(|| (key.clone(), c))
                })
                .collect();
            for ((location, group), chunk) in
                groups.clone().zip(coefficients.chunks_exact_mut(width))
            {
                if meter == Some(DualVar::Electricity)
                    && !group.electricity_is_load()
                    && group.has_pending_combos()
                    && evaluator.rate_weight(location).is_some()
                {
                    return Err(format!(
                        "{} 的延迟列无法确认用电方向，需要完整候选模型",
                        group.machine.id
                    ));
                }
                let recipe = match &group.activity {
                    Activity::Recipe(id) => Some(id),
                    Activity::Mining(_) => None,
                };
                chunk[i] = evaluator.equipment(location, Some(&group.machine), recipe);
            }
            let scale = metric_scale(
                activities
                    .values()
                    .chain(supplies.values())
                    .chain(coefficients.iter().skip(i).step_by(width))
                    .copied(),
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
            if let Some(key) = meter {
                meters.entry(key).or_default().push(Meter {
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
                coefficients,
                meters,
                ceilings,
            },
        ))
    }

    /// The delayed rate r is priced with π' = π + Σλ*s*w, where λ
    /// is the signed row dual, s its scale and w its coefficient of r.
    /// Compute each final price before mutating the map. A second row may
    /// observe the same resource. Restore the original map after probing
    /// to verify admissions and infeasibility against the unfolded model.
    pub fn with_local_prices<R>(
        &self,
        site: Option<&Location>,
        prices: &mut Flow<DualVar>,
        side: &[f64],
        run: impl FnOnce(&Flow<DualVar>) -> R,
    ) -> Result<R, String> {
        if self.meters.is_empty() {
            return Ok(run(prices));
        }
        let mut changes = Vec::new();
        for (key, meters) in &self.meters {
            let original = prices.get(key).copied();
            let mut sum = CompensatedSum::default();
            sum.add(original.unwrap_or_default());
            for meter in meters {
                let Some(weight) = meter.evaluator.rate_weight(site) else {
                    continue;
                };
                let dual = side[meter.row];
                let price = dual * (meter.scale * weight);
                if !price.is_finite() || (price == 0. && dual != 0. && weight != 0.) {
                    return Err(format!("{key:?} 预算的边际价格超出浮点范围"));
                }
                sum.add(price);
            }
            let price = sum.value();
            if !price.is_finite() {
                return Err(format!("{key:?} 预算的合计边际价格超出浮点范围"));
            }
            if price != original.unwrap_or_default() {
                changes.push((key, original, price));
            }
        }
        for &(key, _, price) in &changes {
            prices.insert(key.clone(), price);
        }
        let result = run(prices);
        for (key, original, _) in changes.into_iter().rev() {
            if let Some(previous) = original {
                *prices.get_mut(key).expect("saved material price") = previous;
            } else {
                prices.swap_remove(key);
            }
        }
        Ok(result)
    }

    /// Re-evaluate only the metered rows of admitted columns, in the
    /// original physical model. This is also an independent check of the
    /// folded price against the unfolded dual in either phase.
    pub fn append<K: Key, V: IndexKey>(
        &self,
        master: &mut HighsColumnGenMaster<K, V>,
        id: V,
        group: usize,
        origin: Origin<'_>,
        spec: FlowSpec<K>,
        quote: &Quote<'_, K>,
    ) -> Result<(), Failure<K>> {
        let mut side =
            Cow::Borrowed(&self.coefficients[group * self.width..(group + 1) * self.width]);
        if !self.meters.is_empty() || !self.ceilings.is_empty() {
            for meter in self.meters.values().flatten() {
                side.to_mut()[meter.row] = meter.scale
                    * meter
                        .evaluator
                        .coefficient(origin, &spec)
                        .map_err(Failure::invalid)?;
            }
            let cost = if quote.phase == Phase::Cost {
                spec.cost
            } else {
                0.
            };
            let mut rc = CompensatedSum::default();
            rc.add(cost);
            for &i in &self.ceilings {
                rc.add(-quote.side[i] * spec.cost);
            }
            for (key, &value) in &spec.coefficients {
                if let Some(&price) = quote.material.get(key) {
                    rc.add(-value * price);
                }
            }
            for (&value, &price) in side.iter().zip(quote.side) {
                rc.add(-value * price);
            }
            // Admission has already passed its stopping threshold. The
            // scalar scan uses a cost lower bound, so a new threshold from
            // the *full* cost could incorrectly reject a real improvement.
            if !rc.value().is_finite() || rc.value() >= 0. {
                return Err(Failure::unsupported(
                    "预算检验数在实际生产列上未通过复核".into(),
                ));
            }
        }
        master
            .add_flow_with_side_rows(id, spec.coefficients, spec.cost, &side)
            .map_err(|e| Failure::assembly("追加生产列失败", e))
    }

    /// Contribution to c - A'π. Only c vanishes in Phase I.
    pub fn adjustments(&self, duals: &[f64]) -> Result<Vec<f64>, String> {
        if self.width != duals.len() {
            return Err("预算对偶价格不完整".into());
        }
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
