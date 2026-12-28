//! Cargo columns shared by the universe LP, preview and delayed pricing.
//! Cache item and quality metadata separately. Their Cartesian product with
//! planets is traversed only for a negative shadow price of launch capacity.

mod routes;
use crate::{document::OrbitalTransportCosts, solve::rockets};
use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
pub(crate) use routes::CargoRoutes;

#[derive(Clone, Copy)]
pub(crate) enum Route {
    Drop,
    Export,
}

#[derive(Clone, Copy)]
pub(crate) struct CargoItem {
    pub weight: f64,
    pub stack_size: u32,
    /// Smallest catalog lift that can take one unit. Site availability is
    /// determined by the model's suppliers, never by the cargo itself.
    pub freight_class: Option<f64>,
    spoil_ticks: Option<u32>,
}

pub(crate) fn spoil_multiplier(store: &PrototypeStore, quality: &str) -> f64 {
    store
        .get(PrototypeGroup::Quality, quality)
        .and_then(|record| record.component::<metatorio_data::QualityComponent>())
        .map(|quality| quality.spoil_ticks_multiplier())
        .unwrap_or(1.0)
}

impl CargoItem {
    pub fn with_lifts(store: &PrototypeStore, name: &str, lifts: &[f64]) -> Self {
        let item = store
            .get(PrototypeGroup::Item, name)
            .and_then(|record| record.component::<metatorio_data::ItemComponent>());
        let weight = store
            .item_weight(name)
            .map(|w| w.weight)
            .unwrap_or(store.weight_constants().default_item_weight);
        Self {
            weight,
            freight_class: lifts
                .get(lifts.partition_point(|&lift| lift < weight))
                .copied(),
            stack_size: item.map_or(0, |item| item.stack_size),
            spoil_ticks: item
                .and_then(|item| item.spoil_ticks)
                .filter(|&ticks| ticks > 0),
        }
    }

    pub fn export_cost(self, costs: &OrbitalTransportCosts) -> f64 {
        self.weight / 1000.0 * costs.rocket_export_per_kg
    }

    pub fn drop_cost(
        self,
        name: &str,
        quality_multiplier: f64,
        costs: &OrbitalTransportCosts,
    ) -> Result<f64, String> {
        if self.stack_size == 0 {
            return Err(format!("轨道投送物品 {name} 缺少有效堆叠数量"));
        }
        let mut cost = costs.orbital_drop_per_stack / f64::from(self.stack_size);
        if let Some(ticks) = self.spoil_ticks {
            let duration = f64::from(ticks) * quality_multiplier;
            if !duration.is_finite() || duration <= 0.0 {
                return Err(format!("轨道投送物品 {name} 的有效变质时间必须为有限正数"));
            }
            cost += costs.orbital_drop_spoil_penalty / duration;
        }
        Ok(cost)
    }

    pub fn column(
        self,
        route: Route,
        planet: &Location,
        item: &IdWithQuality,
        quality_multiplier: f64,
        costs: &OrbitalTransportCosts,
    ) -> Result<(impl Iterator<Item = (LocatedDualVar, f64)>, f64), String> {
        let (from, to, capacity, cost) = match route {
            Route::Export => {
                if !matches!(planet, Location::Planet(_)) {
                    return Err("火箭发运的起点必须是星球".into());
                }
                if self.weight <= 0.0 {
                    return Err(format!("火箭发运物品 {} 的重量必须大于 0", item.id));
                }
                // Oversize cargo still consumes public weight. It cannot
                // draw on a private class and thus needs external capacity.
                // Charge eligible cargo once. The transfer into the freight
                // chain accounts for exactly the same weight on the public
                // balance. This keeps both the LP and reduced costs sparse.
                let port = self
                    .freight_class
                    .map_or(DualVar::RocketWeightCapacity, rockets::freight);
                (
                    planet.clone(),
                    Location::Space,
                    Some((LocatedDualVar::new(planet.clone(), port), -self.weight)),
                    self.export_cost(costs),
                )
            }
            Route::Drop => {
                if !matches!(planet, Location::Planet(_)) {
                    return Err("轨道投送的终点必须是星球".into());
                }
                let cost = self.drop_cost(&item.id, quality_multiplier, costs)?;
                (Location::Space, planet.clone(), None, cost)
            }
        };
        let input = (LocatedDualVar::new(from, DualVar::Item(item.clone())), -1.0);
        let output = (LocatedDualVar::new(to, DualVar::Item(item.clone())), 1.0);
        Ok((std::iter::once(input).chain(capacity).chain([output]), cost))
    }
}
