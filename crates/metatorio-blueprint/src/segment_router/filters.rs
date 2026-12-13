//! Filter ordering and placement for mixed-output branches.
use super::{
    ChannelSplitter, Direction, GridBuilder, HashMap, HashSet, PartitionBusTrackSpec,
    SegmentFilterItemSpec,
};

type Point = (i32, i32);

#[derive(Clone, Copy)]
enum FilterOrderStrategy {
    DescRow,
    AscRow,
    WestFirst,
    EastFirst,
    SpreadCenter,
}

/// Strategies are tried in a fixed order. Equal permutations use the same
/// start, jitter and congestion updates, so only the first needs a worker.
pub(super) fn orders(raw_items: &[SegmentFilterItemSpec], y_bot: i32) -> Option<Vec<Vec<usize>>> {
    if raw_items.iter().any(|item| item.tracks.is_empty()) {
        return None;
    }
    let mut orders = Vec::new();
    for strategy in [
        FilterOrderStrategy::DescRow,
        FilterOrderStrategy::AscRow,
        FilterOrderStrategy::WestFirst,
        FilterOrderStrategy::EastFirst,
        FilterOrderStrategy::SpreadCenter,
    ] {
        let mut order: Vec<usize> = (0..raw_items.len()).collect();
        // Extract unique/unshared products (not merging onto an already-occupied passing bus)
        // before shared-bus co-products so another producer's backpressure can never deadlock
        // a mixed-output recycler before its unique co-product escapes (e.g. LDS copper-plate vs plastic-bar).
        let is_shared_non_ovf = |i: usize| {
            let t = &raw_items[i].tracks[0];
            !t.is_overflow && t.has_west_anchor && t.has_east_anchor
        };
        match strategy {
            FilterOrderStrategy::DescRow => {
                order.sort_by_key(|&i| {
                    (
                        is_shared_non_ovf(i),
                        std::cmp::Reverse(raw_items[i].tracks[0].y_row),
                        raw_items[i].tracks[0].dir == Direction::East,
                    )
                });
            }
            FilterOrderStrategy::AscRow => {
                order.sort_by_key(|&i| {
                    (
                        is_shared_non_ovf(i),
                        raw_items[i].tracks[0].y_row,
                        raw_items[i].tracks[0].dir == Direction::West,
                    )
                });
            }
            FilterOrderStrategy::WestFirst => {
                order.sort_by_key(|&i| {
                    (
                        is_shared_non_ovf(i),
                        raw_items[i].tracks[0].dir != Direction::West,
                        std::cmp::Reverse(raw_items[i].tracks[0].y_row),
                    )
                });
            }
            FilterOrderStrategy::EastFirst => {
                order.sort_by_key(|&i| {
                    (
                        is_shared_non_ovf(i),
                        raw_items[i].tracks[0].dir != Direction::East,
                        std::cmp::Reverse(raw_items[i].tracks[0].y_row),
                    )
                });
            }
            FilterOrderStrategy::SpreadCenter => {
                let mid = y_bot / 2;
                order.sort_by_key(|&i| {
                    (
                        is_shared_non_ovf(i),
                        (raw_items[i].tracks[0].y_row - mid).abs(),
                        raw_items[i].tracks[0].y_row,
                    )
                });
            }
        }

        if !orders.contains(&order) {
            orders.push(order);
        }
        if raw_items.len() < 3 {
            break;
        }
    }
    Some(orders)
}

pub(super) struct Placement {
    pub sp: ChannelSplitter,
    pub in_pin: Point,
    pub bus_merge_in_pin: Option<Point>,
    pub filt_pin: Point,
    pub rem_pin: Point,
    pub bus_in_pt: Point,
    pub bus_out_pt: Point,
}

/// The grid and congestion field are fixed during a placement round.
/// Every candidate touches six tiles. Snapshot the search box once,
/// then mark additional reservations after each filter and track merge.
pub(super) struct FilterField {
    left: i32,
    right: i32,
    bottom: i32,
    width: usize,
    free: Vec<bool>,
    heat: Vec<f64>,
}
fn distance(a: Point, b: Point) -> i32 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs()
}

impl FilterField {
    pub fn new(
        grid: &GridBuilder,
        left: i32,
        right: i32,
        bottom: i32,
        heat: &HashMap<Point, f64>,
    ) -> Self {
        let width = (right - left + 1) as usize;
        let n = width * (bottom + 1) as usize;
        let free = (0..=bottom)
            .flat_map(|y| (left..=right).map(move |x| grid.is_free(x, y)))
            .collect();
        let mut field = Self {
            left,
            right,
            bottom,
            width,
            free,
            heat: vec![0.; n],
        };
        for (&p, &h) in heat {
            if let Some(i) = field.index(p) {
                field.heat[i] = h;
            }
        }
        field
    }

