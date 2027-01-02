//! Compile one specific rotation. The common solver sees only signed ports
//! and their locations. Slot limits, rounding and risk are settled *before*
//! rates are divided by the period, so fractional trips cannot save a slot.
use super::*;
use std::collections::HashSet;

mod fleet;
mod launch;
mod transmission;

pub(crate) struct Dispatch {
    pub label: &'static str,
    pub technology: &'static str,
    pub variant: Option<String>,
    pub cycle: Cycle,
}

struct Run<'a> {
    c: &'a PrototypeCatalog,
    equipment: &'a Equipment,
    survey: &'a Survey,
    a: &'a Zone,
    b: &'a Zone,
}

pub(crate) fn compile(
    c: &PrototypeCatalog,
    equipment: &Equipment,
    survey: &Survey,
    s: &Service,
    a: &Zone,
    b: &Zone,
) -> Result<Vec<Dispatch>, String> {
    let run = Run {
        c,
        equipment,
        survey,
        a,
        b,
    };
    let (label, technology, cycle) = match &s.vehicle {
        Vehicle::Rocket {
            seconds,
            cargo,
            landing,
        } => ("货运火箭", PAD, run.rocket(*seconds, cargo, *landing)?),
        Vehicle::Cannon { recipe, quality } => return run.cannon(recipe.as_deref(), quality),
        Vehicle::Elevator {
            seconds,
            train,
            up,
            down,
            cable_at_orbit,
            power_mw,
        } => (
            "太空电梯",
            "se-space-elevator",
            run.elevator(*seconds, train, up, down, *cable_at_orbit, *power_mw)?,
        ),
        Vehicle::Ship {
            seconds,
            stress,
            outbound,
            inbound,
        } => (
            "飞船",
            "se-spaceship",
            run.ship(*seconds, *stress, outbound, inbound)?,
        ),
        Vehicle::Linked {
            seconds,
            cargo,
            channel,
        } => (
            "联动箱",
            "se-linked-container",
            run.linked(*seconds, cargo, *channel)?,
        ),
        Vehicle::Beam {
            injectors,
            temperature,
        } => (
            "能量束",
            "se-energy-beaming",
            run.beam(*injectors, *temperature)?,
        ),
        Vehicle::Capsule {
            seconds,
            cargo,
            passenger_stacks,
        } => (
            "载人太空舱",
            "se-space-capsule-navigation",
            run.capsule(*seconds, cargo, *passenger_stacks)?,
        ),
    };
    Ok(vec![Dispatch {
        label,
        technology,
        variant: None,
        cycle,
    }])
}

fn normal_liquid(c: &PrototypeCatalog, name: &str) -> Result<DualVar, String> {
    let temperature =
        Temperature::new(fluid(c, name)?.default_temperature).ok_or("默认温度无效")?;
    Ok(DualVar::fluid(name.into(), temperature.point()))
}

fn quality(c: &PrototypeCatalog, q: &str) -> Result<(), String> {
    if (q == "normal" && c.quality_order().is_empty()) || c.quality_order().iter().any(|s| s == q) {
        Ok(())
    } else {
        Err(format!("未知品质 {q}"))
    }
}

impl Run<'_> {
    /// Count compacted stacks. Duplicates would give losses rounded twice
    /// and overcharge a shared slot, so ask for one quantity per quality.
    fn slots(&self, cargo: &[Parcel], banned: bool) -> Result<u64, String> {
        let mut seen = HashSet::new();
        let mut slots = 0;
        for parcel in cargo {
            let key = &parcel.item;
            let p = item(self.c, &key.id)?;
            quality(self.c, &key.quality)?;
            if parcel.count == 0 || !seen.insert(key) {
                return Err(format!("请为 {key} 填写唯一、正整数的装货量"));
            }
            if banned && self.equipment.banned.contains(&key.id) {
                return Err(format!("{} 属于禁止运输的物品", key.id));
            }
            slots += u64::from(parcel.count).div_ceil(u64::from(p.stack_size));
        }
        Ok(slots)
    }

    fn delta_v(&self) -> f64 {
        self.a.launch() + self.a.travel(self.b)
    }
}

fn transfer(cycle: &mut Cycle, a: &Zone, b: Option<&Zone>, flow: DualVar, quantity: f64) {
    if let Some(b) = b {
        cycle.port(b, flow.clone(), quantity);
    }
    cycle.port(a, flow, -quantity);
}
