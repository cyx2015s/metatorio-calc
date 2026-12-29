//! Physical projections of the same Factorio catalog used for production.
//! A catalog supplies machine and recipe facts. A factory applies its own
//! available equipment and speed policy to a cheap copy of the projection.

use std::collections::HashMap;
use std::sync::Arc;

use metatorio_data::{
    AssemblingMachineComponent, CraftingMachineComponent, EntityComponent, FurnaceComponent,
    InserterComponent, ItemComponent, PrototypeBaseComponent, RecipeComponent,
    TransportBeltComponent, TransportBeltConnectableComponent,
    profile::ProfileId,
    store::{
        Projection, PrototypeRecord, PrototypeStore,
        placement::{
            Combinator, ConnectionType, FlowDirection, LayoutConstants, PipeConnection,
            PlacementFlags, RobotBase,
        },
    },
    types::{EnergySource, Ingredient, ItemProduct, Product},
};
use serde::{Deserialize, Serialize};

use crate::schema::Direction;

mod assignment;
mod direct;
pub use direct::DeviceBox;
mod energy;
mod index;
pub(crate) mod pipes;
mod profile;
mod reclamation;
pub use reclamation::ReclamationWork;
mod sorting;
pub(crate) mod transfer;
use assignment::{MachinePorts, RecipeFluids};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FluidPortKind {
    Input,
    Output,
    InputOutput,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FluidPortDef {
    pub kind: FluidPortKind,
    /// Relative position from entity center in unrotated (North) orientation.
    pub position: (f64, f64),
    /// Outward pipe direction in unrotated (North) orientation.
    pub direction: Direction,
}

// Geometry is shared by recipe and energy interfaces. A face that
// cannot be represented here must never claim a different box's ordinal.
fn connection(conn: &PipeConnection, kind: FluidPortKind) -> Result<FluidPortDef, &'static str> {
    if conn.kind != ConnectionType::Normal
        || conn.has_alternative
        || conn.max_underground_distance.is_some_and(|n| n != 0)
    {
        return Err("暂不支持地下、替代或链接式流体管口");
    }
    if !conn.default_category {
        return Err("流体管口需要专用类别的管道");
    }
    use FluidPortKind::{Input, Output};
    let kind = match conn.flow {
        FlowDirection::Both => kind,
        FlowDirection::Input if kind != Output => Input,
        FlowDirection::Output if kind != Input => Output,
        _ => return Err("管口的流向不符"),
    };
    let direction = conn
        .direction
        .and_then(Direction::from_u8)
        .ok_or("流体管口缺少有效的正交方向")?;
    let coord = if let Some(p) = conn.position {
        p
    } else {
        let positions = conn.positions.as_ref().ok_or("流体管口缺少位置")?;
        let p = positions[0].ok_or("流体管口缺少位置")?;
        for (i, dir) in [
            Direction::North,
            Direction::East,
            Direction::South,
            Direction::West,
        ]
        .into_iter()
        .enumerate()
        {
            if positions[i] != Some(rotate_offset(p, dir)) {
                return Err("暂不支持随朝向独立移动的流体管口");
            }
        }
        p
    };
    Ok(FluidPortDef {
        kind,
        position: coord,
        direction,
    })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RecipeOutputStats {
    /// Expected solid item outputs per single craft.
    pub mean_per_craft: f64,
    /// Variance of total solid item outputs per single craft.
    pub var_per_craft: f64,
}

#[derive(Debug, Clone)]
struct InserterSpec {
    reach: i32,
    rotation: f64,
    extension: f64,
    bulk: bool,
    use_tech: bool,
    bonus: u32,
    max_stack: u32,
    filters: usize,
    waits: bool,
}

impl InserterSpec {
    fn hand(&self, tech: crate::TechBonuses, limit: Option<u32>) -> u32 {
        let capacity = tech.hand(self.bonus, self.bulk, self.use_tech);
        limit
            .filter(|&n| n > 0)
            .map_or(capacity, |n| capacity.min(n))
    }
}

/// Facts to check pickup tiles and power on imports with no FactoryPlan.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CraftingEntity {
    pub size: Option<(i32, i32)>,
    pub electric: Option<bool>,
    pub wire_reach: Option<f64>,
    is_furnace: bool,
    /// Offset from the machine centre in the prototype's north orientation.
    result_offset: Option<(f64, f64)>,
}

pub(crate) use metatorio_runtime::beacon_strategy::layout_footprint as footprint;

fn flags(r: PrototypeRecord<'_>) -> PlacementFlags {
    r.component::<PlacementFlags>().copied().unwrap_or_default()
}

pub(crate) fn visible(r: PrototypeRecord<'_>) -> bool {
    !r.component::<PrototypeBaseComponent>()
        .is_some_and(|p| p.hidden)
        && !flags(r).not_blueprintable
}

