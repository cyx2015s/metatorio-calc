//! Grow two independently advancing banks around the same material routes.
//! Contacts on one channel must stay ordered. Unrelated channels can pass
//! between the machines or underneath them. Pipes and poles are added last.
use super::*;

/// Probe only the segment affected by a new bank and the approach to it.
/// Adjacent obstacles can share a tunnel. Two tunnels need a free landing
/// followed by another free tile for the next entrance.
fn open_path(grid: &GridBuilder, e: &Edge, start: i32, end: i32, span: i32) -> bool {
    let Some(from) = e.from else { return true };
    if e.near && from == 0 {
        return true;
    }
    let free = |x| grid.belt_tile_is_free(x, e.y);
    if !free(from) {
        return false;
    }
    let mut x = from.max(start - span * 2);
    while x < end + span + 1 {
        if free(x) {
            x += 1;
            continue;
        }
        let blocked = x;
        while x < end + span + 1 && !(free(x) && free(x + 1)) {
            x += 1;
        }
        if x - blocked > span {
            return false;
        }
        x += 1;
    }
    true
}

fn reflect(a: &mut Assembly, links: &mut Links, axis: i32) {
    a.grid.reflect_rows(axis);
    links.reflected = !links.reflected;
    for row in &mut a.report.branch_layouts {
        if let Some((top, bottom)) = row.machine_rows {
            row.machine_rows = Some((axis - bottom, axis - top));
        }
    }
    for e in links.edges.values_mut() {
        e.y = axis - e.y;
    }
    for tap in &mut links.contacts.taps {
        tap.y = axis - tap.y;
    }
}

/// A priority merger arbitrates each lane separately. Keep all producers
/// feeding that merger on the same side, even if the other side is shorter.
fn priority_tracks(blocks: &[Block], links: &Links) -> BTreeSet<(String, usize)> {
    let mut tracks = BTreeSet::new();
    for block in blocks {
        if links.priority_merge(&block.branch, |key| block.lane(key)) {
            for (key, _) in &block.branch.item_outputs {
                tracks.insert(links.track(key, block.lane(key)));
            }
        }
    }
    tracks
}

/// Try a few distances between the north edge and the shared tracks.
/// Reserve between one and two wire spans for machines, their towers
/// and substations. Compare only complete, routed candidates.
pub(super) fn search(
    data: &crate::extract::Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    mut draft: (Vec<Block>, Links),
    consider: &mut impl FnMut(Result<Candidate>),
) {
    draft.1.exposures = data.exposures.clone();
    draft.1.template = data.plan.branches.iter().find_map(|b| b.beacon.clone());
    draft.1.contour = Some(banks::TrackOrder::Height);
    let reach = parts.options.pole_wire_reach.floor().clamp(4., 64.) as i32;
    let gap = Service::Paired.interval(parts);
    for room in [
        reach + reach / 2,
        reach + gap,
        2 * reach - parts.options.pole_size().1,
    ] {
        draft.1.opposite = room.max(1);
        consider(layout(&data.plan, parts, 0, minimum, true, None, &draft));
    }
    // Try one shallow layout without preassigned rows. The sorting
    // floor still depends on the fixed pitch of its output collectors.
    if !draft.1.sorted {
        draft.1.online = true;
        draft.1.opposite = reach;
        consider(layout(&data.plan, parts, 0, minimum, true, None, &draft));
    }
}

