//! Fully data-driven logistics, inserter, pole, pipe, and machine metadata resolved directly
//! from `PrototypeStore` + `Accessibility` (zero hardcoded vanilla entity names, speeds, spans,
//! or hand capacities).

use std::collections::HashSet;

use metatorio_core::accessibility::{Accessibility, Accessible};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::types::{EnergySource, Modifier};
use metatorio_data::{
    BeaconComponent, CraftingMachineComponent, ElectricPoleComponent, EntityComponent,
    InserterComponent, ItemComponent, PipeComponent, PipeToGroundComponent, PumpComponent,
    SplitterComponent, TechnologyComponent, TransportBeltComponent,
    TransportBeltConnectableComponent, UndergroundBeltComponent,
};
use serde::{Deserialize, Serialize};

use crate::BeltSpec;
use crate::fluid_ports::FluidPortRegistry;

/// Unlocked technology bonuses affecting belt stacking and inserter hand capacity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TechBonuses {
    pub inserter_stack_size_bonus: u32,
    pub bulk_inserter_capacity_bonus: u32,
    pub belt_stack_size_bonus: u32,
}

impl TechBonuses {
    pub(crate) fn hand(self, bonus: u32, bulk: bool, use_tech: bool) -> u32 {
        let research = if !use_tech {
            0
        } else if bulk {
            // The unlock technology already grants the initial bulk bonus.
            self.bulk_inserter_capacity_bonus
        } else {
            self.inserter_stack_size_bonus
        };
        1u32.saturating_add(bonus).saturating_add(research)
    }

    /// Maximum belt stack size unlocked by technologies (`1 + belt_stack_size_bonus`).
    pub fn max_belt_stack_size(self) -> u32 {
        1u32.saturating_add(self.belt_stack_size_bonus)
    }
}

/// Travel between opposite contacts. A source inventory can supply a
/// full hand in one pickup, while a moving belt also has acquisition cost.
pub(crate) fn swing_ticks(rotation: f64, extension: f64) -> f64 {
    let turns = 2.0 * (0.5 / rotation.max(1e-6)).ceil();
    let travel = (1.0 / extension.max(1e-6)).ceil();
    turns.max(travel)
}

/// Approximate a belt pickup cycle. Extension and rotation overlap. Budget
/// four ticks for acquisition and 1.5 ticks per additional item in a hand.
/// A row's reachable lanes and belt rate are separate upper bounds.
pub(crate) fn arm_throughput(rotation: f64, extension: f64, hand: u32) -> f64 {
    let ticks = swing_ticks(rotation, extension) + 4.0 + 1.5 * f64::from(hand.saturating_sub(1));
    60.0 * f64::from(hand) / ticks
}

/// A matched `(transport-belt, underground-belt, splitter)` triple resolved from prototypes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeltFamily {
    pub belt_name: String,
    pub underground_name: String,
    pub splitter_name: String,
    /// Unstacked 2-lane throughput of the complete family, in items/sec.
    pub base_items_per_sec: f64,
    /// Surface belt alone, before limiting by the chosen underground and splitter.
    pub transport_items_per_sec: f64,
    /// Maximum empty tile gap between underground input and output (`max_distance - 1`).
    pub max_underground_gap: i32,
}

#[derive(Debug, Clone)]
pub struct UndergroundSpec {
    pub name: String,
    pub base_items_per_sec: f64,
    pub max_underground_gap: i32,
}

#[derive(Debug, Clone)]
pub struct SplitterSpec {
    pub name: String,
    pub base_items_per_sec: f64,
}

impl BeltFamily {
    pub fn to_belt_spec(&self, stack_size: u32) -> BeltSpec {
        BeltSpec {
            belt_name: self.belt_name.clone(),
            underground_name: self.underground_name.clone(),
            splitter_name: self.splitter_name.clone(),
            items_per_sec: self.base_items_per_sec * stack_size.max(1) as f64,
            max_underground_gap: self.max_underground_gap,
        }
    }
}

/// Pipe, underground pipe, and pump prototypes resolved from `PrototypeStore`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeFamily {
    pub pipe_name: String,
    pub underground_pipe_name: String,
    /// Maximum tile delta `|pos_out - pos_in|` between paired underground pipes (e.g. 10 in vanilla).
    pub max_underground_span: i32,
    pub pump_name: String,
    pub pumping_speed: f64,
    pub max_pipeline_extent: i32,
}

impl Default for PipeFamily {
    fn default() -> Self {
        Self {
            pipe_name: "pipe".to_string(),
            underground_pipe_name: "pipe-to-ground".to_string(),
            max_underground_span: 10,
            pump_name: "pump".to_string(),
            pumping_speed: 20.0,
            max_pipeline_extent: 320,
        }
    }
}

