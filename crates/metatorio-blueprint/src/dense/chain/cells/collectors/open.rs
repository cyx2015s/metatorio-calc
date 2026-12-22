//! Open supply graphs can put the feed on either edge of a local
//! collector and keep every candidate subject to the same router.
use super::*;

/// Try an independent feed on the opposite edge of the filters. A
/// single-layer belt uses the actual drop positions. A stacked belt
/// must still be loaded by a qualifying hand or inventory.
pub(super) fn search(
    raw: &Graph,
    base: &FactoryPlan,
    parts: &Parts<'_>,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
) -> Result<()> {
    // When there are enough ordinary cells to interleave with every
    // sorter, keep the existing mixed arrangement in contention.
    let fan = raw
        .cells
        .iter()
        .filter(|c| c.primary(Partition::Products))
        .count();
    let changed = raw
        .cells
        .iter()
        .any(|c| c.high_fanout() != c.primary(Partition::Products));
    let modes: &[Partition] = if changed && fan * 2 <= raw.cells.len() {
        &[Partition::Pins, Partition::Products]
    } else {
        &[Partition::Products]
    };
    for &partition in modes {
        let Some(field) = fields(raw, false, false, false, partition)
            .into_iter()
            .next()
        else {
            continue;
        };
        open_field(raw, base, parts, visit, field)?;
        if partition == Partition::Products
            && field.collectors.rows == 2
            && fan < raw.cells.len()
            && parts.options.search.placement_trials > 0
        {
            continuous(raw, base, parts, field, visit);
        }
    }
    Ok(())
}

// Avoid a fork in the layout that would require a merge on every
// output. For a short field try extending the sorter over a complete
// run of the same source. The collector still allocates one line per
// net, including separate capacity cuts of the same item.
fn continuous(
    raw: &Graph,
    base: &FactoryPlan,
    parts: &Parts<'_>,
    mut f: Field,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
) {
    use bundle::Access;
    let Some(span) = bundle::long_run(raw, f.columns) else {
        return;
    };
    f.routing.junctions.clearance = 2;
    f.routing.junctions.straight = true;
    for access in [Access::Rear, Access::Facing] {
        let Ok(mut graph) = bundle::group(raw, base, parts, span, f.packing, access) else {
            continue;
        };
        if !graph
            .cells
            .iter()
            .any(|c| c.pins.iter().any(|p| !p.out && p.face == South))
        {
            continue;
        }
        if graph.cells.iter().any(|c| c.wet) {
            sharing::inlets(&mut graph, parts);
            sharing::supported(&mut graph, parts.options);
        }
        if graph.cells.len() < f.collectors.rows {
            continue;
        }
        let graph = Rc::new(graph);
        // Even a wide bank with several distinct output cuts can
        // face a row of ordinary machines across a single aisle.
        let place = arrange::place(
            &graph,
            f.collectors,
            FLUID_WEIGHT,
            f.routing.junctions.feedback,
        );
        visit(Ok(placed(&graph, f, place)));
        let shape = arrange::Shape {
            rows: f.collectors.rows,
            ..f.production
        };
        if let Some(place) = refine::polish(&graph, shape, parts.options) {
            visit(Ok(placed(&graph, f, place)));
        }
    }
}

