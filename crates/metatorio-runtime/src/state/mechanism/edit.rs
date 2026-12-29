//! Read each role from the private working World, including earlier writes
//! in the same replacement. Nothing is published until the command succeeds.
use super::*;
use crate::state::*;

pub(in crate::state) fn apply(
    world: &mut World,
    entity: Entity,
    id: MechanicId,
    action: MechanicAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    Production {
        world,
        entity,
        id,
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
) {
    if let Some(machine) = selected {
        world.insert(entity, Machine(machine));
    }
    let installed = world.get::<InstalledModules>(entity).expect("module role");
    if installed.value().modules.len() <= max {
        return;
    }
    world
        .get_mut::<InstalledModules>(entity)
        .unwrap()
        .edit()
        .modules
        .truncate(max);
}

struct Production<'a> {
    world: &'a mut World,
    entity: Entity,
    id: MechanicId,
    store: Option<&'a PrototypeStore>,
}

impl Production<'_> {
    fn local(&self) -> Result<MechanicComponents<'_>, RuntimeError> {
        super::query(self.world, self.entity)
            .ok_or(RuntimeError::InvalidOperation("轨道货运不支持普通机制编辑"))
    }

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
        let before = self.local()?;
        if let (Some(store), Some(value)) = (self.store, fuel.as_ref()) {
            crate::validate::fuel_choice(store, self.id, before, value)?;
        }
        if before.fuel.is_none() {
            return Err(RuntimeError::InvalidOperation("该机制没有燃料选项"));
        }
        self.set(FuelSlot(fuel))
    }

    fn temperature(&mut self, edit: TemperatureEdit) -> Result<bool, RuntimeError> {
        let fields = self.local()?.temperature_fields(self.store);
        match edit {
            TemperatureEdit::Input(t) => {
                fields
                    .input
                    .ok_or(RuntimeError::InvalidOperation("该机制不支持输入温度"))?;
                if let Some(store) = self.store {
                    let row = self.local()?;
                    if row.kind == metatorio_core::mechanic::MechanicKind::FluidHeat
                        && let Some(fluid) = row.fluid
                    {
                        crate::validate::check_heat_grade(store, self.id, fluid, t)?;
                    }
                }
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
                    .ok_or(RuntimeError::InvalidOperation("设备需要匹配的流体燃料"))?;
                if *value == t {
                    return Ok(false);
                }
                let Some(Some(Fuel::Fluid { fluid, .. })) = self.local()?.fuel else {
                    unreachable!("checked fluid fuel")
                };
                self.set_fuel(Some(Fuel::Fluid {
                    fluid: fluid.clone(),
                    temperature: t,
                }))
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
        let (site, config) = ModuleSite::of(self.local()?)?;
        let mut proposed = config.clone();
        if !apply_module_action(&mut proposed, action, self.store, site)? {
            return Ok(false);
        }
        self.world
            .insert(self.entity, InstalledModules::new(proposed));
        Ok(true)
    }

    fn burns_items(&self, machine: &IdWithQuality) -> bool {
        self.store
            .and_then(|s| s.entity(&machine.id))
            .is_some_and(|r| {
                r.component::<metatorio_data::BurnerGeneratorComponent>()
                    .is_some()
            })
    }

    fn machine(&mut self, machine: IdWithQuality) -> Result<bool, RuntimeError> {
        use metatorio_core::mechanic::MechanicKind as Kind;
        let mut changed = false;
        if let Some(row) = super::query(self.world, self.entity) {
            if let Some(store) = self.store {
                crate::validate::machine_pair(store, self.id, row, &machine.id)?;
            }
            match row.kind {
                Kind::Process => {
                    return Err(RuntimeError::InvalidOperation("请通过选择生产方式更换设备"));
                }
                // Reselecting a burner also fixes an obsolete inlet in a saved row.
                Kind::Generator if self.burns_items(&machine) => {
                    changed |= self.set(Fluid(String::new()))?;
                    changed |= self.set(InputTemperature(None))?;
                }
                Kind::Boiler if row.machine.is_some_and(|m| m.id != machine.id) => {
                    changed |= self.set(HeatTemperature(None))?;
                }
                _ => {}
            }
        }
        Ok(self.set(Machine(machine))? || changed)
    }

    fn fluid(&mut self, fluid: String) -> Result<bool, RuntimeError> {
        use metatorio_core::mechanic::MechanicKind as Kind;
        let row = self.local()?;
        if let Some(store) = self.store {
            crate::validate::check_inlet(store, self.id, row, &fluid)?;
        }
        match row.kind {
            Kind::Generator if row.machine.is_some_and(|m| self.burns_items(m)) => Err(
                RuntimeError::InvalidOperation("固体燃料发电机没有流体入口，不能编辑流体或温度"),
            ),
            Kind::FluidFuel | Kind::FluidHeat if fluid.is_empty() => {
                Err(RuntimeError::InvalidValue("流体未选择".to_string()))
            }
            _ => self.set(Fluid(fluid)),
        }
    }

    fn apply(mut self, action: MechanicAction) -> Result<bool, RuntimeError> {
        if let (Some(store), Some(kind)) = (
            self.store,
            self.world
                .get::<metatorio_core::mechanic::MechanicKind>(self.entity),
        ) {
            crate::validate::validate_mechanic_site(store, *kind, &action)?;
        }
        match action {
            MechanicAction::SetTemperature(edit) => self.temperature(edit),
            MechanicAction::SetMachine(machine) => self.machine(machine),
            MechanicAction::SetRecipe(recipe) => self.set(Recipe(recipe)),
            MechanicAction::SetProcess(key) => {
                let store = self
                    .store
                    .ok_or(RuntimeError::InvalidOperation("选择生产方式需要游戏数据"))?;
                let machine = key
                    .machine(store)
                    .map_err(RuntimeError::InvalidValue)?
                    .clone();
                let changed = self.set(Process(key))?;
                Ok(self.set(Machine(machine))? || changed)
            }
            MechanicAction::SetResource(resource) => self.set(Resource(resource)),
            MechanicAction::SetFuel(fuel) => self.set_fuel(fuel),
            MechanicAction::Module(action) => self.modules(action),
            MechanicAction::SetItem(item) => self.set(Item(item)),
            MechanicAction::SetFluid(fluid) => self.fluid(fluid),
            MechanicAction::SetTile(tile) => self.set(Tile(tile)),
            MechanicAction::SetAccumulator(value) => self.set(Accumulator(value)),
            MechanicAction::SetNeighbours(value) => self.set(Neighbours(value)),
            MechanicAction::SetLaunch(choice) => self.set(Launch(choice)),
        }
    }
}
