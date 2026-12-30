//! Close the cut on the actual installed banks. Topology binds individual
//! machines to banks. Here we bind the banks to their original solved rows,
//! including split rows and several distinct loads sharing one furnace.

use std::collections::{BTreeMap, HashMap, HashSet};

use metatorio_core::{DualVar, IdWithQuality, ModuleConfig};
use metatorio_factorio_output::MechanicId;
use metatorio_solver::CompensatedSum;

use super::effects::Energy;
use crate::{
    Blueprint, FactoryPlan, LayoutEffects, LayoutReport, ProductionDemand, ProductionRow,
    RecipeAllocation,
    extract::{BranchBeaconSpec, item_key, recipe_beacon},
};

pub(crate) struct Allocation {
    pub effects: LayoutEffects,
    pub machines: usize,
    pub extra: usize,
}

fn same(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-8 * a.abs().max(b.abs())
}

// These are the router's ports, after the single-pipe and name checks in
// extract. Inputs and outputs never cancel (not even catalyst returns).
#[derive(Default)]
struct Gross(BTreeMap<(bool, String), CompensatedSum>);

impl Gross {
    fn add(&mut self, output: bool, key: String, rate: f64) {
        self.0.entry((output, key)).or_default().add(rate);
    }

    fn matches(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .all(|(key, a)| other.0.get(key).is_some_and(|b| same(a.value(), b.value())))
    }
}

#[derive(Default)]
struct Load {
    receivers: HashSet<usize>,
    coverage: BTreeMap<usize, (CompensatedSum, f64)>,
    duty: CompensatedSum,
    equivalent: CompensatedSum,
}

struct Slice<'a> {
    row: &'a ProductionRow<'a>,
    recipe: &'a IdWithQuality,
    machine: &'a IdWithQuality,
    modules: &'a ModuleConfig,
    drain: f64,
    field: Option<BranchBeaconSpec>,
    groups: usize,
    assigned: CompensatedSum,
    duty: CompensatedSum,
}

