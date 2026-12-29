//! Cargo columns shared by the universe LP, preview and delayed pricing.
//! Cache item and quality metadata separately. Their Cartesian product with
//! planets is traversed only for a negative shadow price of launch capacity.

mod routes;
use crate::{document::OrbitalTransportCosts, solve::rockets};
use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location, Transport};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
pub(crate) use routes::CargoRoutes;

#[derive(Clone, Copy)]
pub(crate) struct CargoItem {
    pub weight: f64,
    pub stack_size: u32,
    /// Smallest catalog lift that can take one unit. Site availability is
    /// determined by the model's suppliers, never by the cargo itself.
    pub debit: rockets::Debit,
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
    pub(crate) fn eligible(self, transport: Transport) -> bool {
        match transport {
            Transport::OrbitalDrop => true,
            Transport::RocketExport => self.weight > 0.0 && self.debit != rockets::Debit::Blocked,
        }
    }

    pub fn with_lifts(store: &PrototypeStore, name: &str, lifts: Option<&rockets::Lifts>) -> Self {
        let item = store
            .get(PrototypeGroup::Item, name)
            .and_then(|record| record.component::<metatorio_data::ItemComponent>());
        let weight = store
            .item_weight(name)
            .map(|w| w.weight)
            .unwrap_or(store.weight_constants().default_item_weight);
        Self {
            weight,
            debit: lifts.map_or(rockets::Debit::Public, |l| l.debit(weight)),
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
        route: Transport,
        planet: &Location,
        item: &IdWithQuality,
        quality_multiplier: f64,
        costs: &OrbitalTransportCosts,
    ) -> Result<(impl Iterator<Item = (LocatedDualVar, f64)>, f64), String> {
        // A detached shipment or the whole site pool has already passed cargo_site.
        debug_assert!(matches!(planet, Location::Planet(name) if !name.is_empty()));
        let (from, to, capacity, cost) = match route {
            Transport::RocketExport => {
                if !self.weight.is_finite() || self.weight <= 0.0 {
                    return Err(format!("火箭发运物品 {} 的重量必须大于 0", item.id));
                }
                // The model charges each gram once. The preview always
                // shows the gross physical debit on the public resource.
                let port = self.debit.port();
                (
                    planet.clone(),
                    Location::Space,
                    Some((LocatedDualVar::new(planet.clone(), port), -self.weight)),
                    self.export_cost(costs),
                )
            }
            Transport::OrbitalDrop => {
                let cost = self.drop_cost(&item.id, quality_multiplier, costs)?;
                (Location::Space, planet.clone(), None, cost)
            }
        };
        let input = (LocatedDualVar::new(from, DualVar::Item(item.clone())), -1.0);
        let output = (LocatedDualVar::new(to, DualVar::Item(item.clone())), 1.0);
        Ok((std::iter::once(input).chain(capacity).chain([output]), cost))
    }
}
