//! Bind a homogeneous item parameter to typed endpoints. The catalog holds
//! one program, never the product of items, qualities and links. A scan of
//! reduced costs borrows the very same terms as physical expansion.
use crate::{
    DualVar, IdWithQuality, Location, Resource,
    dimensions::Dimensions,
    mechanic::MechanicComponents,
    process::{ItemRoute, RoutePort},
};
use metatorio_data::{
    ItemComponent, QualityComponent,
    ext::Spoilage,
    store::{PrototypeGroup, PrototypeStore},
};

/// Unit prices supplied by the application. Quantities belong to the
/// activity declaration and to the chosen prototype/quality.
#[derive(Clone, Copy, Default, Debug)]
pub struct HandlingPrices {
    pub kilograms: f64,
    pub stacks: f64,
    pub spoilage: f64,
}

/// Shared by every quality and every endpoint of one material.
#[derive(Clone, Copy, Debug)]
pub struct ItemProperties {
    pub weight: f64,
    stack_size: u32,
    spoilage: Option<Spoilage>,
}

pub fn quality_multiplier(store: &PrototypeStore, quality: &str) -> f64 {
    store
        .get(PrototypeGroup::Quality, quality)
        .and_then(|r| r.component::<QualityComponent>())
        .map_or(1., |q| q.spoil_ticks_multiplier())
}

impl ItemProperties {
    pub fn lookup(store: &PrototypeStore, name: &str) -> Option<Self> {
        let record = store.get(PrototypeGroup::Item, name)?;
        let item = record.component::<ItemComponent>()?;
        Some(Self {
            weight: store
                .item_weight(name)
                .map_or(store.weight_constants().default_item_weight, |w| w.weight),
            stack_size: item.stack_size,
            spoilage: item.spoilage(),
        })
    }

    /// Eligibility of an indivisible unit is checked before charging
    /// capacity for its (possibly fractional) steady-state throughput.
    pub fn check(self, route: &ItemRoute, name: &str) -> Result<(), String> {
        let rates = &route.charges;
        if (route.lift.is_some() || rates.kilograms > 0.)
            && (!self.weight.is_finite() || self.weight <= 0.)
        {
            return Err(format!("物品 {name} 的重量必须为有限正数"));
        }
        if route.lift.is_some() {
            let usage = self.weight * route.rate;
            if !usage.is_finite() || usage == 0. {
                return Err(format!("物品 {name} 消耗的总运力超出数值范围"));
            }
        }
        if rates.stacks > 0. && self.stack_size == 0 {
            return Err(format!("物品 {name} 缺少有效堆叠数量"));
        }
        Ok(())
    }

    #[inline]
    pub fn cost(
        self,
        route: &ItemRoute,
        name: &str,
        quality: f64,
        prices: HandlingPrices,
    ) -> Result<f64, String> {
        let rates = &route.charges;
        let mut cost = rates.fixed;
        if rates.kilograms > 0. {
            cost += rates.kilograms * (self.weight / 1000.) * prices.kilograms;
        }
        if rates.stacks > 0. {
            cost += rates.stacks * prices.stacks / f64::from(self.stack_size);
        }
        if rates.spoilage > 0.
            && let Some(spoil) = self.spoilage
        {
            let ticks = spoil
                .ticks(quality)
                .ok_or_else(|| format!("物品 {name} 的有效变质时间必须为有限正数"))?;
            cost += rates.spoilage * prices.spoilage / ticks;
        }
        let each = cost;
        cost *= route.rate;
        if !cost.is_finite() || cost < 0. || (each != 0. && cost == 0.) {
            return Err(format!("物品 {name} 的工作点费用无效"));
        }
        Ok(cost)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Terminal<'a> {
    pub location: &'a Location,
    pub dimensions: &'a Dimensions,
}

impl Terminal<'_> {
    pub fn resource(&self, flow: DualVar) -> Resource {
        Resource {
            location: Some(self.location.clone()),
            dimensions: self.dimensions.clone(),
            flow,
        }
    }
}

