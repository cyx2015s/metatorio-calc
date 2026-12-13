//! Physical demand before choosing lanes, machine groups or any coordinates.
//! Ports keep the full solved rate of the recipe, including its quality.

use std::collections::{BTreeMap, VecDeque};

use metatorio_core::{Context, DualVar, Flow, GameState, Mechanic, expand::recipe_port_flows};
use metatorio_data::{
    RecipeComponent, store::PrototypeGroup, store::PrototypeStore, types::Product,
};
use metatorio_runtime::{document::FactoryDocument, solve::SolveStatus};

use crate::{
    FluidPortRegistry, catalog,
    extract::{BranchSpec, item_bus_key, targets, temperatures::Temperatures},
};

type Ports = Vec<(String, f64)>;

#[derive(Debug, Clone)]
pub(super) struct Demand {
    /// Producers precede consumers. No assumption about physical adjacency.
    pub nodes: Vec<Node>,
    pub inputs: Ports,
    pub outputs: Ports,
}

#[derive(Debug, Clone)]
pub(super) struct Node {
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    pub is_furnace: bool,
    pub footprint: (i32, i32),
    pub exact_machines: f64,
    pub machine_count: usize,
    pub machine_modules: Vec<(String, String)>,
    pub inputs: Ports,
    pub outputs: Ports,
}

impl Node {
    /// Compatibility with the existing export report, after layout selection.
    pub(super) fn branch(&self, index: usize) -> BranchSpec {
        BranchSpec {
            index,
            recipe: self.recipe.clone(),
            recipe_quality: self.recipe_quality.clone(),
            machine: self.machine.clone(),
            machine_quality: self.machine_quality.clone(),
            exact_machines: self.exact_machines,
            machine_count: self.machine_count,
            footprint: self.footprint,
            machine_modules: self.machine_modules.clone(),
            item_inputs: self.inputs.clone(),
            item_outputs: self.outputs.clone(),
            is_direct_drop: false,
            can_mirror: false,
            is_spoil_buffer: false,
            beacon: None,
            catalyst_items: vec![],
            fluid_inputs: vec![],
            fluid_outputs: vec![],
        }
    }
}

fn items(flow: Flow, factor: f64, meta: &FluidPortRegistry) -> Result<Ports, String> {
    let mut ports = Vec::new();
    for (var, rate) in flow {
        if rate == 0.0 {
            continue;
        }
        match var {
            DualVar::Electricity | DualVar::Pollution { .. } => continue,
            DualVar::Item(id) => {
                let amount = rate * factor;
                if !amount.is_finite() || amount <= 0.0 || meta.spoil_ticks(&id.id).is_some() {
                    return Err(format!("物料 {} 易腐或速率无效", id.id));
                }
                ports.push((item_bus_key(&id), amount));
            }
            _ => return Err(format!("暂不支持非物品接口 {var:?}")),
        }
    }
    ports.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(ports)
}

#[derive(Default)]
struct Balance {
    produced: f64,
    consumed: f64,
    producers_left: usize,
    consumers: Vec<usize>,
}

impl Balance {
    fn net(&self) -> f64 {
        let net = self.produced - self.consumed;
        if net.abs() <= 1e-9 * self.produced.max(self.consumed) {
            0.0
        } else {
            net
        }
    }
}

