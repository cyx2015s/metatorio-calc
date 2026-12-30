//! Module installation limits apply to the device containing the module.
//! Tower interference is checked separately at the receiving machine.
use crate::{BeaconConfig, IdWithQuality, ModuleConfig};
use metatorio_data::{
    BeaconComponent, CraftingMachineComponent, EffectReceiver, MiningDrillComponent,
    ModuleComponent, QualityComponent, RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::{EffectType, EffectTypeLimitation},
};
use std::borrow::Cow;

/// 配方/机器的插件类别与效果限制（复刻 egui collect_module_limitations）。
///
/// 规则：
/// - 机器或配方的 `allowed_module_categories` 非空时必须包含
///   插件类别（空/None = 全部支持）；
/// - `machine_allowed_effects`（allowed_effects）：插件**正面**效果属性
///   必须被机器允许。正面方向按效果类型区分：速度/产能/品质越高越好
///   （> 0 触发鉴权），污染/能耗越低越好（< 0 即降低污染/能耗才是正面，
///   触发鉴权）。反向效果（如品质惩罚、增加能耗）不限制；配方机制还
///   叠加配方的 allow_speed/allow_productivity/... 开关。
///
/// 自动规划枚举与机制卡手动插件选择共用此鉴权。
pub fn module_allowed(
    module: &ModuleComponent,
    machine_categories: &Option<Vec<String>>,
    machine_allowed_effects: &Option<EffectTypeLimitation>,
    recipe: Option<&RecipeComponent>,
) -> bool {
    let excludes =
        |categories: &Vec<String>| !categories.is_empty() && !categories.contains(&module.category);
    if machine_categories.as_ref().is_some_and(excludes)
        || recipe
            .and_then(|r| r.allowed_module_categories.as_ref())
            .is_some_and(excludes)
    {
        return false;
    }
    let recipe_allowed = |kind: EffectType, recipe_allow: bool| {
        recipe_allow && machine_allowed_effects.is_none_or(|limits| limits[kind])
    };
    let effect = &module.effect;
    if effect.speed > 0.0
        && !recipe_allowed(EffectType::Speed, recipe.is_none_or(|r| r.allow_speed))
    {
        return false;
    }
    if effect.productivity > 0.0
        && !recipe_allowed(
            EffectType::Productivity,
            recipe.is_none_or(|r| r.allow_productivity),
        )
    {
        return false;
    }
    if effect.quality > 0.0
        && !recipe_allowed(EffectType::Quality, recipe.is_none_or(|r| r.allow_quality))
    {
        return false;
    }
    // 能耗/污染：正面 = 降低（< 0），即减能耗/减污染需要许可。
    if effect.consumption < 0.0
        && !recipe_allowed(
            EffectType::Consumption,
            recipe.is_none_or(|r| r.allow_consumption),
        )
    {
        return false;
    }
    if effect.pollution < 0.0
        && !recipe_allowed(
            EffectType::Pollution,
            recipe.is_none_or(|r| r.allow_pollution),
        )
    {
        return false;
    }
    true
}

/// Whether saved equipment participates in production on this receiver.
/// A disabled channel can still have an editable, reusable loadout. This
/// does not test slot capacity, module compatibility or the size of a bonus.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModuleReception {
    pub modules: bool,
    pub beacons: bool,
}

impl ModuleReception {
    pub fn on(store: &PrototypeStore, machine: &str) -> Self {
        Self::of(machine_host(store, machine).and_then(ModuleHost::receiver))
    }

    pub fn of(receiver: Option<&EffectReceiver>) -> Self {
        Self {
            modules: receiver.is_none_or(|r| r.uses_module_effects),
            beacons: receiver.is_none_or(|r| r.uses_beacon_effects),
        }
    }
}

impl crate::mechanic::MechanicComponents<'_> {
    /// Only report an exception to the saved loadout. Keep the common case
    /// sparse, and never turn a derived receiver setting into document state.
    pub fn restricted_reception(self, store: &PrototypeStore) -> Option<ModuleReception> {
        let config = self.modules?;
        if config.modules.is_empty() && config.beacons.is_empty() {
            return None;
        }
        let active = ModuleReception::on(store, &self.machine?.id);
        ((!active.modules && !config.modules.is_empty())
            || (!active.beacons && config.beacons.iter().any(|b| b.count > 0)))
        .then_some(active)
    }
}

