//! Physical choices for one manual production row. The caller pins the
//! World and the prototype store together. Picking never expands a row,
//! enumerates loadouts or relaxes a constraint in the eventual edit.
use super::{ModuleSite, RuntimeError, allowed_machines, category, module_edit};
use crate::prototype::{AllowedFuels, allowed_fuels, conversion_input};
use crate::state::read::ReadContent;
use crate::{PrototypeRole as Role, prototype::Inlet};
use metatorio_core::{
    mechanic::{MechanicComponents, MechanicKind},
    modules::ModuleHost,
};
use metatorio_data::{
    MiningDrillComponent, ModuleComponent, ResourceEntityComponent,
    store::{PrototypeGroup, PrototypeStore},
};

/// A field address, independent of the host UI, machine ID and location.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum MechanicPicker {
    /// Query a single installed component by its edit address.
    Prototype(Role),
    Module,
    /// Null adds a group. An index preserves its count and installed modules.
    Beacon {
        beacon: Option<usize>,
    },
    BeaconModule {
        beacon: usize,
    },
    Fuel,
    LaunchSilo,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ModuleOptions {
    pub names: Vec<String>,
    /// Total installed count and capacity, including beacon multiplicity.
    pub used: usize,
    pub slots: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MechanicOptions {
    /// The mode catalog supplies a complete validated selection. Hosts
    /// with a local index use it directly, others request a page.
    Process,
    Prototype {
        role: Role,
        names: Vec<String>,
        /// A separate action. Selecting this very name explicitly pins it.
        #[serde(skip_serializing_if = "Option::is_none")]
        inherited_name: Option<String>,
    },
    Module(ModuleOptions),
    /// A quality can change capacity. These are complete admissible pairs.
    Beacon {
        choices: Vec<metatorio_core::IdWithQuality>,
    },
    Fuel {
        inlet: Inlet,
        names: Vec<String>,
    },
    LaunchSilo {
        names: Vec<String>,
    },
}

impl Role {
    /// Only a fixed working inlet has an unbound, resolved form. Missing
    /// prototypes, conversion inputs and open ports cannot supply a default.
    pub(crate) fn inherited_name<'s>(
        self,
        store: &'s PrototypeStore,
        row: MechanicComponents<'_>,
    ) -> Option<&'s str> {
        if self != Self::Fluid || row.fluid.is_none() {
            return None;
        }
        let name = row.inlet_filter(store)?;
        row.accepts_working_fluid(store, name).then_some(name)
    }
}

fn compatible(store: &PrototypeStore, host: ModuleHost<'_>) -> Vec<String> {
    let mut names = store
        .query::<ModuleComponent>()
        .filter(|(r, module)| r.group == PrototypeGroup::Item && host.accepts(module))
        .map(|(item, _)| item.name.clone())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}

/// None means the row can accept a draft before the recipient is selected.
/// A known machine that accepts nothing returns an explicit empty list.
pub fn module_options(
    store: &PrototypeStore,
    row: MechanicComponents<'_>,
    beacon: Option<usize>,
) -> Result<Option<ModuleOptions>, RuntimeError> {
    let (site, config) = ModuleSite::of(row)?;
    let (host, used, slots) = if let Some(index) = beacon {
        let b = config
            .beacons
            .get(index)
            .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".into()))?;
        site.accepts_towers(store)?;
        let host = module_edit::tower(store, &b.beacon)?;
        let overflow = || RuntimeError::InvalidValue("插件塔或塔内插件总数溢出".into());
        let used = b
            .modules
            .iter()
            .try_fold(0usize, |total, (_, n)| total.checked_add(*n))
            .ok_or_else(overflow)?;
        (
            host,
            used,
            host.slots(store, &b.beacon.quality)
                .checked_mul(b.count)
                .ok_or_else(overflow)?,
        )
    } else {
        if site.unfinished() {
            return Ok(None);
        }
        let (machine, host) = site.device(store, true)?;
        let used = config.modules.len();
        if host.receiver().is_some_and(|r| !r.uses_module_effects) {
            return Ok(Some(ModuleOptions {
                names: vec![],
                used,
                slots: 0,
            }));
        }
        (host, used, host.slots(store, &machine.quality))
    };
    Ok(Some(ModuleOptions {
        names: if slots == 0 {
            vec![]
        } else {
            compatible(store, host)
        },
        used,
        slots,
    }))
}

