//! Physical output before boundary trades. Replay only the published support.
//! The LP is free to use private coordinates and different power units.
use super::{DualVar, FlowKey, HashMap, SolvedActivity};
use metatorio_factorio_output::{FlowChannel, Port, Settlement};
use metatorio_solver::CompensatedSum;

#[derive(Default)]
struct Total {
    net: CompensatedSum,
    gross: f64,
}

impl Total {
    fn add(&mut self, amount: f64) {
        self.net.add(amount);
        self.gross += amount.abs();
    }
}

pub(super) fn check<D, K: FlowKey>(
    activities: &[SolvedActivity<'_, D, K>],
    settlement: &Settlement<K>,
) -> Result<(), String> {
    let mut totals = HashMap::<K, Total>::new();
    let mut allocations = HashMap::<Port<'_, K>, Total>::new();
    // Keep a key once per resource, not once per column.
    let mut record = |key: &K, amount: f64| {
        if amount != 0. {
            if let Some(row) = totals.get_mut(key) {
                row.add(amount);
            } else {
                totals.entry(key.clone()).or_default().add(amount);
            }
        }
    };
    for activity in activities {
        for (port, rate) in activity.routed_ports() {
            record(port.key, rate);
            if !port.channel.is_shared() {
                allocations.entry(port).or_default().add(rate);
            }
        }
        // Fuel power is already represented by the transfer columns.
        // Only the emission difference is specific to the assignment.
        for draw in activity.row.fuel_draws.iter().flatten() {
            let (site, _) = activity.ports.iter().next().expect("checked burner inlet");
            for (name, delta) in &draw.emission_delta {
                record(&site.at_site(DualVar::pollution(name.clone())), *delta);
            }
        }
    }
    for transfer in &settlement.transfers {
        for (key, rate) in transfer.ports() {
            record(key, rate);
        }
        for (port, rate) in transfer.routed_ports() {
            if !port.channel.is_shared() {
                allocations.entry(port).or_default().add(rate);
            }
        }
    }
    // Public conservation alone would allow a small rocket to discharge
    // a large batch or a metered fuel to feed a different consumer. Every
    // allocated port must close, even when its public net is exactly zero.
    for (port, total) in allocations {
        if port.channel == FlowChannel::Outlet {
            let boundary = settlement.get(port.key).ok_or("分派的出口缺少结算记录")?;
            let e = &boundary.exchange;
            let available = e.surplus + e.disposal + boundary.goal.unwrap_or_default().max(0.);
            // The remaining exports can also include unallocated supply.
            let assigned = total.net.value();
            let scale = totals.get(port.key).map_or(0., |p| p.gross).max(available);
            if !assigned.is_finite() || assigned > available + 2e-7 * scale {
                return Err(format!(
                    "{:?} 的定向出口 {assigned} 超过净交付和结余 {available}。",
                    port.key
                ));
            }
        } else {
            compare(&port, total, 0.)?;
        }
    }
    for (key, port) in settlement.ports() {
        let total = totals.remove(key).unwrap_or_default();
        let gross = total.gross;
        compare(key, total, port.solved.unwrap_or_default())?;
        crate::boundary::check_balance(key, port, gross)?;
    }
    // A same-device return may never have entered the net balance.
    for (key, total) in totals {
        compare(&key, total, 0.)?;
    }
    Ok(())
}

fn compare<K: std::fmt::Debug>(key: &K, total: Total, solved: f64) -> Result<(), String> {
    let net = total.net.value();
    // Cancellation of much larger gross ports is expected. Never use an
    // absolute cutoff that could hide the entirety of a small movement.
    if !total.gross.is_finite()
        || !net.is_finite()
        || (net - solved).abs() > 2e-7 * total.gross.max(solved.abs())
    {
        return Err(format!(
            "{key:?} 的活动与转移合计 {net}，求解报告为 {solved}。"
        ));
    }
    Ok(())
}
