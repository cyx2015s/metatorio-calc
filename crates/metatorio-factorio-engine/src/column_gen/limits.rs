//! Compile fixed and flow-dependent parts of the same physical budget.
//! Each search describes its families in its own order. The master receives
//! coefficients measured again on each selected, fully expanded column.
use super::{BalanceModel, Failure, HighsColumnGenMaster, PriceRound, auction::Domain};
use crate::analysis::metrics::Evaluator;
use metatorio_core::{DualVar, Location, Resource, dimensions::Dimensions, mechanic::MechanicRefs};
use metatorio_factorio_model::{
    budget::{Budget, Indicator},
    plan::Candidate,
};
use metatorio_production::IndexKey;
use metatorio_production::column_gen::SideRow;
use metatorio_solver::AIndexSet;
use metatorio_solver::study::{metric_penalty, metric_scale};
use metatorio_solver::{AIndexMap, CompensatedSum, Sparse as Flow, matrix::Phase};
use std::ops::Range;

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
    blocks: Vec<Range<usize>>,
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

/// Solve-local descriptions. Only families need a fixed coefficient.
/// Do not allocate anything per module loadout, item or quality here.
pub(super) struct Profiles<'b> {
    meters: Vec<Evaluator<'b>>,
    fixed: Vec<f64>,
    sites: AIndexSet<(Option<Location>, Dimensions)>,
    debits: AIndexMap<DualVar, AIndexSet<DualVar>>,
    magnitudes: Vec<[f64; 2]>,
}

