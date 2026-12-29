//! Recheck solved factory loads at a material boundary. A routing witness
//! preserves recipe throughput, but it need not preserve machine duty or the
//! free disposal of excess imports the LP permits with a non-strict sink.

use super::metrics::{Evaluator, Origin};
use super::{Budget, Indicator, Measure};
use crate::solve::combustion::{MW, adjusted_emissions, electric_emissions, emission_rates};
use crate::{FactoryFrame, MechanicId, MechanicSolution, SolveStatus};
use metatorio_core::{Context, DualVar, Flow, IdWithQuality, LocalActivity, expand::expand};
use metatorio_data::{ItemComponent, store::PrototypeStore};
use metatorio_production::FlowSpec;
use metatorio_solver::CompensatedSum;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

/// Difference of continuous machine equivalents at the same recipe throughput.
/// A negative amount denotes a reduction in required machine time.
pub struct EquipmentDelta {
    pub machine: IdWithQuality,
    pub recipe: IdWithQuality,
    pub amount: f64,
}

fn material(flow: &DualVar) -> bool {
    matches!(flow, DualVar::Item(_) | DualVar::Fluid { .. })
}

struct Activity<'a> {
    origin: Option<Origin<'a>>,
    amount: f64,
    spec: FlowSpec<DualVar>,
}

/// Reconstruct the emission-only columns of the fuel assignment LP. A mixed
/// load can emit and remove the same pollutant on different assignments.
/// NetOutput and NetInput take the positive/negative parts *before* summing.
fn split_emissions(
    store: &PrototypeStore,
    entries: &HashMap<MechanicId, &LocalActivity>,
    mechanic: &LocalActivity,
    row: &MechanicSolution,
    flow: &mut Flow,
    out: &mut Vec<Activity<'_>>,
) -> Result<(), String> {
    let Some(draws) = &row.fuel_draws else {
        return Ok(());
    };
    let (demand, watts) = flow
        .iter()
        .find(|(k, v)| matches!(k, DualVar::ItemFuel { .. }) && **v < 0.)
        .ok_or("无法还原物品燃料需求")?;
    let mw = -watts / MW;
    let capacity = row.amount * mw * MW;
    if !capacity.is_finite() || capacity <= 0. {
        return Err("物品燃料负载无效".into());
    }
    let fixed = electric_emissions(store, mechanic).unwrap_or_default();
    let rates = emission_rates(flow, demand, &fixed, mw);
    // Keep the original activity, including its cost and energy demand, once.
    flow.retain(|k, _| !matches!(k, DualVar::Pollution { .. }));
    let mut emit = |watts: f64, multiplier: f64| -> Result<(), String> {
        let mut coefficients = Flow::default();
        for (k, nominal, electric) in &rates {
            let rate = adjusted_emissions(
                f64::from_bits(*nominal),
                f64::from_bits(*electric),
                multiplier,
            );
            if !rate.is_finite() {
                return Err("物品燃料的单位排放无效".into());
            }
            if rate != 0. {
                coefficients.insert(k.clone(), rate);
            }
        }
        if !coefficients.is_empty() {
            out.push(Activity {
                origin: None,
                amount: watts / MW,
                spec: FlowSpec {
                    coefficients,
                    cost: 0.,
                    fixed: None,
                },
            });
        }
        Ok(())
    };
    let mut remaining = CompensatedSum::default();
    remaining.add(capacity);
    for draw in draws {
        let Some(fuel) = entries
            .get(&draw.source)
            .filter(|m| m.kind() == crate::MechanicKind::ItemFuel)
            .and_then(|m| m.references().item)
        else {
            return Err(format!("无法还原物品燃料来源 #{}", draw.source.0));
        };
        let item = store
            .item(&fuel.id)
            .and_then(|r| r.component::<ItemComponent>())
            .ok_or("缺少分配的燃料原型")?;
        if !draw.watts.is_finite()
            || draw.watts <= 0.
            || !item.fuel_emissions_multiplier.is_finite()
        {
            return Err("物品燃料分配无效".into());
        }
        remaining.add(-draw.watts);
        emit(draw.watts, item.fuel_emissions_multiplier)?;
    }
    let neutral = remaining.value();
    if neutral < -tolerance(capacity) {
        return Err("分配的物品燃料超过设备负载".into());
    }
    if neutral > 0. {
        emit(neutral, 1.)?;
    }
    Ok(())
}

