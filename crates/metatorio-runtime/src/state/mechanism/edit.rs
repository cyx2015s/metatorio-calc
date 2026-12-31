//! Read each role from the private working World, including earlier writes
//! in the same replacement. Nothing is published until the command succeeds.
use super::*;
use crate::SelectionEdit;
use crate::state::*;

pub(in crate::state) fn apply(
    world: &mut World,
    entity: Entity,
    owner: Entity,
    id: MechanicId,
    action: MechanicAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    Production {
        world,
        entity,
        owner,
        id,
        store,
    }
    .apply(action)
}

struct Production<'a> {
    world: &'a mut World,
    entity: Entity,
    owner: Entity,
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
                    if row.kind.conversion().is_some()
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

    fn machine(&mut self, machine: IdWithQuality) -> Result<bool, RuntimeError> {
        let row = self.local()?;
        if row.process.is_some() {
            return Err(RuntimeError::InvalidOperation("请通过选择生产方式更换设备"));
        }
        let Some(previous) = row.machine else {
            return Err(RuntimeError::InvalidOperation("该机制没有所需的生产组件"));
        };
        let Some(store) = self.store else {
            return self.set(Machine(machine));
        };
        crate::validate::machine_pair(store, self.id, row, &machine.id)?;
        let switched = previous.id != machine.id;
        let next = MechanicComponents {
            machine: Some(&machine),
            ..row
        };
        let clear_fuel = next.fuel.and_then(Option::as_ref).is_some_and(|fuel| {
            next.excludes_fuel(store)
                || (switched && crate::validate::fuel_choice(store, self.id, next, fuel).is_err())
        });
        let clear_fluid = next.fluid.is_some() && !next.has_working_fluid(Some(store));
        let clear_heat = next.heat.is_some() && switched;
        let excess = row.modules.filter(|m| !m.modules.is_empty()).and_then(|m| {
            let slots =
                crate::prototype::effective_module_slots(store, &machine.id, &machine.quality);
            (m.modules.len() > slots).then_some(slots)
        });

        // Every machine change, including one inferred from the selected
        // work, follows this path. Preview reports the same removed fields.
        let mut changed = self.set(Machine(machine))?;
        if clear_fuel {
            changed |= self.set(FuelSlot(None))?;
        }
        if clear_fluid {
            changed |= self.set(Fluid(String::new()))?;
            changed |= self.set(InputTemperature(None))?;
        }
        if clear_heat {
            changed |= self.set(HeatTemperature(None))?;
        }
        if let Some(max) = excess {
            self.world
                .get_mut::<InstalledModules>(self.entity)
                .expect("module role")
                .edit()
                .modules
                .truncate(max);
            changed = true;
        }
        Ok(changed)
    }

    fn fluid(&mut self, fluid: String) -> Result<bool, RuntimeError> {
        let row = self.local()?;
        if let Some(store) = self.store {
            crate::validate::check_inlet(store, self.id, row, &fluid)?;
            if !row.accepts_working_fluid(store, &fluid) {
                return Err(RuntimeError::InvalidValue(format!(
                    "机制 {} 的设备在可用温区内无法使用流体 {fluid}",
                    self.id.0
                )));
            }
        }
        if row.fluid.is_some() && !row.has_working_fluid(self.store) {
            return Err(RuntimeError::InvalidOperation(
                "固体燃料发电机没有流体入口，不能编辑流体或温度",
            ));
        }
        if row.kind.conversion().is_some() && fluid.is_empty() {
            return Err(RuntimeError::InvalidValue("流体未选择".to_string()));
        }
        self.set(Fluid(fluid))
    }

    fn apply(mut self, action: MechanicAction) -> Result<bool, RuntimeError> {
        if let Some(store) = self.store
            && let Some(row) = super::query(self.world, self.entity)
        {
            crate::validate::validate_mechanic_site(store, row, &action)?;
        }
        match action {
            MechanicAction::Inherit(role @ crate::PrototypeRole::Fluid) => {
                let store = self
                    .store
                    .ok_or(RuntimeError::InvalidOperation("恢复继承需要游戏数据"))?;
                role.inherited_name(store, self.local()?)
                    .ok_or(RuntimeError::InvalidOperation(
                        "这个字段没有可继承的有效原型",
                    ))?;
                // Empty is the stored representation of an unbound working
                // fluid. An explicit selection of the same name stays pinned.
                self.set(Fluid(String::new()))
            }
            MechanicAction::Inherit(_) => Err(RuntimeError::InvalidOperation("这个字段不支持继承")),
            MechanicAction::SetTemperature(edit) => self.temperature(edit),
            MechanicAction::Select(SelectionEdit::Machine(machine)) => self.machine(machine),
            MechanicAction::Select(SelectionEdit::Recipe(recipe)) => self.set(Recipe(recipe)),
            MechanicAction::Select(SelectionEdit::Process(key)) => {
                let store = self
                    .store
                    .ok_or(RuntimeError::InvalidOperation("选择生产方式需要游戏数据"))?;
                let mode = super::installation(
                    store,
                    self.world,
                    self.owner,
                    Some(&key),
                    self.world.get::<Location>(self.entity),
                )?
                .expect("installed process");
                let machine = mode.machine().clone();
                let changed = self.set(Process(key))?;
                Ok(self.set(Machine(machine))? || changed)
            }
            MechanicAction::Select(SelectionEdit::Resource(resource)) => {
                self.set(Resource(resource))
            }
            MechanicAction::SetFuel(fuel) => self.set_fuel(fuel),
            MechanicAction::Module(action) => self.modules(action),
            MechanicAction::Select(SelectionEdit::Item(item)) => {
                if self.world.get::<Transport>(self.entity).is_some() {
                    crate::validate::cargo_item(&item)?;
                }
                self.set(Item(item))
            }
            MechanicAction::Select(SelectionEdit::Fluid(fluid)) => self.fluid(fluid),
            MechanicAction::Select(SelectionEdit::Tile(tile)) => self.set(Tile(tile)),
            MechanicAction::Select(SelectionEdit::Accumulator(value)) => {
                self.set(Accumulator(value))
            }
            MechanicAction::SetNeighbours(value) => self.set(Neighbours(value)),
            MechanicAction::SetLaunch(choice) => self.set(Launch(choice)),
            MechanicAction::SetPlatform(platform) => {
                let ground = self
                    .world
                    .get::<metatorio_core::Location>(self.entity)
                    .ok_or(RuntimeError::InvalidOperation("只有轨道货运可以指定平台"))?;
                metatorio_core::OrbitalLink {
                    ground,
                    platform: &platform,
                }
                .check()
                .map_err(RuntimeError::InvalidValue)?;
                self.set(CargoPlatform(platform))
            }
        }
    }
}
