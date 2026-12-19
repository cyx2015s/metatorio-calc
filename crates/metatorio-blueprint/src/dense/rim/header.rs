//! Combine disjoint low-rate ingredients before the first split. Each
//! still owns an external belt. A tee puts them on opposite sides of a
//! local belt, shared only when both lane and arm budgets are sufficient.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Pair<'a> {
    a: Tap<'a>,
    b: Tap<'a>,
}

impl Pair<'_> {
    pub(super) fn fits(&self, key: &str, arm: &str, parts: &Parts<'_>) -> bool {
        self.a.item != key
            || parts.shared_duty_fits(
                arm,
                [(self.a.item, self.a.rate), (self.b.item, self.b.rate)],
                1.,
            )
    }
}

pub(super) fn combine<'a>(
    taps: &mut Vec<Tap<'a>>,
    parts: &Parts<'a>,
    count: usize,
) -> Vec<Pair<'a>> {
    let eligible = |t: Tap<'_>| {
        t.hands == 1
            && t.rate * count as f64 <= parts.speed / 2. + EPS
            && parts.ports.spoil_ticks(t.item).is_none()
    };
    let mut pairs = vec![];
    // Demand is ordered by rate. Leave as much free arm time as possible
    // by matching the busiest remaining input with a light partner.
    let mut i = 0;
    while i < taps.len() {
        let a = taps[i];
        i += 1;
        if !eligible(a) {
            continue;
        }
        let Some(j) = (i..taps.len()).rev().find(|&j| {
            let b = taps[j];
            eligible(b) && parts.can_share(a.arm, [(a.item, a.rate), (b.item, b.rate)], 1.)
        }) else {
            continue;
        };
        let b = taps.remove(j);
        taps[i - 1].rate += b.rate;
        pairs.push(Pair { a, b });
    }
    pairs
}

struct Feed<'a> {
    port: Port<'a>,
    pair: Option<Pair<'a>>,
    source: i32,
    target: i32,
    bend: i32,
}

pub(super) struct Header<'a> {
    feeds: Vec<Feed<'a>>,
    pub width: i32,
    pub height: i32,
    pub meters: bool,
}

impl<'a> Header<'a> {
    pub fn plan(left: &Side<'a>, pairs: &[Pair<'a>], parts: &Parts<'_>) -> Self {
        let meters = left
            .terminals()
            .any(|(p, _)| parts.ports.spoils_without_item(p.item));
        let mut terminals = left.terminals().collect::<Vec<_>>();
        terminals.sort_by_key(|&(_, y)| y);
        let lead = if pairs.is_empty() && !meters { 0 } else { 2 };
        let mut feeds = vec![];
        let mut next = 0;
        let mut bend = lead;
        let mut previous = -1;
        for (port, target) in terminals {
            let pair = pairs.iter().find(|p| p.a.item == port.item).copied();
            let radius = i32::from(pair.is_some());
            let source = target.max(next + radius);
            next = source + radius + 1;
            // Non-crossing turns. Overlapping vertical intervals have to
            // turn in index order; disjoint intervals can share a column.
            if target < source {
                if target <= previous {
                    bend += 1;
                }
                previous = source;
            }
            feeds.push(Feed {
                port,
                pair,
                source,
                target,
                bend,
            });
        }
        Self {
            feeds,
            width: if previous < 0 { lead } else { bend + 1 },
            height: next,
            meters,
        }
    }

    pub fn place(
        &self,
        a: &mut Assembly,
        spec: &crate::BeltSpec,
        width: i32,
        count: usize,
    ) -> Result<(), String> {
        let mut belts = Vec::new();
        for f in &self.feeds {
            let (y, t) = (f.source, f.target);
            let first = if let Some(p) = f.pair {
                for (k, tap, dir) in [(y - 1, p.a, South), (y + 1, p.b, North)] {
                    a.terminal(tap.item, tap.rate * count as f64, false, width, k);
                    belts.extend([(0, k, East), (1, k, dir)]);
                }
                belts.push((1, y, East));
                2
            } else {
                a.terminal(f.port.item, f.port.rate, false, width, y);
                0
            };
            if y > t {
                belts.extend((first..f.bend).map(|x| (x, y, East)));
                belts.extend((t + 1..=y).map(|row| (f.bend, row, North)));
                belts.extend((f.bend..self.width).map(|x| (x, t, East)));
            } else {
                belts.extend((first..self.width).map(|x| (x, y, East)));
            }
        }
        for (x, y, d) in belts {
            a.grid
                .place_belt_spec(spec, x, y, d)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