fn wire_reach(r: PrototypeRecord<'_>, distance: f64) -> Option<f64> {
    (flags(r).circuit_connector && distance.is_finite() && distance > 0.).then_some(distance)
}

fn combinator(
    store: &PrototypeStore,
    name: &str,
    size: (i32, i32),
    reach: f64,
    electric: bool,
) -> bool {
    store.entity(name).is_some_and(|r| {
        r.type_ == name
            && visible(r)
            && footprint(r) == Some(size)
            && r.component::<Combinator>()
                .is_some_and(|c| (!electric || c.electric) && c.circuit_wire_max_distance >= reach)
    })
}

fn construction_bases(store: &PrototypeStore) -> Vec<crate::RoboportSpec> {
    let mut bases = Vec::new();
    for (r, p) in store.query::<RobotBase>() {
        let radius = p.construction_radius;
        let connection = p.connection_distance;
        if !visible(r)
            || !p.electric
            || p.robot_slots == 0
            || !radius.is_finite()
            || radius <= 0.
            || !connection.is_finite()
            || connection < 0.
        {
            continue;
        }
        let Some(size) = footprint(r) else { continue };
        bases.push(crate::RoboportSpec {
            name: r.name.clone(),
            footprint: size,
            construction_radius: radius,
            connection_distance: connection,
        });
    }
    bases.sort_by(|a, b| {
        b.construction_radius
            .total_cmp(&a.construction_radius)
            .then_with(|| (a.footprint.0 * a.footprint.1).cmp(&(b.footprint.0 * b.footprint.1)))
            .then_with(|| b.connection_distance.total_cmp(&a.connection_distance))
            .then_with(|| a.name.cmp(&b.name))
    });
    bases
}

#[test]
fn construction_sites_ignore_helpers_and_relay_only_chargers() {
    let mut stations = serde_json::json!({});
    let base = serde_json::json!({
        "energy_source":{"type":"electric"}, "construction_radius":28.5,
        "logistics_radius":9, "robot_slots_count":3,
        "collision_box":{"left_top":{"x":-1.2,"y":-1.9},"right_bottom":{"x":1.2,"y":1.9}}
    });
    stations["mod-base"] = base.clone();
    for (key, property, val) in [
        ("signal", "construction_radius", serde_json::json!(0)),
        ("hidden", "hidden", serde_json::json!(true)),
        (
            "companion",
            "flags",
            serde_json::json!(["not-blueprintable"]),
        ),
        ("charger", "robot_slots_count", serde_json::json!(0)),
    ] {
        stations[key] = base.clone();
        stations[key][property] = val;
    }
    let bases = construction_bases(
        &PrototypeStore::load(&serde_json::json!({"roboport":stations})).unwrap(),
    );
    assert_eq!(bases.len(), 1);
    assert_eq!(bases[0].name, "mod-base");
    assert_eq!(bases[0].footprint, (3, 4));
    assert_eq!(bases[0].connection_distance, 9.);
}

// Unfiltered per-catalog facts shared by all factory and speed views.
#[derive(Debug, Clone, Default)]
struct PhysicalTables {
    direct: HashMap<String, Vec<DeviceBox>>,
    crafting: HashMap<String, CraftingEntity>,
    ports: HashMap<String, MachinePorts>,
    // Energy boxes are physically connected, but never take a recipe's
    // fluidbox_index or participate in automatic ingredient assignment.
    energy: HashMap<String, energy::Interface>,
    recipe_stats: HashMap<String, RecipeOutputStats>,
    variable_results: HashMap<String, HashMap<String, RecipeOutputStats>>,
    recipe_catalysts: HashMap<String, Vec<String>>,
    recipe_fluid_catalysts: HashMap<String, Vec<String>>,
    recipe_fluids: HashMap<String, RecipeFluids>,
}

#[derive(Debug, Clone, Default)]
pub struct FluidPortRegistry {
    physical: Arc<PhysicalTables>,
    // Some control-stage mods disable a machine even when its ordinary
    // prototype profile would merely reduce the transmitted effect.
    receiver_limit: Option<usize>,
    pub(crate) roboports: Vec<crate::RoboportSpec>,
    inserter_scale: Option<f64>,
    inserters: std::collections::BTreeMap<String, InserterSpec>,
    // The router picks one family. Imports and edited layouts can combine
    // several compatible tiers, each with its own limits.
    pub(crate) piping: Arc<pipes::Piping>,
    pub(crate) pipes: crate::PipeFamily,
    // Only outward views hold the sealed ECS catalog. Its own projection
    // must never acquire a strong reference back to the originating store.
    pub(crate) catalog: Option<PrototypeStore>,
    channels: Option<Arc<profile::channels::ChannelLayout>>,
    invalid: Option<String>,
    cleanup_chest: bool,
    sorting: sorting::Sorting,
    pub(crate) transfer: transfer::Catalog,
    reclamation: reclamation::Catalog,
    /// Nominal one-sided, unstacked throughput of circuit-compatible belts.
    pub(crate) clock_lane_rates: HashMap<String, f64>,
    pub(crate) pulse_counter: bool,
}

