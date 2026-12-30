//! Material routing for a single solved factory. The LP supplies amounts at
//! ports, not a pairing between producers and consumers. Mix proportionally
//! *at each port*. In particular, a 15 °C feed cannot bypass its heater on
//! the way to a hot-water inlet just because both labels say "water".

use super::{FactoryGraph, FactoryNode};
use metatorio_core::{
    Context, DualVar, IdWithQuality, NORMAL_QUALITY, expand::expand_one,
    mechanic::MechanicComponents, process::FrozenProcess,
};
use metatorio_network::{Role, Routing};
use metatorio_runtime::factorio::network::{FactoryClusterAnchor, Solution};

fn material(flow: &DualVar) -> bool {
    matches!(flow, DualVar::Item(_) | DualVar::Fluid { .. })
}

/// Extract a transport estimate from a verified [Solution]. Physical item and fluid
/// amounts use the same enabled row IDs and active transfers as the LP.
/// Edges estimate transfers between distinct activities. Internal returns
/// such as a recirculating catalyst are netted at their own device. Delivery
/// planners must use metatorio_core::expand::port_flows_components for gross loads.
/// Energy, emissions and rocket capacity are not belt or pipe shipments.
///
/// Purchases, explicit disposals and transfers come from the solved columns.
/// A joint target reports realized quantities per material. The LP does not
/// assign a material to one of several overlapping target equations.
pub fn extract_factory_graph(
    solved: &Solution<'_>,
    belt_speed: f64,
) -> Result<FactoryGraph, String> {
    if !belt_speed.is_finite() || belt_speed <= 0.0 {
        return Err("传送带速率必须为正的有限值".into());
    }
    let mut routes = Routing::default();
    let ctx = Context::new(solved.store, solved.game);
    for (row, activity) in solved.activities() {
        if row.amount == 0. {
            continue;
        }
        let fields = activity.components();
        let variable = expand_one((), fields, &ctx)
            .ok_or_else(|| format!("工厂解中机制 #{} 无法展开为有效生产列", row.mechanic.0))?;
        let mut terms = variable
            .flow
            .into_iter()
            .filter(|(flow, coefficient)| material(flow) && *coefficient != 0.)
            .peekable();
        if terms.peek().is_none() {
            continue;
        }
        // Batches, inventories and conversion rates do not count as
        // buildings. Keep both material sides even without equipment.
        let units = if fields.machine.is_some() {
            row.amount
        } else {
            0.
        };
        let mode = fields.process.map(|p| p.get(ctx.prototype)).transpose()?;
        // A terrain requirement alone doesn't imply a natural intake.
        let fixed = fields.resource.is_some() || mode.is_some_and(|m| m.intake_rate().is_some());
        let role = if units == 0. || fixed {
            Role::Boundary
        } else {
            Role::Activity
        };
        routes.node(
            FactoryNode {
                name: caption(fields, mode),
                anchor: FactoryClusterAnchor::Mechanic(row.mechanic),
                amount: row.amount,
            },
            role,
            units,
            row.amount,
            terms,
        )?;
    }

    for transfer in solved.transfers {
        if material(&transfer.from) {
            routes.transfer(transfer.from.clone(), transfer.to.clone(), transfer.amount)?;
        }
    }
    for (key, balance) in solved.settlement.ports().filter(|(key, _)| material(key)) {
        let e = balance
            .exchange
            .ok_or_else(|| format!("缺少物料 {key:?} 的边界结算"))?;
        let order = balance.goal.unwrap_or_default();
        // An open inlet can never replace a missing physical conversion.
        if e.open_input > 0. && (routes.has_source(key) || e.purchase > 0. || order < 0.) {
            return Err(format!("物料 {key:?} 的开放输入与已有来源冲突"));
        }
        for (label, rate, role) in [
            ("ext", e.purchase, Role::Boundary),
            ("open", e.open_input, Role::Boundary),
            ("dispose", -e.disposal, Role::Boundary),
            if order < 0. {
                ("reverse", -order, Role::Boundary)
            } else {
                ("target", -order, Role::Demand)
            },
        ] {
            if rate != 0. {
                routes.node(
                    boundary(key, label, rate.abs()),
                    role,
                    0.,
                    1.,
                    [(key.clone(), rate)],
                )?;
            }
        }
        if e.surplus != 0. {
            routes.surplus(key.clone(), e.surplus)?;
        }
    }
    // Both weights are Factorio display conventions. No layout or
    // throughput constraint is added to the solved model.
    routes.finish(|key, rate| match key {
        DualVar::Item(_) => rate / belt_speed,
        DualVar::Fluid { .. } => rate / 4800.,
        _ => unreachable!("material ports checked above"),
    })
}

fn boundary(key: &DualVar, label: &str, amount: f64) -> FactoryNode {
    let item = match key {
        DualVar::Item(item) => qualified_name(item),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } if lo == hi => format!("{name} ({lo} °C)"),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } => format!("{name} ({lo}–{hi} °C)"),
        _ => unreachable!("only material ports have a transport boundary"),
    };
    FactoryNode {
        anchor: FactoryClusterAnchor::Flow(key.clone()),
        name: format!("{label}:{item}"),
        amount,
    }
}

fn qualified_name(item: &IdWithQuality) -> String {
    if item.quality == NORMAL_QUALITY {
        item.id.clone()
    } else {
        format!("{} ({})", item.id, item.quality)
    }
}

fn caption(row: MechanicComponents<'_>, mode: Option<&FrozenProcess>) -> String {
    if let Some(recipe) = row.recipe {
        return qualified_name(recipe);
    }
    if let Some(mode) = mode {
        let mut name = mode.caption();
        if let Some(tile) = mode.required_tile() {
            name.push_str(" · ");
            name.push_str(tile);
        }
        return name;
    }
    if let Some(resource) = row.resource {
        return format!("mine:{resource}");
    }
    if let Some(machine) = row.machine {
        return qualified_name(machine);
    }
    if let Some(tile) = row.tile {
        return format!("dispose:{tile}");
    }
    let id = row
        .item
        .map(qualified_name)
        .or_else(|| row.fluid.map(ToOwned::to_owned))
        .unwrap_or_default();
    format!("{:?}:{id}", row.kind)
}
