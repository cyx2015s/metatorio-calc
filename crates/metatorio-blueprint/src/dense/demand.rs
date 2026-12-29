//! Physical demand before choosing lanes, machine groups or any coordinates.
//! Ports keep the full solved rate of the recipe, including its quality.

use std::collections::{BTreeMap, BTreeSet};

use metatorio_core::Temperature;
#[cfg(test)]
use metatorio_core::{DualVar, GameState, LocalActivity};
use metatorio_data::{
    CraftingMachineComponent, RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::{EnergySource, Product},
};
#[cfg(test)]
use metatorio_runtime::solve::{FactoryFrame, SolveStatus};

use crate::{FactoryPlan, FluidPortRegistry, catalog, extract::BranchSpec};

type Ports = Vec<(String, f64)>;

#[derive(Debug, Clone)]
pub(super) struct Demand {
    pub offsite: Vec<crate::BlueprintActivity>,
    pub notes: Vec<String>,
    pub profile_id: Option<metatorio_data::profile::ProfileId>,
    /// Producers precede consumers. No assumption about physical adjacency.
    pub nodes: Vec<Node>,
    /// Positive net production that was not requested, but must be drained.
    pub surplus: Ports,
    pub inputs: Ports,
    pub inferred_fuels: Ports,
    pub fluids: Ports,
    pub temperatures: BTreeMap<String, [Temperature; 2]>,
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

/// Extraction already ordered producers before their consumers wherever
/// possible. A feedback edge between different recipes needs the loop router.
/// A catalyst returning to its own receiver has no separate predecessor.
fn check_order(nodes: &[Node]) -> Result<(), String> {
    let mut required = BTreeSet::new();
    for node in nodes {
        if node.outputs.iter().any(|(k, _)| required.contains(k)) {
            return Err("配方依赖含物料循环".into());
        }
        for (k, _) in &node.inputs {
            if !node.outputs.iter().any(|(out, _)| k == out) {
                required.insert(k);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn extract(
    factory: &FactoryFrame,
    status: &SolveStatus,
    store: &PrototypeStore,
    meta: &FluidPortRegistry,
    game: &GameState,
) -> Result<Demand, String> {
    let data =
        crate::extract::unsplit_plan(factory, status, store, meta, game, &Default::default())
            .map_err(|e| e.to_string())?;
    project(&data.plan, store, meta)
}

/// Adapt the *same* material boundary to the acyclic item packers. Their
/// open output belts cannot implement the pipe or dedicated handoffs of
/// the general router. Never turn factory-wide goals back into site goals.
pub(super) fn project(
    plan: &FactoryPlan,
    store: &PrototypeStore,
    meta: &FluidPortRegistry,
) -> Result<Demand, String> {
    if !plan.terrain_demand_items.is_empty()
        || !plan.terrain_demand_fluids.is_empty()
        || !plan.overflow_fluids.is_empty()
        || plan
            .target_outputs
            .iter()
            .any(|(k, _)| k.starts_with("fluid:"))
        || plan.overflow_items.iter().any(|(_, r)| *r == 0.)
    {
        return Err("配方组需要专用交付口或溢流口".into());
    }
    let mut nodes = Vec::with_capacity(plan.branches.len());
    for b in &plan.branches {
        let machine = &b.machine;
        let recipe = &b.recipe;
        let Some(entity) = store.entity(machine) else {
            return Err(format!("找不到设备 {machine}"));
        };
        if !matches!(entity.type_.as_str(), "assembling-machine" | "furnace")
            || b.beacon.is_some()
            || !b.furnace_modes.is_empty()
            || !(entity
                .component::<CraftingMachineComponent>()
                .is_some_and(|m| {
                    matches!(
                        m.energy_source,
                        EnergySource::Electric(_) | EnergySource::Burner(_)
                    )
                })
                || meta.fluid_powered(machine))
        {
            return Err(format!("暂不支持设备配置 {machine}"));
        }
        if catalog::entity_footprint_from_store(store, machine).is_none() {
            return Err(format!("找不到设备尺寸 {machine}"));
        }
        let proto = store
            .get(PrototypeGroup::Recipe, recipe)
            .and_then(|p| p.component::<RecipeComponent>())
            .ok_or_else(|| format!("找不到配方 {recipe}"))?;
        if !b.fluid_outputs.is_empty()
            || !proto.results.iter().all(|p| matches!(p, Product::Item(_)))
        {
            return Err(format!("配方 {recipe} 含流体产物"));
        }
        if (b.item_inputs.is_empty() && b.fluid_inputs.is_empty()) || b.item_outputs.is_empty() {
            return Err(format!("配方 {recipe} 缺少物料端口"));
        }
        for (index, (name, _)) in b.fluid_inputs.iter().enumerate() {
            if meta
                .input_port_for_recipe(machine, recipe, name, index)
                .is_none()
            {
                return Err(format!(
                    "设备 {machine} 找不到配方 {recipe} 的 {name} 输入口"
                ));
            }
        }
        let mut outputs = b.item_outputs.clone();
        outputs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        nodes.push(Node {
            activity: b.activity,
            recipe: recipe.clone(),
            recipe_quality: b.recipe_quality.clone(),
            machine: machine.clone(),
            machine_quality: b.machine_quality.clone(),
            is_furnace: entity.type_ == "furnace",
            is_direct_drop: b.is_direct_drop,
            catalyst_items: b.catalyst_items.clone(),
            footprint: b.footprint,
            exact_machines: b.exact_machines,
            machine_count: b.machine_count,
            machine_modules: b.machine_modules.clone(),
            inputs: b.item_inputs.clone(),
            fluid_inputs: b.fluid_inputs.clone(),
            outputs,
        });
    }
    check_order(&nodes)?;
    if !nodes.iter().any(Node::has_return)
        && nodes.iter().any(|node| node.perishable(meta))
        && !matches!(nodes.as_slice(), [n] if !n.is_direct_drop && n.fluid_inputs.is_empty() && n.outputs.len() == 1)
    {
        return Err("易腐品需要专用物流".into());
    }
    let mut outputs = plan.target_outputs.clone();
    for (item, rate) in &plan.overflow_items {
        if let Some((_, total)) = outputs.iter_mut().find(|(k, _)| k == item) {
            *total += rate;
        } else {
            outputs.push((item.clone(), *rate));
        }
    }
    Ok(Demand {
        offsite: plan.offsite.clone(),
        notes: plan.unverified_production.clone(),
        profile_id: plan.profile_id,
        nodes,
        surplus: plan.overflow_items.clone(),
        inputs: plan.external_items.clone(),
        inferred_fuels: plan.inferred_fuels.clone(),
        fluids: plan.external_fluids.clone(),
        temperatures: plan.fluid_temperatures.clone(),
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
    ) -> (FactoryFrame, SolveStatus) {
        let mut factory = FactoryFrame::default();
        let mut mechanics = vec![];
        for &(recipe, count) in recipes {
            let mut entry = MechanicEntry::default();
            entry.id.0 = mechanics.len() as u64 + 1;
            entry.mechanic = LocalActivity::recipe(RecipeMechanic {
                machine: IdWithQuality::new(machine, "normal"),
                recipe: IdWithQuality::new(recipe, "normal"),
                ..Default::default()
            });
            mechanics.push(MechanicSolution {
                mechanic: entry.id,
                amount: count,
                cost: 0.,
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
            flow: water([20, 25].map(Temperature::from)),
            ..Default::default()
        });
        let solve = |f: &FactoryFrame| extract(f, &status, store, meta, &GameState::default());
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
        assert_eq!(
            demand.temperatures["water"],
            [20, 25].map(Temperature::from)
        );
        factory.external_inputs[0].flow = water([150, 160].map(Temperature::from));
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
            |f: &FactoryFrame| extract(f, &status, store, meta, &GameState::default());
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
        assert!(check_order(&cycle).is_err());
    }
}