/// A placeable robot base. All distances are measured from the centre.
/// Construction reach is distinct from the distance for joining networks.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoboportSpec {
    pub name: String,
    pub footprint: (i32, i32),
    pub construction_radius: f64,
    pub connection_distance: f64,
}

/// Electric pole prototype properties separating supply coverage from wire reach.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoleSpec {
    pub name: String,
    pub footprint: (i32, i32),
    pub wire_reach: f64,
    pub supply_radius: f64,
}

impl Default for PoleSpec {
    fn default() -> Self {
        Self {
            name: "medium-electric-pole".to_string(),
            footprint: (1, 1),
            wire_reach: 9.0,
            supply_radius: 3.5,
        }
    }
}

/// Inserter prototype properties with estimated throughput accounting for stack size bonuses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InserterSpec {
    pub name: String,
    pub reach: i32,
    pub bulk: bool,
    pub max_belt_stack_size: u32,
    pub hand_capacity: u32,
    pub rotation_speed: f64,
    pub extension_speed: f64,
    /// Estimated belt-to-machine or machine-to-belt throughput in items/sec.
    pub estimated_items_per_sec: f64,
}

impl InserterSpec {
    pub fn estimated_rate_at(&self, grade: &crate::LogisticsQuality) -> f64 {
        arm_throughput(
            self.rotation_speed * grade.inserter_speed_multiplier,
            self.extension_speed * grade.inserter_speed_multiplier,
            self.hand_capacity,
        )
    }
}

/// Complete prototype-driven logistics catalog for a project/context.
#[derive(Debug, Clone, Default)]
pub struct LogisticsCatalog {
    /// Non-default grades unlocked for selectable equipment.
    pub qualities: Vec<crate::LogisticsQuality>,
    pub tech_bonuses: TechBonuses,
    /// Accessible belt triples sorted from fastest to slowest.
    pub belts: Vec<BeltFamily>,
    pub undergrounds: Vec<UndergroundSpec>,
    pub splitters: Vec<SplitterSpec>,
    pub pipes: PipeFamily,
    /// Placeable construction stations sorted by reach, then footprint.
    pub roboports: Vec<RoboportSpec>,
    /// Accessible electric poles sorted by `(1x1 first, supply_radius desc, wire_reach desc)`.
    pub poles: Vec<PoleSpec>,
    /// Accessible electric inserters sorted by `(reach, estimated_items_per_sec)`.
    pub inserters: Vec<InserterSpec>,
}

impl LogisticsCatalog {
    /// Bind a fresh registry and the equipment menu to the very same factory.
    /// A manual selection can bypass equipment filters, never research bonuses.
    pub fn for_factory(
        snapshot: &metatorio_runtime::SolveSnapshot,
        ports: &mut FluidPortRegistry,
        access: &Accessibility,
        manual: bool,
    ) -> Self {
        Self::for_settings(
            snapshot,
            &snapshot.frame().environment,
            ports,
            access,
            manual,
        )
    }

    /// The equipment menu needs the factory environment and effective research,
    /// not its production rows. Both inputs must come from the same read frame.
    pub fn for_settings(
        snapshot: &metatorio_runtime::ProjectSnapshot,
        settings: &metatorio_runtime::FactoryEnvironment,
        ports: &mut FluidPortRegistry,
        access: &Accessibility,
        manual: bool,
    ) -> Self {
        let store = &snapshot.store;
        if manual {
            ports.restrict_logistics(store, access, true);
            return Self::from_store_with_equipment(store, ports, Some(access), true);
        }
        let mut placeable = placeable_entities(store, Some(access));
        if !snapshot.selected.planning.ignore_surface_conditions
            && let Some(surface) = crate::surface::Surface::of(store, settings)
        {
            placeable.retain(|name| surface.allows(name));
        }
        ports.restrict_placements(store, access, false, &placeable);
        Self::from_placements(store, ports, Some(access), false, &placeable)
    }

    /// Build a fully data-driven catalog from `PrototypeStore` and optional `Accessibility`.
    /// When `access` is `Some`, only entities whose placing item & entity are unlocked are included,
    /// and technology stack/capacity bonuses are summed across all unlocked technologies.
    pub fn from_store(
        store: &PrototypeStore,
        ports: &FluidPortRegistry,
        access: Option<&Accessibility>,
    ) -> Self {
        Self::from_store_with_equipment(store, ports, access, false)
    }

    /// Manual selection allows logistics prototypes on custom mod surfaces.
    /// It never upgrades the project's researched hand or belt stack bonuses.
    pub fn from_store_with_equipment(
        store: &PrototypeStore,
        ports: &FluidPortRegistry,
        access: Option<&Accessibility>,
        manual: bool,
    ) -> Self {
        let placeable = placeable_entities(store, if manual { None } else { access });
        Self::from_placements(store, ports, access, manual, &placeable)
    }