fn open_field(
    raw: &Graph,
    base: &FactoryPlan,
    parts: &Parts<'_>,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
    field: Field,
) -> Result<()> {
    use bundle::Access;
    let mut pooled = false;
    for access in [
        Access::Front,
        Access::Rear,
        Access::Separate,
        Access::Facing,
        Access::Opposite,
    ] {
        if access == Access::Opposite
            && (parts.options.search.placement_trials == 0
                || field.collectors.rows <= 2
                || !raw
                    .cells
                    .iter()
                    .any(|c| c.wet && !c.primary(field.partition)))
        {
            continue;
        }
        if access == Access::Separate && !pooled {
            continue;
        }
        if access == Access::Facing
            && !raw.cells.windows(2).any(|w| {
                w[0].sources == w[1].sources
                    && w[0].a.plan.branches[0].beacon.is_none()
                    && w[0].primary(field.partition)
            })
        {
            continue;
        }
        let mut f = field;
        let extra = 2 * parts.options.pole_size().0;
        if access == Access::Front {
            f.collectors.aisle += extra;
        }
        let graph = match bundle::group(raw, base, parts, f.columns, f.packing, access) {
            Ok(g) => Rc::new(g),
            Err(e) => {
                if !matches!(access, Access::Facing | Access::Opposite) {
                    visit(Err(e));
                }
                continue;
            }
        };
        if f.collectors.rows > graph.cells.len() {
            continue;
        }
        pooled |= bundle::pooled(&graph);
        let rear = graph
            .cells
            .iter()
            .any(|c| c.pins.iter().any(|p| !p.out && p.face == South));
        let wet = graph.cells.iter().any(|c| c.wet);
        if access == Access::Opposite {
            if rear {
                let mut shared = graph;
                sharing::inlets(Rc::make_mut(&mut shared), parts);
                sharing::supported(Rc::make_mut(&mut shared), parts.options);
                f.retries = 1;
                let placement = f.arrange(&shared, Some(parts.options));
                visit(Ok(placed(&shared, f, placement)));
            }
            continue;
        }
        offer_open(&graph, f, rear && !wet, visit);
        if wet && rear && access == Access::Rear {
            // A new inlet can change which pipe corridors are needed.
            // Keep the independent layout above and verify the common
            // feed both with and without shared transmitter columns.
            let mut shared = Rc::clone(&graph);
            if sharing::inlets(Rc::make_mut(&mut shared), parts) {
                offer_open(&shared, f, true, visit);
            }
            if sharing::supported(Rc::make_mut(&mut shared), parts.options) {
                offer_open(&shared, f, true, visit);
            }
            refine_field(&shared, f, parts.options, visit);
        }
        // Reuse the same sockets with a pole-width approach on both
        // sides. Empty strips can disappear after routing.
        if access == Access::Rear && f.packing == bundle::Packing::Narrow && rear {
            f.collectors.aisle += extra;
            offer_open(&graph, f, false, visit);
        }
    }
    Ok(())
}

// A single pair of sorters may fit on the same shelves as its
// consumers. For multiple pairs keep the long local collectors intact
// and compare the opposite exit order with an independently packed body.
fn refine_field(
    graph: &Rc<Graph>,
    mut f: Field,
    options: &LayoutOptions,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
) {
    let n = graph
        .cells
        .iter()
        .filter(|c| !c.primary(f.partition))
        .count();
    if options.search.placement_trials == 0
        || n < f.production.rows
        || graph.cells.len() - n < f.collectors.rows
    {
        return;
    }
    let pair = f.collectors.rows == 2;
    let tight = f.packing != bundle::Packing::Narrow;
    if pair && tight {
        // The original row count reserves paired aisles. A short
        // independent last shelf can use the room beside the sorters.
        f.production.rows -= 1;
    }
    f.routing.junctions.clearance = 2;
    f.routing.junctions.straight = true;
    if pair && let Some(placement) = refine::polish(graph, f.production, options) {
        visit(Ok(placed(graph, f, placement)));
    }
    if tight {
        let gap = options.pole_size().0.clamp(1, 4);
        let border = gap + 4;
        f.production = shape(f.production.rows, gap, 10, border);
        f.collectors.border = border;
    }
    let placement = f.arrange(graph, pair.then_some(options));
    visit(Ok(placed(graph, f, placement)));
}

fn placed(graph: &Rc<Graph>, field: Field, (poses, size): (Vec<Pose>, Point)) -> Trial {
    Trial {
        graph: Rc::clone(graph),
        field,
        poses,
        size,
        repeated: false,
    }
}

fn offer_open(
    graph: &Rc<Graph>,
    f: Field,
    fit: bool,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
) {
    let place = |field: Field| placed(graph, field, field.place(graph));
    let primary = place(f);
    let area = primary.area();
    visit(Ok(primary));
    if !fit {
        return;
    }
    // Select the production shelf count against the complete rectangle.
    // One more shelf can be free beside a tall bank, or stretch the
    // entire factory to fit a few very deep cells.
    let n = graph
        .cells
        .iter()
        .filter(|c| !c.primary(f.partition))
        .count();
    // Without both collector shelves, Field::place uses one common
    // arrangement. A different production count would route that same
    // arrangement again and evict a distinct compaction candidate.
    if graph.cells.len() - n < f.collectors.rows {
        return;
    }
    // Facing shelves share one aisle. A single shelf only makes sense
    // for a solitary production cell.
    let mut fitted = (n.clamp(1, 2)..=n.min(f.production.rows + 2))
        .filter(|&rows| rows != f.production.rows)
        .map(|rows| {
            let mut q = f;
            q.production.rows = rows;
            place(q)
        })
        .filter(|t| t.area() < area || n < f.production.rows)
        .collect::<Vec<_>>();
    fitted.sort_by_key(Trial::area);
    for t in fitted.into_iter().take(2) {
        visit(Ok(t));
    }
}