#[derive(Clone, Copy)]
pub enum ModuleHost<'a> {
    Crafting(&'a CraftingMachineComponent, Option<&'a RecipeComponent>),
    Drill(&'a MiningDrillComponent),
    Beacon(&'a BeaconComponent),
}

impl<'a> ModuleHost<'a> {
    pub fn accepts(self, module: &ModuleComponent) -> bool {
        match self {
            Self::Crafting(m, recipe) => module_allowed(
                module,
                &m.allowed_module_categories,
                &m.allowed_effects,
                recipe,
            ),
            Self::Drill(m) => module_allowed(
                module,
                &m.allowed_module_categories,
                &m.allowed_effects,
                None,
            ),
            Self::Beacon(m) => module_allowed(
                module,
                &m.allowed_module_categories,
                &m.allowed_effects,
                None,
            ),
        }
    }

    pub fn receiver(self) -> Option<&'a EffectReceiver> {
        match self {
            Self::Crafting(m, _) => m.effect_receiver.as_ref(),
            Self::Drill(m) => m.effect_receiver.as_ref(),
            Self::Beacon(_) => None,
        }
    }

    pub fn reception(self) -> ModuleReception {
        ModuleReception::of(self.receiver())
    }

    pub fn slots(self, store: &PrototypeStore, quality: &str) -> usize {
        let q = || {
            store
                .get(PrototypeGroup::Quality, quality)?
                .component::<QualityComponent>()
        };
        let (base, bonus) = match self {
            Self::Crafting(m, _) => (
                m.module_slots.unwrap_or(0),
                m.quality_affects_module_slots.then(|| {
                    // An explicit zero overrides the quality prototype's bonus.
                    m.module_slots_quality_bonus
                        .get(quality)
                        .copied()
                        .or_else(|| q().map(QualityComponent::crafting_machine_module_slots_bonus))
                        .unwrap_or_default()
                }),
            ),
            Self::Drill(m) => (
                m.module_slots.unwrap_or(0),
                m.quality_affects_module_slots
                    .then(|| q().map_or(0, QualityComponent::mining_drill_module_slots_bonus)),
            ),
            Self::Beacon(m) => (
                m.module_slots,
                m.quality_affects_module_slots
                    .then(|| q().map_or(0, QualityComponent::beacon_module_slots_bonus)),
            ),
        };
        usize::from(base) + usize::from(bonus.unwrap_or(0))
    }

    /// Missing IDs are handled by the document's context/migration policy.
    /// Here we reject only demonstrable conflicts with known prototypes.
    fn check_modules<'b>(
        self,
        store: &PrototypeStore,
        device: &IdWithQuality,
        copies: usize,
        modules: impl Iterator<Item = (&'b IdWithQuality, usize)>,
    ) -> Result<(), String> {
        let slots = self
            .slots(store, &device.quality)
            .checked_mul(copies)
            .ok_or("插件总槽位数溢出")?;
        if slots == 0 && matches!(self, Self::Beacon(_)) && store.beacon_slots_missing(&device.id) {
            // Preserve the tower's power demand. Its effective slot count
            // remains zero in the effect calculation, so it grants no gain.
            return Ok(());
        }
        let mut remaining = slots;
        for (id, count) in modules {
            if count == 0 {
                continue;
            }
            remaining = remaining.checked_sub(count).ok_or_else(|| {
                format!(
                    "{}（{}）的插件数量超过 {slots} 槽",
                    device.id, device.quality
                )
            })?;
            let Some(item) = store.item(&id.id) else {
                continue;
            };
            let Some(module) = item.component::<ModuleComponent>() else {
                return Err(format!("物品 {} 不是可用插件", id.id));
            };
            if !self.accepts(module) {
                return Err(format!(
                    "{}（{}）的设备或配方不支持插件 {}",
                    device.id, device.quality, id.id
                ));
            }
        }
        Ok(())
    }

    /// Already-installed modules stay in the document, including disabled
    /// receivers. Check only those that can affect this row's expansion.
    pub fn check_installed(
        self,
        store: &PrototypeStore,
        machine: &IdWithQuality,
        config: &ModuleConfig,
    ) -> Result<(), String> {
        let active = self.reception();
        if !config.modules.is_empty() && active.modules {
            self.check_modules(store, machine, 1, config.modules.iter().map(|id| (id, 1)))?;
        }
        if !config.beacons.is_empty() && active.beacons {
            check_beacons(store, &config.beacons)?;
            check_beacon_channels(store, &machine.id, &config.beacons)?;
        }
        Ok(())
    }
}

impl BeaconConfig {
    /// A manual row represents its own number of towers. A template
    /// describes a single tower before placement determines its count.
    pub fn check_modules(&self, store: &PrototypeStore, towers: usize) -> Result<(), String> {
        if towers > 0
            && let Some(entity) = store.entity(&self.beacon.id)
        {
            let Some(tower) = entity.component::<BeaconComponent>() else {
                return Err(format!("实体 {} 不是可用插件塔", self.beacon.id));
            };
            ModuleHost::Beacon(tower).check_modules(
                store,
                &self.beacon,
                towers,
                self.modules.iter().map(|(id, count)| (id, *count)),
            )?;
        }
        Ok(())
    }
}

