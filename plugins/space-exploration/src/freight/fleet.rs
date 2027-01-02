use super::*;

impl Run<'_> {
    /// Loaded and empty wagons both incur the carriage tariff. Liquids of
    /// different grades cannot share a tank even if their combined volume fits.
    fn load(
        &self,
        cycle: &mut Cycle,
        from: &Zone,
        to: Option<&Zone>,
        hold: &Hold,
        train: Option<(u64, u32, f64)>,
    ) -> Result<(), String> {
        let slots = self.slots(&hold.cargo, true)?;
        let mut seen = HashSet::new();
        let mut tanks = 0.;
        for liquid in &hold.liquids {
            let f = fluid(self.c, &liquid.name)?;
            let temp = Temperature::new(liquid.temperature)
                .filter(|t| (f.default_temperature..=f.max_temperature()).contains(&t.degrees()))
                .ok_or_else(|| format!("{} 的温度超出范围", liquid.name))?;
            if !liquid.amount.is_finite()
                || liquid.amount <= 0.
                || !seen.insert((&liquid.name, temp))
            {
                return Err(format!("{} 的同温装载量须为唯一正数", liquid.name));
            }
            if let Some((_, _, capacity)) = train {
                if capacity <= 0. {
                    return Err("运输流体须编入液罐车厢".into());
                }
                tanks += (liquid.amount / capacity).ceil();
            }
            transfer(
                cycle,
                from,
                to,
                DualVar::fluid(liquid.name.clone(), temp.point()),
                liquid.amount,
            );
        }
        if let Some((room, available, _)) = train {
            if slots > room || tanks > f64::from(available) {
                return Err(format!(
                    "{} 出发需 {slots} 格和 {tanks} 辆液罐车，编组仅有 {room} 格和 {available} 辆",
                    from.name
                ));
            }
        }
        for p in &hold.cargo {
            transfer(
                cycle,
                from,
                to,
                DualVar::item(p.item.clone()),
                f64::from(p.count),
            );
        }
        Ok(())
    }

    pub(super) fn elevator(
        &self,
        seconds: f64,
        train: &Train,
        up: &Hold,
        down: &Hold,
        cable_at_orbit: bool,
    ) -> Result<Cycle, String> {
        if !self.b.orbit_of(self.a) {
            return Err("电梯只能从星球或卫星地面连接到自身轨道".into());
        }
        let mut cycle = Cycle::new(seconds)?;
        let fleet = &self.equipment.fleet;
        if train.engines == 0 || (train.wagons == 0 && train.tanks == 0) {
            return Err("电梯列车至少需要一台机车和一节车厢".into());
        }
        let engine_slots = *fleet.engines.get(&train.engine).ok_or("机车型号无效")?;
        let wagon_slots = if train.wagons == 0 {
            0
        } else {
            *fleet.wagons.get(&train.wagon).ok_or("货车型号无效")?
        };
        let tank = if train.tanks == 0 {
            0.
        } else {
            *fleet.tanks.get(&train.tank).ok_or("液罐车型号无效")?
        };
        let charge = f64::from(train.engines) * (5. + f64::from(engine_slots))
            + f64::from(train.wagons) * (5. + f64::from(wagon_slots))
            + f64::from(train.tanks) * (5. + tank / 650.);
        let slots = u64::from(train.wagons) * u64::from(wagon_slots);
        let load = Some((slots, train.tanks, tank));
        self.load(&mut cycle, self.a, Some(self.b), up, load)?;
        self.load(&mut cycle, self.b, Some(self.a), down, load)?;
        if cycle.transfers.is_empty() {
            return Err("请为上行或下行列车装货".into());
        }
        let radius = self.a.radius.ok_or("电梯基座需要天体半径")?;
        let gravity = 0.25 + 0.75 * radius / 10000.;
        let cables = gravity * (seconds * 0.1 + charge * (0.005 + 0.001));
        let energy = 10e6 * seconds + gravity * charge * (2e6 - 1e6);
        let at = if cable_at_orbit { self.b } else { self.a };
        cycle.item(at, CABLE, -cables);
        cycle.port(self.a, DualVar::electricity(), -energy);
        cycle.fact("安装缆绳", (0.2 * radius).ceil(), "根");
        cycle.fact("单程计费容量", charge, "格");
        cycle.fact("货车容量", slots as f64, "格");
        cycle.fact("液罐总容量", tank * f64::from(train.tanks), "");
        cycle.fact("下行回充", gravity * charge, "MJ");
        cycle.note("一个班次含同一编组上下行各一次，空车也计费。按独占电梯摊入待机消耗，脚本电耗记在地面端。暂未计机车牵引和维护机用电。");
        Ok(cycle)
    }

    pub(super) fn ship(
        &self,
        seconds: f64,
        stress: f64,
        outbound: &Leg,
        inbound: &Leg,
    ) -> Result<Cycle, String> {
        let mut cycle = Cycle::new(seconds)?;
        if !stress.is_finite() || stress <= 0. {
            return Err("请填写控制台显示的结构应力".into());
        }
        self.load(&mut cycle, self.a, Some(self.b), &outbound.load, None)?;
        self.load(&mut cycle, self.b, Some(self.a), &inbound.load, None)?;
        if cycle.transfers.is_empty() {
            return Err("请给飞船去程或回程装货".into());
        }
        for (from, leg, label) in [
            (self.a, outbound, "去程起飞"),
            (self.b, inbound, "回程起飞"),
        ] {
            let boost = 135000. * stress * if from.solid() { from.launch() } else { 250. };
            let fuel = match leg.booster {
                Booster::Rocket => LIQUID,
                Booster::Antimatter => "se-antimatter-stream",
                Booster::Ion if from.solid() => return Err("离子推进器无法从地面起飞".into()),
                Booster::Ion => "se-ion-stream",
            };
            let specific = if leg.booster == Booster::Ion {
                4e6
            } else {
                fluid(self.c, fuel)?.fuel_value().amount
            };
            if specific <= 0. {
                return Err(format!("{fuel} 缺少推进热值"));
            }
            cycle.port(from, normal_liquid(self.c, fuel)?, -boost / specific);
            cycle.fact(label, boost / 1e6, "MJ");
            if !leg.recharge_mj.is_finite() || leg.recharge_mj < 0. {
                return Err("停靠补电量应为非负数".into());
            }
            cycle.port(from, DualVar::electricity(), -leg.recharge_mj * 1e6);
            self.load(&mut cycle, from, None, &leg.stores, None)?;
            if leg.stores.cargo.is_empty() && leg.stores.liquids.is_empty() && leg.recharge_mj == 0.
            {
                cycle
                    .notes
                    .push(format!("{} 出发未填巡航消耗，仅计起飞。", from.name));
            }
        }
        cycle.note("按往返航程计两次起飞，巡航、弹药与补电采用输入的实测值。请在游戏内核对船体完整性、货舱和实际航时。");
        Ok(cycle)
    }
}
