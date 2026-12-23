//! Check rates separately from the footprint. These prototypes have
//! no relationship to a particular recipe book or module combination.
use super::super::tests::sample;
use super::*;
use crate::{FluidPortRegistry, LayoutOptions};

pub(super) fn ports() -> FluidPortRegistry {
    FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "assembling-machine":{"press":{}},
        "inserter":{"swing":{"pickup_position":[0,-1],"insert_position":[0,1],
            "energy_source":{"type":"electric"},"rotation_speed":0.04,"extension_speed":0.1,"filter_count":3},
            "long-swing":{"pickup_position":[0,-2],"insert_position":[0,2],
                "energy_source":{"type":"electric"},"rotation_speed":0.035,"extension_speed":0.1}}
    }))
}
pub(super) fn options() -> LayoutOptions {
    LayoutOptions {
        inserter_name: "swing".into(),
        long_inserter_name: "long-swing".into(),
        ..Default::default()
    }
}

#[test]
fn unequal_faces_intersect_only_where_rates_overlap() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 30.,
    };
    let mut edges = overlap::contacts(&parts, "disc", 1., 2, 3).unwrap();
    assert_eq!(
        edges.iter().map(|e| (e.a, e.b)).collect::<Vec<_>>(),
        [(0, 0), (0, 1), (1, 1), (1, 2)]
    );
    let fit = overlap::fit((2, 4, 4), (3, 3, 3), &edges).unwrap();
    for e in &edges {
        let (x, y) = (fit.left[e.a], fit.right[e.b]);
        assert!((x + 4).min(y + 3) - x.max(y) >= e.hands);
    }
    // Two shuttles from the same 3-tile face cannot each take 2 tiles.
    edges[0].hands = 2;
    edges[1].hands = 2;
    assert!(overlap::fit((2, 3, 3), (3, 3, 3), &edges).is_none());
    assert!(overlap::contacts(&parts, "disc", f64::INFINITY, 3, 2).is_none());
    assert!(overlap::contacts(&parts, "disc", 1., 0, 1).is_none());
}

fn unbalanced(more_output: bool) -> (Graph, Extracted) {
    let (mut g, mut data) = sample(3);
    let extra = usize::from(more_output);
    let single = 1 - extra;
    for (i, c) in g.cells.iter_mut().enumerate() {
        let b = &mut c.a.plan.branches[0];
        b.beacon = None;
        b.machine_count = 2 + i;
        b.exact_machines = b.machine_count as f64 - 0.1;
        b.footprint = (if i == 0 { 4 } else { 2 }, 3);
        if i == single {
            if i == 0 {
                b.item_outputs[0].1 = 2.;
            } else {
                b.item_inputs[0].1 = 2.;
            }
            c.pins.iter_mut().find(|p| p.net == 1).unwrap().rate = 2.;
        }
        let mut original = if i == extra {
            scaled_branch(b, 2., 2 * b.machine_count)
        } else {
            b.clone()
        };
        original.index = i;
        data.plan.branches[i] = original;
    }
    g.cells.push(g.cells[extra].clone());
    g.nets[0].imports = 3.;
    g.nets[2].exports = Some(if more_output { 2. } else { 1. });
    g.reindex(&BTreeSet::new());
    (g, data)
}

