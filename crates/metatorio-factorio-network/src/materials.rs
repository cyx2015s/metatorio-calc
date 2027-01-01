//! Material routing for a single solved factory. The LP supplies amounts at
//! ports, not a pairing between producers and consumers. Mix proportionally
//! *at each port*. In particular, a 15 °C feed cannot bypass its heater on
//! the way to a hot-water inlet just because both labels say "water".

use super::{FactoryGraph, FactoryNode};
use metatorio_core::{
    IdWithQuality, NORMAL_QUALITY, Resource, dual_var::role as port, mechanic::MechanicComponents,
    process::FrozenProcess,
};
use metatorio_factorio_output::{Solution, network::FactoryClusterAnchor};
use metatorio_network::{Role, Routing};

/// Extract a transport estimate from a verified [Solution]. Physical item and fluid
/// amounts use the same enabled row IDs and active transfers as the LP.
/// Edges estimate transfers between distinct activities. Internal returns
/// such as a recirculating catalyst are netted at their own device. Delivery
/// consumers can still read both gross loads on the original activity.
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
    let home = solved.environment.default_location();
    for activity in solved.activities.iter() {
        let row = activity.row;
        if row.amount == 0. {
            continue;
        }
        let fields = activity.definition.components();
        let mut terms = activity
            .ports
            .iter()
            .filter(|(flow, rate)| flow.flow.is_material() && *rate != 0.)
            .map(|(flow, rate)| (flow.clone(), rate))
            .peekable();
        if terms.peek().is_none() {
            continue;
        }
        // Batches, inventories and conversion rates do not count as
        // buildings. Keep both material sides even without equipment.
        let units = activity.machines().unwrap_or_default();
        let mode = fields.process.map(|p| p.get(solved.store)).transpose()?;
        // Classify only after all ports have been placed. A delivery from
        // another shore or settlement pool is a shipment of existing fluid.
        let fixed = fields.resource.is_some()
            || mode
                .and_then(|m| m.placement_tile(fields.tile))
                .and_then(|tile| {
                    solved
                        .store
                        .projection::<metatorio_core::process::TileProducts>()
                        .get(tile)
                })
                .is_some_and(|natural| {
                    let host = activity.definition.location().or(home.as_ref());
                    let (mut local, mut production) = (0., 0.);
                    for (k, v) in activity.ports.iter() {
                        if k.flow == *natural {
                            if k.dimensions.is_empty() && k.location.as_ref() == host {
                                local += v;
                            }
                            production += v;
                        }
                    }
                    local > 0. && production > 0.
                });
        let role = if fixed {
            Role::Boundary
        } else {
            Role::Activity
        };
        routes.node(
            FactoryNode {
                name: caption(fields, mode, activity.definition.location()),
                anchor: FactoryClusterAnchor::Mechanic(row.mechanic),
                amount: row.amount,
            },
            role,
            units,
            1., // realized rates, already scaled by the solved load
            terms,
        )?;
    }

    for transfer in &solved.settlement.transfers {
        if transfer.from.flow.is_material() {
            routes.transfer(transfer.from.clone(), transfer.to.clone(), transfer.amount)?;
        }
    }
    for (key, balance) in solved
        .settlement
        .ports()
        .filter(|(key, _)| key.flow.is_material())
    {
        let e = balance.exchange;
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
    routes.finish(|key, rate| {
        rate / if key.flow.item_id().is_some() {
            belt_speed
        } else {
            4800.
        }
    })
}

fn boundary(key: &Resource, label: &str, amount: f64) -> FactoryNode {
    let item = if let Some(item) = key.flow.item_id() {
        qualified_name(item)
    } else {
        let port::Fluid {
            name,
            temperature: [lo, hi],
        } = key
            .flow
            .get::<port::Fluid>()
            .expect("only material ports have a transport boundary");
        if lo == hi {
            format!("{name} ({lo} °C)")
        } else {
            format!("{name} ({lo}–{hi} °C)")
        }
    };
    FactoryNode {
        anchor: FactoryClusterAnchor::Flow(key.clone()),
        name: {
            use std::fmt::Write;
            let mut name = format!("{label} · {item}");
            if let Some(place) = &key.location {
                write!(&mut name, " · {place}").unwrap();
            }
            for axis in key.dimensions.iter() {
                write!(&mut name, " · {}={}", axis.axis, axis.member).unwrap();
            }
            name
        },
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

fn caption(
    row: MechanicComponents<'_>,
    mode: Option<&FrozenProcess>,
    host: Option<&metatorio_core::Location>,
) -> String {
    if let Some(recipe) = row.recipe {
        return qualified_name(recipe);
    }
    if let Some(mode) = mode {
        let mut name = mode.caption();
        if let Some(tile) = mode.placement_tile(row.tile) {
            name.push_str(" · ");
            name.push_str(tile);
        }
        if let (Some(item), Some(peer), Some(at), Some(route)) =
            (row.item, row.peer, host, mode.route())
        {
            let m = metatorio_core::expand::Movement::new(route, at, peer);
            let label = |p: metatorio_core::expand::Terminal<'_>| {
                use std::fmt::Write;
                let mut s = p.location.to_string();
                for axis in p.dimensions.iter() {
                    write!(&mut s, " · {}={}", axis.axis, axis.member).unwrap();
                }
                s
            };
            return format!(
                "{} → {} · {}",
                label(m.input),
                label(m.output),
                qualified_name(item)
            );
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
