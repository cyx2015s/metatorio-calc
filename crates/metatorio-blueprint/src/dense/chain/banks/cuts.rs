//! Choose common rate cuts across recipes that touch several belts.
//!
//! Project existing cuts back onto the current material. Each projection
//! is a chance to keep an existing machine group intact. Moving different
//! material boundaries independently can otherwise split one group three
//! or four times, installing an almost-idle machine for every fraction.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub step: usize,
    pub start: f64,
    pub rate: f64,
}
impl Span {
    fn at(self, fraction: f64) -> f64 {
        self.start + self.rate * fraction
    }
}

struct Range {
    lo: f64,
    hi: f64,
    units: f64,
}
impl Range {
    fn cost(&self, left: f64, right: f64) -> f64 {
        let lo = left.max(self.lo);
        let hi = right.min(self.hi);
        if hi - lo <= EPS {
            return 0.;
        }
        let load = (hi - lo) * self.units;
        // Opening a separate block costs a column and a tap. Among
        // equally split alternatives prefer fewer rounded machines.
        4. + (load - 1e-8).ceil() + (0.25 - load).max(0.)
    }
}

fn spans(key: &str, materials: &BTreeMap<&str, Material>, steps: &[BranchSpec]) -> Vec<Range> {
    let mut spans = vec![];
    for &span in &materials[key].spans {
        let step = &steps[span.step];
        let mut breaks = vec![0., 1.];
        for (name, _) in step.item_inputs.iter().chain(&step.item_outputs) {
            if name == key {
                continue;
            }
            let other = &materials[name.as_str()];
            for p in other.spans.iter().filter(|v| v.step == span.step) {
                for pos in &other.boundaries {
                    let at = (*pos - p.start) / p.rate;
                    if at > EPS && at < 1. - EPS {
                        breaks.push(at);
                    }
                }
            }
        }
        breaks.sort_by(f64::total_cmp);
        breaks.dedup_by(|a, b| (*a - *b).abs() < EPS);
        for win in breaks.windows(2) {
            spans.push(Range {
                lo: span.at(win[0]),
                hi: span.at(win[1]),
                units: step.exact_machines / span.rate,
            });
        }
    }
    spans
}

#[derive(Clone, Copy)]
struct Label {
    at: f64,
    score: f64,
    from: usize,
}

/// Layers are cumulative throughput at successive belt boundaries.
/// Edges never exceed physical capacity, and the current partition
/// is always available as a complete path.
fn best(m: &Material, spans: &[Range]) -> Option<Vec<f64>> {
    // Internal producers unload onto one side. At the boundary each
    // physical export can accept at most two such tails, even if three
    // partially consumed channels would fit by their combined rate.
    let internal = if m.import <= EPS && m.export > EPS {
        m.channels
            .saturating_sub(2 * crate::boundary::minimum(m.export, 2. * m.capacity))
    } else {
        0
    };
    let cuts = optimize(m, spans, 0)?;
    if internal > 0 && cuts[internal - 1] > m.consumed + EPS {
        return optimize(m, spans, internal);
    }
    Some(cuts)
}