    fn from_placements(
        store: &PrototypeStore,
        ports: &FluidPortRegistry,
        access: Option<&Accessibility>,
        manual: bool,
        placeable: &HashSet<&str>,
    ) -> Self {
        let tech_bonuses = compute_tech_bonuses(store, access);
        let access = if manual { None } else { access };
        let is_avail = |name: &str| -> bool {
            match access {
                None => true,
                Some(acc) => {
                    placeable.contains(name)
                        && (store.entity(name).is_none()
                            || acc.is_accessible(&Accessible::Entity(name.to_string())))
                }
            }
        };

        let (belts, undergrounds, splitters) = resolve_belt_families(store, &is_avail);
        let pipes = resolve_pipe_family(store, ports, &is_avail);
        let roboports = ports
            .roboports
            .iter()
            .filter(|p| placeable.contains(p.name.as_str()) && is_avail(&p.name))
            .cloned()
            .collect();
        let poles = resolve_poles(store, &is_avail);
        let inserters = resolve_inserters(store, tech_bonuses, &is_avail);
        let qualities = store
            .quality_order()
            .iter()
            .filter(|name| {
                access.is_none_or(|a| a.is_accessible(&Accessible::Quality((*name).clone())))
            })
            .filter_map(|name| crate::LogisticsQuality::resolve(store, name))
            .collect();

        Self {
            tech_bonuses,
            belts,
            undergrounds,
            splitters,
            pipes,
            roboports,
            poles,
            inserters,
            qualities,
        }
    }

    /// Return the highest-speed unlocked belt family (or fallback if none).
    pub fn best_belt(&self) -> Option<&BeltFamily> {
        self.belts.first()
    }

    /// Find a belt family by its transport-belt prototype name.
    pub fn belt_by_name(&self, name: &str) -> Option<&BeltFamily> {
        self.belts.iter().find(|b| b.belt_name == name)
    }

    /// Resolve independent overrides against this factory's unlocked parts.
    /// Failed lookups leave the old configuration intact.
    pub fn apply_belt_parts(
        &self,
        options: &mut crate::LayoutOptions,
        underground_name: Option<&str>,
        splitter_name: Option<&str>,
    ) -> Result<(), String> {
        let mut spec = options.effective_belt_spec();
        let family = self.belt_by_name(&spec.belt_name).ok_or_else(|| {
            format!(
                "传送带「{}」不可用或缺少已解锁的地下带和分流器",
                spec.belt_name
            )
        })?;
        let underground_name = underground_name.unwrap_or(&family.underground_name);
        let splitter_name = splitter_name.unwrap_or(&family.splitter_name);
        let underground = self
            .undergrounds
            .iter()
            .find(|p| p.name == underground_name)
            .ok_or_else(|| format!("地下带「{underground_name}」当前未解锁或不存在"))?;
        let splitter = self
            .splitters
            .iter()
            .find(|p| p.name == splitter_name)
            .ok_or_else(|| format!("分流器「{splitter_name}」当前未解锁或不存在"))?;
        spec.underground_name.clone_from(&underground.name);
        spec.splitter_name.clone_from(&splitter.name);
        spec.items_per_sec = family
            .transport_items_per_sec
            .min(underground.base_items_per_sec)
            .min(splitter.base_items_per_sec)
            * f64::from(options.belt_stack_size.max(1));
        spec.max_underground_gap = underground.max_underground_gap;
        options.belt_spec = Some(spec);
        Ok(())
    }

    /// Maximum belt stack size physically achievable with unlocked inserters & tech bonuses.
    pub fn max_achievable_belt_stack_size(&self) -> u32 {
        let max_ins_stack = self
            .inserters
            .iter()
            .filter(|i| i.reach == 1)
            .map(|i| i.max_belt_stack_size)
            .max()
            .unwrap_or(1);
        max_ins_stack
            .min(self.tech_bonuses.max_belt_stack_size())
            .max(1)
    }

    /// Resolve a `BeltSpec` for the highest unlocked belt tier, clamping `requested_stack_size`
    /// to what unlocked stack-capable inserters + technologies can actually place onto belts.
    /// Returns `(spec, effective_stack_size, warning_if_clamped)`.
    pub fn best_belt_spec(
        &self,
        requested_stack_size: u32,
    ) -> Option<(BeltSpec, u32, Option<String>)> {
        let family = self.best_belt()?;
        let (eff_stack, warn) = self.clamp_stack_size(requested_stack_size);
        Some((family.to_belt_spec(eff_stack), eff_stack, warn))
    }

