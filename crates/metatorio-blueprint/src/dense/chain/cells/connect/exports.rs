//! Two facing discharges can fill opposite lanes before leaving their
//! shared bank. Only combine an existing export pair after all internal
//! demand has been excluded. This never changes a splitter policy.
use super::*;

fn isolated_lane(n: &Net, feeds: &[End], lane: f64) -> bool {
    feeds.len() == 1
        && n.sources.len() == 1
        && n.sinks.is_empty()
        && n.imports <= EPS
        && n.standby.is_none()
        && n.exports.is_some_and(|r| r > EPS && r <= lane + EPS)
}

/// Return the nets needing no further routes. For an internal T the
/// first net keeps the new, full-belt source. At the rim both are done.
pub(super) fn fold(
    g: &Graph,
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    src: &mut [Vec<End>],
    speed: f64,
) -> Result<BTreeSet<usize>> {
    let mut done = BTreeSet::new();
    if space.routing.collectors || space.routing.approach != Approach::Adjacent {
        return Ok(done);
    }
    for (i, n) in g.nets.iter().enumerate() {
        let Some(j) = n.pair else { continue };
        if j <= i || !isolated_lane(n, &src[i], speed * 0.5) {
            continue;
        }
        let other = &g.nets[j];
        if !isolated_lane(other, &src[j], speed * 0.5)
            || other.item != n.item
            || other.pair != Some(i)
            || n.sources != other.sources
        {
            continue;
        }
        let End { dir, p } = src[i][0];
        let q = src[j][0];
        if q.dir != dir {
            continue;
        }
        let across = if matches!(dir, North | South) {
            East
        } else {
            South
        };
        let span = dist(p, q.p);
        let along = |k| advance(p.min(q.p), across, k);
        if span < 2
            || along(span) != p.max(q.p)
            || !(1..span).all(|k| space.free(along(k)))
            || !(0..=span).all(|k| {
                let (x, y) = along(k);
                a.grid.belt_tile_is_free(x, y)
            })
        {
            continue;
        }
        let joint = along(span / 2);
        let (w, h) = space.shape;
        let distance = match dir {
            North => joint.1,
            South => h - 1 - joint.1,
            East => w - 1 - joint.0,
            West => joint.0,
        };
        // A paired edge terminal would occupy four rows anyway. In
        // the interior let the router choose the first turn immediately.
        let boundary = distance <= 3;
        let length = if boundary { distance } else { 1 };
        let outward = |k| advance(joint, dir, k);
        if !(1..=length).all(|k| space.free(outward(k))) {
            continue;
        }
        for k in 0..=span {
            let p = along(k);
            if k > 0 && k < span {
                space.mark(p)?;
            }
            let face = match k.cmp(&(span / 2)) {
                std::cmp::Ordering::Less => across,
                std::cmp::Ordering::Equal => dir,
                std::cmp::Ordering::Greater => across.opposite(),
            };
            belt(&mut a.grid, s, p.0, p.1, face)?;
        }
        for k in 1..=length {
            let p = outward(k);
            space.mark(p)?;
            if boundary {
                belt(&mut a.grid, s, p.0, p.1, dir)?;
            }
        }
        let p = outward(length);
        if boundary {
            let amount = n.exports.unwrap() + other.exports.unwrap();
            a.connector(&n.item, amount, true, p, dir);
            done.insert(i);
        } else {
            src[i][0] = End { p, dir };
        }
        done.insert(j);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::sample;
    use super::*;

    #[test]
    fn a_paired_export_can_join_at_the_rim_or_leave_one_internal_source() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        for (y, blocked, demand, rate) in [
            (1, false, false, 4.),
            (5, false, false, 7.5),
            (1, true, false, 4.),
            (5, false, true, 4.),
            (1, false, false, 7.6),
        ] {
            let (mut g, data) = sample(3);
            g.nets.push(g.nets[2].clone());
            g.nets[2].pair = Some(3);
            g.nets[3].pair = Some(2);
            g.nets[3].exports = Some(rate);
            if demand {
                g.nets[2].sinks.push(0);
            }
            let mut a = empty_assembly(&data.plan);
            let mut space = Space {
                routing: Routing {
                    approach: Approach::Adjacent,
                    ..Default::default()
                },
                scars: vec![],
                shape: (9, 10),
                taken: vec![false; 90],
                keep: vec![],
                inlet: BTreeMap::new(),
            };
            let mut src = vec![vec![], vec![], vec![], vec![]];
            for (i, x) in [(2, 6), (3, 2)] {
                let e = End {
                    p: (x, y),
                    dir: North,
                };
                src[i].push(e);
                space.mark(e.p).unwrap();
                space.approach(e, 1).unwrap();
            }
            if blocked {
                space.mark((4, y - 1)).unwrap();
            }
            let done = fold(&g, &mut a, &spec, &mut space, &mut src, 15.).unwrap();
            if blocked || demand || rate > 7.5 {
                assert!(done.is_empty() && a.grid.entities.is_empty());
                assert!(space.free((4, y)));
                continue;
            }
            for (x, direction) in [(2, East), (3, East), (4, North), (5, West), (6, West)] {
                assert_eq!(
                    a.grid
                        .entity_at(x, y)
                        .unwrap()
                        .direction
                        .and_then(Direction::from_u8),
                    Some(direction)
                );
            }
            if y == 1 {
                assert_eq!(done, BTreeSet::from([2, 3]));
                let [port] = a.report.item_ports.as_slice() else {
                    panic!("expected one outlet")
                };
                assert!(port.output);
                assert_eq!(
                    (port.x, port.y, port.side, port.rate),
                    (4, 0, North, 1. + rate)
                );
            } else {
                assert_eq!(done, BTreeSet::from([3]));
                assert!(a.report.item_ports.is_empty());
                assert_eq!(src[2][0].p, (4, y - 1));
                assert!(a.grid.belt_tile_is_free(4, y - 1) && !space.free((4, y - 1)));
            }
        }
    }
}
