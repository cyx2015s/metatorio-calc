use super::{ModuleSite, RuntimeError, missing, module, require_quality};
use metatorio_core::{IdWithQuality, modules::ModuleHost};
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
        let site = match row.recipe {
            Some(recipe) => Self::Recipe(machine, recipe),
            None => Self::Mining(machine),
        };
        Ok((site, config))
    }

    /// Resolve the recipient for both whole replacements and individual
    /// inserts. A recipe can restrict machine slots, never tower contents.
    pub(super) fn device<'s>(
        &self,
        store: &'s PrototypeStore,
        check_recipe: bool,
    ) -> Result<(&'a IdWithQuality, ModuleHost<'s>), RuntimeError> {
        let (machine, recipe) = match *self {
            Self::Recipe(machine, recipe) => (machine, Some(recipe)),
            Self::Mining(machine) => (machine, None),
            Self::Plan(_) => {
                return Err(RuntimeError::InvalidOperation(
                    "插件塔规划模板没有机器插件槽",
                ));
            }
        };
        require_quality(store, &machine.quality)?;
        let device = store
            .entity(&machine.id)
            .ok_or_else(|| missing("设备", &machine.id))?;
        let host = if let Some(r) = recipe {
            let m = device
                .component()
                .ok_or_else(|| missing("制造机", &machine.id))?;
            let recipe = if check_recipe && !r.id.is_empty() {
                Some(
                    store
                        .get(PrototypeGroup::Recipe, &r.id)
                        .and_then(|r| r.component())
                        .ok_or_else(|| missing("配方", &r.id))?,
                )
            } else {
                None
            };
            ModuleHost::Crafting(m, recipe)
        } else {
            ModuleHost::Drill(
                device
                    .component()
                    .ok_or_else(|| missing("采矿机", &machine.id))?,
            )
        };
        Ok((machine, host))
    }

    pub(super) fn unfinished(&self) -> bool {
        matches!(self, Self::Recipe(m, _) | Self::Mining(m) if m.id.is_empty())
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
