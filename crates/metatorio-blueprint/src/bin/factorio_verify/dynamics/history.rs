//! Time-expanded single-material inventory balance. With the measured
//! net injections fixed, every prefix imposes a bound on a constant draw.
//! The tightest prefix solves the scalar LP without a second solver run.
use super::{Frame, HandTicks, Projection, Stock, SuiteOptions};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub(super) struct Report {
    pub(super) post_warmup: Window,
    pub(super) first: Window,
    pub(super) second: Window,
    pub(super) sustain: Option<Window>,
}

#[derive(Debug, Serialize)]
pub(super) struct Window {
    from_tick: u32,
    to_tick: u32,
    initial_stock: f64,
    final_stock: f64,
    pub(super) useful_per_sec: f64,
    auxiliary_per_sec: f64,
    estimated_net_return_loss_per_sec: f64,
    mean_supply_per_sec: f64,
    /// Capacity is in items. Rates are in items/s. Pooled stock on
    /// disconnected branches is optimistic, never an accessibility proof.
    pub(super) pooled: Draw,
    /// Only credit actual admissions to the auxiliary pairs. The outcome
    /// of a hypothetical reroute may change upstream availability.
    pub(super) retain_auxiliary: Draw,
    pub(super) receivers: Vec<Rate>,
}