/// Treat each material as one dependency, even if several producers supply it.
/// This avoids building a quadratic list of every possible physical connection.
fn arrange(nodes: Vec<Node>) -> Result<(Vec<Node>, BTreeMap<String, Balance>), String> {
    let mut balances = BTreeMap::<String, Balance>::new();
    for (index, node) in nodes.iter().enumerate() {
        for (key, amount) in &node.inputs {
            let b = balances.entry(key.clone()).or_default();
            b.consumed += amount;
            b.consumers.push(index);
        }
        for (key, amount) in &node.outputs {
            let b = balances.entry(key.clone()).or_default();
            b.produced += amount;
            b.producers_left += 1;
        }
    }

    let mut pending = vec![0; nodes.len()];
    for b in balances.values().filter(|b| b.producers_left > 0) {
        for &index in &b.consumers {
            pending[index] += 1;
        }
    }
    let mut ready: VecDeque<_> = (0..nodes.len()).filter(|&i| pending[i] == 0).collect();
    let mut sorted = Vec::with_capacity(nodes.len());
    let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
    while let Some(i) = ready.pop_front() {
        let node = nodes[i].take().unwrap();
        for (key, _) in &node.outputs {
            let b = balances.get_mut(key).unwrap();
            b.producers_left -= 1;
            if b.producers_left == 0 {
                for &consumer in &b.consumers {
                    pending[consumer] -= 1;
                    if pending[consumer] == 0 {
                        ready.push_back(consumer);
                    }
                }
            }
        }
        sorted.push(node);
    }
    if sorted.len() != pending.len() {
        return Err("配方依赖含物料循环".into());
    }
    Ok((sorted, balances))
}

