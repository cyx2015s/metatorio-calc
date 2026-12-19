//! Pair two successive operations around a mixed feed. A long arm
//! crosses the feed in a gap between underground mouths. On either side
//! of that gap the two machines can also pick from those mouths. The
//! second pickup is filtered: accepting the first machine's other raw
//! ingredient could start a different recipe in an automatic machine.
use super::*;
use crate::{layout::parse_item_signal, schema::ItemFilter};

pub(super) struct Pair<'a> {
    source: &'a demand::Node,
    pub(super) sink: &'a demand::Node,
    feed: &'a str,
    direct: &'a str,
    shared: Option<(&'a str, &'a str)>,
    output: &'a str,
    pub(super) pairs: usize,
    stride: i32,
    pub(super) share: f64,
}

pub(super) struct Strip {
    pub start: (i32, i32),
    pub count: usize,
    pub upper: bool,
    pub through: bool,
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    [a, b]: [&demand::Node; 2],
    parts: &Parts<'_>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let Some(row) = Pair::new(a, b, parts) else {
        return;
    };
    if row.share < 1. - EPS || demand.outputs.len() != 1 || demand.inputs.len() != 2 {
        return;
    }
    let pairs = row.pairs;
    let amount = b.outputs[0].1;
    let spec = parts.options.effective_belt_spec();
    let peak = demand.inputs.iter().map(|v| v.1).fold(amount, f64::max);
    for rows in 1..=pairs.min(2) {
        let span = pairs.div_ceil(rows);
        if peak * span as f64 / pairs as f64 > parts.speed * 0.5 + EPS
            || span >= 2 && spec.max_underground_gap < 2
            || rows == 2 && spec.max_underground_gap < 3
        {
            continue;
        }
        for phase in 0..2 {
            let mut assembly = Assembly::new(name, demand);
            consider(
                row.build(&mut assembly, demand, &spec, rows, phase)
                    .and_then(|(w, h)| assembly.finish(demand, parts.options, w, h)),
            );
        }
    }
}

impl<'a> Pair<'a> {
    pub(super) fn new(a: &'a demand::Node, b: &'a demand::Node, parts: &Parts<'a>) -> Option<Self> {
        let [(middle, total)] = a.outputs.as_slice() else {
            return None;
        };
        let [(product, amount)] = b.outputs.as_slice() else {
            return None;
        };
        if b.has_return()
            || b.is_direct_drop
            || !b.fluid_inputs.is_empty()
            || !(1..=512).contains(&b.machine_count)
            || b.footprint.0 < 2
            || b.footprint.1 < 2
        {
            return None;
        }
        let rate = b.inputs.iter().find(|(k, _)| k == middle)?.1;
        if rate <= EPS || rate > total + EPS {
            return None;
        }
        let share = if (rate - total).abs() <= EPS {
            1.
        } else {
            rate / total
        };
        let pairs = (if share == 1. {
            a.machine_count
        } else {
            count(a, share)
        })
        .max(b.machine_count);
        let n = pairs as f64;
        let stride = a.footprint.0.max(b.footprint.0);
        let feed = pickup(a, share / n, parts)?;
        let (direct, 1) = parts.direct_hands(2, middle, rate / n)? else {
            return None;
        };
        let (output, 1) = parts.hands(1, true, product, amount / n)? else {
            return None;
        };
        let shared = if b.inputs.len() == 1 {
            None
        } else {
            let (key, r) = b.inputs.iter().find(|(k, _)| k != middle)?;
            if b.inputs.len() != 2
                || !a.inputs.iter().any(|(k, _)| k == key)
                || !parts.ports.can_filter(feed)
                || parts.hands(1, false, key, r / n) != Some((feed, 1))
            {
                return None;
            }
            Some((feed, key.as_str()))
        };
        Some(Self {
            source: a,
            sink: b,
            feed,
            direct,
            shared,
            output,
            pairs,
            stride,
            share,
        })
    }

