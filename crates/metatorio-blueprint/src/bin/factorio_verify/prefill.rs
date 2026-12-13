//! Observe the first production tile of every physical item inlet.
//! A stacked feeder may have many artificial source chests on one belt.
use super::{PerishableSample, de_lua_map};
use metatorio_blueprint::GeneratedBlueprint;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const DEFAULT_TIMEOUT: u32 = 10_800;
pub(super) const STABLE_TICKS: u32 = 120;

#[derive(Debug)]
pub(super) struct Inlet {
    pub x: i32,
    pub y: i32,
    pub item: String,
}

pub(super) fn inlets(generated: &GeneratedBlueprint) -> Result<Vec<Inlet>, &'static str> {
    let plan = &generated.plan;
    let mut tiles = BTreeSet::new();
    let mut ports = Vec::new();
    let mut rates = BTreeMap::new();
    for index in 0..plan.bus_opt.lines.len().max(1) {
        let line = generated
            .layout_report
            .production_ports(plan, index)
            .ok_or("missing production line bounds for prefill")?;
        for port in line.into_iter().filter(|p| !p.output && !p.fluid) {
            if !tiles.insert((port.x, port.y)) {
                return Err("overlapping item input tiles for prefill");
            }
            *rates.entry(port.resource).or_insert(0.) += port.rate;
            ports.push(Inlet {
                x: port.x,
                y: port.y,
                item: port.resource.to_owned(),
            });
        }
    }
    for (item, rate) in &plan.external_items {
        let actual = rates.remove(item.as_str()).unwrap_or(0.);
        if !rate.is_finite()
            || *rate <= 0.
            || !actual.is_finite()
            || actual <= 0.
            || (actual - rate).abs() > 1e-6 * rate.abs().max(1.)
        {
            return Err("input belts do not cover planned boundary during prefill");
        }
    }
    if !rates.is_empty() {
        return Err("unexpected input belt during prefill");
    }
    Ok(ports)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Report {
    pub ticks: u32,
    pub stable_ticks: u32,
    pub timed_out: bool,
    pub machines: usize,
    pub resumed: usize,
    pub completed: u64,
    pub inlets: usize,
    pub blocked: usize,
    /// Stock on the first tile of each belt, excluding the sandbox.
    pub entry_items: usize,
    /// All stacks on production belts at release, in units by item and quality.
    #[serde(default, deserialize_with = "de_lua_map")]
    pub belt_items: BTreeMap<String, u64>,
    pub peak_unexpected_units: usize,
    pub first_unexpected_unit_tick: Option<u32>,
    #[serde(default, deserialize_with = "de_lua_map")]
    pub perishables: BTreeMap<String, PerishableSample>,
}

impl Report {
    pub(super) fn stock(&self) -> u128 {
        self.belt_items.values().map(|&n| u128::from(n)).sum()
    }
}

pub(super) fn validate(
    timeout: u32,
    inlets: usize,
    machines: usize,
    report: Option<&Report>,
) -> Result<(), &'static str> {
    if timeout == 0 || inlets == 0 {
        return if report.is_none() {
            Ok(())
        } else {
            Err("unexpected belt prefill")
        };
    }
    let f = report.ok_or("missing belt prefill result")?;
    if f.timed_out
        || f.ticks > timeout
        || f.stable_ticks < STABLE_TICKS
        || f.stable_ticks >= f.ticks
    {
        return Err("input belts did not remain blocked within the prefill timeout");
    }
    if f.inlets != inlets
        || f.blocked != inlets
        || f.entry_items < 2 * inlets
        || f.stock() < f.entry_items as u128
    {
        return Err("incomplete or inconsistent input belt prefill");
    }
    if f.machines != machines || f.resumed != machines || f.completed != 0 {
        return Err("production ran during prefill or machines failed to resume");
    }
    if f.peak_unexpected_units != 0 || f.first_unexpected_unit_tick.is_some() {
        return Err("unexpected units during input belt prefill");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_loaded_inlet_and_every_held_machine_must_be_accounted_for() {
        let ready = Report {
            ticks: 330,
            stable_ticks: STABLE_TICKS,
            timed_out: false,
            machines: 7,
            resumed: 7,
            completed: 0,
            inlets: 3,
            blocked: 3,
            entry_items: 24,
            belt_items: BTreeMap::from([("ore@normal".into(), 47), ("ore@rare".into(), 5)]),
            peak_unexpected_units: 0,
            first_unexpected_unit_tick: None,
            perishables: BTreeMap::new(),
        };
        let check = |f: &Report| validate(330, 3, 7, Some(f));
        assert!(check(&ready).is_ok());
        assert!(validate(330, 3, 7, None).is_err());
        assert!(validate(329, 3, 7, Some(&ready)).is_err());
        assert!(validate(0, 3, 7, Some(&ready)).is_err());
        assert!(validate(0, 3, 7, None).is_ok());
        assert!(validate(330, 0, 7, None).is_ok());
        for bad in [
            Report {
                timed_out: true,
                ..ready.clone()
            },
            Report {
                ticks: 2,
                ..ready.clone()
            },
            Report {
                stable_ticks: STABLE_TICKS - 1,
                ..ready.clone()
            },
            Report {
                machines: 6,
                ..ready.clone()
            },
            Report {
                resumed: 6,
                ..ready.clone()
            },
            Report {
                completed: 1,
                ..ready.clone()
            },
            Report {
                inlets: 2,
                ..ready.clone()
            },
            Report {
                blocked: 2,
                ..ready.clone()
            },
            Report {
                entry_items: 53,
                ..ready.clone()
            },
            Report {
                entry_items: 5,
                ..ready.clone()
            },
            Report {
                peak_unexpected_units: 1,
                ..ready.clone()
            },
            Report {
                first_unexpected_unit_tick: Some(121),
                ..ready.clone()
            },
        ] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
    }
}
