//! The output of an extraction site must leave the machines. A reference
//! trunk is not a machine connector. Give every direct port the *fastest*
//! unlocked belt and perfect stacking for the standard outlet check.
//! Also report a separate bound for a complete first belt span before
//! any diversion or restacking. That layout is never imposed on the LP.
use super::lanes;
use metatorio_dsp::{
    Document,
    catalog::{Belt, Connections, Item, MAX_CARGO_STACK, Station},
    mechanism::Direction,
    model::{Answer, SiteMachine},
};
use metatorio_solver::CompensatedSum;
use serde::Serialize;

/// Conditional on all newly emitted cargo crossing a complete belt span.
/// The required slots use each port's own packing limit before summation.
#[derive(Debug, Serialize)]
pub struct FirstSpan {
    pub minimum_cargo_per_second: f64,
    pub fastest_cargo_per_second: f64,
    /// Includes the workload bound for this machine group.
    pub minimum_devices: u64,
}

#[derive(Debug, Serialize)]
pub struct DirectOutlet {
    pub per_machine: u32,
    pub optimistic_belt_capacity: f64,
    pub output_per_second: f64,
    pub minimum_devices: u64,
    pub first_span: Option<FirstSpan>,
}

impl DirectOutlet {
    fn measure(
        plan: &Answer,
        group: &SiteMachine,
        ports: u32,
        fastest: f64,
    ) -> Result<Self, String> {
        let mut items = CompensatedSum::default();
        let mut cargo = Some(CompensatedSum::default());
        for &i in &group.lines {
            let run = &plan.lines[i];
            for (p, rate) in run.port_rates() {
                if p.direction == Direction::Feed {
                    continue;
                }
                items.add(rate);
                match (cargo.as_mut(), p.direct_stack_limit) {
                    (Some(sum), Some(stack)) => sum.add(rate / f64::from(stack)),
                    _ => cargo = None,
                }
            }
        }

        // Identical machines may share duty. Round only after aggregating
        // the actual gross output, even for several differently packed runs.
        let devices = |flow, capacity| -> Result<u64, String> {
            if flow == 0. {
                return Ok(0);
            }
            Ok(lanes(flow, capacity)?.div_ceil(u64::from(ports)))
        };
        let output_per_second = items.value();
        let optimistic_belt_capacity = fastest * f64::from(MAX_CARGO_STACK);
        let minimum_devices = devices(output_per_second, optimistic_belt_capacity)?;
        let first_span = if let Some(sum) = cargo
            && output_per_second > 0.
        {
            let slots = sum.value();
            Some(FirstSpan {
                minimum_cargo_per_second: slots,
                fastest_cargo_per_second: fastest,
                minimum_devices: group
                    .minimum
                    .max(minimum_devices)
                    .max(devices(slots, fastest)?),
            })
        } else {
            None
        };
        Ok(Self {
            per_machine: ports,
            optimistic_belt_capacity,
            output_per_second,
            minimum_devices,
            first_span,
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Outlet {
    Direct(DirectOutlet),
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
    pub available: Option<u32>,
    pub minimum: u64,
    /// An unknown site capacity cannot establish a zero shortfall.
    pub shortfall: Option<u64>,
    pub machines: Vec<OutletBound>,
    pub notes: Vec<String>,
}

pub(super) fn check(doc: &Document, plan: &Answer, strict: bool) -> Result<Vec<SiteBound>, String> {
    let ctx = doc.context();
    let w = ctx.catalog.world();
    let fastest = w
        .iter::<Belt>()
        .filter(|(e, _)| {
            w.get::<Item>(*e)
                .is_some_and(|i| ctx.equipment_unlocked(i.id))
        })
        .map(|(_, b)| b.cargo_per_second)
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
                _ if ctx.catalog.item_component::<Station>(machine).is_some() => {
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
                    use metatorio_dsp::report::number;
                    let direct = DirectOutlet::measure(plan, group, c.direct, fastest)?;
                    amount = amount.max(direct.minimum_devices);
                    if amount > group.minimum {
                        notes.push(format!(
                            "{} 的{name}每台只有 {} 个直连口，即使最快带满叠也至少需要 {amount} 台。",
                            site.site, c.direct
                        ));
                    }
                    if let Some(span) = &direct.first_span {
                        if span.minimum_devices > amount {
                            notes.push(format!(
                                "{} 的{name}若先完整通过一段带再分流或堆叠，共需至少 {} 货位/秒。每口最快 {} 货位/秒，至少安装 {} 台。位置检查不强制采用这种布线。",
                                site.site, number(span.minimum_cargo_per_second), number(fastest), span.minimum_devices
                            ));
                        }
                    } else if direct.output_per_second > 0. {
                        notes.push(format!(
                            "{} 的{name}没有完整的直出堆数说明，仅按满叠估计。",
                            site.site
                        ));
                    }
                    Outlet::Direct(direct)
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
        let shortfall = site.positions.map(|n| minimum.saturating_sub(u64::from(n)));
        if strict {
            match shortfall {
                None => {
                    return Err(format!(
                        "{} 规划时未限制采集位置，无法核实至少 {minimum} 台设备的安装条件。请填写可用位置数。",
                        site.site
                    ));
                }
                Some(0) => {}
                Some(missing) => {
                    return Err(format!(
                        "{} 的连续方案按机型取整并检查直连口后缺少 {missing} 个采集位置，请调整设备或约束。未搜索其他整数方案。",
                        site.site
                    ));
                }
            }
        }
        results.push(SiteBound {
            site: site.site.clone(),
            by_work: site.minimum_installed,
            available: site.positions,
            minimum,
            shortfall,
            machines,
            notes,
        });
    }
    Ok(results)
}
