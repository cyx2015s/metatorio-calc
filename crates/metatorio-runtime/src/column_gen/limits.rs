//! Independent rows on the restricted master. A family fixes its site,
//! recipe or mining operation, machine and qualities. Neither modules nor beacons can
//! change those identities. Supply is priced on the original source column.

use super::{Activity, BalanceModel, PricingGroup};
use crate::analysis::{
    Budget, Indicator, Measure,
    metrics::{Evaluator, Origin},
};
use crate::flow::FlowKey as Key;
use metatorio_core::Location;
use metatorio_production::column_gen::SideRow;
use metatorio_solver::study::{metric_penalty, metric_scale};
use metatorio_solver::{CompensatedSum, IndexKey, Sparse as Flow};

/// Group-constant and purchase coefficients support hard or paid limits.
/// Flow-dependent terms and total cost still need the complete model.
pub(super) fn check(budgets: &[Budget]) -> Result<(), &'static str> {
    for b in budgets {
        match &b.metric {
            Indicator::Machines
            | Indicator::Machine(_)
            | Indicator::Supply(_)
            | Indicator::ExternalCost => {}
            Indicator::Linear(d) => {
                if d.terms.iter().any(|t| {
                    !matches!(
                        t.measure,
                        Measure::Machine(_)
                            | Measure::Recipe(_)
                            | Measure::Process { .. }
                            | Measure::Supply(_)
                    )
                }) {
                    return Err("自定义预算含依赖具体生产流的项，需要完整候选模型");
                }
            }
            Indicator::Cost | Indicator::Power | Indicator::Pollution(_) => {
                return Err("成本、功率或污染预算需要完整候选模型");
            }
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
pub(super) struct GroupRows {
    width: usize,
    coefficients: Vec<f64>,
}

impl GroupRows {
    /// Seed columns use the analysis evaluator. Pending columns are bound
    /// once per family, in the same order as their pricing groups.
    pub fn compile<'a, K: Key, V: IndexKey + Copy>(
        budgets: &[Budget],
        seed: &BalanceModel<K, V>,
        origin: impl Fn(&V) -> Result<Option<Origin<'a>>, String>,
        groups: impl Iterator<Item = (Option<&'a Location>, &'a PricingGroup)> + Clone,
    ) -> Result<(Vec<SideRow<K, V>>, Self), String> {
        if budgets.is_empty() {
            return Ok((vec![], Self::default()));
        }
        check(budgets)?;
        if seed.target.is_empty() {
            return Err("预算需要完整候选模型".into());
        }
        Budget::validate_all(budgets).map_err(|e| e.to_string())?;
        seed.sources
            .values()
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
            metatorio_solver::control::check_cancelled()?;
            budget
                .metric
                .check_supplies(&seed.sources)
                .map_err(|e| e.to_string())?;
            let evaluator = Evaluator::new(&budget.metric);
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
            rows.push(SideRow {
                min,
                max,
                penalty,
                activities,
                supplies,
            });
        }
        Ok((
            rows,
            Self {
                width,
                coefficients,
            },
        ))
    }

    pub fn column(&self, group: usize) -> &[f64] {
        &self.coefficients[group * self.width..(group + 1) * self.width]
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