    /// Clamp a requested belt stack size to what unlocked stack-capable inserters can output.
    pub fn clamp_stack_size(&self, requested: u32) -> (u32, Option<String>) {
        let req = requested.max(1);
        if req <= 1 {
            return (1, None);
        }
        let max_ins = self.max_achievable_belt_stack_size();
        if max_ins <= 1 {
            return (
                1,
                Some(format!(
                    "请求的堆叠层数 {req} 需要可堆叠机械臂（max_belt_stack_size > 1），当前未解锁，已自动降级为 1 层"
                )),
            );
        }
        let eff = req.min(max_ins);
        let warn = (eff < req).then(|| {
            format!("请求的堆叠层数 {req} 超出当前可达机械臂上限 {max_ins}，已自动调整为 {eff} 层")
        });
        (eff, warn)
    }

    /// Choose the best accessible 1×1 pole (or largest-supply pole if preferred).
    pub fn default_pole(&self) -> PoleSpec {
        self.poles.first().cloned().unwrap_or_default()
    }

    /// An automatically selected fallback name is not evidence that the
    /// player can build it. Conversely an independent stock bank should
    /// not require a belt family just to open the layout editor.
    pub fn check_logistics(
        &self,
        generated: &crate::GeneratedBlueprint,
        options: &crate::LayoutOptions,
    ) -> Result<(), String> {
        let belt = options.effective_belt_spec();
        let mut checked = HashSet::new();
        for e in generated
            .blueprint
            .entities
            .iter()
            .take(generated.production.entities)
        {
            let name = e.name.as_str();
            if !checked.insert(name) {
                continue;
            }
            let available = if name == options.pole_name {
                self.pole_by_name(name).is_some()
            } else if name == belt.belt_name {
                self.belt_by_name(name).is_some()
            } else if name == belt.underground_name {
                self.undergrounds.iter().any(|p| p.name == name)
            } else if name == belt.splitter_name {
                self.splitters.iter().any(|p| p.name == name)
            } else if name == options.inserter_name
                || name == options.long_inserter_name
                || options.output_inserter_name.as_deref() == Some(name)
            {
                self.inserters.iter().any(|p| p.name == name)
            } else {
                continue;
            };
            if !available {
                return Err(format!(
                    "蓝图使用的「{name}」在当前工程不可用。请核对里程碑或手动指定物流设备。"
                ));
            }
        }
        Ok(())
    }

    /// Find an electric pole by prototype name.
    pub fn pole_by_name(&self, name: &str) -> Option<&PoleSpec> {
        self.poles.iter().find(|p| p.name == name)
    }

    /// Pick an accessible inserter of `reach` able to sustain `required_rate`.
    /// When `belt_stack_size > 1` (for belt outputs), ONLY considers stack-capable inserters
    /// (`max_belt_stack_size >= belt_stack_size`) so stacked belts are physically populated!
    pub fn pick_inserter(
        &self,
        reach: i32,
        required_rate: f64,
        belt_stack_size: u32,
        preferred: Option<&str>,
    ) -> Option<&InserterSpec> {
        let require_stacking = belt_stack_size > 1;
        let candidates: Vec<&InserterSpec> = self
            .inserters
            .iter()
            .filter(|i| {
                i.reach == reach && (!require_stacking || i.max_belt_stack_size >= belt_stack_size)
            })
            .collect();
        if !require_stacking
            && let Some(pref) = preferred
            && let Some(found) = candidates.iter().copied().find(|i| i.name == pref)
            && found.estimated_items_per_sec >= required_rate
        {
            return Some(found);
        }
        // Pick the lightest/simplest candidate that satisfies required_rate, else the fastest one.
        candidates
            .iter()
            .copied()
            .filter(|i| i.estimated_items_per_sec >= required_rate)
            .min_by(|a, b| {
                a.bulk
                    .cmp(&b.bulk)
                    .then_with(|| a.max_belt_stack_size.cmp(&b.max_belt_stack_size))
                    .then_with(|| {
                        a.estimated_items_per_sec
                            .total_cmp(&b.estimated_items_per_sec)
                    })
            })
            .or_else(|| {
                candidates.into_iter().max_by(|a, b| {
                    a.estimated_items_per_sec
                        .total_cmp(&b.estimated_items_per_sec)
                })
            })
    }
}

/// Check if an entity prototype is a direct-drop crafting machine/furnace (`vector_to_place_result`).
pub fn is_direct_drop_machine(store: &PrototypeStore, entity_name: &str) -> bool {
    store
        .entity(entity_name)
        .and_then(|r| r.component::<CraftingMachineComponent>())
        .is_some_and(|cm| cm.vector_to_place_result.is_some())
}

