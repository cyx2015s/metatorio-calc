//! A renewable ingredient may be its own input and spoil into a unit.
//! Sharing one return network between several high-throughput columns
//! can strand eggs while their downstream machines run out of fuel.
use super::{BranchSpec, FactoryPlan, FluidPortRegistry, cold_start};
use metatorio_data::store::PrototypeStore;
use std::collections::BTreeMap;

pub(super) fn reserve(
    split_branches: &mut [BranchSpec],
    raw_dem: &BTreeMap<String, f64>,
    proto_meta: &FluidPortRegistry,
) {
    // Near-saturated fresh intermediates cannot replenish a spoiled batch
    // before a downstream burner runs dry. Only add capacity in networks
    // actually using a perishable item as their own input and product.
    if split_branches.iter().any(|b| {
        b.item_outputs.iter().any(|(k, _)| {
            proto_meta.spoil_result(k).is_some() && b.item_inputs.iter().any(|(i, _)| i == k)
        })
    }) {
        for b in split_branches {
            if b.item_outputs
                .iter()
                .any(|(k, _)| proto_meta.spoil_result(k).is_some() && raw_dem.contains_key(k))
                && !b.is_spoil_buffer
                && !b.is_direct_drop
                && b.beacon.is_none()
                && b.item_inputs.len() <= 4
            {
                b.machine_count = b
                    .machine_count
                    .max((b.exact_machines / 0.9 - 1e-9).ceil() as usize);
            }
        }
    }
}

pub(crate) fn refresh_seeds(plan: &mut FactoryPlan, store: &PrototypeStore) {
    for component in &mut plan.cold_start_loops {
        component.seeds.clear();
        cold_start::plan_seeds(component, &plan.branches, store);
    }
}
