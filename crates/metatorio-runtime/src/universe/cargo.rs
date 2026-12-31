//! Cargo columns shared by the universe LP, preview and delayed pricing.
//! Cache item and quality metadata separately. Their Cartesian product with
//! planets is traversed only for a negative shadow price of launch capacity.

mod routes;
use crate::{document::OrbitalTransportCosts, solve::rockets};
use metatorio_core::{Location, Transport};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
pub(crate) use routes::CargoRoutes;
#[cfg(feature = "highs")]
pub(crate) use routes::{LinkId, Parcel};

#[derive(Clone, Copy)]
pub(crate) struct CargoItem {
    pub weight: f64,
    pub stack_size: u32,
    /// Smallest catalog lift that can take one unit. Site availability is
    /// determined by the model's suppliers, never by the cargo itself.
    pub debit: rockets::Debit,
    spoilage: Option<metatorio_data::ext::Spoilage>,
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
            spoilage: item.and_then(|item| item.spoilage()),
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
        if let Some(spoilage) = self.spoilage {
            let duration = spoilage
                .ticks(quality_multiplier)
                .ok_or_else(|| format!("轨道投送物品 {name} 的有效变质时间必须为有限正数"))?;
            cost += costs.orbital_drop_spoil_penalty / duration;
        }
        Ok(cost)
    }

    pub fn column<'a>(
        self,
        route: Transport,
        link: metatorio_core::OrbitalLink<&'a Location>,
        name: &str,
        quality_multiplier: f64,
        costs: &OrbitalTransportCosts,
    ) -> Result<Shipment<'a>, String> {
        debug_assert!(link.check().is_ok());
        let (from, to) = link.endpoints(route);
        let (lift, cost) = match route {
            Transport::RocketExport => {
                if !self.weight.is_finite() || self.weight <= 0.0 {
                    return Err(format!("火箭发运物品 {name} 的重量必须大于 0"));
                }
                (Some((self.debit, -self.weight)), self.export_cost(costs))
            }
            Transport::OrbitalDrop => (None, self.drop_cost(name, quality_multiplier, costs)?),
        };
        Ok(Shipment {
            from,
            to,
            lift,
            cost,
        })
    }
}

/// Keep the two material terms separate until each has its site. The
/// terminal charge, if any, belongs to the origin. Pricing reads the same
/// ordered terms without building owned material or location keys.
pub(crate) struct Shipment<'a> {
    from: &'a Location,
    to: &'a Location,
    lift: Option<(rockets::Debit, f64)>,
    pub cost: f64,
}

impl<'a> Shipment<'a> {
    pub fn terms<K>(
        &self,
        mut item: impl FnMut(&'a Location) -> K,
        lift: impl FnOnce(&'a Location, rockets::Debit) -> K,
    ) -> impl Iterator<Item = (K, f64)> {
        std::iter::once((item(self.from), -1.0))
            .chain(
                self.lift
                    .map(|(grade, amount)| (lift(self.from, grade), amount)),
            )
            .chain([(item(self.to), 1.0)])
    }
}
