//! A launch product consumes one complete rocket, including any unused lift.
//! This is a different operation from shipping cargo to another location.
use super::*;

struct Lift;
struct Slots;

/// Two silo models with the same whole capacity and unit can produce the
/// exact same launch batch. The grade is *before* dividing by rocket parts.
pub fn batch_port(weight: bool, capacity: f64) -> DualVar {
    if weight {
        DualVar::private::<Lift>(capacity.to_bits())
    } else {
        DualVar::private::<Slots>(capacity.to_bits())
    }
}

pub fn batch_capacity(flow: &DualVar) -> Option<(bool, f64)> {
    if let Some(bits) = flow.private_key::<Lift>() {
        Some((true, f64::from_bits(bits)))
    } else {
        flow.private_key::<Slots>()
            .map(|bits| (false, f64::from_bits(bits)))
    }
}

/// Capacity produced by one completed rocket, before dividing by parts.
pub fn launch_capacity(store: &PrototypeStore, silo: &RocketSiloComponent) -> f64 {
    if !silo.launch_to_space_platforms {
        return f64::from(
            silo.to_be_inserted_to_rocket_inventory_size
                .unwrap_or_default(),
        );
    }
    if silo.lift_weight > 0. {
        silo.lift_weight
    } else {
        store.weight_constants().default_rocket_lift_weight
    }
}

/// One physical launch of a single item kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaunchBatch {
    pub items: f64,
    pub capacity: f64,
    pub weight_mode: bool,
}

/// None when the item has no launch product or a rocket cannot carry it.
pub fn launch_batch(
    store: &PrototypeStore,
    item: &str,
    silo: &RocketSiloComponent,
) -> Option<LaunchBatch> {
    let prototype = store.item(item)?.component::<ItemComponent>()?;
    if prototype.rocket_launch_products.is_empty() {
        return None;
    }
    let capacity = launch_capacity(store, silo);
    if !capacity.is_finite() || capacity <= 0. {
        return None;
    }
    let items = if silo.launch_to_space_platforms {
        let weight = store
            .item_weight(item)
            .map_or(store.weight_constants().default_item_weight, |w| w.weight);
        (capacity / weight).floor()
    } else {
        capacity * f64::from(prototype.stack_size)
    };
    (items.is_finite() && items >= 1.).then_some(LaunchBatch {
        items,
        capacity,
        weight_mode: silo.launch_to_space_platforms,
    })
}

pub(super) fn resolve(ctx: &Context<'_>, row: &ItemLaunchMechanic) -> Option<LaunchBatch> {
    let store = ctx.prototype;
    if let Some(id) = row.launch.silo() {
        let silo = store.entity(id)?.component::<RocketSiloComponent>()?;
        return launch_batch(store, &row.item.id, silo);
    }

    // Only a manual, unspecified batch needs a default. Prefer a usable
    // local silo, but allow a hypothetical setup even without one. Maximize
    // utilization, then prefer more items per launch (equal physical yield
    // but lower launch count). A remaining tie gives identical coefficients.
    store
        .query::<RocketSiloComponent>()
        .filter(|(_, s)| s.launch_to_space_platforms == (row.launch == crate::LaunchChoice::Weight))
        .filter_map(|(r, s)| {
            let batch = launch_batch(store, &row.item.id, s)?;
            let rank = ctx
                .game
                .launch_silos
                .get(&r.name)
                .map_or((true, true), |site| {
                    (site.local.unwrap_or(true), site.unlocked)
                });
            Some((rank, batch))
        })
        .max_by(|(a, x), (b, y)| {
            a.cmp(b)
                .then_with(|| (x.items / x.capacity).total_cmp(&(y.items / y.capacity)))
                .then_with(|| x.items.total_cmp(&y.items))
        })
        .map(|(_, batch)| batch)
}