#[test]
fn remaining_rate_can_leave_or_enter_either_side_of_a_real_contact() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 30.,
    };
    for outgoing in [true, false] {
        let (mut g, data) = unbalanced(outgoing);
        assert!(balance::conserved(&g, &data.plan.branches, parts.speed));
        let o = offer(
            &g,
            &data,
            &parts,
            EdgePair {
                from: 0,
                to: 1,
                link: 1,
            },
            true,
            true,
        )
        .expect("side belt");
        assert!(o.tail.is_none());
        let c = o.cell;
        assert_eq!(c.sources, [0, 1]);
        assert_eq!(
            c.a.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .collect::<Vec<_>>(),
            [2, 3]
        );
        let residual = c.pins.iter().find(|p| p.net == 1).unwrap();
        assert_eq!(
            (residual.branch, residual.out, residual.rate),
            (usize::from(!outgoing), outgoing, 1.)
        );
        assert_eq!(
            c.a.grid.occupied_bounds(),
            Some((
                c.origin.0,
                c.origin.1,
                c.origin.0 + c.size.0 - 1,
                c.origin.1 + c.size.1 - 1
            ))
        );
        g.cells[0] = c;
        g.cells.remove(1);
        g.reindex(&BTreeSet::new());
        assert!(balance::conserved(&g, &data.plan.branches, parts.speed));
        // Corrupt just one socket, leaving the LP and final product totals alone.
        g.cells[0]
            .pins
            .iter_mut()
            .find(|p| p.net == 1)
            .unwrap()
            .rate *= 0.9;
        assert!(!balance::conserved(&g, &data.plan.branches, parts.speed));
    }
}

#[test]
fn split_keeps_the_independent_row_and_every_original_ingredient() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 30.,
    };
    for outgoing in [true, false] {
        let (mut g, data) = unbalanced(outgoing);
        let o = offer(
            &g,
            &data,
            &parts,
            EdgePair {
                from: 0,
                to: 1,
                link: 1,
            },
            false,
            true,
        )
        .unwrap_or_else(|| panic!("split rows with outgoing remainder = {outgoing}"));
        g.cells[0] = o.cell;
        g.cells[1] = o.tail.unwrap();
        g.reindex(&BTreeSet::new());
        assert!(balance::conserved(&g, &data.plan.branches, parts.speed));
        assert_eq!(g.cells[1].sources, [usize::from(!outgoing)]);
        assert!(!g.cells[0].pins.iter().any(|p| p.net == 1));
        // Omitted flows in two different LP rows must not cancel.
        g.cells[0].a.plan.branches[0].item_outputs[0].1 -= 0.2;
        g.cells[0].a.plan.branches[1].item_inputs[0].1 -= 0.2;
        assert!(!balance::conserved(&g, &data.plan.branches, parts.speed));
    }
}

#[test]
fn a_projection_retains_unrelated_customers_and_scales_fluid_demand() {
    let (_, data) = sample(3);
    let mut steps = data.plan.branches;
    steps[0].item_inputs.clear();
    steps[0].fluid_inputs = vec![("liquid".into(), 12.)];
    steps[0].item_outputs[0].1 = 4.;
    let mut sink = steps[1].clone();
    sink.item_inputs.remove(0);
    let view = project::contract(&steps, &[(&steps[0], 1.)], None, sink.clone(), 3).unwrap();
    assert_eq!(view.len(), 4);
    assert_eq!(view[0].item_outputs[0].1, 3.);
    assert_eq!(view[0].fluid_inputs[0].1, 9.);
    assert_eq!(
        view[1..].iter().map(|b| b.item_inputs[0].1).sum::<f64>(),
        1.
    );
    assert!(project::contract(&steps, &[(&steps[0], 5.)], None, sink, 1).is_none());
}

#[test]
fn splitting_a_slice_conserves_each_pin_and_never_allocates_past_budget() {
    let (g, _) = sample(3);
    let slices = [Slice {
        amount: 1.,
        pins: g.cells[1].pins.clone(),
    }];
    let pieces = Slice::partition(&slices, 0.34, 4, true).unwrap();
    assert_eq!(pieces.len(), 4);
    for (j, pin) in slices[0].pins.iter().enumerate() {
        assert!((pieces.iter().map(|s| s.pins[j].rate).sum::<f64>() - pin.rate).abs() < EPS);
    }
    assert!(Slice::partition(&slices, 1e-20, 4, true).is_none());
    assert!(Slice::partition(&slices, f64::NAN, 4, true).is_none());
}

