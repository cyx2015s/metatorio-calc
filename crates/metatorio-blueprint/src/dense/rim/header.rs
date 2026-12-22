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

pub(super) fn plan<'a>(
    left: &Side<'a>,
    pairs: &[Pair<'a>],
    parts: &Parts<'_>,
    count: usize,
) -> Header<'a> {
    let meters = left
        .terminals()
        .any(|(p, _)| parts.ports.spoils_without_item(p.item));
    let stream = |p: Tap<'a>| (p.item, p.rate * count as f64);
    let inlets = left
        .terminals()
        .map(|(port, target)| {
            let (first, second) = match pairs.iter().find(|p| p.a.item == port.item) {
                Some(p) => (stream(p.a), Some(stream(p.b))),
                None => ((port.item, port.rate), None),
            };
            Inlet {
                first,
                second,
                target,
            }
        })
        .collect();
    Header::route(inlets, meters)
}