// Each shared interval tests the same uniform random draw. Intersecting
// intervals can covary. The extra item is a separate Bernoulli trial even
// when the main roll fails, as in ItemProduct::normalized_output.
fn output_distribution<'a>(
    results: impl IntoIterator<Item = &'a ItemProduct>,
) -> RecipeOutputStats {
    let mut mean = 0.0;
    let mut variance = 0.0;
    let mut shared: Vec<(f64, f64, f64)> = Vec::new();
    for result in results {
        let (amount, spread) = if let Some(n) = result.amount {
            (f64::from(n), 0.0)
        } else {
            let low = f64::from(result.amount_min.unwrap_or_default());
            let high = f64::from(result.amount_max.unwrap_or_default()).max(low);
            let width = high - low + 1.0;
            ((low + high) * 0.5, (width * width - 1.0) / 12.0)
        };
        let extra = result.extra_count_fraction.clamp(0.0, 1.0);
        let p = result
            .probability_info
            .independent_probability
            .clamp(0.0, 1.0);
        let interval = &result.probability_info.shared_probability;
        let lo = interval.min.clamp(0.0, 1.0);
        let hi = interval.max.clamp(lo, 1.0);
        let q = hi - lo;
        let weight = p * amount;
        let expected = q * weight;
        mean += expected + extra;
        variance +=
            q * p * (spread + amount * amount) - expected * expected + extra * (1.0 - extra);
        if q < 1.0 {
            for &(a, b, w) in &shared {
                let overlap = (hi.min(b) - lo.max(a)).max(0.0);
                variance += 2.0 * weight * w * (overlap - q * (b - a));
            }
            shared.push((lo, hi, weight));
        }
    }
    RecipeOutputStats {
        mean_per_craft: mean,
        var_per_craft: variance.max(0.0),
    }
}

impl FluidPortRegistry {
    /// Import a standalone dump for tools without an existing catalog.
    /// Invalid imports expose no routable faces and fail check_profile.
    pub fn from_raw_dump(dump: &serde_json::Value) -> Self {
        match PrototypeStore::load(dump) {
            Ok(store) => Self::for_store(&store),
            Err(e) => Self {
                invalid: Some(e.to_string()),
                ..Self::default()
            },
        }
    }

    /// Share one immutable derived index per catalog. Callers apply surface,
    /// research and equipment restrictions only to this private view.
    pub fn for_store(store: &PrototypeStore) -> Self {
        let mut ports = store.projection::<index::Index>().0.clone();
        ports.catalog = Some(store.clone());
        ports
    }

    /// Reject an invalid projection or a mismatch with the store used for the solve.
    pub fn check_profile(
        &self,
        store: Option<&metatorio_data::store::PrototypeStore>,
    ) -> Result<Option<ProfileId>, String> {
        if let Some(message) = &self.invalid {
            return Err(message.clone());
        }
        let id = self.catalog.as_ref().and_then(|s| s.profile_id());
        if store.is_some_and(|s| s.profile_id() != id) {
            return Err("蓝图设备数据与生产原型的规则档不同，请从同一份游戏数据重新加载。".into());
        }
        if let (Some(data), Some(solve)) = (self.catalog.as_deref(), store)
            && let (Some(a), Some(b)) = (
                metatorio_data::dump::source_id(data),
                metatorio_data::dump::source_id(solve),
            )
            && a != b
        {
            return Err("蓝图设备数据与生产原型来自不同目录，请从同一份游戏数据重新加载。".into());
        }
        Ok(id)
    }

    pub(crate) fn crafting_entity(&self, name: &str) -> Option<CraftingEntity> {
        self.physical.crafting.get(name).copied()
    }

    /// A result chute describes unloading. The prototype category determines
    /// the module inventory and whether the machine selects its own recipe.
    pub(crate) fn receiver_limit(&self) -> Option<usize> {
        self.receiver_limit
    }

    pub(crate) fn is_furnace(&self, name: &str) -> Option<bool> {
        self.physical
            .crafting
            .get(name)
            .map(|entity| entity.is_furnace)
    }

    pub(crate) fn inserter_reach(&self, name: &str) -> Option<i32> {
        self.inserters.get(name).map(|arm| arm.reach)
    }