fn optimize(m: &Material, spans: &[Range], internal: usize) -> Option<Vec<f64>> {
    let total = m.produced + m.import;
    let mean = total / m.channels as f64;
    let mut levels = vec![vec![Label {
        at: 0.,
        score: 0.,
        from: 0,
    }]];
    for j in 1..=m.channels {
        let equal = mean * j as f64;
        let lo = total - (m.channels - j) as f64 * m.capacity;
        let hi = j as f64 * m.capacity;
        let mut positions = if j == m.channels {
            vec![total]
        } else {
            let mut points = vec![];
            for s in spans {
                for at in [s.lo, s.hi] {
                    if at >= lo - EPS && at <= hi + EPS && at > EPS && at < total - EPS {
                        points.push(at);
                    }
                }
            }
            // A whole-machine cut can save a machine even when no
            // neighbouring material ends at this position.
            points.sort_by(|a, b| (a - equal).abs().total_cmp(&(b - equal).abs()));
            points.dedup_by(|a, b| (*a - *b).abs() < EPS);
            points.truncate(24);
            for s in spans.iter().filter(|s| s.lo < hi && lo < s.hi) {
                let at = equal.clamp(s.lo, s.hi);
                for (origin, scale) in [(s.lo, s.units), (s.hi, -s.units)] {
                    let near = ((at - origin) * scale).floor();
                    for count in [near, near + 1.] {
                        let pos = origin + count / scale;
                        if pos > s.lo + EPS
                            && pos < s.hi - EPS
                            && pos >= lo - EPS
                            && pos <= hi + EPS
                        {
                            points.push(pos);
                        }
                    }
                }
            }
            points.extend([equal, m.boundaries[j - 1]]);
            if internal > 0 {
                // Keep a complete feasible path through the DP. The
                // prefix can never exceed its capacity; the suffix
                // has two half-belts for each planned output port.
                let cut = m.consumed.min(internal as f64 * m.capacity);
                let at = if j <= internal {
                    cut * j as f64 / internal as f64
                } else {
                    cut + (total - cut) * (j - internal) as f64 / (m.channels - internal) as f64
                };
                points.push(at);
                if j == internal {
                    points.retain(|&p| p <= m.consumed + EPS);
                }
            }
            points
        };
        positions.sort_by(f64::total_cmp);
        positions.dedup_by(|a, b| (*a - *b).abs() < EPS);
        let prev = levels.last()?;
        let mut next = vec![];
        for at in positions {
            let win = prev
                .iter()
                .enumerate()
                .filter_map(|(from, label)| {
                    let width = at - label.at;
                    if width <= EPS || width > m.capacity + EPS {
                        return None;
                    }
                    let split = spans.iter().map(|s| s.cost(label.at, at)).sum::<f64>();
                    let score = label.score + split + 0.15 * (width / mean - 1.).powi(2);
                    Some(Label { at, score, from })
                })
                .min_by(|a, b| a.score.total_cmp(&b.score));
            if let Some(win) = win {
                next.push(win);
            }
        }
        levels.push(next);
    }
    let mut id = levels.pop()?.first()?.from;
    let mut cuts = Vec::with_capacity(m.channels - 1);
    for level in levels[1..].iter().rev() {
        cuts.push(level[id].at);
        id = level[id].from;
    }
    cuts.reverse();
    Some(cuts)
}

pub(super) fn align(steps: &[BranchSpec], materials: &mut BTreeMap<&str, Material>) {
    let mut keys: Vec<_> = materials
        .iter()
        .filter(|(_, m)| m.channels > 1)
        .map(|(&key, m)| (key, m.channels))
        .collect();
    keys.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    for _ in 0..2 {
        for &(key, _) in &keys {
            let spans = spans(key, materials, steps);
            if let Some(cuts) = best(&materials[key], &spans) {
                materials.get_mut(key).unwrap().boundaries = cuts;
            }
        }
        keys.reverse();
    }
}

