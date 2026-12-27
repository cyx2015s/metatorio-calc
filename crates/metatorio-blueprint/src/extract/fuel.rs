//! The solver uses virtual columns between fuel supplies and compatible burners.
//! Reconstruct a feasible allocation in watts before materializing item ports.
mod fluid;
mod import;
mod replay;
pub(super) use fluid::restore_fluid_inputs;

use std::collections::{BTreeMap, VecDeque};

use metatorio_core::{Context, DualVar, Flow, Mechanic};
use metatorio_runtime::{
    document::FactoryDocument,
    solve::{FlowBalance, MechanicSolution},
};

use super::ExtractError;

pub(crate) struct ActiveRow<'a> {
    pub sol: &'a MechanicSolution,
    pub mechanic: &'a Mechanic,
    pub flows: Vec<Flow>,
}

#[derive(Debug)]
enum Source {
    Row(usize),
    Import { fuel: import::Import, exact: bool },
}

#[derive(Debug)]
struct Port<'a, T = usize> {
    row: T,
    categories: &'a [String],
    burnt: bool,
    watts: f64,
    /// Some on supplies with a non-unit multiplier and on burners whose
    /// fuel split was solved. The residual graph cannot connect two such
    /// ports, even if one reserved zero watts.
    reserved: Option<f64>,
}

impl<T> Port<'_, T> {
    fn available(&self) -> f64 {
        (self.watts - self.reserved.unwrap_or_default()).max(0.)
    }
}

impl Port<'_> {
    fn accepts(&self, fuel: &Port<'_, Source>) -> bool {
        self.compatible(
            fuel.categories,
            fuel.burnt,
            matches!(fuel.row, Source::Import { exact: true, .. }),
        )
    }

    fn compatible(&self, categories: &[String], burnt: bool, exact: bool) -> bool {
        // A negative ItemFuel balance is dedicated to that exact burner
        // class. Overlapping classes cannot borrow it through transitivity.
        if exact {
            return self.categories == categories && self.burnt == burnt;
        }
        (!burnt || self.burnt) && self.categories.iter().any(|c| categories.contains(c))
    }
}