/// Parse `vector_to_place_result` directly from `CraftingMachineComponent` (returns `(dx, dy)` in North orientation).
pub fn direct_drop_vector(store: &PrototypeStore, entity_name: &str) -> Option<(f64, f64)> {
    let v = store
        .entity(entity_name)?
        .component::<CraftingMachineComponent>()?
        .vector_to_place_result
        .as_ref()?;
    parse_vec2(v)
}

/// Check if a crafting machine supports mirroring (`use_mirroring == Some(true)` in Factorio 2.0/2.1).
pub fn can_mirror_machine(store: &PrototypeStore, entity_name: &str) -> bool {
    store
        .entity(entity_name)
        .and_then(|r| r.component::<CraftingMachineComponent>())
        .and_then(|cm| cm.use_mirroring)
        .unwrap_or(false)
}

/// Read integer tile footprint `(w, h)` from `PrototypeStore` `collision_box`.
pub fn entity_footprint_from_store(
    store: &PrototypeStore,
    entity_name: &str,
) -> Option<(i32, i32)> {
    let cb = store
        .entity(entity_name)?
        .component::<EntityComponent>()?
        .collision_box
        .as_ref()?;
    let w = (cb.1.0 - cb.0.0).ceil().max(1.0) as i32;
    let h = (cb.1.1 - cb.0.1).ceil().max(1.0) as i32;
    Some((w, h))
}

/// Determine whether an entity prototype consumes electricity directly from `PrototypeStore`.
pub fn is_electric_entity(store: &PrototypeStore, entity_name: &str) -> Option<bool> {
    let rec = store.entity(entity_name)?;
    // A power link is just as important for producers and storage.
    if rec
        .component::<metatorio_data::SolarPanelComponent>()
        .is_some()
        || rec
            .component::<metatorio_data::AccumulatorComponent>()
            .is_some()
        || rec
            .component::<metatorio_data::GeneratorComponent>()
            .is_some()
        || rec
            .component::<metatorio_data::BurnerGeneratorComponent>()
            .is_some()
    {
        return Some(true);
    }
    if let Some(cm) = rec.component::<CraftingMachineComponent>() {
        return Some(matches!(cm.energy_source, EnergySource::Electric(_)));
    }
    if let Some(b) = rec.component::<metatorio_data::BoilerComponent>() {
        return Some(matches!(b.energy_source, EnergySource::Electric(_)));
    }
    if let Some(ins) = rec.component::<InserterComponent>() {
        return Some(matches!(ins.energy_source, EnergySource::Electric(_)));
    }
    if let Some(bc) = rec.component::<BeaconComponent>() {
        return Some(matches!(bc.energy_source, EnergySource::Electric(_)));
    }
    if let Some(pump) = rec.component::<PumpComponent>() {
        return Some(matches!(pump.energy_source, EnergySource::Electric(_)));
    }
    // Non-crafting consumers such as combinators need the verifier's
    // fallback. This store has no energy component for those entities.
    None
}

pub(crate) fn parse_vec2(v: &serde_json::Value) -> Option<(f64, f64)> {
    if let Some(arr) = v.as_array() {
        Some((arr.first()?.as_f64()?, arr.get(1)?.as_f64()?))
    } else if let Some(obj) = v.as_object() {
        Some((obj.get("x")?.as_f64()?, obj.get("y")?.as_f64()?))
    } else {
        None
    }
}

fn compute_tech_bonuses(store: &PrototypeStore, access: Option<&Accessibility>) -> TechBonuses {
    let mut bonuses = TechBonuses::default();
    for rec in store.group(PrototypeGroup::Technology) {
        if let Some(acc) = access
            && !acc.is_accessible(&Accessible::Tech(rec.name.clone()))
        {
            continue;
        }
        let Some(tech) = rec.component::<TechnologyComponent>() else {
            continue;
        };
        for eff in &tech.effects {
            match eff {
                Modifier::InserterStackSizeBonus(m) if m.modifier > 0.0 => {
                    bonuses.inserter_stack_size_bonus = bonuses
                        .inserter_stack_size_bonus
                        .saturating_add(m.modifier.round() as u32);
                }
                Modifier::BulkInserterCapacityBonus(m) if m.modifier > 0.0 => {
                    bonuses.bulk_inserter_capacity_bonus = bonuses
                        .bulk_inserter_capacity_bonus
                        .saturating_add(m.modifier.round() as u32);
                }
                Modifier::BeltStackSizeBonus(m) if m.modifier > 0.0 => {
                    bonuses.belt_stack_size_bonus = bonuses
                        .belt_stack_size_bonus
                        .saturating_add(m.modifier.round() as u32);
                }
                _ => {}
            }
        }
    }
    bonuses
}