struct Check<'a> {
    budget: &'a Budget,
    evaluator: Evaluator<'a>,
    uses_supply: bool,
    can_adjust: bool,
    base: OnceCell<Result<CompensatedSum, String>>,
    supplies: OnceCell<Vec<(usize, f64)>>,
}

impl<'a> Check<'a> {
    fn new(budget: &'a Budget) -> Self {
        let (mut uses_supply, mut can_adjust) = match &budget.metric {
            Indicator::Machines | Indicator::Machine(_) | Indicator::Linear(_) => (false, true),
            Indicator::Supply(resource) => (true, material(&resource.flow)),
            Indicator::Cost | Indicator::ExternalCost => (true, false),
            Indicator::Power | Indicator::Pollution(_) => (false, false),
        };
        if let Indicator::Linear(def) = &budget.metric {
            for term in &def.terms {
                uses_supply |= matches!(term.measure, Measure::Supply(_));
                can_adjust &= match &term.measure {
                    Measure::Machine(_) | Measure::Recipe(_) | Measure::Process { .. } => true,
                    Measure::NetInput(f) | Measure::NetOutput(f) | Measure::Supply(f) => {
                        material(f)
                    }
                };
            }
        }
        Self {
            budget,
            evaluator: Evaluator::new(&budget.metric),
            uses_supply,
            can_adjust,
            base: OnceCell::new(),
            supplies: OnceCell::new(),
        }
    }

    fn supply_terms(&self, imports: &[Import]) -> &[(usize, f64)] {
        self.supplies.get_or_init(|| {
            imports
                .iter()
                .enumerate()
                .filter_map(|(index, i)| {
                    let factor = if self.budget.metric == Indicator::Cost {
                        i.price
                    } else {
                        self.evaluator.supply(&i.flow, i.price)
                    };
                    (factor != 0.).then_some((index, factor))
                })
                .collect()
        })
    }
}

struct Import {
    flow: DualVar,
    price: f64,
    minimum: f64,
    target: f64,
    slack: bool,
    ambiguous: bool,
}

/// Per-search view. Re-expand the original LP activities at most once, using
/// net columns (never the split gross ports, installed counts or inferred
/// fuels of a physical layout). Cache the invariant part of each budget.
pub struct SolvedLoads<'a> {
    factory: &'a FactoryFrame,
    status: &'a SolveStatus,
    context: Context<'a>,
    checks: Vec<Check<'a>>,
    activities: OnceCell<Result<Vec<Activity<'a>>, String>>,
    imports: OnceCell<Result<Vec<Import>, String>>,
}

impl<'a> SolvedLoads<'a> {
    pub fn new(factory: &'a FactoryFrame, status: &'a SolveStatus, context: Context<'a>) -> Self {
        Self {
            factory,
            status,
            context,
            checks: factory.budgets.iter().map(Check::new).collect(),
            activities: OnceCell::new(),
            imports: OnceCell::new(),
        }
    }

    fn activities(&self) -> Result<&[Activity<'a>], String> {
        self.activities
            .get_or_init(|| {
                let SolveStatus::Solved { mechanics, .. } = self.status else {
                    return Err("缺少原始负载".into());
                };
                let entries = self.factory.enabled_by_id().map_err(|e| e.to_string())?;
                let active = mechanics.iter().filter(|r| r.amount != 0.);
                let columns = expand(
                    active.clone().filter_map(|row| {
                        let &m = entries.get(&row.mechanic)?;
                        Some(((row, m), m))
                    }),
                    &self.context,
                );
                if columns.len() != active.count() {
                    return Err("无法还原求解时的活动列".into());
                }
                let mut activities = Vec::with_capacity(columns.len());
                let mut emissions = Vec::new();
                for mut v in columns.variables {
                    let (row, mechanic) = v.config;
                    split_emissions(
                        self.context.prototype,
                        &entries,
                        mechanic,
                        row,
                        &mut v.flow,
                        &mut emissions,
                    )?;
                    activities.push(Activity {
                        origin: Some(Origin::Factory(mechanic)),
                        amount: row.amount,
                        spec: FlowSpec {
                            coefficients: v.flow,
                            cost: row.cost,
                            fixed: None,
                        },
                    });
                }
                activities.extend(emissions);
                Ok(activities)
            })
            .as_deref()
            .map_err(Clone::clone)
    }