pub(crate) fn audit(
    demand: &ProductionDemand<'_>,
    plan: &FactoryPlan,
    layout: &LayoutReport,
    blueprint: &Blueprint,
) -> Result<Allocation, String> {
    let ctx = demand.context();
    let mut energy = Energy::default();
    let mut by_id = HashMap::new();
    let mut base = 0usize;
    for row in demand.activities() {
        if let Some(recipe) = row.mechanic.recipe {
            let machine = row.mechanic.machine.ok_or("缺少生产设备")?;
            let modules = row.mechanic.modules.ok_or("缺少生产设备的插件配置")?;
            by_id.insert(
                row.sol.mechanic,
                Slice {
                    row,
                    recipe,
                    machine,
                    modules,
                    drain: energy.reference(&ctx, row.mechanic, row.remaining())?,
                    field: recipe_beacon(recipe, machine, modules, demand.delivery.store)
                        .map_err(|e| e.to_string())?
                        .map(|(_, field)| field),
                    groups: 0,
                    assigned: CompensatedSum::default(),
                    duty: CompensatedSum::default(),
                },
            );
            base = base
                .checked_add(crate::extract::material_minimum(row.remaining()))
                .ok_or("所需设备数量溢出")?;
        }
    }
    let mut loads = HashMap::<usize, Load>::new();
    for receiver in layout.beacon_adjustments.iter().flat_map(|a| &a.receivers) {
        let b = plan
            .branches
            .get(receiver.branch)
            .ok_or("信标覆盖找不到原机器组")?;
        let load = loads.entry(receiver.branch).or_default();
        if !b.furnace_modes.is_empty()
            || receiver.ordinal >= b.machine_count
            || !load.receivers.insert(receiver.ordinal)
            || !receiver.relative_capacity.is_finite()
            || receiver.relative_capacity <= 0.
            || !(receiver.utilization > 0. && receiver.utilization <= 1. + 1e-9)
        {
            return Err(format!("{} 的实际覆盖与机器负荷不符", b.recipe));
        }
        let (duty, ratio) = load
            .coverage
            .entry(receiver.coverage)
            .or_insert((CompensatedSum::default(), receiver.relative_capacity));
        if !same(*ratio, receiver.relative_capacity) {
            return Err(format!("{} 的同配置、同覆盖机器具有不同产能倍率", b.recipe));
        }
        duty.add(receiver.utilization);
        load.duty.add(receiver.utilization);
        load.equivalent
            .add(receiver.utilization * receiver.relative_capacity);
    }
    let mut machines = 0usize;
    for (index, b) in plan.branches.iter().enumerate() {
        let invalid = || format!("机器组 {index}「{}」未保持求解负荷或物料端口", b.machine);
        let actual = b.exact_machines;
        machines = machines
            .checked_add(b.machine_count)
            .ok_or("已安装设备数量溢出")?;
        if !(actual > 0. && actual <= b.machine_count as f64 * (1. + 1e-9)) || b.machine_count == 0
        {
            return Err(invalid());
        }
        let mut expected = Gross::default();
        let mut drain = None;
        let mut attribute = |id: Option<MechanicId>, name: &str, duty: f64| -> Result<(), String> {
            let id = id.ok_or_else(invalid)?;
            let task = by_id.get_mut(&id).ok_or_else(invalid)?;
            let row = task.row;
            if name != task.recipe.id
                || b.recipe_quality != task.recipe.quality
                || b.machine != task.machine.id
                || b.machine_quality != task.machine.quality
                || !duty.is_finite()
                || duty <= 0.
                || task
                    .modules
                    .placed_modules(demand.delivery.store, &b.machine)
                    .iter()
                    .map(|m| (&m.id, &m.quality))
                    .ne(b.machine_modules.iter().map(|(k, q)| (k, q)))
            {
                return Err(format!(
                    "机器组 {index} 与求解行 #{} 的设备配置不一致",
                    id.0
                ));
            }
            drain.get_or_insert(task.drain);
            task.groups += 1;
            task.assigned.add(duty);
            if let Some(load) = loads.get(&index) {
                task.duty.add(actual);
                for (&hits, (busy, ratio)) in &load.coverage {
                    energy.retune(&ctx, row, b, hits, busy.value(), *ratio)?;
                }
            } else {
                // Physical pitch and sharing may change without changing
                // the effects. A different count or loadout needs a witness.
                let unchanged = match (&task.field, &b.beacon) {
                    (None, None) => true,
                    (Some(src), Some(dst)) => {
                        src.beacon == dst.beacon
                            && src.quality == dst.quality
                            && src.count_per_machine == dst.count_per_machine
                            && src.modules_per_beacon == dst.modules_per_beacon
                    }
                    _ => false,
                };
                if !unchanged {
                    return Err(format!("机制 #{} 的信标配置变化但缺少接收负载记录", id.0));
                }
                task.duty.add(duty);
            }
            let share = duty / row.remaining();
            for (flow, rate) in row.ports() {
                let key = match flow {
                    DualVar::Item(item) => item_key(item),
                    DualVar::Fluid { name, .. } => format!("fluid:{name}"),
                    _ => continue,
                };
                expected.add(rate > 0., key, rate.abs() * share);
            }
            Ok(())
        };
        if b.furnace_modes.is_empty() {
            let duty = if let Some(load) = loads.get(&index) {
                if load.receivers.len() != b.machine_count || !same(load.duty.value(), actual) {
                    return Err(invalid());
                }
                load.equivalent.value()
            } else {
                actual
            };
            attribute(b.activity, &b.recipe, duty)?;
        } else {
            let mut shared = CompensatedSum::default();
            for mode in &b.furnace_modes {
                attribute(mode.activity, &mode.recipe, mode.exact_machines)?;
                shared.add(mode.exact_machines);
            }
            if b.activity.is_some() || !same(shared.value(), actual) {
                return Err(invalid());
            }
        }
        // Shared furnace modes pay for the same physical idle machine.
        energy.machines(drain.ok_or_else(invalid)?, b.machine_count);
        let mut measured = Gross::default();
        for (output, items, fluids) in [
            (false, &b.item_inputs, &b.fluid_inputs),
            (true, &b.item_outputs, &b.fluid_outputs),
        ] {
            for (k, v) in items {
                measured.add(output, k.clone(), *v);
            }
            for (k, v) in fluids {
                measured.add(output, format!("fluid:{k}"), *v);
            }
        }
        if !expected.matches(&measured) {
            return Err(invalid());
        }
    }
    let mut recipes = Vec::with_capacity(by_id.len());
    for row in demand.activities() {
        let id = row.sol.mechanic;
        if let Some(task) = by_id.get(&id) {
            let load = &task.assigned;
            if !same(load.value(), row.remaining()) {
                return Err(format!(
                    "布局分配给机制 #{} 的当量为 {}，应为 {}",
                    id.0,
                    load.value(),
                    row.remaining()
                ));
            }
            recipes.push(RecipeAllocation {
                mechanic: id,
                recipe: task.recipe.clone(),
                machine: task.machine.clone(),
                solved: row.remaining(),
                duty: task.duty.value(),
                groups: task.groups,
            });
        }
    }
    Ok(Allocation {
        effects: energy.finish(demand, blueprint, recipes)?,
        machines,
        extra: machines.saturating_sub(base),
    })
}
