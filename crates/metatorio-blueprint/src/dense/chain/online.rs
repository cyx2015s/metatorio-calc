//! A belt cut specifies capacity, not a permanent position. Bind its first
//! junction as the incident cell is placed. Only unfinished connections
//! constrain later cells, except for the geometry of paired export ports.
use super::*;

type Net = (String, usize);

fn boundary(links: &Links, k: &Net) -> bool {
    links.paired.contains(k) || (k.1 > 0 && links.paired.contains(&(k.0.clone(), k.1 - 1)))
}

pub(super) fn ports(block: &Block, links: &Links) -> BTreeSet<Net> {
    block
        .branch
        .item_inputs
        .iter()
        .chain(&block.branch.item_outputs)
        .map(|(key, _)| links.track(key, block.lane(key)))
        .collect()
}

/// Size a working strip from peak concurrent demand without assigning
/// horizontal positions or rows to the internal nets.
pub(super) fn prepare(blocks: &[Block], links: &mut Links) {
    for e in links.edges.values_mut() {
        e.near = e.imports > 0.;
        e.buried = true;
        if e.near && e.taps == 1 && e.exports.is_none() {
            e.track = Track::NorthIn;
        }
    }
    let mut intervals = BTreeMap::new();
    for (i, block) in blocks.iter().enumerate() {
        for k in ports(block, links) {
            if boundary(links, &k) || links.edges[&k].track == Track::NorthIn {
                continue;
            }
            let end = if links.edges[&k].exports.is_some() {
                blocks.len()
            } else {
                i
            };
            intervals.entry(k).or_insert((i, end)).1 = end;
        }
    }
    let peak = (0..blocks.len())
        .map(|i| {
            intervals
                .values()
                .filter(|&&(start, end)| start <= i && i <= end)
                .count()
        })
        .max()
        .unwrap_or(0);
    links.bottom = 2 + 4 * links.paired.len() as i32 + peak as i32 + 6;
}

/// Return physical rows, independent of the grid's current reflection.
/// Keep a spare tile between contacts of this cell for turns and forks.
/// Prefer a row that can be reused without moving the cell downstream.
pub(super) fn bind(
    links: &mut Links,
    ports: &BTreeSet<Net>,
    ends: &[i32],
    front: i32,
) -> Result<()> {
    let room = links.opposite;
    let depth = links.bottom;
    let reflected = links.reflected;
    let row = |y| if reflected { depth - 1 - y } else { y };
    let mut used = BTreeSet::new();
    let mut contacts = Vec::new();
    let mut fresh = Vec::new();
    for (k, e) in &links.edges {
        if e.track == Track::NorthIn {
            continue;
        }
        if boundary(links, k) {
            continue;
        }
        if e.from.is_some_and(|x| x > 0) {
            let y = row(e.y - room);
            used.insert(y);
            if ports.contains(k) {
                contacts.push(y);
            }
        } else if ports.contains(k) {
            fresh.push(k.clone());
        }
    }
    // The two exports only need to meet at the boundary. Don't reserve
    // their approach before the first producer has actually been placed.
    let mut pairs = Vec::new();
    for (key, i) in &links.paired {
        let a = (key.clone(), *i);
        let b = (key.clone(), i + 1);
        if links.edges[&a].from.is_some() || links.edges[&b].from.is_some() {
            let y = row(links.edges[&a].y - room);
            used.extend(y..=y + 2);
            if ports.contains(&a) {
                contacts.push(y);
            }
            if ports.contains(&b) {
                contacts.push(y + 2);
            }
        } else if ports.contains(&a) || ports.contains(&b) {
            pairs.push((a, b));
        }
    }
    for (a, b) in pairs {
        let y = (2..depth - 3)
            .find(|y| {
                (*y..=*y + 2)
                    .all(|p| !used.contains(&p) && contacts.iter().all(|v| (v - p).abs() >= 2))
            })
            .ok_or("无法布置成对出口")?;
        links.edges.get_mut(&a).unwrap().y = room + row(y);
        links.edges.get_mut(&b).unwrap().y = room + row(y + 2);
        contacts.extend([y, y + 2]);
        used.extend(y..=y + 2);
    }
    for k in fresh {
        let y = (2..depth - 1)
            .filter(|y| !used.contains(y) && contacts.iter().all(|v| (v - y).abs() >= 2))
            .min_by_key(|&y| ((ends[y as usize] - front).max(0), y))
            .ok_or("接驳区无法容纳新端口")?;
        links.edges.get_mut(&k).unwrap().y = room + row(y);
        contacts.push(y);
        used.insert(y);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_connection_releases_its_row_even_when_mirrored() {
        let mut links = Links {
            opposite: 12,
            bottom: 10,
            ..Default::default()
        };
        for k in ["a", "b", "c"] {
            links.allocate(k, 0, 0.);
        }
        let ends = vec![2; links.bottom as usize];
        let attach = |l: &mut Links, name: &str| {
            let k = (name.to_string(), 0);
            bind(l, &BTreeSet::from([k.clone()]), &ends, 2).unwrap();
            l.edges.get_mut(&k).unwrap().from = Some(8);
            l.edges[&k].y
        };
        let y = attach(&mut links, "a");
        assert_ne!(y, attach(&mut links, "b"));
        links.get("a", 0).from = None;
        links.reflected = true;
        let axis = 2 * links.opposite + links.bottom - 1;
        for e in links.edges.values_mut() {
            e.y = axis - e.y;
        }
        assert_eq!(axis - y, attach(&mut links, "c"));
    }

    #[test]
    fn single_import_needs_no_horizontal_slot_and_exports_keep_their_merge() {
        let mut links = Links::default();
        links.allocate("ore", 0, 8.);
        links.get("ore", 0).taps = 1;
        for i in 0..2 {
            links.allocate("plate", i, 0.);
            links.get("plate", i).exports = Some(4.);
        }
        links.paired.insert(("plate".into(), 0));
        prepare(&[], &mut links);
        let ends = vec![0; links.bottom as usize];
        bind(&mut links, &BTreeSet::from([("plate".into(), 1)]), &ends, 2).unwrap();
        assert!(links.index("ore", 0).track == Track::NorthIn);
        assert_eq!(links.index("plate", 0).y + 2, links.index("plate", 1).y);
    }
}
