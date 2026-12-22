//! Assign up to six ingredients to the two lanes of three belts.
//! The far pickup stands on the *nearest* belt. A short tunnel under
//! it leaves both mouths usable by adjacent short arms.
use super::*;
use crate::dense::header::{Header, Inlet, Stream};

#[derive(Clone, Copy)]
struct Lane<'a> {
    first: Stream<'a>,
    second: Option<Stream<'a>>,
    discharge: bool,
}

#[derive(Clone, Copy, Default)]
struct Hands<'a> {
    filters: [Option<&'a str>; 3],
    near: i32,
    middle: i32,
    far: bool,
}

pub(super) struct Feeds<'a> {
    pub header: Header<'a>,
    pub depth: i32,
    hands: [Hands<'a>; 2],
    // A tee consumes three rows at the edge. Its track number matters
    // even when two headers have equal outside dimensions.
    paired: u8,
    // On the back of a single row one of the tracks collects products.
    discharge: Option<(usize, Stream<'a>)>,
}

impl<'a> Lane<'a> {
    fn pickup(self, b: &Node, share: f64, reach: i32, parts: &Parts<'_>) -> Option<i32> {
        if self.discharge {
            return Some(
                parts
                    .hands(reach, true, self.first.0, self.first.1 * share)?
                    .1,
            );
        }
        let load = |key: &str| {
            b.inputs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(k, rate)| (k.as_str(), rate * share))
        };
        let first = load(self.first.0);
        let second = self.second.and_then(|(k, _)| load(k));
        let Some((key, rate)) = first.or(second) else {
            return Some(0);
        };
        let (arm, min) = parts.hands(reach, false, key, rate)?;
        if let (Some(left), Some(right)) = (first, second) {
            return (min..=b.footprint.0)
                .find(|&n| parts.shared_duty_fits(arm, [left, right], f64::from(n)));
        }
        Some(min)
    }
}

fn hands<'a>(b: &Node, lanes: &[Lane<'a>], share: f64, parts: &Parts<'_>) -> Option<Hands<'a>> {
    let (w, h) = b.footprint;
    let pickup = |i: usize, reach| match lanes.get(i) {
        None => Some(0),
        Some(lane) => lane.pickup(b, share, reach, parts),
    };
    let near = pickup(0, 1)?;
    let middle = pickup(1, 2)?;
    let far = pickup(2, 2)?;
    if near + middle > w
        || (middle > 0 && h < 2)
        || far > 1
        || (far == 1
            && (w < 3
                || near >= w
                || parts.options.effective_belt_spec().max_underground_span() < 2))
    {
        return None;
    }
    // An opposite lane can carry an ingredient used solely by the
    // neighbouring recipe. Never present that stream to this machine,
    // including auto-selecting furnaces.
    let mut filters = [None; 3];
    let uses = |key: &str| b.inputs.iter().any(|(k, _)| k == key);
    for (i, lane) in lanes.iter().enumerate() {
        if let Some((other, _)) = lane.second
            && uses(lane.first.0) != uses(other)
        {
            let arm = if i == 0 {
                &parts.options.inserter_name
            } else {
                &parts.options.long_inserter_name
            };
            if !parts.ports.can_filter(arm) {
                return None;
            }
            filters[i] = Some(if uses(other) { other } else { lane.first.0 });
        }
    }
    Some(Hands {
        filters,
        near,
        middle,
        far: far > 0,
    })
}