/// A closed intermediate has no prescribed number of connections at the
/// factory boundary. An additional internal link may remove a split in two
/// other recipes. Use projected contacts as vertices on the rate axis,
/// allowing the number of segments to emerge from the cheapest path.
fn local(m: &Material, spans: &[Range]) -> Option<Vec<f64>> {
    let total = m.produced;
    let cap = m.capacity;
    let mut ends = vec![0., total];
    ends.extend(m.boundaries.iter().copied());
    for s in spans {
        ends.extend([s.lo, s.hi]);
        let n = crate::boundary::minimum(s.hi - s.lo, cap);
        for j in 1..n {
            let delta = cap * j as f64;
            ends.extend([
                s.lo + delta,
                s.hi - delta,
                s.lo + (s.hi - s.lo) * j as f64 / n as f64,
            ]);
        }
    }
    ends.sort_by(f64::total_cmp);
    ends.dedup_by(|a, b| (*a - *b).abs() < EPS);
    // Bound the number of range evaluations on highly fragmented
    // materials. The previous capacity-feasible partition is retained.
    if ends.len().saturating_pow(2).saturating_mul(spans.len()) > 8_000_000 {
        return None;
    }
    let last = ends.len() - 1;
    ends[last] = total;
    let mut cost = vec![f64::INFINITY; ends.len()];
    let mut parent = vec![0; ends.len()];
    cost[0] = 0.;
    for j in 1..ends.len() {
        for i in (0..j).rev() {
            let d = ends[j] - ends[i];
            if d > cap + EPS {
                break;
            }
            if d <= EPS || cost[i] >= cost[j] {
                continue;
            }
            let mut parts = 0.;
            let mut score = 0.;
            for s in spans {
                let c = s.cost(ends[i], ends[j]);
                if c > 0. {
                    parts += 1.;
                    score += c;
                }
            }
            // A channel with one supplier and one consumer needs no
            // junction. A group split to enable it still pays for both
            // new machine faces and any rounding.
            let path = cost[i] + score + 1. + (parts - 2.) + 0.12 * (1. - d / cap).powi(2);
            if path < cost[j] - EPS {
                cost[j] = path;
                parent[j] = i;
            }
        }
    }
    if !cost[last].is_finite() {
        return None;
    }
    let mut id = last;
    let mut cuts = vec![];
    while parent[id] > 0 {
        id = parent[id];
        cuts.push(ends[id]);
    }
    cuts.reverse();
    (cuts.len() < 128).then_some(cuts)
}
pub(super) fn relax(steps: &[BranchSpec], materials: &mut BTreeMap<&str, Material>) {
    let mut keys: Vec<_> = materials
        .iter()
        .filter(|(_, m)| m.import <= EPS && m.export <= EPS && m.channels > 0 && m.spans.len() > 1)
        .map(|(&k, m)| (k, m.channels))
        .collect();
    keys.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    let mut total = materials.values().map(|m| m.channels).sum::<usize>();
    for _ in 0..3 {
        for &(key, _) in &keys {
            let ranges = spans(key, materials, steps);
            if let Some(cuts) = local(&materials[key], &ranges) {
                let m = materials.get_mut(key).unwrap();
                let n = total - m.channels + cuts.len() + 1;
                if n <= 256 {
                    total = n;
                    m.channels = cuts.len() + 1;
                    m.boundaries = cuts;
                }
            }
        }
        keys.reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_tail_respects_the_two_sides_of_each_port() {
        for (total, consumed, channels) in [(300., 75., 3), (534., 295., 5), (590., 114., 5)] {
            let m = Material {
                produced: total,
                consumed,
                export: total - consumed,
                capacity: 120.,
                channels,
                boundaries: (1..channels)
                    .map(|j| total * j as f64 / channels as f64)
                    .collect(),
                ..Default::default()
            };
            let result = best(&m, &[]).unwrap();
            assert_eq!(result.len(), channels - 1);
            let mut last = 0.;
            let mut tails = 0;
            for right in result.into_iter().chain([total]) {
                assert!(right > last + EPS && right - last <= m.capacity + EPS);
                if right > consumed + EPS {
                    tails += 1;
                }
                last = right;
            }
            assert!(tails <= 2 * crate::boundary::minimum(m.export, 240.));
        }
    }

    #[test]
    fn an_extra_internal_lane_can_avoid_splitting_both_ends() {
        let m = Material {
            produced: 180.,
            consumed: 180.,
            channels: 2,
            capacity: 100.,
            boundaries: vec![90.],
            ..Default::default()
        };
        // Three suppliers and three consumers already end at 60 and
        // 120 on other flows. A two-lane cut bisects the middle pair.
        let spans: Vec<_> = [0., 60., 120.]
            .into_iter()
            .cycle()
            .take(6)
            .map(|lo| Range {
                lo,
                hi: lo + 60.,
                units: 1. / 60.,
            })
            .collect();
        assert_eq!(local(&m, &spans), Some(vec![60., 120.]));
        assert_eq!(best(&m, &spans).unwrap().len(), 1);
    }

    #[test]
    fn joins_can_move_onto_another_ingredients_cut_without_an_extra_belt() {
        let mut m = Material {
            import: 28.,
            channels: 2,
            capacity: 15.,
            boundaries: vec![14.],
            ..Default::default()
        };
        let spans = [
            Range {
                lo: 0.,
                hi: 13.,
                units: 1.,
            },
            Range {
                lo: 13.,
                hi: 28.,
                units: 1.,
            },
        ];
        assert_eq!(best(&m, &spans), Some(vec![13.]));
        m.capacity = 14.;
        assert_eq!(best(&m, &spans), Some(vec![14.]));
    }
}