    fn index(&self, (x, y): Point) -> Option<usize> {
        if x < self.left || x > self.right || y < 0 || y > self.bottom {
            return None;
        }
        Some(y as usize * self.width + (x - self.left) as usize)
    }

    pub fn reserve(&mut self, reserved: &HashSet<Point>) {
        for &p in reserved {
            if let Some(i) = self.index(p) {
                self.free[i] = false;
            }
        }
    }

    fn available(&self, p: Point) -> bool {
        self.index(p).is_some_and(|i| self.free[i])
    }

    fn target(&self, track: &PartitionBusTrackSpec) -> Point {
        (
            if track.dir == Direction::West {
                self.left
            } else {
                self.right
            },
            track.y_row,
        )
    }

    pub fn choose(
        &self,
        item: &SegmentFilterItemSpec,
        next: &PartitionBusTrackSpec,
        current: Point,
        heading: Direction,
        guide_x: i32,
    ) -> Option<Placement> {
        let track = &item.tracks[0];
        let target = self.target(track);
        let next = self.target(next);
        let merge = item.catalyst_in_xs.is_empty()
            && item.tracks.len() == 1
            && track.has_west_anchor
            && track.has_east_anchor
            && matches!(track.dir, Direction::East | Direction::West);
        let bus_in_pt = (
            if track.dir == Direction::East {
                self.left
            } else {
                self.right
            },
            track.y_row,
        );
        let (rdx, rdy) = heading.delta();
        let mut best_score = f64::INFINITY;
        let mut best = None;
        for d in [
            Direction::North,
            Direction::East,
            Direction::West,
            Direction::South,
        ] {
            let mut candidate = ChannelSplitter {
                x: 0,
                y: 0,
                dir: d,
                input_priority: None,
                output_priority: None,
                filter: None,
            };
            let (sw, sh) = candidate.size();
            for sy in 0..=(self.bottom - sh).max(0) {
                candidate.y = sy;
                for sx in self.left + 1..=(self.right - sw).max(self.left + 1) {
                    candidate.x = sx;
                    let occ = candidate.occupied_tiles();
                    if !self.available(occ[0]) || !self.available(occ[1]) {
                        continue;
                    }
                    let outputs = candidate.output_pins();
                    if !self.available(outputs[0]) || !self.available(outputs[1]) {
                        continue;
                    }
                    let inputs = candidate.input_pins();
                    let valid = inputs.map(|p| self.available(p));
                    let [a, b] = inputs;
                    let (in_pin, bus_merge_in_pin, in_dist) = if merge {
                        if !valid[0] || !valid[1] {
                            continue;
                        }
                        let c0 = distance(a, current) + distance(b, bus_in_pt);
                        let c1 = distance(b, current) + distance(a, bus_in_pt);
                        if c0 <= c1 {
                            (a, Some(b), c0)
                        } else {
                            (b, Some(a), c1)
                        }
                    } else {
                        let pin = match valid {
                            [true, true] if distance(b, current) < distance(a, current) => b,
                            [true, _] => a,
                            [false, true] => b,
                            [false, false] => continue,
                        };
                        (pin, None, distance(pin, current))
                    };
                    let crowd = if in_dist <= 1 { 8 } else { 0 };
                    let hairpin = if (in_pin.0 - current.0) * rdx + (in_pin.1 - current.1) * rdy < 0
                    {
                        14
                    } else {
                        0
                    };
                    let base = in_dist * 2 + (sx - guide_x).abs() * 2 + crowd + hairpin;
                    if f64::from(base) >= best_score {
                        continue;
                    }
                    let heat: f64 = occ
                        .into_iter()
                        .chain(inputs)
                        .chain(outputs)
                        .filter_map(|p| self.index(p))
                        .map(|i| self.heat[i])
                        .sum();
                    for side in 0..2 {
                        let filt_pin = outputs[side];
                        let rem_pin = outputs[1 - side];
                        let score = f64::from(
                            base + distance(filt_pin, target)
                                + (filt_pin.1 - track.y_row).abs() * 3
                                + distance(rem_pin, next),
                        ) + heat * 6.;
                        if score < best_score {
                            best_score = score;
                            best = Some((
                                sx,
                                sy,
                                d,
                                side,
                                in_pin,
                                bus_merge_in_pin,
                                filt_pin,
                                rem_pin,
                            ));
                        }
                    }
                }
            }
        }
        let (x, y, dir, side, in_pin, bus_merge_in_pin, filt_pin, rem_pin) = best?;
        let sp = ChannelSplitter {
            x,
            y,
            dir,
            input_priority: None,
            output_priority: Some(if side == 0 { "left" } else { "right" }.into()),
            filter: None,
        };
        Some(Placement {
            sp,
            in_pin,
            bus_merge_in_pin,
            filt_pin,
            rem_pin,
            bus_in_pt,
            bus_out_pt: target,
        })
    }
}