#[test]
fn external_imports_and_reserved_relief_ends_do_not_disappear() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 30.,
    };
    let (mut g, data) = unbalanced(true);
    g.nets[1].exports = Some(0.);
    assert!(!join(&mut g, &data, &parts, true));
    g.nets[1].exports = None;
    g.nets[1].imports = 0.01;
    assert!(!join(&mut g, &data, &parts, true));
    g.nets[1].imports = 0.;
    g.nets[1].pair = Some(0);
    assert!(!join(&mut g, &data, &parts, true));
}

#[test]
fn repeating_a_pair_uses_original_source_ids_for_both_halves() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 30.,
    };
    let (mut g, mut data) = sample(3);
    // Put the two LP rows at indices that cannot be confused with
    // the row numbers 0 and 1 in a local assembly.
    for (i, c) in g.cells.iter_mut().enumerate() {
        c.a.plan.branches[0].beacon = None;
        c.sources[0] = i + 3;
    }
    let mut rows = data.plan.branches.clone();
    for row in &mut rows {
        row.beacon = None;
        row.index += 3;
    }
    data.plan.branches.push(rows[0].clone());
    data.plan.branches.extend(rows);
    assert!(join(&mut g, &data, &parts, true));
    assert_eq!(g.cells.len(), 1);
    assert_eq!(g.cells[0].sources, [3, 4]);
    g.cells.push(g.cells[0].clone());
    g.nets[0].imports *= 2.;
    g.nets[1].exports = Some(2.);
    g.reindex(&BTreeSet::new());
    repeat::pairs(&mut g, &data, &parts);
    assert_eq!(g.cells.len(), 1);
    assert_eq!(g.cells[0].sources, [3, 4]);
    let steps = data.plan.branches[3..]
        .iter()
        .map(|b| scaled_branch(b, 2., 4))
        .collect::<Vec<_>>();
    assert!(balance::conserved(&g, &steps, parts.speed));
}

fn twin_inlets(parts: &Parts<'_>) -> Graph {
    let (mut g, data) = sample(3);
    let c = &mut g.cells[1];
    let spec = parts.options.effective_belt_spec();
    let b = &data.plan.branches[1];
    record(&mut c.a, b, 10, 3, 8);
    c.sources.push(1);
    c.a.report.branch_layouts[0].machine_rows = Some((3, 8));
    c.pins.extend(c.pins.clone().into_iter().map(|p| Pin {
        offset: p.offset + 8,
        branch: 1,
        ..p
    }));
    for x in [1, 9] {
        draw::pair(&mut c.a.grid, &spec, x).unwrap();
        run(&mut c.a.grid, &spec, (x, 2), 8, South).unwrap();
    }
    g.cells[0].pins[0].out = true;
    g.nets[0].imports = 0.;
    g.reindex(&BTreeSet::new());
    g
}

#[test]
fn merge_balanced_terminal_draws_only_once_per_real_receiver() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 30.,
    };
    let g = twin_inlets(&parts);
    let merged = |mut g: Graph| {
        connect::blend::expose(&mut g, &parts);
        let c = &g.cells[1];
        c.pins
            .iter()
            .filter(|p| !p.out)
            .map(|p| p.offset)
            .collect::<Vec<_>>()
    };
    let separate = [0, 2, 8, 10];
    let mut uneven = g.clone();
    for p in &mut uneven.cells[1].pins[3..] {
        p.rate /= 2.;
    }
    assert_eq!(merged(uneven), separate);
    let mut intermediate = g.clone();
    intermediate.nets[2].sinks.push(0);
    assert_eq!(merged(intermediate), separate);
    let mut overloaded = g.clone();
    for p in &mut overloaded.cells[1].pins {
        p.rate = 8.;
    }
    assert_eq!(merged(overloaded), separate);
    let mut duplicate = g.clone();
    duplicate.cells[1].pins[3].branch = 0;
    assert_eq!(merged(duplicate), separate);
    assert_eq!(merged(g), [1, 1, 9, 9]);
}