// Only the near belt can carry the far arm. Search *ordered* covers,
// keeping the two sides of any one belt interchangeable.
fn cover<'a>(
    raw: &[Stream<'a>],
    half: f64,
    remaining: u8,
    lanes: &mut Vec<Lane<'a>>,
    visit: &mut impl FnMut(&[Lane<'a>]),
) {
    if remaining == 0 {
        visit(lanes);
        return;
    }
    if remaining.count_ones() as usize > 2 * (3 - lanes.len()) {
        return;
    }
    for (i, &first) in raw.iter().enumerate() {
        if remaining & (1 << i) == 0 {
            continue;
        }
        let unused = remaining ^ (1 << i);
        lanes.push(Lane {
            first,
            second: None,
            discharge: false,
        });
        cover(raw, half, unused, lanes, visit);
        if first.1 <= half + EPS {
            for (j, &b) in raw.iter().enumerate().skip(i + 1) {
                if unused & (1 << j) != 0 && b.1 <= half + EPS {
                    lanes.last_mut().unwrap().second = Some(b);
                    cover(raw, half, unused ^ (1 << j), lanes, visit);
                }
            }
        }
        lanes.pop();
    }
}

pub(super) fn plans<'a>(
    raw: &[Stream<'a>],
    sources: [&Node; 2],
    shares: [f64; 2],
    parts: &Parts<'_>,
    product: Option<Stream<'a>>,
) -> Vec<Feeds<'a>> {
    let capacity = if product.is_some() { 4 } else { 6 };
    if (product.is_none() && raw.is_empty())
        || raw.len() > capacity
        || raw.iter().any(|t| t.1 > parts.speed + EPS)
    {
        return vec![];
    }
    let mut plans = vec![];
    let mut add = |lanes: &[Lane<'a>]| {
        let [Some(a), Some(b)] = [0, 1].map(|i| hands(sources[i], lanes, shares[i], parts)) else {
            return;
        };
        let depth = lanes.len() as i32;
        let inlets = lanes
            .iter()
            .rev()
            .enumerate()
            .filter(|(_, lane)| !lane.discharge)
            .map(|(y, lane)| Inlet {
                first: lane.first,
                second: lane.second,
                target: y as i32,
            })
            .collect();
        let discharge = lanes.iter().position(|lane| lane.discharge).zip(product);
        plans.push(Feeds {
            header: Header::route(inlets, false),
            depth,
            hands: [a, b],
            paired: lanes.iter().enumerate().fold(0, |bits, (i, lane)| {
                bits | (u8::from(lane.second.is_some()) << i)
            }),
            discharge,
        });
    };
    cover(
        raw,
        parts.speed * 0.5,
        (1 << raw.len()) - 1,
        &mut vec![],
        &mut |lanes| {
            if let Some(first) = product {
                if lanes.len() < 3 {
                    for track in 0..=lanes.len() {
                        let mut face = lanes.to_vec();
                        face.insert(
                            track,
                            Lane {
                                first,
                                second: None,
                                discharge: true,
                            },
                        );
                        add(&face);
                    }
                }
            } else {
                add(lanes);
            }
        },
    );
    // Try shallow, inexpensive layouts first. Only discard alternatives
    // with the same taps and turns: a different bend can free a pole site.
    plans.sort_by_key(|f| {
        (
            f.depth,
            f.header.width,
            f.hands
                .iter()
                .map(|h| h.near + h.middle + 2 * i32::from(h.far))
                .sum::<i32>(),
            f.shape(),
        )
    });
    plans.dedup_by_key(|f| f.shape());
    plans
}

impl Feeds<'_> {
    pub(super) fn shape(&self) -> impl Ord + use<> {
        (
            self.depth,
            self.hands.map(|h| (h.far, h.middle, h.near)),
            self.discharge.map(|q| q.0),
            self.paired,
        )
    }

    pub fn place(
        &self,
        a: &mut Assembly,
        parts: &Parts<'_>,
        columns: &[(i32, i32)],
        width: i32,
    ) -> Result<(), String> {
        let spec = parts.options.effective_belt_spec();
        self.header.place(a, &spec, width)?;
        let mut gaps = Vec::new();
        let mut last = vec![self.header.width; self.depth as usize];
        let mut first_drop = width;
        let short = parts.options.inserter_name.as_str();
        let long = parts.options.long_inserter_name.as_str();
        for (i, &(x, w)) in columns.iter().enumerate() {
            let hands = self.hands[i % 2];
            let hole = hands.far.then_some(x + w / 2);
            let mut tap = |arm, u, lane: usize| {
                let y = self.depth - i32::from(lane == 2);
                let (name, direction, limit) =
                    if let Some((_, (item, rate))) = self.discharge.filter(|q| q.0 == lane) {
                        let per = rate / columns.len() as f64;
                        let (name, n) = parts
                            .hands(if lane == 0 { 1 } else { 2 }, true, item, per)
                            .ok_or("出料臂不可用")?;
                        first_drop = first_drop.min(u);
                        (name, South, parts.hand_limit(name, true, n, per))
                    } else {
                        (arm, North, None)
                    };
                a.grid
                    .place_rect(name, u, y, 1, 1, Some(direction), |e| {
                        e.override_stack_size = limit;
                        if let Some(item) = hands.filters[lane] {
                            crate::dense::feedback::filter(e, item);
                        }
                    })
                    .map_err(|e| e.to_string())?;
                last[lane] = last[lane].max(u);
                Ok::<(), String>(())
            };
            if let Some(u) = hole {
                tap(long, u, 2)?;
                gaps.push(u);
            }
            // Short arms can use both mouths. One long arm can stand
            // immediately behind another and drop a tile deeper inside.
            let slots = (x..x + w).filter(|&u| Some(u) != hole).chain(hole);
            for (k, u) in slots.take((hands.near + hands.middle) as usize).enumerate() {
                if (k as i32) < hands.near {
                    tap(short, u, 0)?;
                } else {
                    tap(long, u, 1)?;
                }
            }
        }
        for (lane, mut tail) in last.into_iter().enumerate() {
            let y = self.depth - 1 - lane as i32;
            let mut u = self.header.width;
            if let Some((_, (item, rate))) = self.discharge.filter(|q| q.0 == lane) {
                a.terminal(item, rate, true, width, y);
                tail = width - 1;
                u = first_drop;
            }
            for &gap in &gaps {
                if lane != 0 || gap > tail {
                    break;
                }
                if gap < u {
                    continue;
                }
                for x in u..gap - 1 {
                    a.grid
                        .place_belt_spec(&spec, x, y, East)
                        .map_err(|e| e.to_string())?;
                }
                for (x, kind) in [(gap - 1, "input"), (gap + 1, "output")] {
                    a.grid
                        .place_underground_spec(&spec, x, y, East, kind)
                        .map_err(|e| e.to_string())?;
                }
                u = gap + 2;
            }
            for x in u..=tail {
                a.grid
                    .place_belt_spec(&spec, x, y, East)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assignments(raw: &[Stream<'_>]) -> usize {
        let mut found = std::collections::BTreeSet::new();
        cover(raw, 5., (1 << raw.len()) - 1, &mut vec![], &mut |lanes| {
            assert!(lanes.len() <= 3);
            let mut seen = std::collections::BTreeSet::new();
            let mut key = vec![];
            for lane in lanes {
                assert!(seen.insert(lane.first.0.to_owned()));
                let mut pair = vec![lane.first.0.to_owned()];
                if let Some(b) = lane.second {
                    assert!(lane.first.1 <= 5. && b.1 <= 5.);
                    assert!(seen.insert(b.0.to_owned()));
                    pair.push(b.0.to_owned());
                    pair.sort();
                }
                key.push(pair);
            }
            assert_eq!(seen.len(), raw.len());
            assert!(found.insert(key));
        });
        found.len()
    }

    #[test]
    fn cover_preserves_belt_order_but_excludes_lane_swaps() {
        let mut streams = [
            ("a", 5.),
            ("b", 4.),
            ("c", 2.),
            ("d", 2.),
            ("e", 2.),
            ("f", 2.),
        ];
        // 3! orders for the three singles, plus three choices of a
        // mixed pair at either depth. Six ingredients need three pairs.
        assert_eq!(assignments(&streams[..3]), 12);
        assert_eq!(assignments(&streams), 90);
        streams[0].1 += 0.1;
        assert_eq!(assignments(&streams[..3]), 8);
        assert_eq!(assignments(&streams), 0);
    }
}