pub(crate) fn placeable_entities<'a>(
    store: &'a PrototypeStore,
    access: Option<&Accessibility>,
) -> HashSet<&'a str> {
    store
        .group(PrototypeGroup::Item)
        .filter(|item| access.is_none_or(|acc| acc.is_item_accessible(&item.name)))
        .filter_map(|item| item.component::<ItemComponent>())
        .filter(|ic| !ic.place_result.is_empty())
        .map(|ic| ic.place_result.as_str())
        .collect()
}

fn resolve_belt_families(
    store: &PrototypeStore,
    is_avail: &impl Fn(&str) -> bool,
) -> (Vec<BeltFamily>, Vec<UndergroundSpec>, Vec<SplitterSpec>) {
    let mut undergrounds = Vec::new();
    let mut splitters = Vec::new();
    let mut belts = Vec::new();
    for rec in store.group(PrototypeGroup::Entity) {
        let Some(tbc) = rec.component::<TransportBeltConnectableComponent>() else {
            continue;
        };
        let speed = tbc.speed * 480.;
        if !speed.is_finite() || speed <= 0. || !is_avail(&rec.name) {
            continue;
        }
        if let Some(ug) = rec.component::<UndergroundBeltComponent>() {
            if ug.max_distance > 0 {
                undergrounds.push(UndergroundSpec {
                    name: rec.name.clone(),
                    base_items_per_sec: speed,
                    max_underground_gap: i32::from(ug.max_distance) - 1,
                });
            }
        } else if rec.component::<SplitterComponent>().is_some() {
            splitters.push(SplitterSpec {
                name: rec.name.clone(),
                base_items_per_sec: speed,
            });
        } else if let Some(belt) = rec.component::<TransportBeltComponent>() {
            belts.push((rec, belt, speed));
        }
    }

    // Sorting also makes ties deterministic when multiple mods copy a prototype.
    undergrounds.sort_by(|a, b| {
        b.base_items_per_sec
            .total_cmp(&a.base_items_per_sec)
            .then_with(|| b.max_underground_gap.cmp(&a.max_underground_gap))
            .then_with(|| a.name.cmp(&b.name))
    });
    splitters.sort_by(|a, b| {
        b.base_items_per_sec
            .total_cmp(&a.base_items_per_sec)
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut families = Vec::new();
    for (rec, belt, speed) in belts {
        let surface = rec.component_required::<EntityComponent>();
        // A cloned splitter may still point to its source belt. In particular
        // SE's space and ground belts have the same speed, but use different
        // replacement groups and collision layers. Names break remaining ties
        // between variants with the same group, e.g. different paint colours.
        let rank = |name: &str, rate: f64| {
            let part = store.entity(name).unwrap();
            let entity = part.component_required::<EntityComponent>();
            let group = !surface.fast_replaceable_group.is_empty()
                && surface.fast_replaceable_group == entity.fast_replaceable_group;
            let layers = surface
                .collision_mask
                .as_ref()
                .zip(entity.collision_mask.as_ref())
                .is_some_and(|(a, b)| a.layers.keys().eq(b.layers.keys()));
            let link = belt.related_underground_belt.as_deref() == Some(name)
                || part
                    .component::<SplitterComponent>()
                    .and_then(|p| p.related_transport_belt.as_deref())
                    == Some(&rec.name);
            let variant = rec.name.replacen(&rec.type_, &part.type_, 1) == name;
            // Nonnegative finite f64 bit patterns preserve numerical order.
            (
                (speed - rate).abs().to_bits(),
                !group,
                !layers,
                !link,
                !variant,
            )
        };
        let Some(ug) = undergrounds
            .iter()
            .min_by_key(|p| rank(&p.name, p.base_items_per_sec))
        else {
            continue;
        };
        let Some(sp) = splitters
            .iter()
            .min_by_key(|p| rank(&p.name, p.base_items_per_sec))
        else {
            continue;
        };
        families.push(BeltFamily {
            belt_name: rec.name.clone(),
            underground_name: ug.name.clone(),
            splitter_name: sp.name.clone(),
            base_items_per_sec: speed.min(ug.base_items_per_sec).min(sp.base_items_per_sec),
            transport_items_per_sec: speed,
            max_underground_gap: ug.max_underground_gap,
        });
    }
    families.sort_by(|a, b| {
        b.base_items_per_sec
            .total_cmp(&a.base_items_per_sec)
            .then_with(|| b.max_underground_gap.cmp(&a.max_underground_gap))
            .then_with(|| a.belt_name.cmp(&b.belt_name))
    });
    (families, undergrounds, splitters)
}

fn resolve_pipe_family(
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    is_avail: &impl Fn(&str) -> bool,
) -> PipeFamily {
    let mut fam = PipeFamily {
        max_underground_span: ports.underground_pipe_span(),
        max_pipeline_extent: ports.pipeline_extent(),
        ..PipeFamily::default()
    };

    let mut pipes: Vec<String> = Vec::new();
    let mut ug_pipes: Vec<(String, i32)> = Vec::new();
    let mut pumps: Vec<(String, f64)> = Vec::new();

    for rec in store.group(PrototypeGroup::Entity) {
        if !is_avail(&rec.name) {
            continue;
        }
        if let Some(p) = rec.component::<PipeComponent>() {
            pipes.push(rec.name.clone());
            if let Some(ext) = p.fluid_box.max_pipeline_extent
                && ext > 0
            {
                fam.max_pipeline_extent = ext as i32;
            }
        }
        if rec.component::<PipeToGroundComponent>().is_some() {
            let span = ports
                .underground_pipe_span_for(&rec.name)
                .unwrap_or(fam.max_underground_span);
            ug_pipes.push((rec.name.clone(), span));
        }
        if let Some(pump) = rec.component::<PumpComponent>() {
            pumps.push((rec.name.clone(), pump.pumping_speed));
        }
    }

    if let Some(p) = pipes
        .iter()
        .find(|n| n.as_str() == "pipe")
        .or_else(|| pipes.first())
    {
        fam.pipe_name = p.clone();
    }
    if let Some((ug, span)) = ug_pipes.iter().max_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| (a.0 == "pipe-to-ground").cmp(&(b.0 == "pipe-to-ground")))
    }) {
        fam.underground_pipe_name = ug.clone();
        fam.max_underground_span = *span;
    }
    if let Some((pump, speed)) = pumps.iter().max_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then_with(|| (a.0 == "pump").cmp(&(b.0 == "pump")))
    }) {
        fam.pump_name = pump.clone();
        fam.pumping_speed = *speed;
    }
    fam
}

