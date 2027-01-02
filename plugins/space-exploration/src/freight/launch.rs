use super::*;

/// Exact expectation of min(cap, floor(X)) for a uniform X in [lo, hi].
/// The integral of each indicator 1[X >= i] is the length above i.
fn mean_count(lo: f64, hi: f64, cap: f64) -> f64 {
    let integral = |v: f64| {
        let n = v.floor().min(cap);
        n * (v - (n + 1.) * 0.5)
    };
    if lo >= cap {
        cap
    } else if hi == lo {
        lo.floor()
    } else {
        (integral(hi) - integral(lo)) / (hi - lo)
    }
}

impl Run<'_> {
    pub(super) fn rocket(
        &self,
        seconds: f64,
        cargo: &[Parcel],
        landing: Landing,
    ) -> Result<Cycle, String> {
        let mut cycle = Cycle::new(seconds)?;
        let slots = self.slots(cargo, true)?;
        let capacity = self.equipment.rocket_slots;
        if capacity == 0 || slots > u64::from(capacity) {
            return Err(format!("火箭需要 {slots} 格，发射台可用 {capacity} 格"));
        }
        let load = 0.5 + 0.5 * slots as f64 / f64::from(capacity);
        let sections = (100. * load).ceil();
        let reserve = 8. * self.delta_v();
        let travel = self.a.travel(self.b);
        let risk = (travel + 1000.) / (travel + 101000.);
        let (hazard, miss) = match self.b.kind {
            ZoneKind::Anomaly => (1., 0.5),
            ZoneKind::AsteroidField => (0.5, 0.1),
            ZoneKind::AsteroidBelt => (0.1, 0.05),
            _ => (0., 0.),
        };
        let research = self.survey.rocket;
        let loss = (risk + (1. - risk) * hazard) * research.cargo_loss;
        let hit = if landing == Landing::Padless {
            0.
        } else {
            1. - (risk + (1. - risk) * miss) * research.survivability_loss
        };
        let recovered = if landing == Landing::Pad {
            0.
        } else {
            1. - hit
        };
        let reuse = sections * research.reusability;
        cycle.item(self.a, CAPSULE, -1.);
        cycle.item(self.a, SECTION, -sections);
        cycle.port(self.a, normal_liquid(self.c, LIQUID)?, -reserve * load);
        cycle.item(self.b, CAPSULE, hit + recovered);
        cycle.item(
            self.b,
            SECTION,
            hit * mean_count(0.9 * reuse, 1.1 * reuse, sections),
        );
        for parcel in cargo {
            let count = f64::from(parcel.count);
            let flow = DualVar::item(parcel.item.clone());
            let immune = parcel.count == 1 || item(self.c, &parcel.item.id)?.stack_size == 1;
            let remaining = |fraction: f64| {
                if immune {
                    count
                } else {
                    count - mean_count(0., count * 2. * fraction, count)
                }
            };
            cycle.port(self.a, flow.clone(), -count);
            cycle.port(
                self.b,
                flow,
                hit * remaining(loss * 0.5) + recovered * remaining(loss),
            );
        }
        cycle.fact("占用货格", slots as f64, "格");
        cycle.fact("满额燃料储备", reserve, "");
        cycle.fact("航行 Δv", travel, "");
        cycle.fact("命中着陆台", hit * 100., "%");
        cycle.fact("散落基础货损", loss * 100., "%");
        cycle.note("起飞前需备齐 100 节、1 个太空舱和满额燃料。按紧凑堆叠、空着陆台与长期平均回收量计算，单次到货无保证。");
        match landing {
            Landing::Pad => cycle.note("仅计自动入台物资。偏航不计到货、太空舱和回收舱段。"),
            _ => cycle.note("散落物资按人工全部拾取幸存货物和太空舱计，未回收舱段。"),
        }
        Ok(cycle)
    }

    pub(super) fn capsule(
        &self,
        seconds: f64,
        cargo: &[Parcel],
        passenger_stacks: u32,
    ) -> Result<Cycle, String> {
        let mut cycle = Cycle::new(seconds)?;
        let slots = self.slots(cargo, true)?;
        if cargo
            .iter()
            .any(|p| matches!(p.item.id.as_str(), SECTION | "rocket-fuel"))
        {
            return Err("太空舱保留燃料和舱段槽位，请勿将两者作为额外货物".into());
        }
        if !self.b.orbit_of(self.a)
            && !self.a.orbit_of(self.b)
            && !self
                .a
                .jumps
                .as_ref()
                .is_some_and(|ids| ids.contains(&self.b.id))
        {
            return Err("星图未记录两站间的正常太空舱跳跃，不能直航".into());
        }
        let rocket_fuel = item(self.c, "rocket-fuel")?;
        let energy = rocket_fuel.fuel_value().amount;
        let stack_size = f64::from(rocket_fuel.stack_size);
        if energy <= 0. {
            return Err("火箭燃料缺少热值".into());
        }
        let stacks = (slots + u64::from(passenger_stacks)) as f64;
        let mass = stacks.max(1.);
        let mut dv = self.delta_v();
        let sections = if self.b.solid() {
            0.
        } else if let Some(radius) = self.a.radius {
            let r = radius / 10000.;
            if r >= 5. / 3. {
                return Err("星球半径超出太空舱发射范围".into());
            }
            4. + 5. * r + mass / (5. - 3. * r)
        } else if self.a.kind != ZoneKind::Anomaly && self.a.distance(self.b) > 0. {
            dv += self.a.travel(self.b);
            1. + mass / 5.
        } else {
            mass / 10.
        };
        let joules = (dv * (stacks + 10.) * 50000. * stack_size / 10.
            + sections * energy * stack_size)
            .ceil();
        let fuel = (joules / energy).ceil();
        let sections = sections.ceil();
        let need = slots as f64
            + (fuel / stack_size).ceil()
            + (sections / f64::from(item(self.c, SECTION)?.stack_size)).ceil();
        let limit = f64::from(self.equipment.capsule_slots);
        if need > limit || (!self.b.solid() && stacks > limit) {
            return Err(format!(
                "太空舱上限 {limit} 格，舱内含燃料和舱段需 {need} 格，含乘员负重 {stacks} 格"
            ));
        }
        transfer(
            &mut cycle,
            self.a,
            Some(self.b),
            DualVar::item(CAPSULE.into()),
            1.,
        );
        cycle.item(self.a, SECTION, -sections);
        cycle.item(self.a, "rocket-fuel", -fuel);
        for p in cargo {
            transfer(
                &mut cycle,
                self.a,
                Some(self.b),
                DualVar::item(p.item.clone()),
                f64::from(p.count),
            );
        }
        cycle.fact("舱内占用", need, "格");
        cycle.fact("计费负重", stacks, "格");
        cycle.note("需乘员手动驾驶。按恰好装入所需燃料和舱段计算，不含紧急返回或人员回程。");
        Ok(cycle)
    }
}
