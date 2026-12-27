//! Production actions update only the role(s) they own. The immutable
//! components come from the previous frame. The working World is private
//! until the whole command (including any dependent edits) succeeds.
use super::*;
use crate::state::*;

pub(in crate::state) fn apply(
    world: &mut World,
    entity: Entity,
    id: MechanicId,
    before: MechanicComponents<'_>,
    action: MechanicAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    Local {
        world,
        entity,
        id,
        before,
        store,
    }
    .apply(action)
}

/// A new machine can require fewer modules. Avoid detaching the heavy
/// configuration column when the current loadout fits.
pub(in crate::state) fn repair(
    world: &mut World,
    entity: Entity,
    selected: Option<IdWithQuality>,
    max: usize,
) -> bool {
    if let Some(machine) = selected {
        world.insert(entity, Machine(machine));
    }
    let installed = world.get::<InstalledModules>(entity).expect("module role");
    if installed.value().modules.len() <= max {
        return false;
    }
    world
        .get_mut::<InstalledModules>(entity)
        .unwrap()
        .edit()
        .modules
        .truncate(max);
    true
}

struct Local<'a> {
    world: &'a mut World,
    entity: Entity,
    id: MechanicId,
    before: MechanicComponents<'a>,
    store: Option<&'a PrototypeStore>,
}