fn resolve_poles(store: &PrototypeStore, is_avail: &impl Fn(&str) -> bool) -> Vec<PoleSpec> {
    let mut poles = Vec::new();
    for rec in store.group(PrototypeGroup::Entity) {
        if !is_avail(&rec.name) {
            continue;
        }
        let Some(ep) = rec.component::<ElectricPoleComponent>() else {
            continue;
        };
        if ep.maximum_wire_distance <= 0.0 || ep.supply_area_distance <= 0.0 {
            continue;
        }
        let footprint = entity_footprint_from_store(store, &rec.name).unwrap_or((1, 1));
        poles.push(PoleSpec {
            name: rec.name.clone(),
            footprint,
            wire_reach: ep.maximum_wire_distance,
            supply_radius: ep.supply_area_distance,
        });
    }
    // Prefer compact 1x1 poles by default (for tight gaps), then larger supply & wire reach.
    poles.sort_by(|a, b| {
        let a_small = a.footprint == (1, 1);
        let b_small = b.footprint == (1, 1);
        b_small
            .cmp(&a_small)
            .then_with(|| b.supply_radius.total_cmp(&a.supply_radius))
            .then_with(|| b.wire_reach.total_cmp(&a.wire_reach))
            .then_with(|| a.name.cmp(&b.name))
    });
    poles
}