    fn reconstruct_imports(&self) -> Result<Vec<Import>, String> {
        let SolveStatus::Solved { flows, .. } = self.status else {
            return Err("缺少原始流量".into());
        };
        let f = self.factory;
        let prices = crate::solve::factory_source_prices(self.context.prototype, f)
            .map_err(|e| e.to_string())?;
        for (index, budget) in f.budgets.iter().enumerate() {
            budget
                .metric
                .check_supplies(&prices)
                .map_err(|e| format!("预算 {}：{e}", index + 1))?;
        }
        let targets = f.direct_targets();
        let expressions: HashSet<_> = f
            .target_expressions
            .iter()
            .flat_map(|e| e.active_terms())
            .map(|t| &t.flow)
            .collect();
        let mut temperatures = HashMap::new();
        for flow in prices.keys() {
            if let DualVar::Fluid { name, .. } = flow {
                *temperatures.entry(name.clone()).or_insert(0) += 1;
            }
        }
        let net: HashMap<_, _> = flows.iter().map(|b| (&b.flow, b.amount)).collect();
        let mut imports = Vec::with_capacity(prices.len());
        for (flow, price) in prices {
            // An ordinary target fixes its balance, including any source.
            // A declared source always has a provider even in loose source mode.
            let fixed = targets.get(&flow);
            let target = fixed.copied().unwrap_or_default();
            let unconstrained = fixed.is_none() && matches!(flow, DualVar::Pollution { .. });
            let minimum = if unconstrained {
                0.
            } else {
                (target - net.get(&flow).copied().unwrap_or_default()).max(0.)
            };
            let slack = fixed.is_none()
                && ((!f.strict_sink && !flow.requires_energy_use()) || unconstrained);
            let ambiguous = fixed.is_none() && expressions.contains(&flow)
                || matches!(&flow, DualVar::Fluid { name, .. } if temperatures[name] > 1);
            imports.push(Import {
                flow,
                price,
                minimum,
                target,
                slack,
                ambiguous,
            });
        }
        Ok(imports)
    }

    /// The caller has proved unchanged gross material rates. Return the
    /// reason to retain the original duty or mark an unproved production
    /// plan. The callback reports physical imports EXCLUDING material made
    /// by off-site activities already counted in the solved factory.
    pub fn check(
        &self,
        changes: &[EquipmentDelta],
        mut imported: impl FnMut(&DualVar) -> Option<f64>,
    ) -> Result<(), String> {
        let f = self.factory;
        if !changes.is_empty() {
            if f.targets.iter().any(|t| !material(&t.flow))
                || f.target_expressions
                    .iter()
                    .flat_map(|e| e.active_terms())
                    .any(|t| !material(&t.flow))
            {
                return Err("物料比例相同不能证明非物料目标仍满足".into());
            }
            let grid = f
                .external_inputs
                .iter()
                .any(|i| i.flow == DualVar::Electricity);
            if !grid && f.strict_source
                || (f.strict_sink || !grid)
                    && self.activities()?.iter().any(|a| {
                        a.spec
                            .coefficients
                            .get(&DualVar::Electricity)
                            .is_some_and(|v| *v > 0.)
                    })
            {
                return Err("用电负载可能变化，无法证明原发电方案仍满足电力平衡".into());
            }
        }
        let imports = if self.checks.iter().any(|check| check.uses_supply) {
            self.imports
                .get_or_init(|| self.reconstruct_imports())
                .as_deref()
                .map_err(Clone::clone)?
        } else {
            &[]
        };
        for (index, check) in self.checks.iter().enumerate() {
            if !changes.is_empty() && !check.can_adjust {
                return Err(format!(
                    "预算 {} 涉及成本、能耗或非物料流，需要重新核算",
                    index + 1
                ));
            }
            if changes.is_empty() && !check.uses_supply {
                continue;
            }
            self.check_budget(check, changes, imports, &mut imported)
                .map_err(|reason| format!("预算 {} {reason}", index + 1))?;
        }
        Ok(())
    }

