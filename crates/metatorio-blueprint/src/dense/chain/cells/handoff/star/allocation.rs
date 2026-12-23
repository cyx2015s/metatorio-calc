//! Keep the upstream cuts and downstream totals. Their intersection is
//! not fixed until we put both on a specific physical receiver. Try a
//! small transportation problem before splitting the machine bank.
use super::*;

struct Load {
    ports: Vec<Pin>,
    fraction: f64,
}

fn combine(groups: &mut BTreeMap<Vec<usize>, Load>, ports: &[Pin], amount: f64) -> Option<()> {
    let key = ports.iter().map(|p| p.net).collect::<Vec<_>>();
    if ports.is_empty()
        || ports.iter().any(|p| !p.rate.is_finite() || p.rate <= EPS)
        || key.iter().copied().collect::<BTreeSet<_>>().len() != key.len()
    {
        return None;
    }
    let entry = groups.entry(key).or_insert_with(|| Load {
        ports: ports
            .iter()
            .map(|p| Pin {
                rate: p.rate / amount,
                ..*p
            })
            .collect(),
        fraction: 0.,
    });
    // A pair of inputs may move as a unit only in the original ratios.
    if entry
        .ports
        .iter()
        .zip(ports)
        .any(|(a, b)| (a.rate * amount - b.rate).abs() > EPS)
    {
        return None;
    }
    entry.fraction += amount;
    Some(())
}

pub(super) struct Cuts {
    source: Vec<Load>,
    sink: Vec<Load>,
}

impl Cuts {
    pub(super) fn new(slices: &[Slice]) -> Option<Self> {
        let mut source = BTreeMap::new();
        let mut sink = BTreeMap::new();
        for s in slices {
            if !s.amount.is_finite() || s.amount <= EPS {
                return None;
            }
            let (outs, ins): (Vec<_>, Vec<_>) = s.pins.iter().copied().partition(|p| p.out);
            if outs.len() != 1 {
                return None;
            }
            combine(&mut source, &ins, s.amount)?;
            combine(&mut sink, &outs, s.amount)?;
        }
        if !(2..=16).contains(&source.len()) || !(2..=16).contains(&sink.len()) {
            return None;
        }
        Some(Self {
            source: source.into_values().collect(),
            sink: sink.into_values().collect(),
        })
    }

    /// Split the busiest delivery until all n receiver faces have work.
    fn deliveries(&self, n: usize) -> Vec<(usize, f64)> {
        let mut counts = vec![1; self.sink.len()];
        for _ in counts.len()..n {
            let share = |i: usize| self.sink[i].fraction / counts[i] as f64;
            let i = (0..counts.len())
                .max_by(|&a, &b| share(a).total_cmp(&share(b)))
                .unwrap();
            counts[i] += 1;
        }
        let mut wants = vec![];
        for (j, (cut, count)) in self.sink.iter().zip(counts).enumerate() {
            wants.extend(std::iter::repeat_n((j, cut.fraction / count as f64), count));
        }
        wants.sort_by(|a, b| b.1.total_cmp(&a.1));
        wants
    }

    fn assign(&self, wants: &[(usize, f64)], cap: f64, reserve: bool) -> Option<Vec<Slice>> {
        let mut rest = self.source.iter().map(|l| l.fraction).collect::<Vec<_>>();
        let mut order = (0..rest.len()).collect::<Vec<_>>();
        let mut edges = Vec::<Edge>::new();
        for &(sink, amount) in wants {
            if amount > cap + EPS {
                return None;
            }
            // Prefer a new edge. Saving the fullest input for a later
            // socket can make the final residual fit without another cut.
            let used = |i| edges.iter().any(|e| e.source == i && e.sink == sink);
            order.sort_by(|&i, &j| {
                used(i)
                    .cmp(&used(j))
                    .then_with(|| rest[j].total_cmp(&rest[i]))
                    .then(i.cmp(&j))
            });
            let [first, second, ..] = order[..] else {
                return None;
            };
            let source = if reserve && rest[first] - rest[second] < cap * 0.5 {
                second
            } else {
                first
            };
            rest[source] -= amount;
            edges.push(Edge {
                source,
                sink,
                amount,
            });
        }
        adjust(&mut edges, &mut rest, self.sink.len(), cap)?;
        let mut slices = vec![];
        for e in edges {
            if e.amount <= EPS {
                continue;
            }
            let pins = self.source[e.source]
                .ports
                .iter()
                .chain(&self.sink[e.sink].ports)
                .map(|p| Pin {
                    rate: p.rate * e.amount,
                    ..*p
                })
                .collect();
            slices.push(Slice {
                amount: e.amount,
                pins,
            });
        }
        slices.sort_by(|a, b| a.amount.total_cmp(&b.amount));
        Some(slices)
    }

