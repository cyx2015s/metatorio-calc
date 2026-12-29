use super::{ModuleSite, RuntimeError, missing, module, require_quality};
use metatorio_core::{BeaconConfig, IdWithQuality, modules::ModuleHost};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};

impl<'a> ModuleSite<'a> {
    /// Resolve the same roles from the committed row (picker) and the
    /// working row (including earlier changes in a compound edit).
    pub(crate) fn of(
        row: metatorio_core::mechanic::MechanicComponents<'a>,
    ) -> Result<(Self, &'a metatorio_core::ModuleConfig), RuntimeError> {
        let (Some(machine), Some(config)) = (row.machine, row.modules) else {
            return Err(RuntimeError::InvalidOperation("该机制没有插件配置"));
        };
        Ok((Self::Device(machine, row.recipe), config))
    }

    /// Resolve the recipient for both whole replacements and individual
    /// inserts. A recipe can restrict machine slots, never tower contents.
    pub(super) fn device<'s>(
        &self,
        store: &'s PrototypeStore,
        check_recipe: bool,
    ) -> Result<(&'a IdWithQuality, ModuleHost<'s>), RuntimeError> {
        let Self::Device(machine, recipe) = *self else {
            return Err(RuntimeError::InvalidOperation(
                "插件塔规划模板没有机器插件槽",
            ));
        };
        require_quality(store, &machine.quality)?;
        let mut host = metatorio_core::modules::machine_host(store, &machine.id)
            .ok_or_else(|| missing("可装插件的设备", &machine.id))?;
        if let Some(r) = recipe {
            let ModuleHost::Crafting(m, _) = host else {
                return Err(missing("制造机", &machine.id));
            };
            if check_recipe && !r.id.is_empty() {
                let selected = store
                    .get(PrototypeGroup::Recipe, &r.id)
                    .and_then(|r| r.component())
                    .ok_or_else(|| missing("配方", &r.id))?;
                host = ModuleHost::Crafting(m, Some(selected));
            }
        }
        Ok((machine, host))
    }

    pub(super) fn unfinished(&self) -> bool {
        matches!(self, Self::Device(m, _) if m.id.is_empty())
    }

    /// A gap is filled with copies of the selected module. Check the last
    /// addressed position before resizing. Do not revalidate stale siblings.
    pub(crate) fn insert_module(
        &self,
        store: &PrototypeStore,
        slot: usize,
        item: &IdWithQuality,
    ) -> Result<(), RuntimeError> {
        if self.unfinished() {
            // Retain the scalar draft workflow until a recipient is chosen.
            return module(store, item).map(|_| ());
        }
        let (machine, host) = self.device(store, true)?;
        machine_modules(store, machine, host, slot, std::slice::from_ref(item))
    }
    pub(crate) fn accepts_towers(&self, store: &PrototypeStore) -> Result<(), RuntimeError> {
        if matches!(self, Self::Plan(_)) || self.unfinished() {
            return Ok(());
        }
        receiver(self.device(store, false)?.1)
    }

    /// A picker and its eventual edit stage exactly the same replacement.
    /// A tower group keeps its own count, loadout and sharing, even when
    /// another group uses the same model and grade. Check only this change.
    pub(crate) fn tower_choice(
        self,
        store: Option<&PrototypeStore>,
        towers: &[BeaconConfig],
        index: Option<usize>,
        choice: IdWithQuality,
    ) -> Result<BeaconConfig, RuntimeError> {
        if choice.id.is_empty() {
            return Err(RuntimeError::InvalidValue("插件塔未选择".into()));
        }
        let mut next = match index {
            Some(i) => towers
                .get(i)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".into()))?
                .clone(),
            None => BeaconConfig::default(),
        };
        next.beacon = choice;
        if let Some(store) = store {
            tower(store, &next.beacon)?;
            if let Some(i) = index {
                if next != towers[i] {
                    super::tower_edit(store, self, towers, i, &next)?;
                }
            } else {
                let proposed = towers.iter().chain([&next]);
                if self.automatic() {
                    super::automatic_layout(store, proposed.clone())?;
                }
                super::effect_count(store, proposed)?;
                self.adding_beacon(store, &next, towers.iter())?;
            }
        }
        Ok(next)
    }

    pub(crate) fn insert_tower_module(
        &self,
        store: &PrototypeStore,
        beacon: &IdWithQuality,
        item: &IdWithQuality,
    ) -> Result<(), RuntimeError> {
        self.accepts_towers(store)?;
        tower_module(store, beacon, tower(store, beacon)?, item)
    }
}

pub(super) fn receiver(host: ModuleHost<'_>) -> Result<(), RuntimeError> {
    if host.receiver().is_some_and(|r| !r.uses_beacon_effects) {
        return Err(RuntimeError::InvalidOperation("该设备不接收插件塔效果"));
    }
    Ok(())
}

pub(super) fn machine_modules(
    store: &PrototypeStore,
    machine: &IdWithQuality,
    host: ModuleHost<'_>,
    start: usize,
    modules: &[IdWithQuality],
) -> Result<(), RuntimeError> {
    if host.receiver().is_some_and(|r| !r.uses_module_effects) {
        return Err(RuntimeError::InvalidOperation("该设备不接收机器插件效果"));
    }
    let slots = host.slots(store, &machine.quality);
    if start.saturating_add(modules.len()) > slots {
        return Err(RuntimeError::InvalidValue(format!(
            "{} 只有 {slots} 个插件槽",
            machine.id
        )));
    }
    for id in modules {
        if !host.accepts(module(store, id)?) {
            return Err(RuntimeError::InvalidValue(format!(
                "设备或配方不支持插件 {}",
                id.id
            )));
        }
    }
    Ok(())
}

pub(super) fn tower<'s>(
    store: &'s PrototypeStore,
    id: &IdWithQuality,
) -> Result<ModuleHost<'s>, RuntimeError> {
    super::require_id(store, PrototypeGroup::Entity, "插件塔", id)?;
    store
        .entity(&id.id)
        .and_then(|r| r.component())
        .map(ModuleHost::Beacon)
        .ok_or_else(|| RuntimeError::InvalidValue(format!("{} 不是插件塔", id.id)))
}

pub(super) fn tower_module(
    store: &PrototypeStore,
    beacon: &IdWithQuality,
    host: ModuleHost<'_>,
    item: &IdWithQuality,
) -> Result<(), RuntimeError> {
    if !host.accepts(module(store, item)?) {
        return Err(RuntimeError::InvalidValue(format!(
            "插件塔 {} 不支持插件 {}",
            beacon.id, item.id
        )));
    }
    Ok(())
}
