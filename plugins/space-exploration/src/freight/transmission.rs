use super::*;

impl Run<'_> {
    pub(super) fn cannon(&self, recipe: Option<&str>, q: &str) -> Result<Vec<Dispatch>, String> {
        if !self.a.cannon_reaches(self.b) {
            return Err("投送炮无法跨星系或射向小行星区及异常区".into());
        }
        quality(self.c, q)?;
        let e = self.equipment;
        let energy = 50000. * self.delta_v();
        if energy > e.cannon_joules {
            return Err(format!(
                "每发需要 {:.2} MJ，超过 {:.2} MJ 缓冲容量",
                energy / 1e6,
                e.cannon_joules / 1e6
            ));
        }
        if e.cannon_watts <= e.cannon_drain {
            return Err("投送炮供电接口缺失或不可充电".into());
        }
        let charge = energy / (e.cannon_watts - e.cannon_drain);
        let mut modes = vec![];
        for (id, round) in &e.rounds {
            if recipe.is_some_and(|r| r != id) {
                continue;
            }
            let seconds = round.seconds.max(charge).ceil().max(1.);
            let mut cycle = Cycle::new(seconds)?;
            let qty = f64::from(round.amount);
            transfer(
                &mut cycle,
                self.a,
                Some(self.b),
                DualVar::item(IdWithQuality::new(&round.item, q)),
                qty,
            );
            cycle.port(self.a, DualVar::item(IdWithQuality::new(SHELL, q)), -1.);
            cycle.port(
                self.a,
                DualVar::electricity(),
                -(energy + seconds * e.cannon_drain),
            );
            cycle.fact("每发充能", energy / 1e6, "MJ");
            cycle.fact("连续充电", charge, "秒");
            cycle.fact("包装", round.seconds, "秒");
            cycle.note(
                "按每秒检查发射、包装与蓄能并行且接收箱畅通的稳态估算。多种货物各需独立投送炮。",
            );
            modes.push(Dispatch {
                label: "投送炮",
                technology: "se-delivery-cannon",
                variant: Some(id.clone()),
                cycle,
            });
        }
        if modes.is_empty() {
            return Err("未找到可用的投送炮包装配方".into());
        }
        Ok(modes)
    }

    pub(super) fn linked(
        &self,
        seconds: f64,
        cargo: &[Parcel],
        channel: u32,
    ) -> Result<Cycle, String> {
        if ![self.a, self.b]
            .iter()
            .all(|z| z.links.as_ref().is_some_and(|r| r.contains(&channel)))
        {
            return Err("两站之间未检测到同一势力、同频道的联动箱".into());
        }
        let slots = self.slots(cargo, false)?;
        if slots == 0 || slots > u64::from(self.equipment.link_slots) {
            return Err(format!(
                "联动箱每批可装 1 至 {} 格",
                self.equipment.link_slots
            ));
        }
        let mut cycle = Cycle::new(seconds)?;
        for parcel in cargo {
            transfer(
                &mut cycle,
                self.a,
                Some(self.b),
                DualVar::item(parcel.item.clone()),
                f64::from(parcel.count),
            );
        }
        cycle.fact("频道", f64::from(channel), "");
        cycle.note("共享库存按给定装卸周期折算。请自行分摊同一频道各班次的吞吐量。");
        Ok(cycle)
    }

    pub(super) fn beam(&self, injectors: u32, temperature: f64) -> Result<Cycle, String> {
        let ceiling = self.equipment.receiver_temperature;
        if injectors == 0 || !temperature.is_finite() || temperature <= 15. || temperature > ceiling
        {
            return Err(format!(
                "能量束至少需要 1 个注入器，接收温度须高于 15°C 且不超过 {ceiling}°C"
            ));
        }
        let mut cycle = Cycle::new(1.)?;
        cycle.continuous = true;
        let mut efficiency = 10000. / (10000. + self.delta_v());
        if self.a.kind == ZoneKind::Anomaly || self.b.kind == ZoneKind::Anomaly {
            efficiency *= 0.01;
        } else if self.a.distance(self.b) > 0.001 {
            efficiency *= 0.5;
        }
        if self.a.solid() {
            efficiency *= 0.5;
        }
        let beam = self
            .equipment
            .beam
            .as_ref()
            .ok_or("缺少可用的发射器、注入器或接收器原型")?;
        let input = f64::from(injectors) * beam.injector_watts;
        let degrees = beam.injection_per_pulse;
        let pulse = f64::from(injectors)
            * if degrees > 1. {
                degrees.sqrt()
            } else {
                degrees
            };
        if pulse <= 0.1 {
            return Err("所有注入器合计温升低于发射阈值".into());
        }
        // The control stage raises the receiver by twice the effective pulse.
        // The energy stored per degree comes from the receiver prototype.
        let output = pulse * efficiency * 2. * beam.receiver_heat;
        if output > (ceiling - 15.) * beam.receiver_heat
            || (beam.receiver_limit > 0. && output > beam.receiver_limit)
        {
            return Err("单个接收器无法稳态接收该能量，请减少注入器".into());
        }
        cycle.port(
            self.a,
            DualVar::electricity(),
            -(input + beam.emitter_watts),
        );
        cycle.port(self.b, DualVar::heat_at(temperature), output);
        cycle.fact("发射器用电", beam.emitter_watts / 1e6, "MW");
        cycle.fact("注入器用电", input / 1e6, "MW");
        cycle.fact("传输效率", efficiency * 100., "%");
        cycle.fact(
            "总电热效率",
            output / (input + beam.emitter_watts) * 100.,
            "%",
        );
        cycle.note("按满载稳态、一个发射器和一个接收器计算，要求接收端能连续取热。未模拟启动、储热波动和过热停机。");
        Ok(cycle)
    }
}