/// Only endpoint bindings and rates. The item key and cost need not be
/// materialized during an incidence or feasibility scan.
#[derive(Clone, Copy, Debug)]
pub struct Movement<'a> {
    pub input: Terminal<'a>,
    pub output: Terminal<'a>,
    pub lift: Option<Terminal<'a>>,
    pub rate: f64,
}

impl<'a> Movement<'a> {
    pub fn new(route: &'a ItemRoute, host: &'a Location, peer: &'a Location) -> Self {
        let bind = |p: &'a RoutePort| Terminal {
            location: p.end.select(host, peer),
            dimensions: &p.dimensions,
        };
        Self {
            input: bind(&route.input),
            output: bind(&route.output),
            lift: route.lift.as_ref().map(bind),
            rate: route.rate,
        }
    }

    /// The positive argument to capacity is the minimum batch size.
    /// The signed coefficient is the amount consumed by one activity.
    #[inline]
    pub fn terms<K>(
        self,
        product: ItemProperties,
        mut item: impl FnMut(Terminal<'a>) -> K,
        capacity: impl FnOnce(Terminal<'a>, f64) -> K,
    ) -> impl Iterator<Item = (K, f64)> {
        std::iter::once((item(self.input), -self.rate))
            .chain(
                self.lift
                    .map(|at| (capacity(at, product.weight), -product.weight * self.rate)),
            )
            .chain([(item(self.output), self.rate)])
    }
}

pub(super) struct BoundItem<'a> {
    item: &'a IdWithQuality,
    route: &'a ItemRoute,
    movement: Movement<'a>,
    product: ItemProperties,
    quality: f64,
}

impl BoundItem<'_> {
    pub(super) fn cost(&self, prices: HandlingPrices) -> Result<f64, String> {
        self.product
            .cost(self.route, &self.item.id, self.quality, prices)
    }

    pub(super) fn ports(
        &self,
        debit: impl FnOnce(f64) -> DualVar,
    ) -> impl Iterator<Item = (Resource, f64)> {
        self.movement.terms(
            self.product,
            |at| at.resource(DualVar::item(self.item.clone())),
            |at, min| at.resource(debit(min)),
        )
    }
}

pub(super) fn bind<'a>(
    store: &'a PrototypeStore,
    fields: MechanicComponents<'a>,
    site: Option<&'a Location>,
    route: &'a ItemRoute,
) -> Result<BoundItem<'a>, String> {
    let host = site.ok_or("该工作点需要明确的安装地点")?;
    let peer = fields.peer.ok_or("该工作点需要对端地点")?;
    let item = fields.item.ok_or("该工作点需要具体物品")?;
    for s in [host, peer] {
        if let Some(id) = s.custom_id() {
            if !crate::Processes::active(store).knows_site(id) {
                return Err(format!("未知物流地点 {s}"));
            }
        } else {
            crate::process::check_site(store, s)?;
        }
    }
    if !crate::process::quality(store, &item.quality) {
        return Err(format!("找不到物品品质 {}", item.quality));
    }
    let product =
        ItemProperties::lookup(store, &item.id).ok_or_else(|| format!("找不到物品 {}", item.id))?;
    product.check(route, &item.id)?;
    let quality = quality_multiplier(store, &item.quality);
    let movement = Movement::new(route, host, peer);
    Ok(BoundItem {
        item,
        route,
        movement,
        product,
        quality,
    })
}

pub fn validate_instance(
    store: &PrototypeStore,
    fields: MechanicComponents<'_>,
    site: Option<&Location>,
) -> Result<(), String> {
    let Some(key) = fields.process else {
        return super::installation(store, None, site).map(|_| ());
    };
    let mode = key.get(store)?;
    mode.check_instance(site, fields.machine, fields.item, fields.peer)?;
    if let Some(route) = mode.route() {
        bind(store, fields, site, route)?.cost(HandlingPrices::default())?;
    }
    Ok(())
}