impl Profiles<'_> {
    pub fn family(&mut self, site: Option<&Location>, fields: MechanicRefs<'_>) {
        self.fixed.extend(
            self.meters
                .iter()
                .map(|meter| meter.equipment(site, fields)),
        );
    }

    pub fn address(&mut self, site: Option<&Location>, dimensions: &Dimensions) {
        self.sites.insert((site.cloned(), dimensions.clone()));
    }

    pub fn debit(&mut self, private: DualVar) {
        let public = metatorio_factorio_candidates::lifts::metered_input(&private);
        if public != &private {
            self.debits
                .entry(public.clone())
                .or_default()
                .insert(private);
        }
    }

    /// Include data-dependent measurements when choosing the scale of a
    /// budget. The producer can stream a whole precompiled table once.
    pub fn measure(
        &mut self,
        mut visit: impl FnMut(&Evaluator<'_>, &mut dyn FnMut(f64)) -> Result<(), String>,
    ) -> Result<(), String> {
        for (meter, [min, max]) in self.meters.iter().zip(&mut self.magnitudes) {
            if meter.has_rates() {
                visit(meter, &mut |value| {
                    if value != 0. {
                        if *min == 0. || value.abs() < *min {
                            *min = value.abs();
                        }
                        *max = max.max(value.abs());
                    }
                })?;
            }
        }
        Ok(())
    }
}
/// A single dual solution and its prices for all sites. Keep the original
/// shadow prices for verifying the columns selected under folded prices.
pub(super) struct Quote<'a> {
    rows: &'a GroupRows<'a>,
    material: &'a Flow<Resource>,
    side: &'a [f64],
    pub objective: Objective,
    adjustments: Vec<f64>,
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
    pub fn quote<'a, V: IndexKey>(
        &'a self,
        round: &'a PriceRound<Resource, V>,
    ) -> Result<Quote<'a>, Failure> {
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
        // material price. Every search must handle that sign.
        if !factor.is_finite() {
            return Err("总成本的边际价格超出浮点范围".into());
        }
        Ok(Objective { phase, factor })
    }

    /// Bind only the family-constant part up front. The same evaluator
    /// supplies the true coefficients for seeds and admitted loadouts.
    pub fn compile<'a, V: IndexKey + Copy>(
        budgets: &'b [Budget],
        sources: &[Box<dyn Domain + '_>],
        seed: &BalanceModel<Resource, V>,
        origin: impl Fn(&V) -> Result<Option<Candidate<'a>>, String>,
    ) -> Result<(Vec<SideRow<Resource, V>>, Self), String> {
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
            .copied()
            .chain(seed.activities.iter().map(|a| a.cost))
            .try_for_each(check_price)?;
        let width = budgets.len();

        let mut profiles = Profiles {
            meters: budgets.iter().map(|b| Evaluator::new(&b.metric)).collect(),
            fixed: Vec::new(),
            sites: Default::default(),
            debits: Default::default(),
            magnitudes: vec![[0.; 2]; width],
        };
        let mut blocks = Vec::with_capacity(sources.len());
        for source in sources {
            let first = profiles.fixed.len() / width;
            source.describe(&mut profiles)?;
            blocks.push(first..profiles.fixed.len() / width);
        }
        let Profiles {
            meters: measures,
            fixed: mut coefficients,
            sites,
            debits,
            magnitudes,
        } = profiles;
        let mut rows = Vec::with_capacity(width);
        for (i, (budget, evaluator)) in budgets.iter().zip(measures).enumerate() {
            metatorio_tasks::check_cancelled()?;
            budget
                .metric
                .check_supplies(&seed.sources)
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
            let mut slopes = AIndexMap::default();
            evaluator.visit_rates(
                sites.iter().map(|(site, dims)| (site.as_ref(), dims)),
                |site, dims, key, both| {
                    let at = (site.cloned(), dims.clone());
                    slopes.insert((at.clone(), key.clone()), both);
                    if both[0] != 0.
                        && let Some(inputs) = debits.get(key)
                    {
                        for input in inputs {
                            slopes.insert((at.clone(), input.clone()), [both[0], 0.]);
                        }
                    }
                },
            );
            let mut activities = Flow::default();
            for spec in seed.activities.iter() {
                let id = spec.key;
                let amount = match origin(id)? {
                    Some(activity) => evaluator.coefficient(activity, spec.cost, spec.terms()),
                    None => evaluator.conversion(spec.terms()),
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
                    let c = evaluator.supply(key, *cost);
                    (c != 0.).then(|| (key.clone(), c))
                })
                .collect();
            let [smallest, largest] = magnitudes[i];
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
                blocks,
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
        cost: f64,
        flow: &Flow<Resource>,
        side: &[f64],
    ) -> Result<f64, &'static str> {
        if side.len() != self.side.len() {
            return Err("预算系数与预算对偶价格不匹配");
        }
        let mut rc = CompensatedSum::default();
        rc.add(self.objective.direct(cost));
        for &i in &self.rows.cost_rows {
            rc.add(-self.side[i] * cost);
        }
        for (key, &rate) in flow {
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

    /// A search always indexes from its own first family. With no side
    /// rows every adjustment is zero and even the range table is absent.
    pub fn adjustments(&self, index: usize) -> &[f64] {
        if self.rows.width == 0 {
            &[]
        } else {
            &self.adjustments[self.rows.blocks[index].clone()]
        }
    }
    /// Form one sparse bid per address and direction before *any* kernel
    /// visits the market. A binding shipment quota can be the sole bid
    /// on a previously unseen inventory row.
    pub fn fold_rates<'b>(
        &'b self,
        prices: &mut super::pricing::Markets<'b>,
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

    /// Physical replay is independent of family ordinals and the folded
    /// equipment offset. The master adds cost-weighted rows from `cost`.
    pub fn append<V: IndexKey>(
        &self,
        master: &mut HighsColumnGenMaster<Resource, V>,
        id: V,
        origin: Candidate<'_>,
        cost: f64,
        flow: Flow<Resource>,
    ) -> Result<(), Failure> {
        let mut side = vec![0.; self.rows.width];
        if !side.is_empty() {
            for meter in &self.rows.meters {
                side[meter.row] = meter.scale
                    * meter
                        .evaluator
                        .coefficient(origin, cost, flow.iter().map(|(k, &v)| (k, v)))
                        .map_err(Failure::invalid)?;
            }
            let rc = self.reduced(cost, &flow, &side).map_err(Failure::backend)?;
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
            .add_flow_with_side_rows(id, flow, cost, &side)
            .map_err(|e| Failure::assembly("追加生产列失败", e))
    }
}