/// Each row has its own capacity, even for a repeated beacon prototype.
pub fn check_beacons(store: &PrototypeStore, beacons: &[BeaconConfig]) -> Result<(), String> {
    let mut total = 0usize;
    for b in beacons {
        total = total.checked_add(b.count).ok_or("插件塔总数溢出")?;
        b.check_modules(store, b.count)?;
    }
    Ok(())
}

/// Read the actual recipient. Recipe restrictions, when applicable, are
/// added by the caller. Having no recipe does not imply a mining drill.
pub fn machine_host<'a>(store: &'a PrototypeStore, machine: &str) -> Option<ModuleHost<'a>> {
    let record = store.entity(machine)?;
    record
        .component()
        .map(|m| ModuleHost::Crafting(m, None))
        .or_else(|| record.component().map(ModuleHost::Drill))
}

impl ModuleConfig {
    /// Project the installed loadout without touching the editable template.
    /// A slot with zero towers is also a draft, including any saved contents.
    /// Ordinary generated configurations stay borrowed.
    pub fn installed(&self, store: &PrototypeStore, machine: &str) -> Cow<'_, Self> {
        if self.modules.is_empty() && self.beacons.is_empty() {
            return Cow::Borrowed(self);
        }
        self.for_reception(ModuleReception::on(store, machine))
    }

    fn for_reception(&self, enabled: ModuleReception) -> Cow<'_, Self> {
        if (enabled.modules || self.modules.is_empty())
            && self
                .beacons
                .iter()
                .all(|b| enabled.beacons && b.count > 0 && b.modules.iter().all(|(_, n)| *n > 0))
        {
            return Cow::Borrowed(self);
        }
        Cow::Owned(Self {
            modules: if enabled.modules {
                self.modules.clone()
            } else {
                Vec::new()
            },
            beacons: self
                .towers(enabled)
                .cloned()
                .map(|mut b| {
                    // Adding a slot in the editor initially selects zero copies.
                    // An empty *tower* still costs energy and affects profiles.
                    b.modules.retain(|(_, n)| *n > 0);
                    b
                })
                .collect(),
        })
    }

    pub(crate) fn same_installed(
        &self,
        other: &Self,
        store: &PrototypeStore,
        machine: &str,
    ) -> bool {
        let enabled = ModuleReception::on(store, machine);
        self.for_reception(enabled) == other.for_reception(enabled)
    }

    fn towers(&self, enabled: ModuleReception) -> impl Iterator<Item = &BeaconConfig> {
        let towers = if enabled.beacons {
            self.beacons.as_slice()
        } else {
            &[]
        };
        towers.iter().filter(|b| b.count > 0)
    }

    /// Only the physical towers assigned to this row cost power, heating and space.
    pub fn placed_beacons(
        &self,
        store: &PrototypeStore,
        machine: &str,
    ) -> impl Iterator<Item = &BeaconConfig> {
        let enabled = if self.beacons.is_empty() {
            ModuleReception::of(None)
        } else {
            ModuleReception::on(store, machine)
        };
        self.towers(enabled)
    }
}

/// Templates have no receiver. Resolve channels only when the actual machine
/// is known, and leave unused tower rows on non-receiving machines inert.
pub fn beacon_channel_rules<'a>(
    store: &'a PrototypeStore,
    machine: &str,
) -> Option<metatorio_data::store::ForceRules<'a>> {
    let rules = store.restrictions().filter(|r| r.has_beacon_channels())?;
    machine_host(store, machine)?
        .reception()
        .beacons
        .then_some(rules)
}

/// Only the player's physical towers occupy channels. A scripted effect can
/// change the distribution profile but adds no tower to this configuration.
pub fn check_beacon_channels(
    store: &PrototypeStore,
    machine: &str,
    beacons: &[BeaconConfig],
) -> Result<(), String> {
    if beacons.is_empty() || matches!(beacons, [tower] if tower.count <= 1) {
        return Ok(());
    }
    if let Some(rules) = beacon_channel_rules(store, machine) {
        rules.check_beacon_channels(
            machine,
            beacons.iter().map(|b| (b.beacon.id.as_str(), b.count)),
        )?;
    }
    Ok(())
}

pub fn effective_module_slots(store: &PrototypeStore, machine: &str, quality: &str) -> usize {
    machine_host(store, machine).map_or(0, |m| m.slots(store, quality))
}

pub fn effective_beacon_module_slots(store: &PrototypeStore, id: &IdWithQuality) -> usize {
    store
        .entity(&id.id)
        .and_then(|r| r.component::<BeaconComponent>())
        .map_or(2, |m| ModuleHost::Beacon(m).slots(store, &id.quality))
}
