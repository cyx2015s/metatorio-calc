use crate::Site;
use metatorio_foundry::{Direction, Equipment, Item, Orientation, Port, PortRole, Report};
use metatorio_tasks::check_cancelled;
use serde::Serialize;
use std::collections::BTreeMap;

/// Nonnegative rates per installed machine. Directions and local tile
/// coordinates are the game's own. Spare ports carry no material.
#[derive(Debug, Serialize)]
pub struct PortRate<'a> {
    #[serde(flatten)]
    pub port: Port<'a>,
    pub per_second: f64,
}

/// All machines in a group run at the same duty. Size excludes exterior
/// strips. Offset locates the machine's top-left corner within its cell.
#[derive(Debug, Serialize)]
pub struct Mixer<'a> {
    pub machine: &'a str,
    pub network: &'a str,
    pub equivalents: f64,
    pub count: u64,
    pub utilization: f64,
    pub stress_per_machine: f64,
    pub orientation: Orientation,
    pub implicit_north: bool,
    pub size: [u64; 2],
    pub cell: [u64; 2],
    pub offset: [u64; 2],
    pub ports: Vec<PortRate<'a>>,
    pub crafts_per_second: f64,
    pub fuel_per_second: f64,
}

fn positive(rate: f64, machine: &str) -> Result<f64, String> {
    if rate.is_finite() && rate > 0.0 {
        Ok(rate)
    } else {
        Err(format!("设备 {machine} 的生产或端口速率超出可表示范围。"))
    }
}

