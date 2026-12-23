//! One-dimensional rate intervals give a sparse, ordered set of
//! handoffs. A physical face has to admit all arms, including the two
//! contacts of a split receiver. There is no tolerance for partial arms.
use super::*;

#[derive(Debug)]
pub(super) struct Contact<'a> {
    pub a: usize,
    pub b: usize,
    pub name: &'a str,
    pub hands: i32,
}

#[derive(Debug)]
pub(super) struct Rows {
    pub left: Vec<i32>,
    pub right: Vec<i32>,
    pub height: i32,
}

pub(super) fn hands<'a>(parts: &Parts<'a>, item: &str, rate: f64) -> Option<(&'a str, i32)> {
    let options = parts.options;
    let hand = parts.ports.hand_limit_for_item(item, None);
    [
        Some(options.inserter_name.as_str()),
        options.output_inserter_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|name| parts.ports.inserter_reach(name) == Some(1))
    .filter_map(|name| {
        let cap = parts
            .ports
            .direct_arm_rate(name, options.tech_bonuses, hand);
        (cap > 0.).then(|| {
            (
                name,
                ((rate - EPS) / (cap * towers::ARM_DUTY)).ceil().max(1.) as i32,
            )
        })
    })
    .min_by_key(|(_, n)| *n)
}

// Intersect the two partitions in integer units, then convert to
// items/s once. Every sender advances by m, every receiver by n.
pub(super) fn contacts<'a>(
    parts: &Parts<'a>,
    item: &str,
    rate: f64,
    n: usize,
    m: usize,
) -> Option<Vec<Contact<'a>>> {
    let units = n.checked_mul(m)?;
    if units == 0 || !rate.is_finite() || rate <= EPS {
        return None;
    }
    let mut edges = Vec::new();
    let mut at = 0;
    while at < units {
        let (a, b) = (at / m, at / n);
        let end = ((a + 1) * m).min((b + 1) * n);
        let (name, hands) = hands(parts, item, rate * (end - at) as f64 / units as f64)?;
        edges.push(Contact { a, b, hands, name });
        at = end;
    }
    Some(edges)
}

// Two runs of transfer arms from the same machine cannot overlap:
// the machines receiving them have disjoint vertical projections.
// A positive cycle means there is no ordering with the requested pitch.
pub(super) fn fit(a: (usize, i32, i32), b: (usize, i32, i32), edges: &[Contact]) -> Option<Rows> {
    let (n, h, pitch) = a;
    let (m, k, step) = b;
    if n == 0 || m == 0 || pitch < h || step < k {
        return None;
    }
    let mut left = vec![0; n];
    let mut right = vec![0; m];
    for _ in 0..=n + m {
        let mut changed = false;
        let mut raise = |a: &mut i32, b: i32| {
            if *a < b {
                *a = b;
                changed = true;
            }
        };
        for (v, d) in [(&mut left, pitch), (&mut right, step)] {
            for i in 1..v.len() {
                let at = v[i - 1] + d;
                raise(&mut v[i], at);
            }
        }
        for &Contact { a, b, hands, .. } in edges {
            if hands > h.min(k) || hands <= 0 {
                return None;
            }
            raise(&mut left[a], right[b] + hands - h);
            raise(&mut right[b], left[a] + hands - k);
        }
        if !changed {
            let height = (left[n - 1] + h).max(right[m - 1] + k);
            return Some(Rows {
                left,
                right,
                height,
            });
        }
    }
    None
}
