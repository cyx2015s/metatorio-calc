//! A pair of tightly packed rows sharing an intermediate belt or transferring
//! directly across a third feed. Neither needs an external intermediate port.
use super::{Assembly, Candidate, Demand, Parts, demand::Node, pack::Row, pipes};
use crate::schema::Direction::{self, East, North, South};

type Material = (String, f64);

struct Stage<'a> {
    node: &'a Node,
    left: i32,
    top: i32,
}

impl Stage<'_> {
    fn starts(&self) -> impl Iterator<Item = i32> + '_ {
        (0..self.node.machine_count as i32).map(|i| self.left + i * self.node.footprint.0)
    }

    // Leave the middle free for a pipe when two belts share one face.
    // Several hands on the same belt stay together at the preferred edge.
    fn arms(
        &self,
        a: &mut Assembly,
        parts: &Parts<'_>,
        belt: i32,
        unload: bool,
        material: &Material,
        used: &mut i32,
    ) -> Option<(i32, i32)> {
        let (w, h) = self.node.footprint;
        let above = belt < self.top;
        let hand_y = if above { self.top - 1 } else { self.top + h };
        let reach = (belt - hand_y).abs();
        if reach > h || !(1..=2).contains(&reach) {
            return None;
        }
        let rate = material.1 / self.node.machine_count as f64;
        let (name, count) = parts.hands(reach, unload, &material.0, rate)?;
        if count > w - *used {
            return None;
        }
        let limit = parts.hand_limit(name, unload, count, rate);
        let pickup = if above != unload { North } else { South };
        let (mut first, mut last) = (i32::MAX, i32::MIN);
        for slot in *used..*used + count {
            let offset = if count == 1 && slot == 1 { w - 1 } else { slot };
            let dx = if above { w - 1 - offset } else { offset };
            for x in self.starts().map(|x| x + dx) {
                first = first.min(x);
                last = last.max(x);
                a.grid
                    .place_rect(name, x, hand_y, 1, 1, Some(pickup), |e| {
                        e.override_stack_size = limit
                    })
                    .ok()?;
            }
        }
        *used += count;
        Some((first, last))
    }
}

struct Bridge<'a> {
    upper: Stage<'a>,
    lower: Stage<'a>,
    width: i32,
    height: i32,
    secondary: Option<&'a Material>,
    bottom: Option<&'a Material>,
    direction: Direction,
    swap: bool,
}

