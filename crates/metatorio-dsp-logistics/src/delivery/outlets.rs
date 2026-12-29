//! The output of an extraction site must leave the machines. A reference
//! trunk is not a machine connector. Give every direct port the *fastest*
//! unlocked belt and perfect stacking: failure of this bound proves the
//! requested installation impossible even with unlimited downstream belts.
use super::lanes;
use metatorio_dsp::{
    Document,
    catalog::{Belt, Connections, Item},
    mechanism::Direction,
    model::Answer,
};
use metatorio_solver::CompensatedSum;
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Outlet {
    Direct {
        per_machine: u32,
        optimistic_belt_capacity: f64,
        output_per_second: f64,
        minimum_devices: u64,
    },
    Station,
    Inserters,
    Unknown,
}

#[derive(Debug, Serialize)]
pub struct OutletBound {
    pub machine: i32,
    pub by_work: u64,
    pub outlet: Outlet,
    pub minimum: u64,
}

#[derive(Debug, Serialize)]
pub struct SiteBound {
    pub site: String,
    pub by_work: u64,
    pub available: u32,
    pub minimum: u64,
    pub shortfall: u64,
    pub machines: Vec<OutletBound>,
    pub notes: Vec<String>,
}

pub(super) fn check(doc: &Document, plan: &Answer, strict: bool) -> Result<Vec<SiteBound>, String> {
    let ctx = doc.context();
    let w = ctx.catalog.world();
    let best = w
        .iter::<Belt>()
        .filter(|(e, _)| {
            w.get::<Item>(*e)
                .is_some_and(|i| ctx.equipment_unlocked(i.id))
        })
        .map(|(_, b)| b.cargo_per_second * 4.)
        .fold(0., f64::max);
    let mut results = Vec::new();
    for site in &plan.sites {
        let mut machines = Vec::new();
        let mut minimum = 0u64;
        let mut notes = Vec::new();
        for group in &site.equipment {
            let machine = group.machine;
            let mut amount = group.minimum;
            let name = &ctx.catalog.item(machine)?.name;
            let outlet = match ctx.catalog.item_component::<Connections>(machine) {
                Some(c) if c.station => {
                    notes.push(format!(
                        "{} 的{name}自带物流站，只核对设备占位，未验证运输机吞吐。",
                        site.site
                    ));
                    Outlet::Station
                }
                Some(c) if c.inserters > 0 => {
                    notes.push(format!(
                        "{} 的{name}有分拣器接口，只核对设备占位。",
                        site.site
                    ));
                    Outlet::Inserters
                }
                Some(c) if c.direct > 0 => {
                    let mut output = CompensatedSum::default();
                    for &i in &group.lines {
                        let r = &plan.lines[i];
                        for p in &r.candidate.process.ports {
                            if p.direction != Direction::Feed {
                                output.add(p.units * r.activity_per_second);
                            }
                        }
                    }
                    let flow = output.value();
                    let devices = if flow > 0. {
                        lanes(flow, best)?.div_ceil(u64::from(c.direct))
                    } else {
                        0
                    };
                    amount = amount.max(devices);
                    if devices > group.minimum {
                        notes.push(format!("{} 的{name}每台只有 {} 个直连口，即使最快带满叠也至少需要 {devices} 台。",site.site,c.direct));
                    }
                    Outlet::Direct {
                        per_machine: c.direct,
                        optimistic_belt_capacity: best,
                        output_per_second: flow,
                        minimum_devices: devices,
                    }
                }
                _ => {
                    let message =
                        format!("{} 的{name}缺少输出接口资料，无法核对直连口。", site.site);
                    if strict {
                        return Err(message);
                    }
                    notes.push(message);
                    Outlet::Unknown
                }
            };
            minimum = minimum.checked_add(amount).ok_or("矿区设备数超出范围")?;
            machines.push(OutletBound {
                machine,
                by_work: group.minimum,
                outlet,
                minimum: amount,
            });
        }
        results.push(SiteBound {
            site: site.site.clone(),
            by_work: site.minimum_installed,
            available: site.positions,
            minimum,
            shortfall: minimum.saturating_sub(u64::from(site.positions)),
            machines,
            notes,
        });
    }
    Ok(results)
}