/// Find a free splitter placement `(sx, sy, dir)` considering both wirelength and LNS congestion heatmap!
#[allow(clippy::too_many_arguments)]
pub(super) fn find_splitter_spot_lns(
    scratch: &GridBuilder,
    allowed_dirs: &[Direction],
    pref_x: i32,
    pref_y: i32,
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
    reserved: &HashSet<(i32, i32)>,
    heat: &HashMap<(i32, i32), f64>,
    jitter: (i32, i32),
) -> Option<(i32, i32, Direction)> {
    // Visit Manhattan rings around the preferred tile. Heat is
    // nonnegative, so no farther ring can beat a cheaper placement.
    // Equal scores still use the original order (direction, y, x).
    let (px, py) = (pref_x + jitter.0, pref_y + jitter.1);
    let mut best: Option<(f64, usize, i32, i32)> = None;
    for (rank, &d) in allowed_dirs.iter().enumerate() {
        let (sw, sh) = match d {
            Direction::North | Direction::South => (2, 1),
            Direction::East | Direction::West => (1, 2),
        };
        let x_hi = x_max - sw + 1;
        let y_hi = y_max - sh + 1;
        if x_min > x_hi || y_min > y_hi {
            continue;
        }
        let (cx, cy) = (px.clamp(x_min, x_hi), py.clamp(y_min, y_hi));
        let offset = (px - cx).abs() + (py - cy).abs();
        let dir_pen = if d == allowed_dirs[0] { 0.0 } else { 1.5 };
        let last = (cx - x_min).max(x_hi - cx) + (cy - y_min).max(y_hi - cy);
        for radius in 0..=last {
            let dist = f64::from(offset + radius);
            if best.is_some_and(|(score, ..)| dist + dir_pen > score) {
                break;
            }
            for sy in (cy - radius).max(y_min)..=(cy + radius).min(y_hi) {
                let dx = radius - (cy - sy).abs();
                for sx in [cx - dx, cx + dx]
                    .into_iter()
                    .take(if dx == 0 { 1 } else { 2 })
                {
                    if sx < x_min || sx > x_hi {
                        continue;
                    }
                    let sp = ChannelSplitter {
                        x: sx,
                        y: sy,
                        dir: d,
                        input_priority: None,
                        output_priority: None,
                        filter: None,
                    };
                    let occ = sp.occupied_tiles();
                    if occ
                        .iter()
                        .any(|&(tx, ty)| !scratch.is_free(tx, ty) || reserved.contains(&(tx, ty)))
                    {
                        continue;
                    }
                    let pins_ok =
                        sp.input_pins()
                            .iter()
                            .chain(sp.output_pins().iter())
                            .all(|&(px, py)| {
                                px >= x_min - 1
                                    && px <= x_max + 1
                                    && py >= y_min
                                    && py <= y_max + 1
                                    && scratch.is_free(px, py)
                                    && !reserved.contains(&(px, py))
                            });
                    if !pins_ok {
                        continue;
                    }
                    let mut h_pen = 0.0f64;
                    for &(tx, ty) in occ
                        .iter()
                        .chain(sp.input_pins().iter())
                        .chain(sp.output_pins().iter())
                    {
                        h_pen += heat.get(&(tx, ty)).copied().unwrap_or(0.0);
                    }
                    let score = dist + h_pen * 6.0 + dir_pen;
                    let candidate = (score, rank, sy, sx);
                    if best.is_none_or(|previous| candidate < previous) {
                        best = Some(candidate);
                    }
                }
            }
        }
    }
    best.map(|(_, rank, y, x)| (x, y, allowed_dirs[rank]))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn output(y: i32, shared: bool) -> SegmentFilterItemSpec {
        SegmentFilterItemSpec {
            item_name: format!("product-{y}"),
            tracks: vec![PartitionBusTrackSpec {
                y_row: y,
                dir: Direction::East,
                has_west_anchor: shared,
                has_east_anchor: true,
                branch_x: 0,
                is_branch_input: false,
                is_overflow: false,
            }],
            catalyst_in_xs: Vec::new(),
            net_producer: true,
            share_feedback: false,
        }
    }

    #[test]
    fn equal_orders_are_tried_once_and_shared_sinks_stay_last() {
        let items = [
            output(2, false),
            output(5, false),
            output(9, false),
            output(11, true),
        ];
        assert_eq!(
            orders(&items, 10).unwrap(),
            [vec![2, 1, 0, 3], vec![0, 1, 2, 3], vec![1, 0, 2, 3]]
        );
        // Two products retain the single-strategy shortcut and stable ties.
        assert_eq!(orders(&items[..2], 10).unwrap(), [vec![1, 0]]);
        let mut bad = [output(3, false), output(3, false)];
        assert_eq!(orders(&bad, 10).unwrap(), [vec![0, 1]]);
        bad[0].tracks.clear();
        assert!(orders(&bad, 10).is_none());
    }

    #[test]
    fn every_reserved_mouth_is_excluded_from_the_next_merge() {
        let item = output(3, true);
        let next = output(1, false);
        let grid = GridBuilder::new();
        let mut field = FilterField::new(&grid, -3, 6, 8, &HashMap::new());
        let occupied = |p: &Placement| {
            p.sp.occupied_tiles()
                .into_iter()
                .chain(p.sp.input_pins())
                .chain(p.sp.output_pins())
                .collect::<HashSet<_>>()
        };
        let choose = |field: &FilterField| {
            field
                .choose(&item, &next.tracks[0], (0, 8), Direction::North, 2)
                .unwrap()
        };
        let first = choose(&field);
        let used = occupied(&first);
        assert_eq!(used.len(), 6);
        assert!(first.bus_merge_in_pin.is_some());
        field.reserve(&used);
        assert!(occupied(&choose(&field)).is_disjoint(&used));
        let heated: HashMap<_, _> = used.iter().map(|&p| (p, 100.)).collect();
        let alternate = FilterField::new(&grid, -3, 6, 8, &heated);
        assert!(occupied(&choose(&alternate)).is_disjoint(&used));
    }

    #[test]
    fn ring_pruning_matches_an_exhaustive_sweep_including_ties() {
        let mut grid = GridBuilder::new();
        grid.place_pipe(1, 2).unwrap();
        let reserved = HashSet::from([(0, 2), (3, 4)]);
        let heat = HashMap::from([((-1, 4), 0.25), ((2, 4), 5.), ((0, 0), 2.)]);
        let dirs = [
            Direction::West,
            Direction::South,
            Direction::East,
            Direction::North,
        ];
        for px in -5..=7 {
            for py in -2..=8 {
                let mut best = None;
                for (rank, &dir) in dirs.iter().enumerate() {
                    for y in 0..=5 {
                        for x in -2..=4 {
                            let sp = ChannelSplitter {
                                x,
                                y,
                                dir,
                                input_priority: None,
                                output_priority: None,
                                filter: None,
                            };
                            let (w, h) = sp.size();
                            if x + w > 5 || y + h > 6 {
                                continue;
                            }
                            let tiles = sp
                                .occupied_tiles()
                                .into_iter()
                                .chain(sp.input_pins())
                                .chain(sp.output_pins());
                            let Some(temp) = tiles
                                .map(|p| {
                                    (p.1 >= 0 && grid.is_free(p.0, p.1) && !reserved.contains(&p))
                                        .then(|| heat.get(&p).copied().unwrap_or_default())
                                })
                                .sum::<Option<f64>>()
                            else {
                                continue;
                            };
                            let score = f64::from((x - px).abs() + (y - py).abs())
                                + 6. * temp
                                + if rank == 0 { 0. } else { 1.5 };
                            if best.is_none_or(|(s, _)| score < s) {
                                best = Some((score, (x, y, dir)));
                            }
                        }
                    }
                }
                let got = find_splitter_spot_lns(
                    &grid,
                    &dirs,
                    px - 1,
                    py + 2,
                    -2,
                    4,
                    0,
                    5,
                    &reserved,
                    &heat,
                    (1, -2),
                );
                assert_eq!(got, best.map(|(_, place)| place));
            }
        }
    }
}
