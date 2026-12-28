//! Physical demand before choosing lanes, machine groups or any coordinates.
//! Ports keep the full solved rate of the recipe, including its quality.

use std::collections::{BTreeMap, VecDeque};

#[cfg(test)]
use metatorio_core::GameState;
use metatorio_core::{DualVar, Flow, Mechanic};
#[cfg(test)]
use metatorio_data::store::PrototypeStore;
use metatorio_data::{RecipeComponent, store::PrototypeGroup, types::Product};
#[cfg(test)]
use metatorio_runtime::{document::FactoryDocument, solve::SolveStatus};

use crate::{
    FluidPortRegistry, ProductionDemand, catalog,
    extract::{BranchSpec, item_key, targets, temperatures::Temperatures},
};

type Ports = Vec<(String, f64)>;

#[derive(Debug, Clone)]
pub(super) struct Demand {
    pub profile_id: Option<metatorio_data::profile::ProfileId>,
    /// Producers precede consumers. No assumption about physical adjacency.
    pub nodes: Vec<Node>,
    /// Positive net production that was not requested, but must be drained.
    pub surplus: Ports,
    pub inputs: Ports,
    pub inferred_fuels: Ports,
    pub fluids: Ports,
    pub temperatures: BTreeMap<String, [i32; 2]>,
    pub outputs: Ports,
}

#[derive(Debug, Clone)]
pub(super) struct Node {
    pub activity: Option<metatorio_runtime::MechanicId>,
    pub recipe: String,
    pub recipe_quality: String,
    pub machine: String,
    pub machine_quality: String,
    pub is_furnace: bool,
    pub is_direct_drop: bool,
    pub catalyst_items: Vec<String>,
    pub footprint: (i32, i32),
    pub exact_machines: f64,
    pub machine_count: usize,
    pub machine_modules: Vec<(String, String)>,
    pub inputs: Ports,
    /// In recipe order, for fluidbox fallback when there is no explicit index.
    pub fluid_inputs: Ports,
    pub outputs: Ports,
}

impl Node {
    pub(super) fn has_return(&self) -> bool {
        self.inputs
            .iter()
            .any(|(input, _)| self.outputs.iter().any(|(output, _)| input == output))
    }

    pub(super) fn perishable(&self, meta: &FluidPortRegistry) -> bool {
        self.inputs
            .iter()
            .chain(&self.outputs)
            .any(|(item, _)| meta.spoil_ticks(item).is_some())
    }

    /// Compatibility with the existing export report, after layout selection.
    pub(super) fn branch(&self, index: usize) -> BranchSpec {
        BranchSpec {
            activity: self.activity,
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
            is_direct_drop: self.is_direct_drop,
            can_mirror: false,
            furnace_modes: vec![],
            beacon: None,
            catalyst_items: self.catalyst_items.clone(),
            fluid_inputs: self.fluid_inputs.clone(),
            fluid_outputs: vec![],
        }
    }
}