// Each row of the result contains one burner's draw from each supply.
// A flexible burner may have to give up a previously assigned fuel so a
// constrained burner can use it. A greedy first match loses that solution.
fn allocate(
    supply: &[Port<'_, Source>],
    demand: &[Port<'_>],
) -> Result<Vec<Vec<f64>>, (usize, f64)> {
    let mut free: Vec<_> = supply.iter().map(Port::available).collect();
    let mut draw = vec![vec![0.0; supply.len()]; demand.len()];
    for (sink, d) in demand.iter().enumerate() {
        let mut need = d.available();
        while need > (d.watts * 1e-8).max(1e-6) {
            // Search backwards, from the unsatisfied demand to any free fuel.
            let mut todo = VecDeque::from([sink]);
            let mut via_supply = vec![None; demand.len()];
            let mut via_demand = vec![None; supply.len()];
            let mut found = None;
            'search: while let Some(i) = todo.pop_front() {
                for (j, fuel) in supply.iter().enumerate() {
                    if via_demand[j].is_some()
                        || demand[i].reserved.is_some() && fuel.reserved.is_some()
                        || !demand[i].accepts(fuel)
                    {
                        continue;
                    }
                    via_demand[j] = Some(i);
                    if free[j] > 1e-9 {
                        found = Some(j);
                        break 'search;
                    }
                    for k in 0..sink {
                        if via_supply[k].is_none() && draw[k][j] > 1e-9 {
                            via_supply[k] = Some(j);
                            todo.push_back(k);
                        }
                    }
                }
            }
            let Some(source) = found else {
                return Err((sink, need));
            };
            let mut delta = need.min(free[source]);
            let mut j = source;
            while let Some(i) = via_demand[j] {
                let Some(previous) = via_supply[i] else { break };
                delta = delta.min(draw[i][previous]);
                j = previous;
            }
            free[source] -= delta;
            need -= delta;
            j = source;
            while let Some(i) = via_demand[j] {
                draw[i][j] += delta;
                let Some(previous) = via_supply[i] else { break };
                draw[i][previous] -= delta;
                j = previous;
            }
        }
    }
    Ok(draw)
}

/// The planner already accounts for an explicitly chosen fuel inside the
/// recipe flow. Keep it out of the allocator, but check the physical burner
/// (including old documents whose mod or machine may have changed).
pub(super) fn check_recipe(
    recipe: &metatorio_core::RecipeMechanic,
    ctx: &Context<'_>,
) -> Result<(), ExtractError> {
    use metatorio_data::{
        CraftingMachineComponent, ItemComponent, store::PrototypeGroup, types::EnergySource,
    };
    let Some(fuel) = &recipe.fuel else {
        return Ok(());
    };
    let Some(EnergySource::Burner(source)) = ctx
        .prototype
        .entity(&recipe.machine.id)
        .and_then(|p| p.component::<CraftingMachineComponent>())
        .map(|m| &m.energy_source)
    else {
        return Ok(());
    };
    if let metatorio_core::Fuel::Item { item } = fuel
        && let Some(p) = ctx
            .prototype
            .get(PrototypeGroup::Item, &item.id)
            .and_then(|r| r.component::<ItemComponent>())
        && p.fuel_value().amount.is_finite()
        && p.fuel_value().amount > 0.
        && (p.burnt_result.is_empty() || source.burnt_inventory_size.is_some_and(|s| s > 0))
        && p.fuel_categories
            .iter()
            .any(|c| source.fuel_categories.contains(c))
    {
        return Ok(());
    }
    Err(ExtractError::Fuel(format!(
        "{}（{}）不能使用所选燃料。请改选兼容的物品燃料（{}）后重新求解。",
        recipe.recipe.id,
        recipe.machine.id,
        source.fuel_categories.join(" / ")
    )))
}

pub(super) fn assign(
    rows: &mut [ActiveRow<'_>],
    factory: &FactoryDocument,
    balances: &[FlowBalance],
    ctx: &Context<'_>,
) -> Result<Vec<(String, f64)>, ExtractError> {
    let mut supplies = Vec::new();
    let mut demands = Vec::new();
    for (row, active) in rows.iter().enumerate() {
        let before = demands.len();
        for (key, value) in active.flows.iter().flatten() {
            let watts = value.abs() * active.sol.amount;
            match key {
                DualVar::ItemFuelSupply {
                    category,
                    has_burnt_result,
                } if *value > 0.0 => {
                    supplies.push(Port {
                        row: Source::Row(row),
                        reserved: None,
                        categories: category,
                        burnt: *has_burnt_result,
                        watts,
                    });
                }
                DualVar::ItemFuel {
                    category,
                    has_burnt_result,
                } if *value < 0.0 => {
                    demands.push(Port {
                        row,
                        reserved: active.sol.fuel_draws.as_ref().map(|_| 0.),
                        categories: category,
                        burnt: *has_burnt_result,
                        watts,
                    });
                }
                _ => {}
            }
        }
        if active.sol.fuel_draws.is_some() && demands.len() != before + 1 {
            return Err(ExtractError::Fuel(format!(
                "机制 #{} 没有唯一的匿名物品燃料需求，无法回放燃料分配",
                active.sol.mechanic.0
            )));
        }
    }
    // Never seed the residual flow graph with prescribed draws. Its
    // augmenting paths are allowed to reroute any flow present in it.
    let fixed = replay::reserve(rows, ctx, &mut supplies, &mut demands)?;
    let mut draws = allocate(&supplies, &demands).or_else(|missing| {
        let physical = supplies.len();
        supplies.extend(balances.iter().filter_map(|b| import::resolve(b, factory, rows, ctx, &demands)));
        if supplies.len() == physical { Err(missing) } else { allocate(&supplies, &demands) }
    }).map_err(|(sink, need)| {
        let d = &demands[sink];
        let row = &rows[d.row];
        let name = match row.mechanic {
            Mechanic::Recipe(r) => format!("{}（{}）", r.recipe.id, r.machine.id),
            _ => format!("机制 #{}", row.sol.mechanic.0),
        };
        let slot = if d.burnt { "" } else { "，不能使用有燃尽产物的燃料" };
        let restriction = if d.reserved.is_some() {
            "，剩余功率只能由排放倍率为 1 的燃料提供"
        } else {
            ""
        };
        ExtractError::Fuel(format!(
            "{name} 缺少 {need:.3} W 兼容燃料（{}{slot}{restriction}）。请在机器上指定燃料，或添加对应的物品燃料机制后重新求解。",
            d.categories.join(" / ")
        ))
    })?;
    for (sink, source, watts) in fixed {
        draws[sink][source] += watts;
    }
    let mut inferred = BTreeMap::new();
    let mut extra = Vec::new();
    for (d, draw) in demands.iter().zip(draws) {
        for (s, watts) in supplies.iter().zip(draw) {
            if watts <= 0.0 {
                continue;
            }
            // Keep both sides of the conversion, including the quality of
            // the spent fuel, even when one is also a recipe ingredient.
            let source = match &s.row {
                Source::Row(i) => &rows[*i],
                Source::Import { fuel, .. } => {
                    let rate = watts / fuel.joules;
                    *inferred.entry(super::item_key(&fuel.item)).or_insert(0.0) += rate;
                    let mut flow = Flow::default();
                    flow.insert(
                        DualVar::Item(fuel.item.clone()),
                        -rate / rows[d.row].sol.amount,
                    );
                    extra.push((d.row, flow));
                    continue;
                }
            };
            let scale = watts / s.watts * source.sol.amount / rows[d.row].sol.amount;
            for flow in &source.flows {
                let items: Flow = flow
                    .iter()
                    .filter(|(k, _)| matches!(k, DualVar::Item(_)))
                    .map(|(k, v)| (k.clone(), v * scale))
                    .collect();
                if !items.is_empty() {
                    extra.push((d.row, items));
                }
            }
        }
    }
    for (i, items) in extra {
        rows[i].flows.push(items);
    }
    Ok(inferred.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_fuel_classes_reassign_and_share_limited_supplies() {
        let a = vec!["a".to_owned()];
        let b = vec!["b".to_owned()];
        let both = vec!["b".to_owned(), "a".to_owned()];
        let supply = [
            Port {
                reserved: None,
                row: Source::Row(0),
                categories: &a,
                burnt: false,
                watts: 10.0,
            },
            Port {
                reserved: None,
                row: Source::Row(1),
                categories: &b,
                burnt: true,
                watts: 5.0,
            },
        ];
        let mut demand = [
            Port {
                reserved: None,
                row: 2,
                categories: &both,
                burnt: true,
                watts: 8.0,
            },
            Port {
                reserved: None,
                row: 3,
                categories: &a,
                burnt: false,
                watts: 7.0,
            },
        ];
        assert_eq!(
            allocate(&supply, &demand).unwrap(),
            vec![vec![3., 5.], vec![7., 0.]]
        );
        demand[0].burnt = false;
        assert!(allocate(&supply, &demand).is_err());
        demand[0].burnt = true;
        demand[1].watts = 7.2;
        assert!(allocate(&supply, &demand).is_err());
    }
}