pub(super) fn extract(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    meta: &FluidPortRegistry,
    game: &GameState,
) -> Result<Demand, String> {
    let SolveStatus::Solved {
        mechanics, flows, ..
    } = status
    else {
        return Err("工厂尚未求解".into());
    };
    let ctx = Context::new(store, game);
    let by_id: BTreeMap<_, _> = factory.mechanics.iter().map(|m| (m.id, m)).collect();
    let mut nodes = Vec::new();
    for sol in mechanics {
        if sol.is_virtual || sol.amount == 0.0 {
            continue;
        }
        if !sol.amount.is_finite() || sol.amount < 0.0 || sol.amount >= usize::MAX as f64 {
            return Err("无效的设备数量".into());
        }
        let Some(entry) = by_id.get(&sol.mechanic).filter(|m| m.enabled) else {
            return Err("工厂与求解结果不匹配".into());
        };
        let Mechanic::Recipe(rm) = &entry.mechanic else {
            return Err("存在非配方生产机制".into());
        };
        let machine = &rm.machine.id;
        let recipe = &rm.recipe.id;
        let Some(entity) = store.entity(machine) else {
            return Err(format!("找不到设备 {machine}"));
        };
        if !matches!(entity.type_.as_str(), "assembling-machine" | "furnace")
            || catalog::is_electric_entity(store, machine) != Some(true)
            || catalog::is_direct_drop_machine(store, machine)
            || rm.module_config.beacons.iter().any(|b| b.count > 0)
        {
            return Err(format!("暂不支持设备配置 {machine}"));
        }
        let proto = store
            .get(PrototypeGroup::Recipe, recipe)
            .and_then(|p| p.component::<RecipeComponent>())
            .ok_or_else(|| format!("找不到配方 {recipe}"))?;
        if !matches!(proto.results.as_slice(), [Product::Item(p)]
            if p.probability_info == Default::default() && p.extra_count_fraction == 0.0
                && (p.amount.is_some() || p.amount_min == p.amount_max))
            || meta
                .recipe_output_stats(recipe)
                .is_some_and(|s| s.var_per_craft > 0.0)
        {
            return Err(format!("配方 {recipe} 需要确定的单一物品产物"));
        }
        let (ingredients, products) =
            recipe_port_flows(rm, &ctx).ok_or_else(|| format!("无法展开配方 {recipe}"))?;
        let inputs = items(ingredients, -sol.amount, meta)?;
        let outputs = items(products, sol.amount, meta)?;
        if inputs.is_empty() || outputs.len() != 1 {
            return Err(format!("配方 {recipe} 缺少输入或有多种产物品质"));
        }
        nodes.push(Node {
            recipe: recipe.clone(),
            recipe_quality: rm.recipe.quality.clone(),
            machine: machine.clone(),
            machine_quality: rm.machine.quality.clone(),
            is_furnace: entity.type_ == "furnace",
            footprint: catalog::entity_footprint_from_store(store, machine)
                .ok_or_else(|| format!("找不到设备尺寸 {machine}"))?,
            exact_machines: sol.amount,
            machine_count: (sol.amount - 1e-9).ceil().max(1.0) as usize,
            machine_modules: rm
                .module_config
                .modules
                .iter()
                .map(|m| (m.id.clone(), m.quality.clone()))
                .collect(),
            inputs,
            outputs,
        });
    }
    if nodes.is_empty() {
        return Err("没有正在运行的配方".into());
    }
    let (nodes, balances) = arrange(nodes)?;
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for (key, b) in &balances {
        let amount = b.net();
        if !amount.is_finite() {
            return Err(format!("物料 {key} 的汇总速率无效"));
        }
        if amount > 0.0 {
            outputs.push((key.clone(), amount));
        } else if amount < 0.0 {
            inputs.push((key.clone(), -amount));
        }
    }

    // Keep the same boundary semantics for explicit and expression targets.
    // A surplus or re-export needs its own physical routing strategy.
    if !factory.targets.is_empty() || !factory.target_expressions.is_empty() {
        let expected = targets::exports(factory, flows, &mut Temperatures::default(), |var| {
            if let DualVar::Item(id) = var {
                balances.get(&item_bus_key(id)).map(Balance::net)
            } else {
                None
            }
        })
        .map_err(|e| e.to_string())?;
        if expected.len() != outputs.len()
            || expected.iter().any(|(k, rate)| {
                balances
                    .get(k)
                    .is_none_or(|b| (b.net() - rate).abs() > 1e-7 * rate)
            })
        {
            return Err("目标涉及余料或进口转运".into());
        }
        outputs = expected;
    }
    Ok(Demand {
        nodes,
        inputs,
        outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{IdWithQuality, RecipeMechanic};
    use metatorio_runtime::{
        document::{FlowTarget, MechanicEntry},
        solve::MechanicSolution,
    };

    #[test]
    fn unsplit_chain_preserves_gross_flows_and_checks_target_balance() {
        let dump = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/data-raw-dump.json");
        let raw = serde_json::from_slice(&std::fs::read(dump).unwrap()).unwrap();
        let store = PrototypeStore::load(&raw).unwrap();
        let meta = FluidPortRegistry::from_raw_dump(&raw);
        let mut factory = FactoryDocument::default();
        let mut mechanics = vec![];
        // Deliberately solve out of order. 90 cables/s should not be split by
        // any assumptions about belt tiers or which face of a belt is used.
        for (recipe, count) in [("electronic-circuit", 12.), ("copper-cable", 18.)] {
            let mut entry = MechanicEntry::default();
            entry.id.0 = mechanics.len() as u64 + 1;
            entry.mechanic = Mechanic::Recipe(RecipeMechanic {
                machine: IdWithQuality::new("assembling-machine-3", "normal"),
                recipe: IdWithQuality::new(recipe, "normal"),
                ..Default::default()
            });
            mechanics.push(MechanicSolution {
                mechanic: entry.id,
                amount: count,
                rate: count,
                cost: 0.,
                scale: 1.,
                is_virtual: false,
            });
            factory.mechanics.push(entry);
        }
        factory.targets.push(FlowTarget {
            flow: DualVar::Item(IdWithQuality::new("electronic-circuit", "normal")),
            amount: 30.,
            ..Default::default()
        });
        let status = SolveStatus::Solved {
            mechanics,
            cost: 0.,
            flows: vec![],
        };
        let extract_doc =
            |f: &FactoryDocument| extract(f, &status, &store, &meta, &GameState::default());
        let demand = extract_doc(&factory).unwrap();
        assert_eq!(demand.nodes.len(), 2);
        assert_eq!(demand.nodes[0].outputs, [("copper-cable".into(), 90.)]);
        assert_eq!(demand.nodes[0].machine_count, 18);
        assert_eq!(demand.nodes[1].inputs[0], ("copper-cable".into(), 90.));
        assert_eq!(
            demand.inputs,
            [("copper-plate".into(), 45.), ("iron-plate".into(), 30.)]
        );
        assert_eq!(demand.outputs, [("electronic-circuit".into(), 30.)]);
        factory.targets[0].amount += 1.;
        assert!(extract_doc(&factory).is_err());
        let mut cycle = demand.nodes;
        cycle[0].inputs = cycle[1].outputs.clone();
        assert!(arrange(cycle).is_err());
    }
}
