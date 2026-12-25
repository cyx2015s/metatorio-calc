//! Two alternatives for the power grid. Keep one existing supplier of
//! each load in reach or solve a new cover after moving the factory.
use super::{Axis, Candidate, FluidPortRegistry, Geometry, LayoutOptions, Rect, Slack};
use std::collections::HashSet;

pub(super) fn constrain(
    g: &mut Slack,
    rects: &[Rect],
    poles: &[usize],
    loads: &[usize],
    axis: Axis,
    opts: &LayoutOptions,
) -> Option<()> {
    let points: Vec<_> = poles
        .iter()
        .map(|&i| {
            let (x, y) = axis.xy((rects[i].x, rects[i].y));
            (i, x, y)
        })
        .collect();
    let coverage = crate::layout::power::Coverage::new(&points, opts);
    for &i in loads {
        let r = rects[i];
        let (x, y) = axis.xy((r.x, r.y));
        let (w, h) = axis.xy((r.w, r.h));
        let k = coverage
            .suppliers((x, y, w, h))
            .min_by_key(|&k| (rects[poles[k]].center2() - r.center2()).abs())?;
        let j = poles[k];
        let center = 0.5 * f64::from(rects[j].center2());
        let reach = opts.supply_distance();
        g.limit(
            j,
            i,
            (f64::from(r.end()) + reach - center).ceil() as i32 - 1,
        );
        g.limit(i, j, (center + reach - f64::from(r.x)).ceil() as i32 - 1);
    }
    Some(())
}

/// Compare keeping the old poles with building a fresh network. Do not
/// lift poles used as circuit relays. Copper is reconstructed only after
/// the production area and the port approaches have been fixed.
pub(in crate::dense) fn lift(c: &Candidate, opts: &LayoutOptions) -> Option<Candidate> {
    use crate::schema::WIRE_CONNECTOR_POLE_COPPER as COPPER;
    let poles: HashSet<_> = c
        .blueprint
        .entities
        .iter()
        .filter(|e| e.name == opts.pole_name)
        .map(|e| e.entity_number)
        .collect();
    if poles.is_empty() || poles.len() != c.layout.total_poles {
        return None;
    }
    let mut out = c.clone();
    let bp = &mut out.blueprint;
    bp.wires.retain(|&[a, x, b, y]| {
        !(x == COPPER && y == COPPER && poles.contains(&a) && poles.contains(&b))
    });
    if bp
        .wires
        .iter()
        .any(|&[a, _, b, _]| poles.contains(&a) || poles.contains(&b))
    {
        return None;
    }
    bp.entities.retain(|e| !poles.contains(&e.entity_number));
    out.layout.total_poles = 0;
    out.layout.total_wires = bp.wires.len();
    out.layout.total_entities = bp.entities.len();
    bounds(&mut out, opts)?;
    Some(out)
}

fn bounds(c: &mut Candidate, opts: &LayoutOptions) -> Option<()> {
    let geom = Geometry::new(&c.plan, opts);
    let mut rects = c.blueprint.entities.iter().map(|e| geom.rect(e));
    let (x, y, w, h) = rects.next()?;
    c.layout.bounding_box = rects.fold(
        (x, y, x + w - 1, y + h - 1),
        |(l, t, r, b), (x, y, w, h)| (l.min(x), t.min(y), r.max(x + w - 1), b.max(y + h - 1)),
    );
    Some(())
}

pub(super) fn repower(
    c: &mut Candidate,
    opts: &LayoutOptions,
    ports: &FluidPortRegistry,
) -> Option<()> {
    let geom = Geometry::new(&c.plan, opts);
    let mut machines = HashSet::new();
    for b in &c.plan.branches {
        machines.insert(b.machine.as_str());
        if let Some(bc) = &b.beacon {
            machines.insert(&bc.beacon);
        }
    }
    let loads: Vec<_> = c
        .blueprint
        .entities
        .iter()
        .filter(|e| machines.contains(e.name.as_str()) || ports.inserter_reach(&e.name).is_some())
        .map(|e| {
            let (_, _, w, h) = geom.rect(e);
            (e.entity_number, w, h)
        })
        .collect();
    c.layout.total_poles = crate::dense::power::power_layout(
        &mut c.blueprint,
        opts,
        &c.plan,
        &c.layout,
        std::borrow::Cow::Owned(loads),
        ports,
    )
    .ok()?;
    c.layout.total_entities = c.blueprint.entities.len();
    c.layout.total_wires = c.blueprint.wires.len();
    opts.set_entity_qualities(&mut c.blueprint.entities, |n| {
        ports.inserter_reach(n).is_some()
    });
    bounds(c, opts)
}
