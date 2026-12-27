//! Marginal analysis at the optimum of the *specified factory*. A zero price
//! is different from an absent balance row. A zero reduced cost is necessary,
//! but not sufficient, for an unused column to participate in another optimum.

use super::metrics::{Budget, BudgetRows, Columns, Key, Resource};
use super::metrics::{Evaluator, Origin};
use super::{AnalysisReport, AnalysisResult, BudgetUsage, RuntimeError};
use crate::solve::check_solve_cancelled;
use crate::{
    MechanicId,
    auto_plan::{RecipeIndex, RecipeValues},
};
use metatorio_core::{IdWithQuality, Location, Mechanic, ModuleConfig};
use metatorio_solver::{
    CompensatedSum, ItemIdent,
    analysis::{Model, Sensitivity},
};
use serde::Serialize;
use std::collections::HashMap;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct PriceReport {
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
    /// None only for an additional column that references missing balance rows.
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
    /// No balance/target row means this flow does not participate in valuation.
    pub price: Option<f64>,
    /// Absent balance on a new column, distinct from an unconstrained indicator.
    pub missing: bool,
}

pub(super) fn price<K: Key, R: ItemIdent>(
    model: &Model<K, R>,
    columns: &Columns<R>,
    s: Sensitivity<K, R>,
    budgets: &[Budget],
    rows: &[BudgetRows],
    mut book: Option<&mut RecipeValues>,
) -> Result<PriceReport, RuntimeError> {
    let mut recipes = Vec::new();
    let mut max_complementarity = 0f64;
    let mut max_dual_violation = 0f64;
    for (i, (id, amount)) in model.activities(&s.solution).enumerate() {
        if i.is_multiple_of(4096) {
            check_solve_cancelled()?;
        }
        let spec = &model.data().flows[id];
        let rc = s.reduced[id];
        if spec.fixed.is_none() {
            max_dual_violation = max_dual_violation.max(-rc);
            max_complementarity = max_complementarity.max((rc * amount).abs());
        }
        let Some(&(mechanic, origin)) = columns.0.get(id) else {
            continue;
        };
        if let Some(values) = book.as_deref_mut() {
            if matches!(origin.local(), Some((Mechanic::Recipe(_), _))) {
                values.record(mechanic, amount, rc)?;
            }
            continue;
        }
        if let Some(row) = value_recipe(
            mechanic,
            origin,
            spec,
            |flow| (s.prices.get(flow).copied(), false),
            Valuation::Current {
                amount,
                rc,
                constrained: !s.limits.is_empty(),
            },
        ) {
            recipes.push(row);
        }
    }
    let target_prices = model
        .data()
        .target
        .iter()
        .zip(&s.targets)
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
    Ok(PriceReport {
        quotes: false,
        quote_window: None,
        cost: s.solution.cost,
        dual_cost: s.dual_cost,
        target_prices,
        budgets,
        prices: s
            .prices
            .into_iter()
            .map(|(key, price)| ShadowPrice {
                resource: key.resource(),
                price,
            })
            .collect(),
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

fn value_recipe<K: Key>(
    mechanic: MechanicId,
    origin: Origin<'_>,
    spec: &metatorio_solver::FlowSpec<K>,
    lookup: impl Fn(&K) -> (Option<f64>, bool),
    valuation: Valuation,
) -> Option<RecipePrice> {
    let Some((Mechanic::Recipe(recipe), location)) = origin.local() else {
        return None;
    };
    let mut incomplete = false;
    let mut inputs = 0.;
    let mut outputs = 0.;
    let mut burden = spec.cost.max(0.);
    let mut credit = (-spec.cost).max(0.);
    let mut terms = Vec::new();
    for (flow, &qty) in &spec.coefficients {
        if qty == 0. {
            continue;
        }
        let (price, missing) = lookup(flow);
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
    let net = spec.cost + inputs - outputs;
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
    let status = if incomplete {
        RecipeStatus::MissingPrice
    } else if quote && rc < -eps {
        RecipeStatus::Opportunity
    } else if rc < -eps || (amount > 1e-8 && rc > eps) {
        RecipeStatus::Numerical
    } else if amount > 1e-8 {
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
    Some(RecipePrice {
        id: mechanic,
        location: location.cloned(),
        recipe: recipe.recipe.clone(),
        machine: recipe.machine.clone(),
        modules: recipe.module_config.clone(),
        fuel: recipe.fuel.clone(),
        amount,
        cost: spec.cost,
        inputs,
        outputs,
        budget_cost,
        burden,
        reduced_cost: (!incomplete).then_some(rc),
        loss,
        status,
        terms,
    })
}

/// Evaluate only *new* columns under the current optimum, never solve the
/// candidate model or invent prices for flows missing from that optimum.
pub(super) fn quote_additional<K: Key, R: ItemIdent>(
    report: &mut AnalysisReport,
    candidates: &metatorio_solver::SolverData<K, R>,
    columns: &Columns<R>,
) -> Result<(), RuntimeError> {
    let AnalysisResult::RecipeLoss(prices) = &mut report.result else {
        return Err(RuntimeError::InvalidOperation("只有定价结果可以试算候选"));
    };
    prices.quotes = true;
    let current = std::mem::take(&mut prices.recipes);
    append_quotes(prices, &current, candidates, columns, None)
}

/// The paged reader has excluded installed rows by their exact physical
/// ranks. It can append several batches without rebuilding the current LP.
pub(super) fn append_quotes<K: Key, R: ItemIdent>(
    prices: &mut PriceReport,
    current: &[RecipePrice],
    candidates: &metatorio_solver::SolverData<K, R>,
    columns: &Columns<R>,
    index: Option<&RecipeIndex>,
) -> Result<(), RuntimeError> {
    let mut existing = HashMap::<_, Vec<_>>::new();
    for r in current {
        existing
            .entry((r.location.as_ref(), &r.recipe, &r.machine))
            .or_default()
            .push(r);
    }
    let lookup: HashMap<_, _> = prices
        .prices
        .iter()
        .map(|p| (&p.resource, p.price))
        .collect();
    let budgets: Vec<_> = prices
        .budgets
        .iter()
        .filter(|_| prices.quotes)
        .map(|b| {
            let price = b.min_price.unwrap_or_default() + b.max_price.unwrap_or_default();
            (price, Evaluator::new(&b.budget.metric))
        })
        .collect();
    for (var, spec) in &candidates.flows {
        check_solve_cancelled()?;
        let Some(&(id, origin)) = columns.0.get(var) else {
            continue;
        };
        let Some((Mechanic::Recipe(recipe), location)) = origin.local() else {
            continue;
        };
        if existing
            .get(&(location, &recipe.recipe, &recipe.machine))
            .is_some_and(|same| {
                same.iter()
                    .any(|r| r.modules == recipe.module_config && r.fuel == recipe.fuel)
            })
        {
            continue;
        }
        if !prices.quotes {
            // These are actual activities in the optimized LP. Keep the
            // solver's reduced cost (including all target and budget rows),
            // rather than approximating it from aggregated balance prices.
            let (amount, rc) = index
                .ok_or(RuntimeError::InvalidOperation("缺少候选定价索引"))?
                .value(id)?;
            if let Some(row) = value_recipe(
                id,
                origin,
                spec,
                |flow| (lookup.get(&flow.resource()).copied(), false),
                Valuation::Current {
                    amount,
                    rc,
                    constrained: !prices.budgets.is_empty(),
                },
            ) {
                prices.recipes.push(row);
            }
            continue;
        }
        // Bounds on external supply are already reflected in balance prices.
        // Only the new activity's direct coefficients enter the budget term.
        let mut sum = CompensatedSum::default();
        for (price, evaluator) in &budgets {
            sum.add(-price * evaluator.coefficient(origin, spec)?);
        }
        let budget_cost = sum.value();
        if !budget_cost.is_finite() {
            return Err(RuntimeError::InvalidValue(
                "预算定价溢出，请调整单位".into(),
            ));
        }
        if let Some(row) = value_recipe(
            id,
            origin,
            spec,
            |flow| {
                let price = lookup.get(&flow.resource()).copied();
                (
                    price,
                    price.is_none() && !candidates.unconstrained.contains(flow),
                )
            },
            Valuation::Additional { budget_cost },
        ) {
            prices.recipes.push(row);
        }
    }
    Ok(())
}