    fn build(
        &self,
        assembly: &mut Assembly,
        demand: &Demand,
        spec: &crate::BeltSpec,
        rows: usize,
        phase: i32,
    ) -> Result<(i32, i32), String> {
        let first = self.source.footprint.1;
        let second = self.sink.footprint.1;
        let pitch = first + second + 4;
        let height = rows as i32 * pitch + 1;
        let span = self.pairs.div_ceil(rows);
        let x0 = if rows == 1 { 2 } else { 4 };
        let width = x0 + self.stride * span as i32;
        let terminal = first + 1;
        let grid = &mut assembly.grid;
        let inputs = if rows == 1 {
            for (d, dir) in [(-1, South), (1, North)] {
                grid.place_belt_spec(spec, 0, terminal + d, East)
                    .map_err(|e| e.to_string())?;
                grid.place_belt_spec(spec, 1, terminal + d, dir)
                    .map_err(|e| e.to_string())?;
            }
            grid.place_belt_spec(spec, 1, terminal, East)
                .map_err(|e| e.to_string())?;
            [((0, terminal - 1), East), ((0, terminal + 1), East)]
        } else {
            mirror_header(grid, spec, terminal, height - 1 - terminal, x0)?
        };
        for ((key, rate), (pos, d)) in demand.inputs.iter().zip(inputs) {
            assembly.connector(key, *rate, false, pos, d);
        }
        for (i, n) in [span, self.pairs - span].into_iter().take(rows).enumerate() {
            let upper = i == 0;

            let y = if upper {
                terminal
            } else {
                height - 1 - terminal
            };
            self.place(
                assembly,
                spec,
                Strip {
                    start: (x0, y),
                    count: n,
                    upper,
                    through: false,
                },
                phase,
            )?;
        }
        for x in x0..width {
            assembly
                .grid
                .place_belt_spec(spec, x, pitch, East)
                .map_err(|e| e.to_string())?;
        }
        let (item, rate) = &self.sink.outputs[0];
        assembly.connector(item, *rate, true, (width - 1, pitch), East);
        Ok((width, height))
    }

    /// Run the feed past the last bridge when a further group uses it.
    /// A last unpaired bridge on a two-tile pitch needs a trailing mouth.
    pub(super) fn span(&self, through: bool) -> i32 {
        self.stride * self.pairs as i32
            + i32::from(through && self.stride == 2 && self.pairs % 2 == 1)
    }

    pub(super) fn place(
        &self,
        assembly: &mut Assembly,
        spec: &crate::BeltSpec,
        Strip {
            start: (x0, y),
            count: n,
            upper,
            through,
        }: Strip,
        phase: i32,
    ) -> Result<(), String> {
        let sign = if upper { 1 } else { -1 };
        let share = n as f64 / self.pairs as f64;
        let direct = if upper { North } else { South };
        for (node, step, fraction) in [(self.source, -sign, self.share), (self.sink, sign, 1.)] {
            let row = pack::Row {
                node,
                share: share * fraction,
                x: (0..n).map(|k| x0 + self.stride * k as i32).collect(),
                y: if step > 0 {
                    y + 2
                } else {
                    y - node.footprint.1 - 1
                },
            };
            assembly.group(&row, 0, None, false)?;
        }
        let g = &mut assembly.grid;
        for k in 0..n {
            let x = x0 + self.stride * k as i32;
            // For two-tile machines, one tunnel serves two adjacent
            // pairs. Both mouths stay accessible from both sides.
            let pair = self.stride == 2 && (k % 2 == 1 || k + 1 < n);
            let far = pair && k % 2 == 1;
            let tap = x + i32::from(far);
            let bridge = x + i32::from(!far);
            if pair {
                g.place_underground_spec(spec, tap, y, East, if far { "output" } else { "input" })
                    .map_err(|e| e.to_string())?;
            } else if k + 1 == n && !through {
                // The last pickup can end directly before the hand.
                g.place_belt_spec(spec, x, y, East)
                    .map_err(|e| e.to_string())?;
            } else {
                for (dx, side) in [(0, "input"), (2, "output")] {
                    g.place_underground_spec(spec, x + dx, y, East, side)
                        .map_err(|e| e.to_string())?;
                }
                for dx in 3..self.stride {
                    g.place_belt_spec(spec, x + dx, y, East)
                        .map_err(|e| e.to_string())?;
                }
            }
            let mut arm = |name: &str, x, y, pickup, key: Option<&str>| {
                g.place_rect(name, x, y, 1, 1, Some(pickup), |e| {
                    if let Some(k) = key {
                        let item = parse_item_signal(k);
                        e.use_filters = Some(true);
                        e.filters = vec![ItemFilter {
                            index: 1,
                            name: item.name,
                            quality: item.quality,
                        }];
                    }
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
            };
            arm(self.feed, tap, y - sign, direct.opposite(), None)?;
            arm(self.direct, bridge, y, direct, None)?;
            if let Some((name, item)) = self.shared {
                arm(name, tap, y + sign, direct, Some(item))?;
            }
            let offset = if phase == 0 {
                i32::from(far)
            } else {
                i32::from(k % 3 != 2)
            };
            arm(
                self.output,
                x + offset,
                y + sign * (self.sink.footprint.1 + 2),
                direct,
                None,
            )?;
        }

        Ok(())
    }
}