    /// Restrict the selection to entities reachable in the exporting project.
    pub fn retain_available_inserters(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
    ) {
        self.restrict_logistics(store, access, false);
    }

    /// A manual belt or arm selection never implicitly selects another
    /// production recipe, quality tier or storage entity.
    pub fn restrict_logistics(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
        manual_equipment: bool,
    ) {
        let placeable = crate::catalog::placeable_entities(store, Some(access));
        self.restrict_placements(store, access, manual_equipment, &placeable);
    }

    pub(crate) fn restrict_placements(
        &mut self,
        store: &metatorio_data::store::PrototypeStore,
        access: &metatorio_core::accessibility::Accessibility,
        manual_equipment: bool,
        placeable: &std::collections::HashSet<&str>,
    ) {
        use metatorio_core::accessibility::Accessible;
        // Some mod entities have only a placement item in the typed store.
        let available = |name: &str| {
            placeable.contains(name)
                && (store.entity(name).is_none()
                    || access.is_accessible(&Accessible::Entity(name.to_owned())))
        };
        self.transfer
            .restrict(available, |node| access.is_accessible(&node));
        // A standby furnace must be able to run every downstream recipe,
        // even with manual equipment or a dump that omits inserters.
        self.reclamation
            .restrict(|name| access.is_accessible(&Accessible::Recipe(name.to_owned())));
        if !manual_equipment {
            self.sorting.restrict(available);
            self.pulse_counter &= ["constant-combinator", "decider-combinator"]
                .into_iter()
                .all(available);
            Arc::make_mut(&mut self.piping).restrict(available);
            self.pipes = self.pipe_family(|_| true);
            self.cleanup_chest &= available("steel-chest");
            self.clock_lane_rates.retain(|name, _| available(name));
            if !available("arithmetic-combinator") {
                self.clock_lane_rates.clear();
            }
            self.inserters.retain(|name, _| available(name));
        }
    }

    fn item(&self, key: &str) -> Option<&ItemComponent> {
        self.catalog
            .as_ref()?
            .item(crate::extract::item_parts(key).0)?
            .component()
    }

    pub(crate) fn hand_limit_for_item(&self, item: &str, requested: Option<u32>) -> Option<u32> {
        let requested = requested.filter(|&n| n > 0);
        match self.item(item).map(|i| i.stack_size).filter(|&n| n > 0) {
            Some(size) => Some(requested.unwrap_or(size).min(size)),
            None => requested,
        }
    }