/// Only the tower identity changes. Run the same transition as the reducer:
/// a retained loadout can fit one grade and overflow another. The user can
/// fix one group even if unrelated groups still need attention.
pub fn beacon_options(
    store: &PrototypeStore,
    row: MechanicComponents<'_>,
    beacon: Option<usize>,
) -> Result<Vec<metatorio_core::IdWithQuality>, RuntimeError> {
    let (site, config) = ModuleSite::of(row)?;
    if beacon.is_some_and(|i| i >= config.beacons.len()) {
        return Err(RuntimeError::InvalidValue("插件塔下标越界".into()));
    }
    let mut out = Vec::new();
    let order = store.quality_order();
    let grades = order
        .iter()
        .map(String::as_str)
        .chain(order.is_empty().then_some(metatorio_core::NORMAL_QUALITY));
    for (tower, _) in store.query::<metatorio_data::BeaconComponent>() {
        if tower.group != PrototypeGroup::Entity {
            continue;
        }
        for grade in grades.clone() {
            let choice = metatorio_core::IdWithQuality::new(&tower.name, grade);
            if let Ok(next) = site.tower_choice(Some(store), &config.beacons, beacon, choice) {
                out.push(next.beacon);
            }
        }
    }
    // Preserve the installed quality order within each model.
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

impl MechanicPicker {
    /// Cargo has an unrestricted item slot, not a launch-product conversion.
    pub fn for_content(
        self,
        store: &PrototypeStore,
        content: ReadContent<'_>,
    ) -> Result<Option<MechanicOptions>, RuntimeError> {
        match content {
            ReadContent::Local(row) => self.options(store, row),
            ReadContent::Cargo(_, _) => match self {
                Self::Prototype(Role::Item) => Ok(None),
                _ => Err(RuntimeError::InvalidOperation("运输机制没有此字段")),
            },
        }
    }

    /// Some(empty) excludes every entry. None means no name filter is
    /// required (for example, a draft without a selected device).
    pub fn options(
        self,
        store: &PrototypeStore,
        row: MechanicComponents<'_>,
    ) -> Result<Option<MechanicOptions>, RuntimeError> {
        use MechanicOptions as Choices;
        let missing = || RuntimeError::InvalidOperation("该机制没有此选择字段");
        if let Self::Prototype(role) = self
            && (!row.valid_shape() || !Role::on(row).any(|present| present == role))
        {
            return Err(missing());
        }
        let list = |role: Role, names| Choices::Prototype {
            role,
            names,
            inherited_name: role.inherited_name(store, row).map(str::to_owned),
        };
        let machine = || row.machine.map(|m| m.id.as_str()).ok_or_else(missing);
        let inputs = |group| {
            let mut names: Vec<_> = store
                .group(group)
                .filter(|r| conversion_input(row.kind, *r).is_ok())
                .map(|r| r.name.clone())
                .collect();
            names.sort_unstable();
            names
        };
        Ok(Some(match self {
            Self::Prototype(Role::Machine) => {
                let work = row
                    .recipe
                    .map(|r| r.id.as_str())
                    .or(row.resource.map(String::as_str));
                list(
                    Role::Machine,
                    allowed_machines(store, row.kind, work.unwrap_or(""))?,
                )
            }
            Self::Prototype(Role::Resource) => {
                let Some(drill) = store
                    .entity(machine()?)
                    .and_then(|r| r.component::<MiningDrillComponent>())
                else {
                    return Ok(None);
                };
                // Changing the work can reselect the machine in the same
                // transaction. Filtering by the old drill alone would trap
                // a solid mine forever, even when a pumpjack is available.
                // Unknown categories can keep a manual choice but cannot
                // justify automatic selection of a different drill.
                let alternatives: Vec<_> = store
                    .query::<MiningDrillComponent>()
                    .filter(|(r, _)| r.group == PrototypeGroup::Entity)
                    .map(|(_, drill)| drill)
                    .collect();
                let mut names: Vec<_> = store
                    .query::<ResourceEntityComponent>()
                    .filter(|(r, ore)| {
                        r.group == PrototypeGroup::Entity
                            && (drill.supports_resource(ore) != Some(false)
                                || alternatives
                                    .iter()
                                    .any(|d| d.supports_resource(ore) == Some(true)))
                    })
                    .map(|(r, _)| r.name.clone())
                    .collect();
                names.sort_unstable();
                list(Role::Resource, names)
            }
            Self::Module => return Ok(module_options(store, row, None)?.map(Choices::Module)),
            Self::Beacon { beacon } => Choices::Beacon {
                choices: beacon_options(store, row, beacon)?,
            },
            Self::BeaconModule { beacon } => {
                return Ok(module_options(store, row, Some(beacon))?.map(Choices::Module));
            }
            Self::Fuel => {
                row.fuel.ok_or_else(missing)?;
                match allowed_fuels(store, row.kind, machine()?)
                    .ok_or(RuntimeError::InvalidOperation("当前设备没有可选的燃料入口"))?
                {
                    AllowedFuels::Item(names) => Choices::Fuel {
                        inlet: Inlet::Item,
                        names,
                    },
                    AllowedFuels::Fluid(names) => Choices::Fuel {
                        inlet: Inlet::Fluid,
                        names,
                    },
                }
            }
            Self::Prototype(Role::Item) => {
                if row.kind == MechanicKind::TileDispose {
                    return Ok(None);
                }
                let mut names = inputs(PrototypeGroup::Item);
                if let Some(name) = row.launch.and_then(metatorio_core::LaunchChoice::silo) {
                    let silo = super::launch_silo(store, name)?;
                    names.retain(|item| {
                        metatorio_core::expand::launch_batch(store, item, silo).is_some()
                    });
                }
                list(Role::Item, names)
            }
            Self::LaunchSilo => {
                row.launch.ok_or_else(missing)?;
                let item = &row.item.ok_or_else(missing)?.id;
                let mut names = store
                    .query::<metatorio_data::RocketSiloComponent>()
                    .filter(|(r, silo)| {
                        r.group == PrototypeGroup::Entity
                            && (item.is_empty()
                                || metatorio_core::expand::launch_batch(store, item, silo)
                                    .is_some())
                    })
                    .map(|(r, _)| r.name.clone())
                    .collect::<Vec<_>>();
                names.sort_unstable();
                Choices::LaunchSilo { names }
            }
            Self::Prototype(Role::Tile) if row.kind == MechanicKind::TileDispose => {
                let mut names: Vec<_> = store
                    .group(PrototypeGroup::Tile)
                    .filter(|r| super::can_dispose(store, &r.name))
                    .map(|r| r.name.clone())
                    .collect();
                names.sort_unstable();
                list(Role::Tile, names)
            }
            // A process has no independent name mask. Read complete,
            // installed tuples (not the names of the machines they own).
            Self::Prototype(Role::Process) => Choices::Process,
            Self::Prototype(Role::Recipe | Role::Accumulator | Role::Tile) => {
                return Ok(None);
            }
            Self::Prototype(Role::Fluid) => {
                if matches!(row.kind, MechanicKind::FluidFuel | MechanicKind::FluidHeat) {
                    let mut names = inputs(PrototypeGroup::Fluid);
                    if row.kind == MechanicKind::FluidHeat
                        && let Some(t) = row.input.copied().flatten()
                    {
                        names.retain(|name| super::heat_grade(store, name, t).is_ok());
                    }
                    return Ok(Some(list(Role::Fluid, names)));
                }
                let name = machine()?;
                if row.kind == MechanicKind::Generator
                    && category::generator(store, name)?.is_some()
                {
                    return Err(missing());
                }
                return Ok(row.working_fluids(store).map(|carriers| {
                    let mut names: Vec<_> = carriers.map(str::to_owned).collect();
                    names.sort_unstable();
                    list(Role::Fluid, names)
                }));
            }
        }))
    }
}
