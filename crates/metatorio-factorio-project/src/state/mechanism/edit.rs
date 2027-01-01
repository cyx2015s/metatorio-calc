//! Read each role from the private working World, including earlier writes
//! in the same replacement. Nothing is published until the command succeeds.
use super::*;
use crate::state::*;
use metatorio_factorio_catalog::preset::SelectionEdit;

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

struct Production<'a> {
    world: &'a mut World,
    entity: Entity,
    id: MechanicId,
    store: Option<&'a PrototypeStore>,
}

impl Production<'_> {
    fn components(&self) -> MechanicComponents<'_> {
        super::query(self.world, self.entity).expect("installed production roles")
    }

    fn select_process(
        &mut self,
        pick: metatorio_core::process::ProcessPick,
    ) -> Result<bool, RuntimeError> {
        let old = self.components();
        if old.process.is_none() {
            return Err(RuntimeError::InvalidOperation("该机制没有生产方式组件"));
        }
        let store = self
            .store
            .ok_or(RuntimeError::InvalidOperation("选择生产方式需要游戏数据"))?;
        let mode = pick.get(store).map_err(RuntimeError::InvalidValue)?;
        let (item, peer) = mode.draft_parameters(old.item, old.peer);
        let input = mode
            .inlet()
            .map(|_| old.input.copied().flatten().filter(|&t| mode.accepts(t)));
        let next = MechanicComponents {
            kind: MechanicKind::Process,
            process: Some(&pick.key),
            machine: mode.machine(),
            tile: pick.tile.as_ref(),
            item: item.as_ref(),
            peer: peer.as_ref(),
            input: input.as_ref(),
            ..Default::default()
        };
        if old == next {
            return Ok(false);
        }
        super::write_components(self.world, self.entity, next);
        Ok(true)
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
        let before = self.components();
        if let (Some(store), Some(value)) = (self.store, fuel.as_ref()) {
            metatorio_factorio_model::validate::fuel_choice(store, self.id, before, value)?;
        }
        if before.fuel.is_none() {
            return Err(RuntimeError::InvalidOperation("该机制没有燃料选项"));
        }
        self.set(FuelSlot(fuel))
    }

    fn temperature(&mut self, edit: TemperatureEdit) -> Result<bool, RuntimeError> {
        let fields = self.components().temperature_fields(self.store);
        match edit {
            TemperatureEdit::Input(t) => {
                fields
                    .input
                    .ok_or(RuntimeError::InvalidOperation("该机制不支持输入温度"))?;
                if let Some(store) = self.store {
                    let row = self.components();
                    if row.kind.conversion().is_some()
                        && let Some(fluid) = row.fluid
                    {
                        metatorio_factorio_model::validate::check_heat_grade(
                            store, self.id, fluid, t,
                        )?;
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
                let Some(Some(Fuel::Fluid { fluid, .. })) = self.components().fuel else {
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
        let (site, config) = ModuleSite::of(self.components())?;
        let mut proposed = config.clone();
        if !apply_module_action(&mut proposed, action, self.store, site)? {
            return Ok(false);
        }
        self.world
            .insert(self.entity, InstalledModules::new(proposed));
        Ok(true)
    }

    fn machine(&mut self, machine: IdWithQuality) -> Result<bool, RuntimeError> {
        let row = self.components();
        if row.process.is_some() {
            return Err(RuntimeError::InvalidOperation("请通过选择生产方式更换设备"));
        }
        let Some(previous) = row.machine else {
            return Err(RuntimeError::InvalidOperation("该机制没有所需的生产组件"));
        };
        let Some(store) = self.store else {
            return self.set(Machine(machine));
        };
        metatorio_factorio_model::validate::category::machine_pair(
            store,
            self.id,
            row,
            &machine.id,
        )?;
        let switched = previous.id != machine.id;
        let next = MechanicComponents {
            machine: Some(&machine),
            ..row
        };
        let clear_fuel = next.fuel.and_then(Option::as_ref).is_some_and(|fuel| {
            next.excludes_fuel(store)
                || (switched
                    && metatorio_factorio_model::validate::fuel_choice(store, self.id, next, fuel)
                        .is_err())
        });
        let clear_fluid = next.fluid.is_some() && !next.has_working_fluid(Some(store));
        let clear_heat = next.heat.is_some() && switched;
        let excess = row.modules.filter(|m| !m.modules.is_empty()).and_then(|m| {
            let slots = metatorio_factorio_catalog::prototype::effective_module_slots(
                store,
                &machine.id,
                &machine.quality,
            );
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
        let row = self.components();
        if let Some(store) = self.store {
            metatorio_factorio_model::validate::check_inlet(store, self.id, row, &fluid)?;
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
        if let Some(store) = self.store {
            crate::validate::validate_mechanic_site(store, self.components(), &action)?;
        }
        match action {
            MechanicAction::Inherit(
                role @ metatorio_factorio_catalog::preset::PrototypeRole::Fluid,
            ) => {
                let store = self
                    .store
                    .ok_or(RuntimeError::InvalidOperation("恢复继承需要游戏数据"))?;
                role.inherited_name(store, self.components()).ok_or(
                    RuntimeError::InvalidOperation("这个字段没有可继承的有效原型"),
                )?;
                // Empty is the stored representation of an unbound working
                // fluid. An explicit selection of the same name stays pinned.
                self.set(Fluid(String::new()))
            }
            MechanicAction::Inherit(_) => Err(RuntimeError::InvalidOperation("这个字段不支持继承")),
            MechanicAction::SetTemperature(edit) => self.temperature(edit),
            MechanicAction::Select(SelectionEdit::Machine(machine)) => self.machine(machine),
            MechanicAction::Select(SelectionEdit::Recipe(recipe)) => self.set(Recipe(recipe)),
            MechanicAction::Select(SelectionEdit::Process(key)) => self.select_process(key),
            MechanicAction::Select(SelectionEdit::Resource(resource)) => {
                self.set(Resource(resource))
            }
            MechanicAction::SetFuel(fuel) => self.set_fuel(fuel),
            MechanicAction::Module(action) => self.modules(action),
            MechanicAction::Select(SelectionEdit::Item(item)) => self.set(Item(item)),
            MechanicAction::Select(SelectionEdit::Fluid(fluid)) => self.fluid(fluid),
            MechanicAction::Select(SelectionEdit::Tile(tile)) => self.set(Tile(tile)),
            MechanicAction::Select(SelectionEdit::Accumulator(value)) => {
                self.set(Accumulator(value))
            }
            MechanicAction::SetNeighbours(value) => self.set(Neighbours(value)),
            MechanicAction::SetLaunch(choice) => self.set(Launch(choice)),
            MechanicAction::SetPeer(peer) => {
                let fields = self.components();
                if fields.peer.is_none()
                    && fields
                        .process
                        .zip(self.store)
                        .and_then(|(k, s)| k.get(s).ok())
                        .is_some_and(|mode| mode.connection().is_some())
                {
                    self.world.insert(self.entity, Peer(peer));
                    Ok(true)
                } else {
                    self.set(Peer(peer))
                }
            }
        }
    }
}