    /// Generation and verification share the same view. Entering the
    /// verifier a second time must not multiply the speed again.
    pub(crate) fn at_inserter_speed(&self, scale: f64) -> std::borrow::Cow<'_, Self> {
        let old = self.inserter_scale.unwrap_or(1.);
        if old == scale || self.inserters.is_empty() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut scaled = self.clone();
        for arm in scaled.inserters.values_mut() {
            arm.rotation *= scale / old;
            arm.extension *= scale / old;
        }
        scaled.inserter_scale = Some(scale);
        std::borrow::Cow::Owned(scaled)
    }

    pub(crate) fn inserter_options(
        &self,
        tech: crate::TechBonuses,
        available: &impl Fn(&str) -> bool,
    ) -> Vec<crate::InserterSpec> {
        let scale = self.inserter_scale.unwrap_or(1.);
        let mut out: Vec<_> = self
            .inserters
            .iter()
            .filter(|(name, _)| available(name))
            .map(|(name, arm)| {
                let hand_capacity = arm.hand(tech, None);
                let rotation_speed = arm.rotation / scale;
                let extension_speed = arm.extension / scale;
                crate::InserterSpec {
                    name: name.clone(),
                    reach: arm.reach,
                    bulk: arm.bulk,
                    max_belt_stack_size: arm.max_stack.min(tech.max_belt_stack_size()).max(1),
                    hand_capacity,
                    rotation_speed,
                    extension_speed,
                    estimated_items_per_sec: crate::catalog::arm_throughput(
                        rotation_speed,
                        extension_speed,
                        hand_capacity,
                    ),
                }
            })
            .collect();
        out.sort_by(|a, b| {
            a.reach
                .cmp(&b.reach)
                .then_with(|| {
                    a.estimated_items_per_sec
                        .total_cmp(&b.estimated_items_per_sec)
                })
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }
    pub(crate) fn hand_capacity(&self, name: &str, tech: crate::TechBonuses) -> Option<u32> {
        self.inserters.get(name).map(|arm| arm.hand(tech, None))
    }

    pub(crate) fn arm_rate(&self, name: &str, tech: crate::TechBonuses) -> f64 {
        self.arm_rate_with_limit(name, tech, None)
    }

    pub(crate) fn arm_rate_with_limit(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
    ) -> f64 {
        self.inserters.get(name).map_or(0., |arm| {
            crate::catalog::arm_throughput(arm.rotation, arm.extension, arm.hand(tech, limit))
        })
    }

    /// A single, direct inventory-to-inventory transfer. The caller must
    /// prove both endpoints and bound the hand by the item's stack size.
    pub(crate) fn direct_arm_rate(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
    ) -> f64 {
        self.inserters.get(name).map_or(0., |arm| {
            60. * f64::from(arm.hand(tech, limit))
                / crate::catalog::swing_ticks(arm.rotation, arm.extension)
        })
    }

    /// Time to fill a hand from one moving lane, at the actual belt
    /// pitch. Useful when choosing the end of a busy pickup run. On a
    /// blocked belt the hand can catch several items sooner, so this is
    /// a layout preference, not a hard throughput bound.
    pub(crate) fn moving_lane_rate(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
        belt_rate: f64,
    ) -> Option<f64> {
        let arm = self.inserters.get(name)?;
        let hand = arm.hand(tech, limit);
        let swing = 60. / crate::catalog::arm_throughput(arm.rotation, arm.extension, 1);
        let pitch = (120. / belt_rate.max(1e-6)).max(1.5);
        Some(60. * f64::from(hand) / (swing + pitch * f64::from(hand.saturating_sub(1))))
    }

    /// With a full stack on every position a hand follows stack positions,
    /// not individual items. Use the physical one-lane spacing to budget
    /// the extra time, even on a blocked belt. Restrict this estimate to
    /// short stacking arms that can themselves form complete stacks.
    pub(crate) fn stacked_arm_rate(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
        stack: u32,
        belt_rate: f64,
    ) -> f64 {
        let ordinary = self.arm_rate_with_limit(name, tech, limit);
        if stack <= 1 || self.arm_delivery_stack(name, tech, limit) < stack {
            return ordinary;
        }
        let arm = &self.inserters[name];
        let hand = arm.hand(tech, limit);
        let spacing = (120. * f64::from(stack) / belt_rate.max(1e-6)).max(1.5);
        let ticks = crate::catalog::swing_ticks(arm.rotation, arm.extension)
            + 4.
            + spacing * f64::from(hand.div_ceil(stack) - 1);
        ordinary.max(60. * f64::from(hand) / ticks)
    }

    /// A belt stack cannot be taller than one actual delivery.
    pub(crate) fn arm_delivery_stack(
        &self,
        name: &str,
        tech: crate::TechBonuses,
        limit: Option<u32>,
    ) -> u32 {
        self.inserters
            .get(name)
            .filter(|s| s.reach == 1)
            .map_or(1, |s| s.max_stack.min(s.hand(tech, limit)))
            .min(tech.max_belt_stack_size())
    }

    pub(crate) fn arm_stack_limit(&self, name: &str) -> u32 {
        self.inserters
            .get(name)
            .filter(|s| s.reach == 1)
            .map_or(1, |s| s.max_stack)
    }

    /// Preserve the sub-tile offset. It selects the landing lane on a
    /// straight belt, even for machines of the same shape and orientation.
    pub(crate) fn direct_drop_position(
        &self,
        machine: &str,
        (x, y): (f64, f64),
        direction: Direction,
    ) -> Option<(f64, f64)> {
        let (dx, dy) = rotate_offset(
            self.physical.crafting.get(machine)?.result_offset?,
            direction,
        );
        Some((x + dx, y + dy))
    }

    /// Rotate before rounding. The fractional bias selects the receiving
    /// tile on even-sized machines, including those at negative coordinates.
    pub(crate) fn direct_drop_tile(
        &self,
        machine: &str,
        center: (f64, f64),
        direction: Direction,
    ) -> Option<(i32, i32)> {
        let (x, y) = self.direct_drop_position(machine, center, direction)?;
        Some((x.floor() as i32, y.floor() as i32))
    }

    pub fn ports_for(&self, entity_name: &str) -> &[FluidPortDef] {
        self.physical
            .ports
            .get(entity_name)
            .map(|p| p.faces.as_slice())
            .unwrap_or(&[])
    }

    #[cfg(test)]
    pub(crate) fn box_for_port(&self, entity: &str, index: usize) -> usize {
        self.physical
            .ports
            .get(entity)
            .and_then(|p| p.owners.get(index))
            .copied()
            .unwrap_or(index)
    }

    pub fn input_ports(&self, entity_name: &str) -> Vec<&FluidPortDef> {
        self.ports_for(entity_name)
            .iter()
            .filter(|p| matches!(p.kind, FluidPortKind::Input | FluidPortKind::InputOutput))
            .collect()
    }

    pub fn recipe_output_stats(&self, recipe: &str) -> Option<RecipeOutputStats> {
        self.physical.recipe_stats.get(recipe).copied()
    }

    pub(crate) fn variable_results(
        &self,
        recipe: &str,
    ) -> Option<&HashMap<String, RecipeOutputStats>> {
        self.physical.variable_results.get(recipe)
    }

    pub(crate) fn stochastic(&self, recipe: &str) -> bool {
        self.physical.variable_results.contains_key(recipe)
            || self
                .recipe_output_stats(recipe)
                .is_some_and(|s| s.var_per_craft > 1e-9)
    }

    pub(crate) fn filter_count(&self, name: &str) -> usize {
        self.inserters.get(name).map_or(0, |a| a.filters)
    }
    pub(crate) fn waits_for_hand(&self, name: &str) -> bool {
        self.inserters.get(name).is_some_and(|i| i.waits)
    }

    pub(crate) fn can_filter(&self, name: &str) -> bool {
        self.filter_count(name) > 0
    }

    pub(crate) fn cleanup_arm(&self, filters: usize) -> Option<&str> {
        if !self.cleanup_chest || filters == 0 {
            return None;
        }
        self.inserters
            .iter()
            .filter(|(_, arm)| arm.reach == 1 && arm.filters >= filters && arm.max_stack == 1)
            .max_by_key(|(name, arm)| (arm.bulk, (arm.rotation * 1e6) as u64, *name))
            .map(|(name, _)| name.as_str())
    }

    pub(crate) fn spoil_result(&self, item: &str) -> Option<&str> {
        let item = self.item(item)?;
        item.spoil_ticks.filter(|&n| n > 0)?;
        item.spoil_result.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn spoils_without_item(&self, item: &str) -> bool {
        self.spoil_ticks(item).is_some() && self.spoil_result(item).is_none()
    }

    pub fn spoil_ticks(&self, item: &str) -> Option<u64> {
        self.item(item)?
            .spoil_ticks
            .filter(|&n| n > 0)
            .map(u64::from)
    }

    pub fn recipe_catalysts(&self, recipe: &str) -> &[String] {
        self.physical
            .recipe_catalysts
            .get(recipe)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn recipe_fluid_catalysts(&self, recipe: &str) -> &[String] {
        self.physical
            .recipe_fluid_catalysts
            .get(recipe)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Resolve exact input `FluidPortDef` honoring Factorio 2.0/2.1 `fluidbox_index`
    /// (e.g. `basic-oil-processing`: `crude-oil` -> `fluidbox_index = 2` -> port 1).
    pub fn input_port_for_recipe(
        &self,
        entity: &str,
        recipe: &str,
        fluid: &str,
        fallback_idx: usize,
    ) -> Option<&FluidPortDef> {
        let index = self
            .recipe_ports(entity, recipe, fluid, FluidPortKind::Input, fallback_idx)
            .into_iter()
            .next()?;
        self.ports_for(entity).get(index)
    }

    /// Resolve exact output `FluidPortDef` honoring Factorio 2.0/2.1 `fluidbox_index`
    /// (e.g. `basic-oil-processing`: `petroleum-gas` -> `fluidbox_index = 3` -> port 2).
    pub fn output_port_for_recipe(
        &self,
        entity: &str,
        recipe: &str,
        fluid: &str,
        fallback_idx: usize,
    ) -> Option<&FluidPortDef> {
        let index = self
            .recipe_ports(entity, recipe, fluid, FluidPortKind::Output, fallback_idx)
            .into_iter()
            .next()?;
        self.ports_for(entity).get(index)
    }

    pub fn output_ports(&self, entity_name: &str) -> Vec<&FluidPortDef> {
        self.ports_for(entity_name)
            .iter()
            .filter(|p| matches!(p.kind, FluidPortKind::Output | FluidPortKind::InputOutput))
            .collect()
    }
}

/// Rotate a relative coordinate `(x, y)` clockwise by `dir` (North=0°, East=90°, South=180°, West=270°).
pub fn rotate_offset(pos: (f64, f64), dir: Direction) -> (f64, f64) {
    let (x, y) = pos;
    match dir {
        Direction::North => (x, y),
        Direction::East => (-y, x),
        Direction::South => (-x, -y),
        Direction::West => (y, -x),
    }
}

/// Rotate a cardinal direction clockwise by `entity_dir`.
pub fn rotate_direction(port_dir: Direction, entity_dir: Direction) -> Direction {
    let sum = (port_dir.as_u8() + entity_dir.as_u8()) % 16;
    Direction::from_u8(sum).unwrap_or(Direction::North)
}

/// Compute the exact external tile `(tx, ty)` and outward direction where a `pipe` or
/// `pipe-to-ground` must sit to connect to `port` on a machine placed at top-left `(mx, my)`
/// with footprint `(mw, mh)` and orientation `entity_dir`.
pub fn external_pipe_tile(
    mx: i32,
    my: i32,
    mw: i32,
    mh: i32,
    entity_dir: Direction,
    port: &FluidPortDef,
) -> ((i32, i32), Direction) {
    let cx = mx as f64 + mw as f64 / 2.0;
    let cy = my as f64 + mh as f64 / 2.0;
    let (rx, ry) = rotate_offset(port.position, entity_dir);
    let out_dir = rotate_direction(port.direction, entity_dir);
    let (dx, dy) = out_dir.delta();
    let wx = cx + rx + dx as f64;
    let wy = cy + ry + dy as f64;
    let tx = (wx - 0.5).round() as i32;
    let ty = (wy - 0.5).round() as i32;
    ((tx, ty), out_dir)
}

/// Mirror a relative coordinate `(x, y)` horizontally across the Y-axis (`(-x, y)`),
/// matching Factorio 2.0/2.1 entity `mirror = true` in North orientation before rotation.
pub fn mirror_offset(pos: (f64, f64)) -> (f64, f64) {
    (-pos.0, pos.1)
}

/// Mirror a cardinal direction horizontally (`East <-> West`, `North`/`South` unchanged).
pub fn mirror_direction(dir: Direction) -> Direction {
    match dir {
        Direction::East => Direction::West,
        Direction::West => Direction::East,
        other => other,
    }
}

/// Compute the exact external pipe tile `(tx, ty)` and outward direction for a fluid port,
/// supporting optional Factorio 2.0/2.1 horizontal `mirrored` flag.
pub fn external_pipe_tile_mirrored(
    mx: i32,
    my: i32,
    mw: i32,
    mh: i32,
    entity_dir: Direction,
    mirrored: bool,
    port: &FluidPortDef,
) -> ((i32, i32), Direction) {
    let base_pos = if mirrored {
        mirror_offset(port.position)
    } else {
        port.position
    };
    let base_dir = if mirrored {
        mirror_direction(port.direction)
    } else {
        port.direction
    };
    let cx = mx as f64 + mw as f64 / 2.0;
    let cy = my as f64 + mh as f64 / 2.0;
    let (rx, ry) = rotate_offset(base_pos, entity_dir);
    let out_dir = rotate_direction(base_dir, entity_dir);
    let (dx, dy) = out_dir.delta();
    let wx = cx + rx + dx as f64;
    let wy = cy + ry + dy as f64;
    let tx = (wx - 0.5).round() as i32;
    let ty = (wy - 0.5).round() as i32;
    ((tx, ty), out_dir)
}

#[test]
fn direct_drop_uses_each_prototypes_vector_before_rounding() {
    use Direction::*;
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "furnace": {
            "sifter": {"vector_to_place_result": [0.3, -2.1]},
            "recycler": {}
        },
        "assembling-machine": {
            "separator": {"vector_to_place_result": {"x": -0.3, "y": -3.2}}
        }
    }));
    let tile = |name, dir| ports.direct_drop_tile(name, (-1., -2.), dir);
    assert_eq!(tile("sifter", North), Some((-1, -5)));
    assert_eq!(tile("sifter", East), Some((1, -2)));
    assert_eq!(tile("sifter", South), Some((-2, 0)));
    assert_eq!(tile("sifter", West), Some((-4, -3)));
    assert_eq!(tile("separator", East), Some((2, -3)));
    assert_eq!(tile("recycler", East), None);
}

#[cfg(test)]
mod tests {
    use super::FluidPortRegistry;
    use crate::TechBonuses;
    use serde_json::json;

    #[test]
    fn scripted_overload_is_independent_of_the_transmission_profile() {
        let mut dump = json!({"beacon":{"modded-field":{"profile":[1.,0.]}}});
        assert_eq!(
            FluidPortRegistry::from_raw_dump(&dump).receiver_limit(),
            None
        );
        dump["virtual-signal"] = json!({"se-beacon-overload":{}});
        assert_eq!(
            FluidPortRegistry::from_raw_dump(&dump).receiver_limit(),
            Some(1)
        );
    }

    #[test]
    fn direct_contacts_move_a_full_hand_in_one_swing() {
        let ports = FluidPortRegistry::from_raw_dump(&json!({
            "inserter": {"test-arm": {
                "pickup_position": [0, -1], "insert_position": [0, 1],
                "energy_source": {"type": "electric"},
                "rotation_speed": 0.04, "extension_speed": 0.1,
            }}
        }));
        let tech = TechBonuses {
            inserter_stack_size_bonus: 2,
            ..Default::default()
        };
        let rate = ports.direct_arm_rate("test-arm", tech, None);
        assert_eq!(rate, 180. / 26.);
        assert!(rate > ports.arm_rate("test-arm", tech));
        let boosted = ports.at_inserter_speed(2.5);
        assert_eq!(boosted.direct_arm_rate("test-arm", tech, Some(1)), 6.);
        assert_eq!(boosted.direct_arm_rate("test-arm", tech, None), 18.);
    }

    #[test]
    fn moving_pickup_accounts_for_lane_pitch_after_the_first_item() {
        let ports = FluidPortRegistry::from_raw_dump(&json!({
            "inserter": {"test-arm": {
                "pickup_position": [0, -2], "insert_position": [0, 2],
                "energy_source": {"type": "electric"},
                "rotation_speed": 0.02, "extension_speed": 0.05,
            }}
        }));
        let tech = TechBonuses {
            inserter_stack_size_bonus: 2,
            ..Default::default()
        };
        let rate = |limit, speed| {
            ports
                .moving_lane_rate("test-arm", tech, limit, speed)
                .unwrap()
        };
        let boosted = ports.at_inserter_speed(1.75);
        let checked = boosted.at_inserter_speed(1.75);
        let single = ports.arm_rate_with_limit("test-arm", tech, Some(1));
        let faster = checked.arm_rate_with_limit("test-arm", tech, Some(1));
        assert!(faster > single);
        assert_eq!(
            faster,
            boosted.arm_rate_with_limit("test-arm", tech, Some(1))
        );
        assert_eq!(faster, crate::catalog::arm_throughput(0.035, 0.0875, 1));
        assert_eq!(
            checked.arm_rate("test-arm", tech),
            crate::catalog::arm_throughput(0.035, 0.0875, 3)
        );
        let cycle = 60. / single;
        assert_eq!(rate(Some(1), 15.), single);
        // A 15/s belt delivers a new item to either lane every eight ticks.
        assert!((rate(None, 15.) - 180. / (cycle + 16.)).abs() < 1e-9);
        assert!((rate(Some(2), 30.) - 120. / (cycle + 4.)).abs() < 1e-9);
        assert!(rate(None, 15.) < rate(None, 30.));
        assert!(rate(None, 30.) < ports.arm_rate("test-arm", tech));
        assert_eq!(ports.moving_lane_rate("unavailable", tech, None, 15.), None);
    }

    #[test]
    fn constant_belt_load_does_not_imply_constant_supply() {
        let roll = |a, b| {
            json!({"results":[
                {"type":"item","name":a,"amount":1,"shared_probability":{"min":0.0,"max":0.5}},
                {"type":"item","name":b,"amount":1,"shared_probability":{"min":0.5,"max":1.0}}
            ]})
        };
        let ports = FluidPortRegistry::from_raw_dump(&json!({"recipe":{
            "separate":roll("dark","light"),"same":roll("ore","ore")
        }}));
        assert_eq!(
            ports.recipe_output_stats("separate").unwrap().var_per_craft,
            0.
        );
        assert!(ports.stochastic("separate"));
        let stats = ports.variable_results("separate").unwrap();
        assert_eq!(stats["dark"].var_per_craft, 0.25);
        assert_eq!(stats["light"].mean_per_craft, 0.5);
        assert!(!ports.stochastic("same"));
        assert!(!ports.stochastic("absent"));
    }

    #[test]
    fn fractional_products_and_shared_intervals_contribute_to_belt_load() {
        let output_distribution = |rows: &[serde_json::Value]| {
            let mut results = rows.to_vec();
            for r in &mut results {
                r["type"] = "item".into();
                r["name"] = "product".into();
            }
            FluidPortRegistry::from_raw_dump(&json!({"recipe":{"trial":{"results":results}}}))
                .recipe_output_stats("trial")
                .unwrap()
        };
        let coin = json!({"amount":0,"extra_count_fraction":0.5});
        let stats = output_distribution(&[coin.clone(), coin, json!({"amount":1})]);
        assert_eq!((stats.mean_per_craft, stats.var_per_craft), (2.0, 0.5));
        let extra = json!({"amount":2,"probability":0.5,"extra_count_fraction":0.5});
        let stats = output_distribution(&[extra]);
        assert_eq!((stats.mean_per_craft, stats.var_per_craft), (1.5, 1.25));
        let a = json!({"amount":1,"shared_probability":{"min":0.0,"max":0.5}});
        let b = json!({"amount":1,"shared_probability":{"min":0.5,"max":1.0}});
        let exclusive = output_distribution(&[a.clone(), b]);
        assert_eq!(
            (exclusive.mean_per_craft, exclusive.var_per_craft),
            (1.0, 0.0)
        );
        assert_eq!(output_distribution(&[a.clone(), a]).var_per_craft, 1.0);
    }
}