fn ports(
    flow: &Flow,
    factor: f64,
    temperatures: &mut Temperatures,
) -> Result<(Ports, Ports), String> {
    let mut items = Vec::new();
    let mut fluids = Vec::new();
    for (var, &rate) in flow {
        if rate == 0.0 {
            continue;
        }
        match var {
            DualVar::Electricity | DualVar::Pollution { .. } | DualVar::ItemFuel { .. } => continue,
            DualVar::Item(id) => {
                let amount = rate * factor;
                if !amount.is_finite() || amount <= 0.0 {
                    return Err(format!("物料 {} 速率无效", id.id));
                }
                items.push((item_key(id), amount));
            }
            DualVar::Fluid { name, temperature } if factor < 0. => {
                let amount = rate * factor;
                if !amount.is_finite() || amount <= 0. {
                    return Err(format!("流体 {name} 的输入速率无效"));
                }
                temperatures
                    .require(name, *temperature)
                    .map_err(|e| e.to_string())?;
                fluids.push((name.clone(), amount));
            }
            _ => return Err(format!("暂不支持非物品接口 {var:?}")),
        }
    }
    items.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok((items, fluids))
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
            // A producer must keep its own catalyst, but its next batch
            // does not introduce a separate predecessor in the DAG.
            if !node.outputs.iter().any(|(output, _)| output == key) {
                b.consumers.push(index);
            }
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

#[cfg(test)]
pub(super) fn extract(
    factory: &FactoryDocument,
    status: &SolveStatus,
    store: &PrototypeStore,
    meta: &FluidPortRegistry,
    game: &GameState,
) -> Result<Demand, String> {
    let demand =
        ProductionDemand::extract(factory, status, store, meta, game).map_err(|e| e.to_string())?;
    project(&demand)
}

/// Compact item layouts only handle a subset of the physical problem.
/// Other strategies still see the complete, unchanged obligations.
pub(super) fn project(active: &ProductionDemand<'_>) -> Result<Demand, String> {
    crate::extract::handoff::check_names(active).map_err(|e| e.to_string())?;
    let factory = active.factory;
    let store = active.store;
    let meta = active.registry;
    let flows = active.balances;
    let mut nodes = Vec::new();
    let mut fluids = BTreeMap::<String, f64>::new();
    let mut temperatures = Temperatures::default();
    for row in active.activities() {
        let sol = row.sol;
        if sol.amount >= usize::MAX as f64 {
            return Err("无效的设备数量".into());
        }
        let Mechanic::Recipe(rm) = row.mechanic else {
            return Err("存在非配方生产机制".into());
        };
        let machine = &rm.machine.id;
        let recipe = &rm.recipe.id;
        let Some(entity) = store.entity(machine) else {
            return Err(format!("找不到设备 {machine}"));
        };
        let direct = catalog::is_direct_drop_machine(store, machine);
        let catalysts = meta.recipe_catalysts(recipe).to_vec();
        if !matches!(entity.type_.as_str(), "assembling-machine" | "furnace")
            || (catalog::is_electric_entity(store, machine) != Some(true)
                && row.flows.len() <= 2
                && !matches!(rm.fuel, Some(metatorio_core::Fuel::Item { .. }))
                && !meta.fluid_powered(machine))
            || rm
                .module_config
                .placed_beacons(store, machine)
                .next()
                .is_some()
        {
            return Err(format!("暂不支持设备配置 {machine}"));
        }
        let proto = store
            .get(PrototypeGroup::Recipe, recipe)
            .and_then(|p| p.component::<RecipeComponent>())
            .ok_or_else(|| format!("找不到配方 {recipe}"))?;
        if !proto.results.iter().all(|p| matches!(p, Product::Item(_))) {
            return Err(format!("配方 {recipe} 含流体产物"));
        }
        let [ingredients, products, additional @ ..] = row.flows.as_slice() else {
            return Err(format!("缺少配方 {recipe} 的物理端口"));
        };
        let mut ingredients = std::borrow::Cow::Borrowed(ingredients);
        let mut products = std::borrow::Cow::Borrowed(products);
        // The allocator appends separate material flows. In particular
        // nutrients are both a recipe ingredient and biochamber fuel.
        for (key, &rate) in additional.iter().flatten() {
            let port = if rate < 0. {
                &mut ingredients
            } else {
                &mut products
            };
            *port.to_mut().entry(key.clone()).or_default() += rate;
        }
        let (inputs, fluid_inputs) = ports(&ingredients, -sol.amount, &mut temperatures)?;
        let (outputs, _) = ports(&products, sol.amount, &mut temperatures)?;
        if (inputs.is_empty() && fluid_inputs.is_empty()) || outputs.is_empty() {
            return Err(format!("配方 {recipe} 缺少物料端口"));
        }
        let (w, h) = catalog::entity_footprint_from_store(store, machine)
            .ok_or_else(|| format!("找不到设备尺寸 {machine}"))?;
        for (index, (name, rate)) in fluid_inputs.iter().enumerate() {
            if meta
                .input_port_for_recipe(machine, recipe, name, index)
                .is_none()
            {
                return Err(format!(
                    "设备 {machine} 找不到配方 {recipe} 的 {name} 输入口"
                ));
            }
            let total = fluids.entry(name.clone()).or_default();
            *total += rate;
            if !total.is_finite() {
                return Err(format!("流体 {name} 的汇总速率无效"));
            }
        }
        nodes.push(Node {
            activity: Some(sol.mechanic),
            recipe: recipe.clone(),
            recipe_quality: rm.recipe.quality.clone(),
            machine: machine.clone(),
            machine_quality: rm.machine.quality.clone(),
            is_furnace: entity.type_ == "furnace",
            is_direct_drop: direct,
            catalyst_items: catalysts,
            footprint: if direct { (h, w) } else { (w, h) },
            exact_machines: sol.amount,
            machine_count: (sol.amount - 1e-9).ceil().max(1.0) as usize,
            machine_modules: rm
                .module_config
                .placed_modules(store, machine)
                .iter()
                .map(|m| (m.id.clone(), m.quality.clone()))
                .collect(),
            inputs,
            fluid_inputs,
            outputs,
        });
    }
    if nodes.is_empty() {
        return Err("没有正在运行的配方".into());
    }
    let (nodes, balances) = arrange(nodes)?;
    let feedback = nodes.iter().any(Node::has_return);
    if !feedback
        && nodes.iter().any(|node| node.perishable(meta))
        && !matches!(nodes.as_slice(), [n] if !n.is_direct_drop && n.fluid_inputs.is_empty() && n.outputs.len() == 1)
    {
        return Err("易腐品需要专用物流".into());
    }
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
    let mut surplus = Vec::new();
    if !factory.targets.is_empty() || !factory.target_expressions.is_empty() {
        let expected =
            targets::exports(&active.goals, &mut temperatures).map_err(|e| e.to_string())?;
        if expected.iter().any(|(key, rate)| {
            balances
                .get(key)
                .is_none_or(|b| b.net() + 1e-7 * rate < *rate)
        }) {
            return Err("生产净流量不足以满足目标".into());
        }
        for (key, amount) in &outputs {
            let required = expected.iter().find(|(k, _)| k == key).map_or(0., |p| p.1);
            if amount - required > 1e-7 * amount {
                surplus.push((key.clone(), amount - required));
            }
        }
        if surplus.is_empty() {
            outputs = expected;
        }
    }
    let temperatures = temperatures
        .finish(factory, flows, &fluids)
        .map_err(|e| e.to_string())?;
    Ok(Demand {
        profile_id: store.profile_id(),
        nodes,
        surplus,
        inputs,
        inferred_fuels: active.inferred_fuels.clone(),
        fluids: fluids.into_iter().collect(),
        temperatures,
        outputs,
    })
}

#[cfg(test)]
pub(in crate::dense) mod tests {
    use super::*;
    use metatorio_core::{IdWithQuality, RecipeMechanic};
    use metatorio_runtime::{
        document::{ExternalInput, FlowTarget, MechanicEntry},
        solve::MechanicSolution,
    };

    pub(in crate::dense) static DATA: std::sync::LazyLock<(PrototypeStore, FluidPortRegistry)> =
        std::sync::LazyLock::new(|| {
            let dump = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/data-raw-dump.json");
            let raw = serde_json::from_slice(&std::fs::read(dump).unwrap()).unwrap();
            let store = PrototypeStore::load(&raw).unwrap();
            let meta = FluidPortRegistry::from_raw_dump(&raw);
            (store, meta)
        });

    pub(in crate::dense) fn scenario(
        machine: &str,
        recipes: &[(&str, f64)],
    ) -> (FactoryDocument, SolveStatus) {
        let mut factory = FactoryDocument::default();
        let mut mechanics = vec![];
        for &(recipe, count) in recipes {
            let mut entry = MechanicEntry::default();
            entry.id.0 = mechanics.len() as u64 + 1;
            entry.mechanic = Mechanic::Recipe(RecipeMechanic {
                machine: IdWithQuality::new(machine, "normal"),
                recipe: IdWithQuality::new(recipe, "normal"),
                ..Default::default()
            });
            mechanics.push(MechanicSolution {
                mechanic: entry.id,
                amount: count,
                cost: 0.,
                is_virtual: false,
                fuel_draws: None,
            });
            factory.mechanics.push(entry);
        }
        (
            factory,
            SolveStatus::Solved {
                mechanics,
                cost: 0.,
                flows: vec![],
            },
        )
    }

    #[test]
    fn fluid_inputs_preserve_port_order_and_merge_at_the_factory_boundary() {
        let (store, meta) = &*DATA;
        let (mut factory, status) =
            scenario("chemical-plant", &[("sulfur", 2.), ("plastic-bar", 1.5)]);
        let water = |temperature| DualVar::Fluid {
            name: "water".into(),
            temperature,
        };
        factory.external_inputs.push(ExternalInput {
            flow: water([20, 25]),
            ..Default::default()
        });
        let solve = |f: &FactoryDocument| extract(f, &status, store, meta, &GameState::default());
        let demand = solve(&factory).unwrap();
        let sulfur = &demand.nodes[0];
        assert!(sulfur.inputs.is_empty());
        assert_eq!(
            sulfur.fluid_inputs,
            [("water".into(), 60.), ("petroleum-gas".into(), 60.)]
        );
        assert_eq!(sulfur.branch(0).fluid_inputs, sulfur.fluid_inputs);
        assert_eq!(
            demand.fluids,
            [("petroleum-gas".into(), 90.), ("water".into(), 60.)]
        );
        assert_eq!(demand.inputs, [("coal".into(), 1.5)]);
        assert_eq!(demand.temperatures["water"], [20, 25]);
        factory.external_inputs[0].flow = water([150, 160]);
        assert!(solve(&factory).is_err());
    }

    #[test]
    fn fluid_products_still_need_another_layout_strategy() {
        let (store, meta) = &*DATA;
        let (factory, status) = scenario("chemical-plant", &[("sulfuric-acid", 1.)]);
        assert!(extract(&factory, &status, store, meta, &GameState::default()).is_err());
    }

    #[test]
    fn unsplit_chain_preserves_gross_flows_and_checks_target_balance() {
        let (store, meta) = &*DATA;
        // Deliberately solve out of order. 90 cables/s should not be split by
        // any assumptions about belt tiers or which face of a belt is used.
        let (mut factory, status) = scenario(
            "assembling-machine-3",
            &[("electronic-circuit", 12.), ("copper-cable", 18.)],
        );
        factory.targets.push(FlowTarget {
            flow: DualVar::Item(IdWithQuality::new("electronic-circuit", "normal")),
            amount: 30.,
            ..Default::default()
        });
        let extract_doc =
            |f: &FactoryDocument| extract(f, &status, store, meta, &GameState::default());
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