    pub(super) fn candidates(&self, exact: f64) -> Vec<Vec<Slice>> {
        if !exact.is_finite() || exact <= 0. {
            return Vec::new();
        }
        // A face has room for two receivers. Allow two extra cuts to
        // handle different inlet and outlet partitions. Count and duty
        // only guide the search here. Geometry still has to certify them.
        let lo = ((exact * 0.5 - EPS).ceil() as usize)
            .max(self.source.len())
            .max(self.sink.len());
        let mut result = vec![];
        for n in lo..=lo.saturating_add(2).min(24) {
            let wants = self.deliveries(n);
            // Keep only the first feasible assignment in each orientation.
            for reserve in [false, true] {
                if let Some(d) = (10..=16)
                    .find_map(|step| self.assign(&wants, step as f64 / (n * 10) as f64, reserve))
                {
                    result.push(d)
                }
            }
        }
        result
    }
}

struct Edge {
    source: usize,
    sink: usize,
    amount: f64,
}

// Alternate increases and decreases. Every output on the path retains
// its exact flow. Only the two input deficits at its ends change.
fn adjust(edges: &mut [Edge], rest: &mut [f64], sinks: usize, cap: f64) -> Option<()> {
    let m = rest.len();
    for _ in 0..edges.len() * edges.len() {
        let Some(start) = rest.iter().position(|&d| d > EPS) else {
            break;
        };
        let mut pred = vec![None; m + sinks];
        let mut q = std::collections::VecDeque::from([start]);
        let end = loop {
            let v = q.pop_front()?;
            if v < m && rest[v] < -EPS {
                break v;
            }
            for (r, e) in edges.iter().enumerate() {
                let w = if v == e.source && e.amount < cap - EPS {
                    m + e.sink
                } else if v == m + e.sink && e.amount > EPS {
                    e.source
                } else {
                    continue;
                };
                if w == start || pred[w].is_some() {
                    continue;
                }
                pred[w] = Some((v, r));
                q.push_back(w);
            }
        };
        let mut shift = rest[start].min(-rest[end]);
        let mut v = end;
        while let Some((next, i)) = pred[v] {
            let n = edges[i].amount;
            shift = shift.min(if v < m { n } else { cap - n });
            v = next;
        }
        if shift <= EPS {
            return None;
        }
        let mut v = end;
        while let Some((next, i)) = pred[v] {
            edges[i].amount += if v < m { -shift } else { shift };
            v = next;
        }
        rest[start] -= shift;
        rest[end] += shift;
    }
    rest.iter().all(|r| r.abs() <= EPS).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(from: usize, to: usize, amount: f64) -> Slice {
        let port = |net, out, rate| Pin {
            net,
            out,
            rate,
            offset: 0,
            branch: 0,
            face: North,
        };
        Slice {
            amount,
            pins: vec![
                port(from, false, amount * 36.),
                port(from + 2, false, amount * 12.),
                port(to, true, amount * 48.),
            ],
        }
    }

    #[test]
    fn rebalance_the_load_of_two_inputs_without_moving_any_total() {
        let parts = [
            step(0, 4, 0.35),
            step(0, 5, 0.15),
            step(1, 5, 0.25),
            step(1, 6, 0.25),
        ];
        let count = |slices: &[Slice]| {
            let mut totals = [0.; 7];
            for s in slices {
                assert_eq!(s.pins.len(), 3);
                assert_eq!(s.pins[0].net + 2, s.pins[1].net);
                for (p, scale) in s.pins.iter().zip([36., 12., 48.]) {
                    assert!((p.rate - scale * s.amount).abs() < EPS);
                    totals[p.net] += p.rate;
                }
            }
            totals
        };
        let before = count(&parts);
        let candidates = Cuts::new(&parts).unwrap().candidates(8.);
        assert!(!candidates.is_empty());
        assert!(
            candidates
                .iter()
                .any(|v| v.iter().all(|p| p.amount < 0.35 - EPS))
        );
        for c in candidates {
            for (a, b) in count(&c).iter().zip(before) {
                assert!((a - b).abs() < EPS);
            }
        }
        let mut invalid = parts;
        invalid[1].pins[0].rate += 0.1;
        assert!(Cuts::new(&invalid).is_none());
    }

    #[test]
    fn an_alternating_path_can_shift_work_across_two_deliveries() {
        let mut edges = [(0, 0), (1, 0), (1, 1), (2, 1)].map(|(source, sink)| Edge {
            source,
            sink,
            amount: 0.25,
        });
        let mut debt = [0.1, 0., -0.1];
        assert!(adjust(&mut edges, &mut debt, 2, 0.3).is_none());
        assert!((debt[0] - 0.05).abs() < EPS);
        adjust(&mut edges, &mut debt, 2, 0.4).unwrap();
        for (edge, x) in edges.iter().zip([0.35, 0.15, 0.35, 0.15]) {
            assert!((edge.amount - x).abs() < EPS);
        }
        assert!(debt.iter().all(|x| x.abs() < EPS));
    }
}