impl<'a> Mixer<'a> {
    pub(super) fn new(e: Equipment<'a>, report: &Report<'a>) -> Result<Self, String> {
        check_cancelled()?;
        let machine = e.machine;
        let id = machine.id.as_str();
        let equivalents = positive(e.equivalents, id)?;
        // u64::MAX rounds up to 2^64 as f64. Reject before the saturating cast.
        if equivalents.ceil() >= u64::MAX as f64 {
            return Err(format!("设备 {id} 的实装台数超出 64 位计数范围。"));
        }
        let count = equivalents.ceil() as u64;
        let utilization = equivalents / count as f64;
        let recipe = report.recipe;
        let ticks = f64::from(recipe.ticks.get());
        let crafts_per_second = positive(
            machine.speed * (f64::from(report.ticks_per_second.get()) / ticks) * utilization,
            id,
        )?;
        let fuel_per_second = positive(
            crafts_per_second * (ticks / f64::from(report.fuel.burn_ticks.get())),
            id,
        )?;
        let shape = &machine.footprint;
        let layout = e.layout.unwrap_or_else(|| shape.layout(recipe));
        let size = [u64::from(layout.width), u64::from(layout.height)];
        let mut offset = [0, 0];
        let mut ports = Vec::with_capacity(layout.ports.len());
        let mut inputs = recipe.inputs.iter();
        let output_rate = positive(
            crafts_per_second * f64::from(recipe.output.count.get())
                / shape.south_outputs.len() as f64,
            id,
        )?;
        for port in layout.ports {
            check_cancelled()?;
            match port.facing {
                Direction::North | Direction::South => offset[1] = 1,
                Direction::West | Direction::East => offset[0] = 1,
            }
            let per_second = match port.role {
                PortRole::Input => match inputs.next() {
                    Some(s) => positive(crafts_per_second * f64::from(s.count.get()), id)?,
                    None => 0.0,
                },
                PortRole::Output => output_rate,
            };
            ports.push(PortRate { port, per_second });
        }
        Ok(Self {
            machine: id,
            network: &machine.network,
            equivalents,
            count,
            utilization,
            stress_per_machine: machine.stress,
            orientation: layout.orientation,
            implicit_north: shape.orientation.is_none(),
            size,
            cell: [size[0] + 2 * offset[0], size[1] + 2 * offset[1]],
            offset,
            ports,
            crafts_per_second,
            fuel_per_second,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Boundary<'a> {
    pub imports: Vec<Exchange<'a>>,
    pub fuel: &'a Item,
    pub product: &'a Item,
    pub required_per_second: f64,
    pub delivered_per_second: f64,
}

#[derive(Debug, Serialize)]
pub struct Exchange<'a> {
    pub item: &'a Item,
    pub ingredient_per_second: f64,
    pub fuel_per_second: f64,
    pub purchased_per_second: f64,
}

#[derive(Debug, Serialize)]
pub struct NetworkCheck<'a> {
    pub network: &'a str,
    pub capacity: f64,
    pub used: f64,
    pub installed: f64,
    pub overload: f64,
}

// No absolute floor. A small but entirely missing import must fail.
fn agrees(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-7 * a.abs().max(b.abs())
}

/// Rebuild all rates from per-machine port assignments, fuel and duty.
/// Same item on multiple inlets or in the burner shares one purchase.
pub(super) fn verify<'a>(
    report: &Report<'a>,
    mixers: &[Mixer<'a>],
    site: Site,
    notes: &mut Vec<String>,
) -> Result<(Boundary<'a>, Vec<NetworkCheck<'a>>), String> {
    let fuel = &report.fuel.item;
    let product = &report.recipe.output.item;
    let mut imports = BTreeMap::<&Item, Exchange>::new();
    let mut exchange = |item: &'a Item, ingredient: f64, burned: f64, purchased: f64| {
        let e = imports.entry(item).or_insert(Exchange {
            item,
            ingredient_per_second: 0.0,
            fuel_per_second: 0.0,
            purchased_per_second: 0.0,
        });
        e.ingredient_per_second += ingredient;
        e.fuel_per_second += burned;
        e.purchased_per_second += purchased;
    };
    let mut stress = BTreeMap::<&str, NetworkCheck>::new();
    for load in &report.stress {
        let network = load.network.id.as_str();
        stress.insert(
            network,
            NetworkCheck {
                network,
                capacity: load.network.capacity,
                used: 0.0,
                installed: 0.0,
                overload: 0.0,
            },
        );
    }
    let mut delivered = 0.0;
    for m in mixers {
        let count = m.count as f64;
        let network = stress
            .get_mut(m.network)
            .ok_or_else(|| format!("未知应力网络 {}", m.network))?;
        network.installed += count * m.stress_per_machine;
        network.used += count * m.utilization * m.stress_per_machine;
        exchange(fuel, 0.0, count * m.fuel_per_second, 0.0);
        for p in &m.ports {
            check_cancelled()?;
            let rate = count * p.per_second;
            match (p.port.role, p.port.item) {
                (PortRole::Input, Some(item)) => exchange(item, rate, 0.0, 0.0),
                (PortRole::Input, None) if rate == 0.0 => {}
                (PortRole::Output, Some(item)) if item == product => delivered += rate,
                _ => return Err(format!("设备 {} 的端口与物料不一致。", m.machine)),
            }
        }
    }
    for supply in &report.imports {
        exchange(&supply.supply.item, 0.0, 0.0, supply.per_second);
    }
    for e in imports.values() {
        let required = e.ingredient_per_second + e.fuel_per_second;
        if !agrees(required, e.purchased_per_second) {
            return Err(format!(
                "物料 {} ({}) 每秒需要 {required}，求解采购量为 {}。",
                e.item.id, e.item.variant, e.purchased_per_second
            ));
        }
    }
    if !agrees(delivered, report.target_per_second) {
        return Err(format!(
            "出口每秒合计 {delivered}，与订单目标 {} 不符。",
            report.target_per_second
        ));
    }
    for load in &report.stress {
        check_cancelled()?;
        let n = stress.get_mut(load.network.id.as_str()).unwrap();
        if !agrees(n.used, load.used)
            || !n.installed.is_finite()
            || (n.used > n.capacity && !agrees(n.used, n.capacity))
        {
            return Err(format!(
                "网络 {} 应力核对失败，实际 {}，求解 {}，容量 {}。",
                n.network, n.used, load.used, n.capacity
            ));
        }
        n.overload = (n.installed - n.capacity).max(0.0);
        if n.overload > 0.0 {
            let message = format!(
                "网络 {} 容量 {}，本次布局的整机同时满载需要 {}，超出 {}。",
                n.network, n.capacity, n.installed, n.overload
            );
            if site.require_installed_stress {
                return Err(format!(
                    "{message}请调整机型或容量。本次取整未搜索其他设备组合。"
                ));
            }
            notes.push(format!("{message}需按负荷调节应力，不能同时满载。"));
        }
    }
    Ok((
        Boundary {
            imports: imports.into_values().collect(),
            fuel,
            product,
            required_per_second: report.target_per_second,
            delivered_per_second: delivered,
        },
        stress.into_values().collect(),
    ))
}