fn packed_row(third: bool, output: f64) -> (Graph, Extracted) {
    let (mut g, mut data) = sample(3);
    let b = &mut data.plan.branches[1];
    b.machine_count = 4;
    b.exact_machines = 3.8;
    let tower = b.beacon.as_mut().unwrap();
    // Only this count is valid, even for the two end receivers.
    tower.count_per_machine = 6;
    tower.geometry.as_mut().unwrap().count = 6;
    b.item_outputs[0].1 = output;
    g.nets[2].exports = Some(output);
    let c = &mut g.cells[1];
    c.size = (16, 27);
    c.pins[2].rate = output;
    if third {
        let mut net = g.nets[0].clone();
        net.item = "dye".into();
        net.imports = 1.;
        net.sinks = vec![1];
        g.nets.push(net);
        b.item_inputs.push(("dye".into(), 1.));
        c.pins.push(Pin {
            net: 3,
            offset: 4,
            ..c.pins[0].clone()
        });
    }
    c.a.plan.branches[0] = b.clone();
    c.a.plan.branches[0].index = 0;
    (g, data)
}

#[test]
fn full_discharge_reinforces_the_machine_nearest_the_real_outlet() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 4.,
    };
    for shared in [false, true] {
        for (rate, busy) in [(1., false), (2., true)] {
            let (mut g, data) = packed_row(shared, rate);
            assert_eq!(boost::apply(&mut g, &data, &parts, shared), shared);
            assert!(balance::conserved(&g, &data.plan.branches, parts.speed));
            let c = &g.cells[1];
            let pin = c.pins.iter().find(|p| p.out).unwrap();
            assert_eq!(pin.face, if shared { South } else { North });
            let grid = &c.a.grid;
            let mut counts = [0; 4];
            let first = c.a.report.branch_layouts[0].machine_rows.unwrap().0;
            for (i, count) in counts.iter_mut().enumerate() {
                let mut picked = 0;
                for y in first + 3 * i as i32..first + 3 * i as i32 + 3 {
                    if let Some(e) = grid.entity_at(3, y) {
                        if e.direction == Some(West as u8) {
                            *count += 1;
                        }
                        if e.direction == Some(East as u8) {
                            picked += 1;
                            assert_eq!(e.use_filters, Some(true));
                            assert_eq!(e.filters[0].name, "dye");
                        }
                    }
                }
                assert_eq!(picked, usize::from(shared));
            }
            let mut expected = [1; 4];
            if busy {
                expected[if shared { 3 } else { 0 }] += 1;
            }
            assert_eq!(counts, expected);
            if shared {
                let x = pin.offset + c.origin.0;
                let y = c.size.1 - 1;
                let e = grid.entity_at(x, y).unwrap();
                assert_eq!(e.filter.as_ref().unwrap().name, "product");
                assert_eq!(e.output_priority.as_deref(), Some("left"));
                assert!(!grid.belt_tile_is_free(x - 1, y + 1));
                assert!(!grid.belt_tile_is_free(x, -1));
            }
        }
    }
}

#[test]
fn through_belt_needs_a_half_lane_and_an_isolated_product() {
    let ports = ports();
    let options = options();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 4.,
    };
    let (g, data) = packed_row(true, 2.);
    let mut internal = g.clone();
    internal.nets[2].sinks.push(0);
    assert!(!boost::apply(&mut internal, &data, &parts, true));
    let mut saturated = g.clone();
    saturated.cells[1].a.plan.branches[0].item_inputs[2].1 = 2.1;
    assert!(!boost::apply(&mut saturated, &data, &parts, true));
    let mut same = g.clone();
    same.cells[1].a.plan.branches[0].item_inputs[2].0 = "product".into();
    assert!(!boost::apply(&mut same, &data, &parts, true));
    let (mut full, data) = packed_row(true, 2.1);
    assert!(!boost::apply(&mut full, &data, &parts, true));
}