impl Bridge<'_> {
    fn transfer(&self, a: &mut Assembly, parts: &Parts<'_>, y: i32) -> Option<i32> {
        let (u, l) = (&self.upper, &self.lower);
        let rate = u.node.outputs[0].1;
        // With three upper inputs the outer two go above and the third
        // passes under the direct arm. A long arm can span three free rows,
        // picking from the last producer tile and dropping on the first sink.
        if u.node.inputs.len() == 3 {
            let (hand, count) = parts.hands(2, false, &u.node.outputs[0].0, rate)?;
            if count > self.width {
                return None;
            }
            for x in 0..count {
                a.grid
                    .place_rect(hand, x, y, 1, 1, Some(North), |_| {})
                    .ok()?;
            }
            return Some(0);
        }

        let mut inner = 0;
        let mut drops = 0;
        let (first, _) = u.arms(a, parts, y, true, &u.node.outputs[0], &mut drops)?;
        let (_, last) = l.arms(a, parts, y, false, &u.node.outputs[0], &mut inner)?;
        // A second arm can depend on a later producer even when the
        // rightmost pickup can reach every source. Require enough complete
        // source shares upstream of the first pickup at each machine.
        let (m, n) = (u.node.machine_count, l.node.machine_count);
        for (i, x) in l.starts().enumerate() {
            let needed = ((i + 1) * m).div_ceil(n);
            let last_drop = (needed as i32 - 1) * u.node.footprint.0 + drops - 1;
            // Pick at least one tile after a drop. Coincident hands
            // leave little time to catch the outgoing stack on a fast belt.
            if last_drop >= x + l.node.footprint.0 - inner {
                return None;
            }
        }
        let spec = parts.options.effective_belt_spec();
        for x in first..=last {
            a.grid.place_belt_spec(&spec, x, y, East).ok()?;
        }
        Some(inner)
    }

    fn emit(&self, name: &str, demand: &Demand, parts: &Parts<'_>) -> Option<Candidate> {
        let (u, l) = (&self.upper, &self.lower);
        let (width, height) = (self.width, self.height);
        let spec = parts.options.effective_belt_spec();
        let mut a = Assembly::new(name, demand);
        let mut consumers = vec![];
        for stage in [u, l] {
            let node = stage.node;
            let y = stage.top;
            for x in stage.starts() {
                let row = Row {
                    node,
                    x: vec![x],
                    y,
                    share: 1. / node.machine_count as f64,
                };
                a.group(&row, 0, Some(self.direction), false).ok()?;
                if !node.fluid_inputs.is_empty() {
                    consumers.push(pipes::Consumer {
                        node,
                        x,
                        y,
                        direction: self.direction,
                        mirror: false,
                    });
                }
            }
        }

        let seam = u.top + u.node.footprint.1 + 1;
        let middle = seam + i32::from(self.swap);
        let mut inner = self.transfer(&mut a, parts, middle)?;

        let mut external = |stage: &Stage<'_>, item: &Material, y, output, used: &mut i32| {
            let (first, last) = stage.arms(&mut a, parts, y, output, item, used)?;
            let span = if output { first..width } else { 0..last + 1 };
            for x in span {
                a.grid.place_belt_spec(&spec, x, y, East).ok()?;
            }
            a.terminal(&item.0, item.1, output, width, y);
            Some(())
        };
        let mut top = 0;
        for (i, item) in u.node.inputs.iter().take(2).enumerate() {
            external(u, item, u.top - 2 - i as i32, false, &mut top)?;
        }
        if let Some(item) = u.node.inputs.get(2) {
            external(u, item, seam + 1, false, &mut 0)?;
        }
        if let Some(item) = self.secondary {
            external(l, item, seam + i32::from(!self.swap), false, &mut inner)?;
        }
        let mut bottom = 0;
        let out = l.top + l.node.footprint.1 + 1;
        external(l, &l.node.outputs[0], out, true, &mut bottom)?;
        if let Some(item) = self.bottom {
            external(l, item, out + 1, false, &mut bottom)?;
        }
        a.report.fluid_ports = pipes::route(
            &mut a.grid,
            &consumers,
            width,
            height,
            &demand.fluids,
            parts.ports,
            parts.options,
        )?;
        a.finish(demand, parts.options, width, height).ok()
    }
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    mut consider: impl FnMut(Candidate),
) {
    let [u, l] = demand.nodes.as_slice() else {
        return;
    };
    let (item, rate) = &u.outputs[0];
    let Some((_, consume)) = l.inputs.iter().find(|p| &p.0 == item) else {
        return;
    };
    let other: Vec<_> = l.inputs.iter().filter(|p| &p.0 != item).collect();
    // Both rows discharge from one side. Only a single lane is available.
    if (rate - consume).abs() > 1e-8
        || demand.outputs.len() != 1
        || u.inputs.len() > 3
        || other.len() > 2
        || demand.inputs.len() != u.inputs.len() + other.len()
        || demand.inputs.iter().any(|p| p.1 > parts.speed + 1e-8)
        || l.outputs[0].1 > parts.speed / 2. + 1e-8
    {
        return;
    }

    let m = u.machine_count;
    let n = l.machine_count;
    let (uw, uh) = u.footprint;
    let (lw, lh) = l.footprint;
    let base = (uw * m as i32).max(lw * n as i32);
    let wet = !demand.fluids.is_empty();
    if u.inputs.len() == 3 {
        if m == 1 && n == 1 && uw == lw && other.len() <= 1 && u.fluid_inputs.is_empty() {
            let lower = 3 + uh + 3;
            let layout = Bridge {
                upper: Stage {
                    node: u,
                    left: 0,
                    top: 3,
                },
                lower: Stage {
                    node: l,
                    left: 0,
                    top: lower,
                },
                width: base,
                height: lower + lh + 2 + i32::from(!other.is_empty()) + 2 * i32::from(wet),
                secondary: None,
                bottom: other.last().copied(),
                direction: South,
                swap: false,
            };
            if let Some(c) = layout.emit(name, demand, parts) {
                consider(c);
            }
        }
        return;
    }
    if *rate > parts.speed / 2. + 1e-8 {
        return;
    }
    // A one-tile shift can align both rows' underground pipe ends with
    // different columns of a single exposed supply pipe.
    for width in base..=base + i32::from(wet) {
        let slack = width - lw * n as i32;
        for left in (slack - 2).max(0)..=slack {
            for direction in [North, South].into_iter().take(1 + usize::from(wet)) {
                let top = 1 + u.inputs.len() as i32 + 2 * i32::from(wet && direction == North);
                let lower = top + uh + 3 + i32::from(other.len() == 2);
                let height = lower
                    + lh
                    + 2
                    + i32::from(!other.is_empty())
                    + 2 * i32::from(wet && direction == South);
                // Prefer short pickups for the shared intermediate. Earlier
                // machines have only a brief window to catch incoming batches.
                for swap in [true, false]
                    .into_iter()
                    .filter(|&s| !s || other.len() == 2)
                {
                    let layout = Bridge {
                        upper: Stage {
                            node: u,
                            left: 0,
                            top,
                        },
                        lower: Stage {
                            node: l,
                            left,
                            top: lower,
                        },
                        width,
                        height,
                        secondary: (other.len() == 2).then(|| other[0]),
                        bottom: other.last().copied(),
                        direction,
                        swap,
                    };
                    if let Some(c) = layout.emit(name, demand, parts) {
                        consider(c);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        LayoutOptions,
        dense::demand::{
            extract,
            tests::{DATA, scenario},
        },
        verify_generated,
    };

    #[test]
    fn one_to_one_direct_transfer_can_cross_the_third_feed() {
        let (store, ports) = &*DATA;
        let (factory, status) = scenario(
            "assembling-machine-3",
            &[("engine-unit", 1.), ("electric-engine-unit", 1.)],
        );
        let demand = extract(&factory, &status, store, ports, &Default::default()).unwrap();
        let options = LayoutOptions::default();
        let parts = Parts {
            options: &options,
            ports,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let mut found = false;
        search("bridge", &demand, &parts, |c| {
            assert_eq!(c.layout.bounding_box, (0, 0, 2, 16));
            assert_eq!(c.layout.total_machines, 2);
            assert_eq!(c.layout.item_ports.len(), 5);
            assert!(
                c.layout
                    .item_ports
                    .iter()
                    .all(|p| p.resource != "engine-unit")
            );
            let report = verify_generated(&c.blueprint, &options, &c.plan, &c.layout, store, ports);
            assert!(report.passed, "{report:?}");
            found = true;
        });
        assert!(
            found,
            "missing direct transfer across the third ingredient belt"
        );
    }

    #[test]
    fn unequal_rows_share_water_without_exporting_the_intermediate() {
        let (store, ports) = &*DATA;
        let (factory, status) = scenario(
            "assembling-machine-3",
            &[("concrete", 4.), ("refined-concrete", 3.)],
        );
        let demand = extract(&factory, &status, store, ports, &Default::default()).unwrap();
        let options = LayoutOptions::default();
        let parts = Parts {
            options: &options,
            ports,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let mut found = false;
        search("bridge", &demand, &parts, |c| {
            assert_eq!(c.layout.total_machines, 7);
            assert_eq!(c.layout.fluid_ports.len(), 1);
            assert_eq!(c.layout.item_ports.len(), 5);
            assert!(c.layout.item_ports.iter().all(|p| p.resource != "concrete"));
            if !found && c.layout.area() <= 13 * 18 {
                found = verify_generated(&c.blueprint, &options, &c.plan, &c.layout, store, ports)
                    .passed;
            }
        });
        assert!(found, "no verified four-to-three bridge inside 13 × 18");
    }
}