#[derive(Debug, Serialize)]
pub(super) struct Rate {
    branch: usize,
    delivered_per_sec: f64,
    pub(super) used_per_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    hand_ticks: Option<HandTicks>,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Draw {
    max_constant_per_sec: f64,
    /// None if the measured net injection was negative. Even zero
    /// consumption then cannot restore the initial stock.
    pub(super) max_without_stock_depletion_per_sec: Option<f64>,
    minimum_initial_stock: f64,
    minimum_capacity: f64,
    worst_interval: [u32; 2],
    first_deficit_tick: Option<u32>,
    uncovered_at_planned_use: f64,
}

// B[t] = B0 + input[0..t] - r*t. With B>=0 every prefix must be
// feasible. If end stock must be >= B0, the average is another bound.
// For a finite store which can spill, the largest cumulative deficit
// over *any* interval is the least capacity at the requested draw.
fn envelope(start: u32, initial: f64, rate: f64, arrivals: &[(u32, f64)]) -> Draw {
    let mut out = Draw {
        max_constant_per_sec: f64::INFINITY,
        worst_interval: [start, start],
        ..Draw::default()
    };
    let mut low = 0.;
    let mut low_tick = start;
    for &(tick, cumulative) in arrivals {
        let t = f64::from(tick - start) / 60.;
        let deficit = rate * t - cumulative;
        out.max_constant_per_sec = out.max_constant_per_sec.min((initial + cumulative) / t);
        out.max_without_stock_depletion_per_sec =
            (cumulative >= 0.).then(|| out.max_constant_per_sec.min(cumulative / t));
        out.minimum_initial_stock = out.minimum_initial_stock.max(deficit);
        if deficit - low > out.minimum_capacity {
            out.minimum_capacity = deficit - low;
            out.worst_interval = [low_tick, tick];
        }
        if deficit > initial + 1e-6 && out.first_deficit_tick.is_none() {
            out.first_deficit_tick = Some(tick);
        }
        if deficit < low {
            low = deficit;
            low_tick = tick;
        }
    }
    out.uncovered_at_planned_use = (out.minimum_initial_stock - initial).max(0.);
    out
}

fn window(frames: &[Frame], key: &str, p: &Projection, start: u32, end: u32) -> Window {
    let mut timeline = frames
        .iter()
        .filter(|f| (start..=end).contains(&f.tick))
        .map(|f| (f.tick, &f.items[key]));
    let first = timeline.next().unwrap().1;
    let last = &frames.iter().find(|f| f.tick == end).unwrap().items[key];
    let seconds = f64::from(end - start) / 60.;
    let pool = |s: &Stock| {
        (s.belts + s.carried + s.boxes) as f64
            + p.receivers
                .iter()
                .zip(&s.branches)
                .filter(|(r, _)| r.loss_fraction.is_none())
                .map(|(_, b)| b.stock as f64)
                .sum::<f64>()
    };
    let initial = pool(first);
    let mut receipts = vec![];
    let mut without_aux = vec![];
    let mut useful = 0.;
    let mut self_loss = 0.;
    let mut receivers = vec![];
    for (tick, s) in timeline {
        useful = 0.;
        self_loss = 0.;
        for ((r, a), b) in p.receivers.iter().zip(&first.branches).zip(&s.branches) {
            let delivered = (b.dropped - a.dropped) as f64;
            let used = delivered + a.stock as f64 - b.stock as f64;
            if let Some(f) = r.loss_fraction {
                self_loss += f * used;
            } else {
                useful += used;
            }
            if tick == end {
                receivers.push(Rate {
                    branch: r.branch,
                    delivered_per_sec: delivered / seconds,
                    used_per_sec: used / seconds,
                    hand_ticks: b
                        .hands
                        .as_ref()
                        .zip(a.hands.as_ref())
                        .and_then(|(b, a)| b.delta(a, end - start)),
                });
            }
        }
        let net = useful + pool(s) - initial;
        receipts.push((tick, net));
        without_aux.push((tick, net + (s.auxiliary - first.auxiliary) as f64));
    }
    Window {
        from_tick: start,
        to_tick: end,
        initial_stock: initial,
        final_stock: pool(last),
        useful_per_sec: useful / seconds,
        auxiliary_per_sec: (last.auxiliary - first.auxiliary) as f64 / seconds,
        estimated_net_return_loss_per_sec: self_loss / seconds,
        mean_supply_per_sec: (useful + pool(last) - initial) / seconds,
        pooled: envelope(start, initial, p.planned_use_per_sec, &receipts),
        retain_auxiliary: envelope(start, initial, p.planned_use_per_sec, &without_aux),
        receivers,
    }
}

pub(super) fn analyse(
    frames: &[Frame],
    key: &str,
    p: &Projection,
    opt: &SuiteOptions,
) -> Result<Report, String> {
    let mut previous: Option<(u32, &Stock)> = None;
    for f in frames {
        let s = &f.items[key];
        if s.branches.len() != p.receivers.len()
            || s.branches
                .iter()
                .zip(&p.machines)
                .any(|(b, m)| b.empty > m.len())
            || previous.is_some_and(|(tick, a)| {
                a.auxiliary > s.auxiliary
                    || a.branches.iter().zip(&s.branches).any(|(x, y)| {
                        x.dropped > y.dropped
                            || y.stock.saturating_sub(x.stock) > y.dropped - x.dropped
                            || match (&x.hands, &y.hands) {
                                (Some(old), Some(now)) => now.delta(old, f.tick - tick).is_none(),
                                (None, None) => false,
                                _ => true,
                            }
                    })
            })
        {
            return Err(format!(
                "inconsistent flow audit counters: {key}, tick {}",
                f.tick
            ));
        }
        previous = Some((f.tick, s));
    }
    let start = opt.warmup_ticks;
    let w1 = start + opt.window_ticks;
    let w2 = w1 + opt.window_ticks;
    let end = w2 + opt.sustain_ticks;
    let slice = |a, b| window(frames, key, p, a, b);
    Ok(Report {
        post_warmup: slice(start, end),
        first: slice(start, w1),
        second: slice(w1, w2),
        sustain: (w2 < end).then(|| slice(w2, end)),
    })
}

impl Report {
    pub fn print(&self, key: &str) {
        let w = self.sustain.as_ref().unwrap_or(&self.post_warmup);
        eprintln!(
            "  [FLOW] {key} use {:.4}/s, bypass {:.4}/s, pooled ceiling {}, initial stock {:.0} (minimum {:.1})",
            w.useful_per_sec,
            w.auxiliary_per_sec,
            w.pooled
                .max_without_stock_depletion_per_sec
                .map_or_else(|| "unsustainable".to_owned(), |v| format!("{v:.4}/s")),
            w.initial_stock,
            w.pooled.minimum_initial_stock
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_initial_drought_and_later_drawdown_are_different_bounds() {
        // Three ten-second intervals deliver 60, 240 and 10 items.
        // At 10/s the first needs 40 in reserve. The third needs 90,
        // which remain available only if the intervening burst fits.
        let d = envelope(0, 30., 10., &[(600, 60.), (1200, 300.), (1800, 310.)]);
        assert_eq!(d.minimum_initial_stock, 40.);
        assert_eq!(d.minimum_capacity, 90.);
        assert_eq!(d.worst_interval, [1200, 1800]);
        assert_eq!(d.max_constant_per_sec, 9.);
        assert_eq!(d.first_deficit_tick, Some(600));
        assert_eq!(d.uncovered_at_planned_use, 10.);
    }

    #[test]
    fn drawing_down_existing_buffers_does_not_raise_the_sustainable_ceiling() {
        let d = envelope(600, 150., 10., &[(900, 20.), (930, 22.)]);
        assert_eq!(d.max_without_stock_depletion_per_sec, Some(4.));
        assert_eq!(d.minimum_initial_stock, 33.);
        assert_eq!(d.first_deficit_tick, None);
    }

    #[test]
    fn even_an_idle_store_can_lose_material() {
        let d = envelope(0, 50., 2., &[(600, 10.), (1200, -15.)]);
        assert_eq!(d.max_without_stock_depletion_per_sec, None);
        assert_eq!(d.max_constant_per_sec, 1.75);
        assert_eq!(d.minimum_initial_stock, 55.);
        assert_eq!(d.uncovered_at_planned_use, 5.);
    }

    #[cfg(feature = "highs")]
    #[test]
    fn prefix_solution_agrees_with_explicit_inventory_lp() {
        use metatorio_solver::{
            lp::solve_lp,
            lp_model::{Expression, ProblemVariables, variable},
        };
        for initial in [0., 12., 38., 200.] {
            for arrivals in [
                [(67, 10.), (134, 20.), (251, 52.), (413, 73.)],
                [(67, 80.), (134, 81.), (251, 141.), (413, 145.)],
                [(67, 2.), (134, 5.), (251, 6.), (413, 68.)],
            ] {
                let d = envelope(0, initial, 11., &arrivals);
                let mut vars = ProblemVariables::new();
                let draw = vars.add(variable().min(0.));
                let mut rows = vec![];
                let mut stock = Expression::from(initial);
                let (mut t, mut q) = (0, 0.);
                for (tick, items) in arrivals {
                    let next = vars.add(variable().min(0.));
                    rows.push(
                        (stock + (items - q) - f64::from(tick - t) / 60. * draw - next).eq(0.),
                    );
                    stock = next.into();
                    t = tick;
                    q = items;
                }
                let lp = solve_lp(-1. * draw, rows, vars).unwrap();
                assert!((lp.value(draw) - d.max_constant_per_sec).abs() < 1e-7);
            }
        }
    }
}