    fn check_budget(
        &self,
        check: &Check<'_>,
        changes: &[EquipmentDelta],
        imports: &[Import],
        imported: &mut impl FnMut(&DualVar) -> Option<f64>,
    ) -> Result<(), String> {
        let b = check.budget;
        let eval = &check.evaluator;
        // Preserve the compensation across the activity/supply boundary.
        // A signed observable may cancel almost entirely between the two.
        let mut value = check
            .base
            .get_or_init(|| {
                let mut total = CompensatedSum::default();
                if !matches!(b.metric, Indicator::Supply(_) | Indicator::ExternalCost) {
                    for a in self.activities()? {
                        let k = eval
                            .coefficient(a.origin, &a.spec)
                            .map_err(|e| e.to_string())?;
                        total.add(k * a.amount);
                    }
                }
                Ok(total)
            })
            .clone()?;
        let (mut lower, mut higher) = (false, false);
        if check.uses_supply {
            for &(index, factor) in check.supply_terms(imports) {
                let i = &imports[index];
                if i.ambiguous {
                    return Err(format!(
                        "无法从表达式目标或多温度入口确定外供量 {:?}",
                        i.flow
                    ));
                }
                let rate = if material(&i.flow) {
                    let physical = imported(&i.flow).ok_or("无法还原物料外供")?;
                    // A negative ordinary target already supplies part of
                    // the inlet. It is not a second, billed source.
                    let rate = physical + i.target.min(0.);
                    if !rate.is_finite()
                        || rate < 0.
                        || (rate - i.minimum).abs() > tolerance(i.minimum)
                    {
                        return Err(format!(
                            "蓝图外供 {rate} 与物料平衡所需的 {} 不一致，{:?}",
                            i.minimum, i.flow
                        ));
                    }
                    rate
                } else {
                    // Only an LP balance witness, not a physical power network.
                    i.minimum
                };
                value.add(factor * rate);
                // SolveStatus retains net balances, not the primal source
                // columns. Any excess the LP imported and discarded may
                // have raised OR lowered a signed indicator.
                let more = i.slack || i.minimum > rate;
                let less = i.minimum < rate;
                higher |= if factor > 0. { more } else { less };
                lower |= if factor > 0. { less } else { more };
            }
        }
        let old = value.value();
        for change in changes {
            value.add(
                eval.equipment(None, Some(&change.machine), Some(&change.recipe)) * change.amount,
            );
        }
        let new = value.value();
        if !old.is_finite() || !new.is_finite() {
            return Err("重算后的指标值无效".into());
        }
        if !(b.min.is_some() && (higher || new < old) || b.max.is_some() && (lower || new > old)) {
            return Ok(());
        }
        if b.metric == Indicator::Cost && self.factory.budgets.iter().any(|b| b.penalty.is_some()) {
            return Err("外供变化后无法核实含软约束罚值的成本".into());
        }
        let usage = b.usage(new);
        // If the old value could lie anywhere above/below the reconstructed
        // minimum, only claim the excess proven for every such solution.
        let uncertain =
            higher && b.min.is_some_and(|m| old < m) || lower && b.max.is_some_and(|m| old > m);
        let proven = if b.penalty.is_some() && !uncertain {
            b.usage(old).excess
        } else {
            0.
        };
        if usage.excess > proven + tolerance(new) {
            let what = if check.uses_supply {
                "按蓝图外供重算"
            } else {
                "按设备负载重算"
            };
            return Err(format!(
                "{what}为 {new}，超限 {}，无法保证原约束或罚值",
                usage.excess
            ));
        }
        Ok(())
    }
}

// An unrelated large original load cannot dilute a small final limit.
fn tolerance(value: f64) -> f64 {
    1e-8 * value.abs().min(1.) + 32. * f64::EPSILON * value.abs()
}