pub(super) fn pack(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    blocks: &[Block],
    start: i32,
    levels: &[i32],
    pad: i32,
) -> Result<(i32, i32)> {
    let room = links.opposite;
    let depth = links.bottom;
    let axis = room * 2 + depth - 1;
    let mut front = [start, start];
    let mut height = room + depth;
    let mut ends = vec![start; depth as usize];
    let mut skip = false;
    let belt = parts.options.effective_belt_spec();
    let span = belt.max_underground_gap;
    let priority = priority_tracks(blocks, links);
    for e in links.edges.values_mut() {
        if links.online && e.track == Track::NorthIn {
            // A direct inlet is always served from the lower bank. Keep
            // its true coordinate for ordering multi-ingredient turns.
            e.y = 0;
        } else {
            e.y += room;
        }
    }
    for (i, block) in blocks.iter().enumerate() {
        if skip {
            skip = false;
            continue;
        }
        let peer = blocks
            .get(i + 1)
            .filter(|other| links.service == Some(Service::Paired) && towers::twins(block, other));
        skip = peer.is_some();
        let b = &block.branch;
        let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
        let mut earliest = start;
        let mut level = levels.get(i).copied().unwrap_or(depth + 1);
        if skip {
            level = level.max(levels.get(i + 1).copied().unwrap_or(0));
        }
        let mut fresh = false;
        let mut tracks = vec![];
        if links.online {
            let ports = std::iter::once(block)
                .chain(peer)
                .flat_map(|b| online::ports(b, links))
                .collect::<BTreeSet<_>>();
            let north =
                front[1] < front[0] && !ports.iter().any(|k| links.edges[k].from == Some(0));
            online::bind(links, &ports, &ends, front[usize::from(north)])?;
            level = 3;
        }
        for c in std::iter::once(block).chain(peer) {
            for (key, _) in c.branch.item_inputs.iter().chain(&c.branch.item_outputs) {
                let e = links.index(key, c.lane(key));
                if links.online && e.track == Track::NorthIn {
                    fresh = true;
                    continue;
                }
                let y = (if links.reflected { axis - e.y } else { e.y }) - room;
                if !(0..depth).contains(&y) {
                    return Err(format!("{key} 的带道超出接驳区"));
                }
                fresh |= e.near && e.from == Some(0);
                earliest = earliest.max(ends[y as usize]);
                tracks.push(y);
                level = level.max(y + 3);
            }
        }
        // A new north boundary input must descend through an empty column.
        if fresh {
            earliest = earliest.max(front[1]);
        }
        let upper = !fresh
            && b.footprint.1 * (b.machine_count as i32) < room
            && front[1].max(earliest) < front[0].max(earliest)
            && !b
                .item_outputs
                .iter()
                .any(|(key, _)| priority.contains(&links.track(key, block.lane(key))));
        let (dx, clear) = links.service.map_or((0, pad), |s| s.clearance(parts, b));
        let margin = dx + if wet && pad >= 3 { pad - 1 } else { 0 };
        let mut failure = String::new();
        let mut placed = None;
        for above in [true, false] {
            if above && !upper {
                continue;
            }
            if links.reflected != above {
                reflect(a, links, axis);
            }
            let top = room + if above { depth - 1 } else { level };
            let mut compact = top;
            let mut safe = top;
            if links.online && !above {
                let active = links
                    .edges
                    .values()
                    .filter(|e| e.from.is_some_and(|x| x > 0))
                    .map(|e| e.y + 2);
                safe = active.max().unwrap_or(top).max(top);
                // Probe a partial overlap first. If a live route cannot
                // tunnel under this cell, retry clear of all live heads.
                compact = (safe - span / 2).max(top);
            }
            let x = front[usize::from(above)].max(earliest) + margin;
            // Move past a nearby fork or the opposing bank's last corner.
            let beyond = front[usize::from(!above)] + margin + if above { 0 } else { 2 };
            let columns = (x..x + 8).chain((beyond >= x + 8).then_some(beyond));
            for (col, top) in columns.flat_map(|col| {
                std::iter::once((col, compact)).chain((compact != safe).then_some((col, safe)))
            }) {
                let mark = a.grid.placement_mark();
                let m = a.machines.len();
                let n = a.plan.branches.len();
                let beacons = a.report.total_beacons;
                let meters = a.report.metered_inputs.len();
                let audits = a.report.beacon_adjustments.len();
                let mut trial = links.clone();
                let attempt = if peer.is_none()
                    && let Some(bounds) = towers::borrow(a, &mut trial, parts, block, col, top)
                {
                    Ok(bounds)
                } else if peer.is_some() {
                    towers::place(
                        a,
                        &mut trial,
                        parts,
                        block,
                        towers::Site::new(col, top, clear),
                        peer,
                    )
                } else {
                    place(a, &mut trial, parts, block, col, top, false, clear)
                };
                match attempt {
                    Ok((end, bottom))
                        if (!above || bottom + 1 < axis)
                            && trial
                                .edges
                                .values()
                                .all(|e| open_path(&a.grid, e, col, end, span)) =>
                    {
                        if above {
                            trial.contacts.north.extend(n..a.plan.branches.len());
                        }
                        *links = trial;
                        placed = Some((end, bottom));
                        break;
                    }
                    Ok(_) => failure = "超出可用机排高度，或占用后续带道".into(),
                    Err(e) => failure = e,
                }
                a.grid.undo_placement(mark);
                a.machines.truncate(m);
                a.plan.branches.truncate(n);
                a.report.branch_layouts.truncate(n);
                a.report.total_beacons = beacons;
                a.report.metered_inputs.truncate(meters);
                a.report.beacon_adjustments.truncate(audits);
            }
            if placed.is_some() {
                break;
            }
        }
        let Some((end, bottom)) = placed else {
            return Err(format!("{} {i}: {failure}", b.recipe));
        };
        if !links.reflected {
            height = height.max(bottom + 1);
        }
        front[usize::from(links.reflected)] = end
            + if wet {
                (if clear > pad { clear - 1 } else { 0 }) + pad.max(1)
            } else {
                pad.min(1)
            };
        for y in tracks {
            // A neighbouring bank can interleave by up to one tunnel.
            // The actual junctions must still pass Edge::carry.
            ends[y as usize] = end - belt.max_underground_span();
        }
    }
    if links.contacts.north.is_empty() {
        return Err("无跨侧布置".into());
    }
    if links.reflected {
        reflect(a, links, axis);
    }
    Ok((front[0].max(front[1]) + 1, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflecting_the_working_frame_preserves_wires_and_swaps_splitter_sides() {
        let mut grid = GridBuilder::new();
        let id = grid
            .place_rect("splitter", 1, 3, 1, 2, Some(East), |e| {
                e.output_priority = Some("left".into());
                e.input_priority = Some("right".into());
            })
            .unwrap();
        grid.reserve_unused_outlet(2, 4);
        grid.place_rect("inserter", 0, 4, 1, 1, Some(North), |_| {})
            .unwrap();
        let before = serde_json::to_value(&grid.entities).unwrap();
        grid.reflect_rows(16);
        for y in [12, 13] {
            let e = grid.entity_at(1, y).unwrap();
            assert_eq!(e.entity_number, id);
            assert_eq!(e.position.y, 13.);
            assert_eq!(e.direction, Some(East.as_u8()));
            assert_eq!(e.output_priority.as_deref(), Some("right"));
            assert_eq!(e.input_priority.as_deref(), Some("left"));
        }
        assert_eq!(
            grid.entity_at(0, 12).unwrap().direction,
            Some(South.as_u8())
        );
        assert!(!grid.belt_tile_is_free(2, 12));
        assert!(grid.belt_tile_is_free(2, 4));
        let mark = grid.placement_mark();
        grid.reserve_unused_outlet(4, 12);
        grid.place_rect("pipe", 5, 11, 1, 1, None, |_| {}).unwrap();
        grid.undo_placement(mark);
        grid.reflect_rows(16);
        assert_eq!(serde_json::to_value(&grid.entities).unwrap(), before);
        assert!(!grid.belt_tile_is_free(2, 4));
        assert!(grid.belt_tile_is_free(4, 4));
        assert_eq!(grid.occupied_bounds(), Some((0, 3, 1, 4)));
    }

    fn source(lane: usize) -> Block {
        let mut branch = crate::tests::many_plan(0, 1).branches.remove(0);
        branch.beacon = Some(crate::extract::BranchBeaconSpec {
            beacon: "beacon".into(),
            quality: "normal".into(),
            count_per_machine: 1,
            share: 1.,
            geometry: None,
            modules_per_beacon: vec![],
        });
        Block {
            branch,
            perimeter: false,
            local: None,
            rows: Vec::new(),
            inlet: lane,
            channels: BTreeMap::new(),
        }
    }

    #[test]
    fn sharing_a_track_requires_two_exclusive_sources_and_no_ports() {
        let mut initial = Links::default();
        for lane in [0, 1] {
            initial.allocate("out", lane, 0.);
            initial.get("out", lane).taps = lane + 1;
        }
        for (extra, export, import) in [(true, None, 0.), (false, Some(0.), 0.), (false, None, 1.)]
        {
            let mut blocks = vec![source(0), source(1)];
            if extra {
                blocks.push(source(1));
            }
            let mut links = initial.clone();
            links.get("out", 1).exports = export;
            links.get("out", 0).imports = import;
            towers::share_tracks(&blocks, &mut links);
            assert_eq!(links.edges.len(), 2);
            assert_ne!(links.track("out", 0), links.track("out", 1));
        }
        towers::share_tracks(&[source(0), source(1)], &mut initial);
        assert_eq!(initial.edges.len(), 1);
        assert_eq!(initial.track("out", 0), initial.track("out", 1));
        initial.get("out", 1).taps -= 1;
        assert_eq!(initial.index("out", 0).taps, 2);
    }

    #[test]
    fn a_spilling_tail_keeps_all_producers_on_one_side_of_its_merger() {
        let mut links = Links {
            sorted: true,
            ..Default::default()
        };
        let mut rows = [source(0), source(1)];
        for (lane, row) in rows.iter_mut().enumerate() {
            links.allocate("feed", lane, 0.);
            row.branch.item_inputs.push(("feed".into(), 1.));
            row.branch.is_direct_drop = true;
            row.channels.insert("out".into(), 0);
        }
        links.get("feed", 1).exports = Some(0.);
        assert!(priority_tracks(&rows, &links).is_empty());
        links.get("feed", 1).exports = Some(1.);
        let tracks = priority_tracks(&rows, &links);
        for row in rows {
            assert!(tracks.contains(&links.track("out", row.lane("out"))));
        }
        assert!(!tracks.contains(&links.track("out", 1)));
    }

    #[test]
    fn an_inlet_needs_both_lanes_and_ordered_junctions() {
        let belt = LayoutOptions::default().effective_belt_spec();
        let mut links = Links::default();
        links.allocate("ore", 0, belt.items_per_sec);
        let edge = links.get("ore", 0);
        edge.buried = true;
        edge.inlet_x = Some(2);
        let mut grid = GridBuilder::new();
        assert!(edge.carry(&mut grid, &belt, 4, 2).is_err());
        edge.carry(&mut grid, &belt, 2, 8).unwrap();
        assert_eq!(grid.entity_at(2, edge.y).unwrap().name, belt.belt_name);
        assert_eq!(
            grid.entity_at(2, edge.y).unwrap().direction,
            Some(East.as_u8())
        );
    }
}