impl Local<'_> {
    fn set<T: Clone + Send + Sync + PartialEq + 'static>(
        &mut self,
        value: T,
    ) -> Result<bool, RuntimeError> {
        let previous = self
            .world
            .get::<T>(self.entity)
            .ok_or(RuntimeError::InvalidOperation("该机制没有所需的生产组件"))?;
        if previous == &value {
            return Ok(false);
        }
        self.world.insert(self.entity, value);
        Ok(true)
    }

    fn set_fuel(&mut self, fuel: Option<Fuel>) -> Result<bool, RuntimeError> {
        if let (Some(store), Some(value)) = (self.store, fuel.as_ref()) {
            crate::validate::burner_choice(store, self.id, self.before, value)?;
        }
        if self.before.fuel.is_none() {
            return Err(RuntimeError::InvalidOperation("该机制没有燃料选项"));
        }
        self.set(FuelSlot(fuel))
    }

    fn legacy_fuel(&mut self, t: Option<i32>) -> Result<bool, RuntimeError> {
        // Older clients sent this for solid and automatic fuel too.
        if !matches!(self.before.references().fuel, Some(Fuel::Fluid { .. })) {
            return Ok(false);
        }
        self.temperature(TemperatureEdit::Fuel(t))
    }

    fn temperature(&mut self, edit: TemperatureEdit) -> Result<bool, RuntimeError> {
        let fields = self.before.temperature_fields(self.store);
        match edit {
            TemperatureEdit::Input(t) => {
                fields
                    .input
                    .ok_or(RuntimeError::InvalidOperation("该机制不支持输入温度"))?;
                self.set(InputTemperature(t))
            }
            TemperatureEdit::Output(t) => {
                fields
                    .output
                    .ok_or(RuntimeError::InvalidOperation("该机制不支持自定义输出温度"))?;
                self.set(OutputTemperature(t))
            }
            TemperatureEdit::Fuel(t) => {
                let value = fields
                    .fuel
                    .ok_or(RuntimeError::InvalidOperation("设备需要匹配的显热流体燃料"))?;
                if *value == t {
                    return Ok(false);
                }
                let slot = self
                    .world
                    .get_mut::<FuelSlot>(self.entity)
                    .expect("fuel role");
                let Some(Fuel::Fluid { temperature, .. }) = &mut slot.0 else {
                    unreachable!("checked fluid fuel")
                };
                *temperature = t;
                Ok(true)
            }
            TemperatureEdit::Heat(t) => {
                let (_, floor) = fields
                    .heat
                    .ok_or(RuntimeError::InvalidOperation("该机制不使用热网供热"))?;
                crate::validate::validate_heat_temperature(t, floor)?;
                self.set(HeatTemperature(t))
            }
        }
    }

    fn modules(&mut self, action: ModuleAction) -> Result<bool, RuntimeError> {
        let (Some(machine), Some(config)) = (self.before.machine, self.before.modules) else {
            return Err(RuntimeError::InvalidOperation("该机制没有插件配置"));
        };
        let site = match self.before.recipe {
            Some(recipe) => ModuleSite::Recipe(machine, recipe),
            None => ModuleSite::Mining(machine),
        };
        let mut proposed = config.clone();
        if !apply_module_action(&mut proposed, action, self.store, site)? {
            return Ok(false);
        }
        self.world
            .insert(self.entity, InstalledModules::new(proposed));
        Ok(true)
    }

    fn apply(mut self, action: MechanicAction) -> Result<bool, RuntimeError> {
        use metatorio_core::mechanic::MechanicKind as Kind;
        match (action, self.before.kind) {
            (MechanicAction::SetTemperature(edit), _) => self.temperature(edit),
            (MechanicAction::Recipe(action), Kind::Recipe) => match action {
                RecipeMechanicAction::SetRecipe { recipe } => self.set(Recipe(recipe)),
                RecipeMechanicAction::SetMachine { machine } => self.set(Machine(machine)),
                RecipeMechanicAction::SetFuel { fuel } => self.set_fuel(fuel),
                RecipeMechanicAction::SetFuelTemperature { temperature } => {
                    self.legacy_fuel(temperature)
                }
                RecipeMechanicAction::Module(action) => self.modules(action),
            },
            (MechanicAction::Mining(action), Kind::Mining) => match action {
                MiningMechanicAction::SetResource { resource } => self.set(Resource(resource)),
                MiningMechanicAction::SetMachine { machine } => self.set(Machine(machine)),
                MiningMechanicAction::SetFuel { fuel } => self.set_fuel(fuel),
                MiningMechanicAction::SetFuelTemperature { temperature } => {
                    self.legacy_fuel(temperature)
                }
                MiningMechanicAction::Module(action) => self.modules(action),
            },
            (MechanicAction::Spoil(SpoilMechanicAction::SetItem { item }), Kind::Spoil)
            | (MechanicAction::Plant(PlantMechanicAction::SetSeed { seed: item }), Kind::Plant)
            | (
                MechanicAction::VirtualScience(ItemFuelMechanicAction::SetItem { item }),
                Kind::VirtualScience,
            )
            | (
                MechanicAction::ItemFuel(ItemFuelMechanicAction::SetItem { item }),
                Kind::ItemFuel,
            )
            | (
                MechanicAction::TileDispose(TileDisposeMechanicAction::SetItem { item }),
                Kind::TileDispose,
            )
            | (
                MechanicAction::ItemLaunch(ItemLaunchMechanicAction::SetItem { item }),
                Kind::ItemLaunch,
            ) => self.set(Item(item)),
            (
                MechanicAction::ItemLaunch(ItemLaunchMechanicAction::SetWeightMode { weight_mode }),
                Kind::ItemLaunch,
            ) => self.set(WeightMode(weight_mode)),
            (MechanicAction::Generator(action), Kind::Generator) => {
                let burns_items = |id: &str| {
                    self.store.and_then(|s| s.entity(id)).is_some_and(|r| {
                        r.component::<metatorio_data::BurnerGeneratorComponent>()
                            .is_some()
                    })
                };
                match action {
                    GeneratorMechanicAction::SetGenerator { generator } => {
                        let burner = burns_items(&generator.id);
                        let mut changed = self.set(Machine(generator))?;
                        if burner {
                            changed |= self.set(Fluid(String::new()))?;
                            changed |= self.set(InputTemperature(None))?;
                        }
                        Ok(changed)
                    }
                    GeneratorMechanicAction::SetFluid { .. }
                        if burns_items(&self.before.machine.unwrap().id) =>
                    {
                        Err(RuntimeError::InvalidOperation(
                            "固体燃料发电机没有流体入口，不能编辑流体或温度",
                        ))
                    }
                    GeneratorMechanicAction::SetFluid { fluid } => self.set(Fluid(fluid)),
                    GeneratorMechanicAction::SetTemperature { temperature } => {
                        self.temperature(TemperatureEdit::Input(temperature))
                    }
                }
            }
            (MechanicAction::Boiler(action), Kind::Boiler) => match action {
                BoilerMechanicAction::SetBoiler { boiler } => {
                    if self.before.machine.unwrap().id != boiler.id {
                        self.set(HeatTemperature(None))?;
                    }
                    self.set(Machine(boiler))
                }
                BoilerMechanicAction::SetFluid { fluid } => self.set(Fluid(fluid)),
                BoilerMechanicAction::SetTemperature { temperature } => {
                    self.temperature(TemperatureEdit::Input(temperature))
                }
                BoilerMechanicAction::SetOutputTemperature { temperature } => {
                    self.temperature(TemperatureEdit::Output(temperature))
                }
                BoilerMechanicAction::SetHeatTemperature { temperature } => {
                    self.temperature(TemperatureEdit::Heat(temperature))
                }
                BoilerMechanicAction::SetFuel { fuel } => self.set_fuel(fuel),
                BoilerMechanicAction::SetFuelTemperature { temperature } => {
                    self.legacy_fuel(temperature)
                }
            },
            (MechanicAction::FusionGenerator(action), Kind::FusionGenerator) => {
                use crate::message::FusionGeneratorMechanicAction;
                match action {
                    FusionGeneratorMechanicAction::SetGenerator { generator } => {
                        self.set(Machine(generator))
                    }
                    FusionGeneratorMechanicAction::SetTemperature { temperature } => {
                        self.temperature(TemperatureEdit::Input(temperature))
                    }
                }
            }
            (MechanicAction::Reactor(action), Kind::Reactor)
            | (MechanicAction::FusionReactor(action), Kind::FusionReactor) => match action {
                ReactorMechanicAction::SetReactor { reactor } => self.set(Machine(reactor)),
                ReactorMechanicAction::SetFuel { fuel } => self.set_fuel(fuel),
                ReactorMechanicAction::SetNeighbours { neighbours } => {
                    self.set(Neighbours(neighbours))
                }
            },
            (MechanicAction::Solar(action), Kind::Solar) => match action {
                SolarMechanicAction::SetSolarPanel { solar_panel } => {
                    self.set(Machine(solar_panel))
                }
                SolarMechanicAction::SetAccumulator { accumulator } => {
                    self.set(Accumulator(accumulator))
                }
            },
            (
                MechanicAction::FluidFuel(FluidFuelMechanicAction::SetFluid { fluid }),
                Kind::FluidFuel,
            )
            | (
                MechanicAction::FluidHeat(FluidHeatMechanicAction::SetFluid { fluid }),
                Kind::FluidHeat,
            ) => {
                if fluid.is_empty() {
                    return Err(RuntimeError::InvalidValue("流体未选择".to_string()));
                }
                self.set(Fluid(fluid))
            }
            (
                MechanicAction::FluidHeat(FluidHeatMechanicAction::SetTemperature { temperature }),
                Kind::FluidHeat,
            ) => self.temperature(TemperatureEdit::Input(temperature)),
            (
                MechanicAction::TileExtract(TileExtractMechanicAction::SetTile { tile }),
                Kind::TileExtract,
            )
            | (
                MechanicAction::TileDispose(TileDisposeMechanicAction::SetTile { tile }),
                Kind::TileDispose,
            ) => self.set(Tile(tile)),
            (
                MechanicAction::TileExtract(TileExtractMechanicAction::SetMachine { machine }),
                Kind::TileExtract,
            ) => self.set(Machine(machine)),
            (action, _) => Err(RuntimeError::InvalidOperation(match action {
                MechanicAction::SetTemperature(_) => "该机制不支持指定的温度字段",
                MechanicAction::Recipe(_) => "该机制不是 recipe 类型",
                MechanicAction::VirtualScience(_) => "机制类型不匹配",
                MechanicAction::Mining(_) => "该机制不是 mining 类型",
                MechanicAction::Spoil(_) => "该机制不是 spoil 类型",
                MechanicAction::Plant(_) => "该机制不是 plant 类型",
                MechanicAction::ItemFuel(_) => "该机制不是 item-fuel 类型",
                MechanicAction::ItemLaunch(_) => "该机制不是 item-launch 类型",
                MechanicAction::Generator(_) => "该机制不是 generator 类型",
                MechanicAction::Boiler(_) => "该机制不是 boiler 类型",
                MechanicAction::FusionReactor(_) => "该机制不是 fusion-reactor 类型",
                MechanicAction::FusionGenerator(_) => "该机制不是 fusion-generator 类型",
                MechanicAction::Reactor(_) => "该机制不是 reactor 类型",
                MechanicAction::Solar(_) => "该机制不是 solar 类型",
                MechanicAction::FluidFuel(_) => "该机制不是 fluid-fuel 类型",
                MechanicAction::FluidHeat(_) => "该机制不是 fluid-heat 类型",
                MechanicAction::TileExtract(_) => "该机制不是 tile-extract 类型",
                MechanicAction::TileDispose(_) => "该机制不是 tile-dispose 类型",
            })),
        }
    }
}
