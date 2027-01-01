//! Marginal analysis at the optimum of the *specified factory*. A zero price
//! is different from an absent balance row. A zero reduced cost is necessary,
//! but not sufficient, for an unused column to participate in another optimum.

mod fuel;

use super::metrics::{BudgetRows, Columns};
use super::{AnalysisReport, AnalysisResult, BudgetUsage, RuntimeError};
use super::{Candidate, metrics::Evaluator};
use crate::ExpandedVarId;
use crate::solve::combustion::{MW, Routing};
use metatorio_core::dual_var::role as port;
use metatorio_core::expand::launch::batch_capacity;
use metatorio_core::resource::{FlowView, Resource};
use metatorio_core::{IdWithQuality, Location, ModuleConfig};
use metatorio_factorio_candidates::{RecipeIndex, RecipeValues};
use metatorio_factorio_project::MechanicId;
use metatorio_factorio_project::budget::Budget;
use metatorio_factorio_project::check_solve_cancelled;
use metatorio_production::analysis::{Model, Sensitivity};
use metatorio_solver::CompensatedSum;
use serde::Serialize;
use std::collections::HashMap;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PriceReport {
    // Per-fuel opportunity values used only by this snapshot's quote book.
    #[serde(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    fuels: std::sync::Arc<[FuelPrice]>,
    // A public lift/slot price cannot identify the shadow price of one
    // complete launch. Keep each local batch dual for subsequent pages.
    #[serde(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    batches: std::sync::Arc<[ShadowPrice]>,
    /// True when only additional columns are priced, keeping the original LP fixed.
    pub quotes: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_window: Option<super::QuoteWindow>,
    pub cost: f64,
    pub dual_cost: f64,
    pub target_prices: Vec<TargetPrice>,
    pub budgets: Vec<BudgetPrice>,
    pub prices: Vec<ShadowPrice>,
    pub recipes: Vec<RecipePrice>,
    pub max_complementarity: f64,
    pub max_dual_violation: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct TargetPrice {
    pub constant: f64,
    pub terms: Vec<PriceCoefficient>,
    pub price: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PriceCoefficient {
    pub resource: Resource,
    pub coefficient: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct BudgetPrice {
    pub budget: Budget,
    pub usage: BudgetUsage,
    /// Marginal cost per unit increase in the original lower or upper bound.
    pub min_price: Option<f64>,
    pub max_price: Option<f64>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ShadowPrice {
    pub resource: Resource,
    pub price: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct RecipePrice {
    pub id: MechanicId,
    pub location: Option<Location>,
    pub recipe: IdWithQuality,
    pub machine: IdWithQuality,
    pub modules: ModuleConfig,
    pub fuel: Option<metatorio_core::Fuel>,
    pub amount: f64,
    pub cost: f64,
    /// Signed input and output values. Includes energy and co-products.
    pub inputs: f64,
    pub outputs: f64,
    /// Opportunity cost of active extra constraints (possibly negative).
    pub budget_cost: f64,
    pub burden: f64,
    /// None for an additional column with a missing balance or an unpriced fuel route.
    pub reduced_cost: Option<f64>,
    pub loss: Option<f64>,
    pub status: RecipeStatus,
    pub terms: Vec<ValueTerm>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecipeStatus {
    Used,
    Marginal,
    Loss,
    Unpriced,
    Numerical,
    Opportunity,
    MissingPrice,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ValueTerm {
    pub resource: Resource,
    pub amount: f64,
    /// For silo outputs this combines the generic and batch-specific prices
    /// per physical unit. An absent balance/target row carries no price.
    pub price: Option<f64>,
    /// Absent balance on a new column, distinct from an unconstrained indicator.
    pub missing: bool,
}

#[derive(Debug)]
struct FuelPrice {
    supply: Resource,
    multiplier: f64,
    per_watt: fuel::Bid,
}

/// How the caller will use the shadow prices. Only additional quotes
/// need offers for grades that have no current emission-sensitive load.
#[derive(Default)]
pub(super) enum Rows<'a> {
    #[default]
    Current,
    WithOffers,
    Indexed(&'a mut RecipeValues),
}

pub(super) fn price<'k>(
    model: &Model<Resource, ExpandedVarId>,
    columns: &Columns<'_>,
    routing: &Routing,
    s: Sensitivity<Resource, ExpandedVarId>,
    budgets: &[Budget],
    rows: &[BudgetRows],
    mut mode: Rows<'_>,
) -> Result<PriceReport, RuntimeError> {
    let fuels: std::sync::Arc<[_]> = routing
        .grades
        .iter()
        .map(|(key, m, private)| FuelPrice {
            supply: key.resource(),
            multiplier: *m,
            per_watt: fuel::Bid::Price(
                s.prices.get(key).copied().unwrap_or_default()
                    + s.prices.get(private).copied().unwrap_or_default() / MW,
            ),
        })
        .collect();
    let quote_fuels = matches!(mode, Rows::WithOffers) && !routing.producers.is_empty();
    let mut converters = Vec::new();
    let weights: Vec<_> = budgets
        .iter()
        .zip(rows)
        .filter(|_| !fuels.is_empty() || quote_fuels)
        .map(|(b, r)| {
            let price = r.max.map_or(0., |i| s.limits[i]) - r.min.map_or(0., |i| s.limits[i]);
            (price, Evaluator::new(&b.metric))
        })
        .collect();
    let mut recipes = Vec::new();
    let mut max_complementarity = 0f64;
    let mut max_dual_violation = 0f64;
    for (i, (id, amount)) in model.activities(&s.solution).enumerate() {
        if i.is_multiple_of(4096) {
            check_solve_cancelled()?;
        }
        let spec = model.data().activities.get(id).unwrap();
        let rc = s.reduced[id];
        if spec.fixed.is_none() {
            max_dual_violation = max_dual_violation.max(-rc);
            max_complementarity = max_complementarity.max((rc * amount).abs());
        }
        let Some((mechanic, origin)) = columns.get(id) else {
            continue;
        };
        let activity = origin.activity;
        let fields = activity.components();
        if fields.recipe.is_none() {
            if quote_fuels && fields.solid_fuel_input().is_some() {
                converters.push((id, amount));
            }
            continue;
        }
        if let Rows::Indexed(values) = &mut mode {
            values.record(mechanic, amount, rc)?;
            continue;
        }
        let cost = spec.cost;
        let physical = routing.nominal(spec, model.data());
        if let Some(row) = price_recipe(
            mechanic,
            origin,
            cost,
            physical,
            |flow| (s.prices.get(flow).copied(), false),
            &fuels,
            &weights,
            Some(Valuation::Current {
                amount,
                rc,
                constrained: !budgets.is_empty(),
            }),
        )? {
            recipes.push(row);
        }
    }
    // Additional quotes have to buy actual energy. Existing activities
    // and the candidate LP retain the dual of the installed assignments.
    let fuels = if quote_fuels {
        fuel::offers(model.data(), &routing.producers, &s, &weights, &converters)?.into()
    } else {
        fuels
    };
    let target_prices = model
        .data()
        .target
        .iter()
        .zip(&s.targets)
        .filter(|(t, _)| !t.coefficients.keys().any(|k| k.flow().internal()))
        .map(|(t, &price)| TargetPrice {
            constant: t.constant,
            terms: t
                .coefficients
                .iter()
                .map(|(k, &coefficient)| PriceCoefficient {
                    resource: k.resource(),
                    coefficient,
                })
                .collect(),
            price,
        })
        .collect();
    let budgets = budgets
        .iter()
        .zip(rows)
        .map(|(b, r)| BudgetPrice {
            budget: b.clone(),
            usage: b.usage(r.metric.value(&s.solution)),
            min_price: r.min.map(|i| -s.limits[i]),
            max_price: r.max.map(|i| s.limits[i]),
        })
        .collect();
    let mut batches = Vec::new();
    let prices = s
        .prices
        .into_iter()
        .filter_map(|(key, price)| {
            if key.flow().internal() {
                if batch_capacity(key.flow()).is_some() {
                    batches.push(ShadowPrice {
                        resource: key.resource(),
                        price,
                    });
                }
                None
            } else {
                Some(ShadowPrice {
                    resource: key.resource(),
                    price,
                })
            }
        })
        .collect();
    Ok(PriceReport {
        fuels,
        batches: batches.into(),
        quotes: false,
        quote_window: None,
        cost: s.solution.cost,
        dual_cost: s.dual_cost,
        target_prices,
        budgets,
        prices,
        recipes,
        max_complementarity,
        max_dual_violation,
    })
}

enum Valuation {
    Current {
        amount: f64,
        rc: f64,
        constrained: bool,
    },
    Additional {
        budget_cost: f64,
    },
}

fn budget_cost<'k>(
    budgets: &[(f64, Evaluator<'_>)],
    origin: Candidate<'_>,
    cost: f64,
    rates: impl Iterator<Item = (&'k Resource, f64)> + Clone,
) -> Result<f64, RuntimeError> {
    let mut sum = CompensatedSum::default();
    for (price, evaluator) in budgets {
        sum.add(-price * evaluator.coefficient(origin, cost, rates.clone())?);
    }
    let value = sum.value();
    if !value.is_finite() {
        return Err(RuntimeError::InvalidValue(
            "预算定价溢出，请调整单位".into(),
        ));
    }
    Ok(value)
}

/// Eliminate the hidden load row at the optimum. The minimum over the
/// neutral bridge and compatible metered draws is the price of serving a
/// marginal machine. Keep the public demand coordinate, including for
/// NetInput budgets. The returned terms never expose internal equations.
fn price_recipe<'k>(
    id: MechanicId,
    origin: Candidate<'_>,
    cost: f64,
    rates: impl Iterator<Item = (&'k Resource, f64)> + Clone,
    lookup: impl Fn(&Resource) -> (Option<f64>, bool),
    fuels: &[FuelPrice],
    budgets: &[(f64, Evaluator<'_>)],
    current: Option<Valuation>,
) -> Result<Option<RecipePrice>, RuntimeError> {
    let mut chosen = None;
    let mut metered = None;
    let mut unpriced = None;
    if !fuels.is_empty()
        && let Some((d, raw)) = crate::solve::combustion::burner_inlet(rates.clone())
        && let (Some(neutral), false) = lookup(d)
        && (current.is_some() || fuels.iter().any(|f| f.multiplier != 1. && f.accepts(d)))
    {
        // D in the current LP can be backed exclusively by non-neutral
        // items. It is not itself a purchasable neutral grade.
        let mut best = if current.is_none() { f64::INFINITY } else { 0. };
        let mut pollutant_cost = None;
        for fuel in fuels {
            if !fuel.accepts(d) {
                continue;
            }
            let per_watt = match fuel.per_watt {
                fuel::Bid::Price(p) => p,
                fuel::Bid::Unavailable => continue,
                fuel::Bid::Unknown => {
                    chosen = None;
                    break;
                }
            };
            metered = Some(d);
            let base = match &pollutant_cost {
                Some(value) => *value,
                None => {
                    let value = emission_cost(d, rates.clone(), 1., &lookup, budgets)?;
                    pollutant_cost = Some(value);
                    value
                }
            };
            // Negative emissions can be relevant to a signed measure.
            // NetInput and NetOutput use the sign of each physical column.
            let cost = if fuel.multiplier >= 0. {
                base * fuel.multiplier
            } else {
                emission_cost(d, rates.clone(), fuel.multiplier, &lookup, budgets)?
            };
            let delta = (-raw) * (per_watt - neutral) + (cost - base);
            if !delta.is_finite() {
                return Err(RuntimeError::InvalidValue(
                    "燃料定价溢出，请调整单位".into(),
                ));
            }
            if delta < best {
                best = delta;
                chosen = Some((d, fuel, per_watt));
            }
        }
        if current.is_none() && chosen.is_none() {
            unpriced = Some(d);
        }
    }
    // A routed activity gets its signed emissions from a separate assignment
    // column. Use the same order for an unsubmitted candidate and for readout
    // from the admitted activity so paging cannot reorder public terms.
    let multiplier = chosen.map_or(1., |(_, fuel, _)| fuel.multiplier);
    let adjusted = |k: &Resource| {
        metered.is_some_and(|d| crate::solve::combustion::burner_pollutant(d, k).is_some())
    };
    let emissions = metered
        .into_iter()
        .flat_map(|_| rates.clone())
        .filter(|(k, _)| adjusted(k))
        .map(|(k, v)| (k, v * multiplier));
    let physical = rates.clone().filter(|(k, _)| !adjusted(k)).chain(emissions);
    let valuation = match current {
        Some(v) => v,
        None => Valuation::Additional {
            budget_cost: budget_cost(budgets, origin, cost, physical.clone())?,
        },
    };
    value_recipe(
        id,
        origin,
        cost,
        physical,
        |flow| match chosen {
            _ if unpriced == Some(flow) => (None, true),
            Some((d, _, price)) if d == flow => (Some(price), false),
            _ => lookup(flow),
        },
        valuation,
    )
}

fn emission_cost<'k>(
    inlet: &Resource,
    rates: impl Iterator<Item = (&'k Resource, f64)> + Clone,
    m: f64,
    lookup: impl Fn(&Resource) -> (Option<f64>, bool),
    budgets: &[(f64, Evaluator<'_>)],
) -> Result<f64, RuntimeError> {
    let emissions = rates
        .filter(|(k, _)| crate::solve::combustion::burner_pollutant(inlet, k).is_some())
        .map(|(k, v)| (k, v * m));
    let mut value = CompensatedSum::default();
    for (k, v) in emissions.clone() {
        value.add(-v * lookup(k).0.unwrap_or_default());
    }
    // No machine, recipe, or power cost belongs to this assignment.
    for (price, evaluator) in budgets {
        value.add(-price * evaluator.coefficient(None, 0., emissions.clone())?);
    }
    Ok(value.value())
}

fn value_recipe<'k>(
    mechanic: MechanicId,
    origin: Candidate<'_>,
    cost: f64,
    rates: impl Iterator<Item = (&'k Resource, f64)> + Clone,
    lookup: impl Fn(&Resource) -> (Option<f64>, bool),
    valuation: Valuation,
) -> Result<Option<RecipePrice>, RuntimeError> {
    let (row, location) = (origin.activity, origin.location);
    let fields = row.references();
    let (Some(recipe), Some(machine), Some(modules)) =
        (fields.recipe, fields.machine, fields.modules)
    else {
        return Ok(None);
    };
    let mut incomplete = false;
    let mut inputs = 0.;
    let mut outputs = 0.;
    let mut burden = cost.max(0.);
    let mut credit = (-cost).max(0.);
    let mut terms = Vec::new();
    let (mut hidden, mut paired) = (0, 0);
    for (flow, qty) in rates.clone() {
        if qty == 0. {
            continue;
        }
        if flow.flow().internal() {
            hidden += 1;
            continue;
        }
        let (mut price, mut missing) = lookup(flow);
        let weight = flow.flow().is::<port::RocketWeightCapacity>();
        if (weight || flow.flow().is::<port::RocketSlotCapacity>())
            && rates.clone().any(|(k, _)| {
                batch_capacity(k.flow()).is_some()
                    && k.location() == flow.location()
                    && k.dimensions() == flow.dimensions()
            })
        {
            // One physical output, two constraints. The batch size is
            // encoded in its key and is not the per-second output rate.
            let Some((batch, _)) = rates.clone().find(|(k, v)| {
                *v == qty
                    && k.location() == flow.location()
                    && k.dimensions() == flow.dimensions()
                    && batch_capacity(k.flow()).is_some_and(|(w, _)| w == weight)
            }) else {
                return Err(RuntimeError::InvalidOperation("发射井运力与批次约束不匹配"));
            };
            paired += 1;
            let (extra, absent) = lookup(batch);
            missing |= absent;
            price = match (price, extra) {
                _ if missing => None,
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
            if price.is_some_and(|p| !(p * qty).is_finite()) {
                return Err(RuntimeError::InvalidValue(
                    "发射井运力定价溢出，请调整单位".into(),
                ));
            }
        }
        incomplete |= missing;
        let value = price.unwrap_or_default() * qty;
        if qty < 0. {
            inputs -= value;
        } else {
            outputs += value;
        }
        // Paying to dispose of a co-product adds to the burden. Conversely,
        // consuming a negatively priced waste stream is a credit.
        burden += (-value).max(0.);
        credit += value.max(0.);
        terms.push(ValueTerm {
            resource: flow.resource(),
            amount: qty,
            price,
            missing,
        });
    }
    if hidden != paired {
        return Err(RuntimeError::InvalidOperation(
            "配方定价存在未还原的内部约束",
        ));
    }
    let net = cost + inputs - outputs;
    let (amount, rc, budget_cost, quote) = match valuation {
        Valuation::Current {
            amount,
            rc,
            constrained,
        } => (amount, rc, if constrained { rc - net } else { 0. }, false),
        Valuation::Additional { budget_cost } => (0., net + budget_cost, budget_cost, true),
    };
    burden += budget_cost.max(0.);
    credit += (-budget_cost).max(0.);
    let eps = 1e-7 * burden.max(credit).max(1.);
    // Match the frontier's support. A tiny positive load can be indispensable.
    let used = amount > 0.;
    let status = if incomplete {
        RecipeStatus::MissingPrice
    } else if quote && rc < -eps {
        RecipeStatus::Opportunity
    } else if rc < -eps || (used && rc > eps) {
        RecipeStatus::Numerical
    } else if used {
        RecipeStatus::Used
    } else if credit <= eps || burden <= eps {
        RecipeStatus::Unpriced
    } else if rc.abs() <= eps {
        RecipeStatus::Marginal
    } else {
        RecipeStatus::Loss
    };
    let loss = match status {
        RecipeStatus::Loss | RecipeStatus::Opportunity if burden > eps => Some(rc / burden),
        RecipeStatus::Used | RecipeStatus::Marginal if burden > eps => Some(0.),
        _ => None,
    };
    Ok(Some(RecipePrice {
        id: mechanic,
        location: location.cloned(),
        recipe: recipe.clone(),
        machine: machine.clone(),
        modules: modules.clone(),
        fuel: fields.fuel.cloned(),
        amount,
        cost,
        inputs,
        outputs,
        budget_cost,
        burden,
        reduced_cost: (!incomplete).then_some(rc),
        loss,
        status,
        terms,
    }))
}

/// Evaluate only *new* columns under the current optimum, never solve the
/// candidate model or invent prices for flows missing from that optimum.
pub(super) fn quote_additional(
    report: &mut AnalysisReport,
    candidates: &metatorio_production::BalanceModel<Resource, ExpandedVarId>,
    columns: &Columns<'_>,
) -> Result<(), RuntimeError> {
    let AnalysisResult::RecipeLoss(prices) = &mut report.result else {
        return Err(RuntimeError::InvalidOperation("只有定价结果可以试算候选"));
    };
    prices.quotes = true;
    let current = std::mem::take(&mut prices.recipes);
    let mut existing = HashMap::<_, Vec<_>>::new();
    for r in &current {
        existing
            .entry((r.location.as_ref(), &r.recipe, &r.machine))
            .or_default()
            .push(r);
    }
    let values = QuoteValues::new(prices, None);
    let mut quoted = Vec::new();
    for spec in candidates.activities.iter() {
        let var = spec.key;
        check_solve_cancelled()?;
        let Some((id, origin)) = columns.get(var) else {
            continue;
        };
        let (row, location) = (origin.activity, origin.location);
        let fields = row.references();
        let (Some(recipe), Some(machine), Some(modules)) =
            (fields.recipe, fields.machine, fields.modules)
        else {
            continue;
        };
        if existing
            .get(&(location, recipe, machine))
            .is_some_and(|same| {
                same.iter()
                    .any(|r| &r.modules == modules && r.fuel.as_ref() == fields.fuel)
            })
        {
            continue;
        }
        quoted.extend(values.price(id, origin, spec.cost, spec.terms())?);
    }
    prices.recipes = quoted;
    Ok(())
}

/// Frozen resource prices and budget weights. Build once per request,
/// not once per expansion batch. A candidate book additionally owns the
/// LP's actual activity amounts and reduced costs for every physical rank.
pub(super) struct QuoteValues<'a> {
    lookup: HashMap<&'a Resource, f64>,
    fuels: &'a [FuelPrice],
    budgets: Vec<(f64, Evaluator<'a>)>,
    current: Option<(&'a RecipeIndex, bool)>,
}

impl<'a> QuoteValues<'a> {
    fn new(prices: &'a PriceReport, current: Option<&'a RecipeIndex>) -> Self {
        let lookup = prices
            .prices
            .iter()
            .chain(prices.batches.iter())
            .map(|p| (&p.resource, p.price))
            .collect();
        let budgets = prices
            .budgets
            .iter()
            .filter(|_| current.is_none() || !prices.fuels.is_empty())
            .map(|b| {
                let price = b.min_price.unwrap_or_default() + b.max_price.unwrap_or_default();
                (price, Evaluator::new(&b.budget.metric))
            })
            .collect();
        Self {
            lookup,
            fuels: &prices.fuels,
            budgets,
            current: current.map(|i| (i, !prices.budgets.is_empty())),
        }
    }

    pub(super) fn page(prices: &'a PriceReport, index: &'a RecipeIndex) -> Self {
        Self::new(prices, (!prices.quotes).then_some(index))
    }

    /// Quote the same variable used for a physical column. A page adds
    /// no balance or conversion rows.
    pub(super) fn append(
        &self,
        out: &mut Vec<RecipePrice>,
        id: MechanicId,
        origin: Candidate<'_>,
        coefficients: metatorio_solver::Sparse<Resource>,
        cost: f64,
    ) -> Result<(), RuntimeError> {
        check_solve_cancelled()?;
        out.extend(self.price(id, origin, cost, coefficients.iter().map(|(k, &v)| (k, v)))?);
        Ok(())
    }

    fn price<'k>(
        &self,
        id: MechanicId,
        origin: Candidate<'_>,
        cost: f64,
        rates: impl Iterator<Item = (&'k Resource, f64)> + Clone,
    ) -> Result<Option<RecipePrice>, RuntimeError> {
        let valuation = if let Some((index, constrained)) = self.current {
            // Preserve every LP row's contribution, including nonseparable
            // target expressions and the shadow prices of binding budgets.
            let (amount, rc) = index.value(id)?;
            Some(Valuation::Current {
                amount,
                rc,
                constrained,
            })
        } else {
            None
        };
        price_recipe(
            id,
            origin,
            cost,
            rates,
            |flow| {
                let price = self.lookup.get(&flow.resource()).copied();
                let missing = self.current.is_none()
                    && price.is_none()
                    && !crate::solve::unconstrained_flow(flow.flow());
                (price, missing)
            },
            self.fuels,
            &self.budgets,
            valuation,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::DualVar;
    use metatorio_core::expand::launch::batch_port;
    use metatorio_core::resource::FlowView;

    #[test]
    fn batch_quotes_keep_one_physical_value_and_the_selected_fuel() {
        let recipe = metatorio_core::LocalActivity::recipe(Default::default());
        let slots = DualVar::rocket_slots();
        let batch = batch_port(false, 4.);
        let demand = DualVar::item_fuel(["chemical"].into(), false);
        let air = DualVar::pollution("smoke".into());
        let mut rates = [
            (batch.clone(), 2.),
            (demand.clone(), -2.),
            (slots.clone(), 2.),
            (air.clone(), 1.),
        ]
        .map(|(k, v)| (k.resource(), v));
        let bids = [FuelPrice {
            supply: demand.resource(),
            multiplier: 2.,
            per_watt: fuel::Bid::Price(1.),
        }];
        let prices = [
            (slots.resource(), 4.),
            (batch.resource(), -1.),
            (demand.resource(), 5.),
            (air.resource(), -1.),
            (batch_port(true, 4.).resource(), 100.),
            (batch_port(false, 2.).resource(), 100.),
            (
                Resource {
                    location: Some(Location::planet("other")),
                    flow: batch.clone(),
                    dimensions: Default::default(),
                },
                100.,
            ),
        ];
        let mut values = QuoteValues {
            lookup: prices.iter().map(|(k, p)| (k, *p)).collect(),
            fuels: &bids,
            budgets: vec![],
            current: None,
        };
        let origin = metatorio_factorio_project::plan::PlanEntry::candidate(&recipe);
        let row = values
            .price(
                MechanicId(1),
                origin,
                4.,
                rates.iter().map(|(k, v)| (k, *v)),
            )
            .unwrap()
            .unwrap();
        // Two slots at (4 - 1), two units of fuel at 1, doubled smoke at -1.
        // Opposite dual signs on a single output must not inflate the burden.
        assert_eq!(row.terms.len(), 3);
        assert_eq!((row.inputs, row.outputs, row.burden), (2., 4., 8.));
        assert_eq!(row.reduced_cost, Some(2.));
        serde_json::to_string(&row).unwrap();

        assert_eq!(values.lookup.remove(&batch.resource()), Some(-1.));
        let row = values
            .price(
                MechanicId(1),
                origin,
                4.,
                rates.iter().map(|(k, v)| (k, *v)),
            )
            .unwrap()
            .unwrap();
        let term = row.terms.iter().find(|t| t.resource.flow == slots).unwrap();
        assert!(term.missing && term.price.is_none());
        assert_eq!(row.status, RecipeStatus::MissingPrice);
        assert_eq!((row.reduced_cost, row.loss), (None, None));

        // A broken expansion is distinct from a properly paired but unpriced offer.
        rates[0].1 = 3.;
        assert!(
            values
                .price(
                    MechanicId(1),
                    origin,
                    4.,
                    rates.iter().map(|(k, v)| (k, *v))
                )
                .is_err()
        );
    }
}