fn resolve_inserters(
    store: &PrototypeStore,
    tech: TechBonuses,
    is_avail: &impl Fn(&str) -> bool,
) -> Vec<InserterSpec> {
    let mut out = Vec::new();
    for rec in store.group(PrototypeGroup::Entity) {
        if !is_avail(&rec.name) {
            continue;
        }
        let Some(ins) = rec.component::<InserterComponent>() else {
            continue;
        };
        // Only electric/void inserters for automatic layouts (avoid burner inserter fuel loops).
        if matches!(ins.energy_source, EnergySource::Burner(_)) {
            continue;
        }
        let pickup = parse_vec2(&ins.pickup_position).unwrap_or((0.0, -1.0));
        let insert = parse_vec2(&ins.insert_position).unwrap_or((0.0, 1.0));
        // Standard straight inserter: pickup.y < 0, insert.y > 0, reach = round(|pickup.y|) == round(|insert.y|).
        if pickup.0.abs() > 0.4 || insert.0.abs() > 0.4 {
            continue;
        }
        let r_in = pickup.1.abs().round() as i32;
        let r_out = insert.1.abs().round() as i32;
        if r_in < 1 || r_in != r_out {
            continue;
        }

        let base_bonus = u32::from(ins.stack_size_bonus.unwrap_or(0));
        let hand_capacity = tech.hand(base_bonus, ins.bulk, ins.uses_inserter_stack_size_bonus);
        let max_belt_stack_size = u32::from(ins.max_belt_stack_size.unwrap_or(1))
            .min(tech.max_belt_stack_size())
            .max(1);
        let rot = ins.rotation_speed.max(1e-4);
        let ext = ins.extension_speed.max(1e-4);
        let estimated_items_per_sec = arm_throughput(rot, ext, hand_capacity);

        out.push(InserterSpec {
            name: rec.name.clone(),
            reach: r_in,
            bulk: ins.bulk,
            max_belt_stack_size,
            hand_capacity,
            rotation_speed: rot,
            extension_speed: ext,
            estimated_items_per_sec,
        });
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::accessibility::{AccessibilityOptions, compute_accessibility};
    use serde_json::json;

    fn store() -> PrototypeStore {
        // A space splitter copied from the ground tier still references the
        // ground belt. Neither the link alone nor speed can tell them apart.
        let mut dump = json!({
            "transport-belt": {
                "express-transport-belt": {"speed": 0.09375, "fast_replaceable_group": "ground"},
                "space-transport-belt": {"speed": 0.09375, "fast_replaceable_group": "space"}
            },
            "underground-belt": {
                "express-underground-belt": {"speed": 0.09375, "fast_replaceable_group": "ground", "max_distance": 9},
                "space-underground-belt": {"speed": 0.09375, "fast_replaceable_group": "space", "max_distance": 6},
                "short": {"speed": 0.0625, "max_distance": 4}
            },
            "splitter": {
                "express-splitter": {"speed": 0.09375, "fast_replaceable_group": "ground", "related_transport_belt": "express-transport-belt"},
                "space-splitter": {"speed": 0.09375, "fast_replaceable_group": "space", "related_transport_belt": "express-transport-belt"},
                "slow": {"speed": 0.03125}
            }
        });
        for kind in ["transport-belt", "underground-belt", "splitter"] {
            for name in dump[kind]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
            {
                dump["item"][&name] = json!({"place_result": name, "stack_size": 50});
            }
        }
        PrototypeStore::load(&dump).unwrap()
    }

    #[test]
    fn equal_speeds_and_a_stale_prototype_link_do_not_mix_families() {
        let c = LogisticsCatalog::from_store(&store(), &Default::default(), None);
        for prefix in ["express", "space"] {
            let family = c.belt_by_name(&format!("{prefix}-transport-belt")).unwrap();
            assert_eq!(family.splitter_name, format!("{prefix}-splitter"));
            assert_eq!(
                family.underground_name,
                format!("{prefix}-underground-belt")
            );
            assert_eq!(family.base_items_per_sec, 45.);
        }
    }

    #[test]
    fn independent_overrides_update_speed_and_span() {
        let mut c = LogisticsCatalog::from_store(&store(), &Default::default(), None);
        c.poles.push(PoleSpec::default());
        let (mut o, _) =
            crate::LayoutOptions::from_catalog(&c, Some("space-transport-belt"), 1, None);
        o.belt_stack_size = 2;
        c.apply_belt_parts(&mut o, Some("short"), None).unwrap();
        let spec = o.effective_belt_spec();
        assert_eq!(spec.splitter_name, "space-splitter");
        assert_eq!(spec.max_underground_span(), 4);
        assert_eq!(spec.items_per_sec, 60.);

        c.apply_belt_parts(&mut o, None, Some("slow")).unwrap();
        let spec = o.effective_belt_spec();
        assert_eq!(spec.underground_name, "space-underground-belt");
        assert_eq!(spec.max_underground_span(), 6);
        assert_eq!(spec.items_per_sec, 30.);
        c.apply_belt_parts(&mut o, None, None).unwrap();
        assert_eq!(o.effective_belt_spec().items_per_sec, 90.);
    }

    #[test]
    fn locked_placing_items_and_locked_entities_are_not_overrides() {
        let store = store();
        let mut rules = AccessibilityOptions::default();
        for item in store.group(PrototypeGroup::Item) {
            rules
                .forced_accessible
                .insert(Accessible::Item(item.name.clone()));
            rules
                .forced_accessible
                .insert(Accessible::Entity(item.name.clone()));
        }
        rules
            .forced_inaccessible
            .insert(Accessible::Item("short".into()));
        rules
            .forced_inaccessible
            .insert(Accessible::Entity("slow".into()));
        let access = compute_accessibility(&store, &rules);
        let c = LogisticsCatalog::from_store(&store, &Default::default(), Some(&access));
        assert_eq!((c.undergrounds.len(), c.splitters.len()), (2, 2));
        let (mut o, _) =
            crate::LayoutOptions::from_catalog(&c, Some("space-transport-belt"), 1, None);
        assert!(c.apply_belt_parts(&mut o, Some("short"), None).is_err());
        assert!(
            c.apply_belt_parts(&mut o, Some("express-underground-belt"), Some("slow"))
                .is_err()
        );
        assert_eq!(
            o.effective_belt_spec().underground_name,
            "space-underground-belt"
        );
    }
}
