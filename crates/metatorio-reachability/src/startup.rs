//! First-use dependencies in a fixed selection of activities.
use super::{
    Nodes, Program,
    Requirement::{All, Any, Node},
};
use indexmap::IndexMap;
use std::hash::Hash;

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum Event {
    Ready(usize),
    Available(usize),
}

/// Resolve from empty stock, using only the supplied external sources.
/// Each selected activity needs all its gross inputs. Its products and
/// returns can then feed any consumer, including a different activity
/// that produces the same material. An activity without inputs can start.
///
/// Return each blocked row and its still unavailable inputs in encounter
/// order. A downstream wait does not imply an independent seed is needed.
/// Reachable means structurally possible, without batch sizes or timing.
/// The caller defines material identity and selects positive flows.
pub fn blocked_inputs<R, K, I, O>(
    rows: impl IntoIterator<Item = (R, I, O)>,
    external: impl IntoIterator<Item = K>,
) -> Vec<(R, Vec<K>)>
where
    K: Eq + Hash + Clone,
    I: IntoIterator<Item = K>,
    O: IntoIterator<Item = K>,
{
    use Event::{Available, Ready};
    let mut suppliers: IndexMap<K, Vec<usize>, ahash::RandomState> = IndexMap::default();
    let mut work = Vec::new();
    for (id, inputs, outputs) in rows {
        let mut needs = Vec::new();
        for k in inputs {
            let port = suppliers.entry(k);
            needs.push(port.index());
            port.or_default();
        }
        for k in outputs {
            suppliers.entry(k).or_default().push(work.len());
        }
        work.push((id, needs));
    }
    if work.is_empty() {
        return Vec::new();
    }
    let events = (0..work.len())
        .map(Ready)
        .chain((0..suppliers.len()).map(Available))
        .collect();
    let program = Program::<_, ()>::compile(events, &[], |&event| match event {
        Ready(i) => All(work[i].1.iter().map(|&j| Node(Available(j))).collect()),
        Available(j) => Any(suppliers[j].iter().map(|&i| Node(Ready(i))).collect()),
    });
    let reachable = program.resolve(
        &Nodes::default(),
        |_| false,
        |grant| {
            for source in external {
                if let Some(i) = suppliers.get_index_of(&source) {
                    grant(Available(i));
                }
            }
        },
    );
    let mut blocked = Vec::new();
    for (i, (id, needs)) in work.into_iter().enumerate() {
        if reachable.contains(&Ready(i)) {
            continue;
        }
        let missing: Nodes<_> = needs
            .into_iter()
            .filter(|&j| !reachable.contains(&Available(j)))
            .collect();
        blocked.push((
            id,
            missing
                .into_iter()
                .map(|j| suppliers.get_index(j).unwrap().0.clone())
                .collect(),
        ));
    }
    blocked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_paths_with_all_inputs_can_start_a_return_loop() {
        // The second mine is an alternative, not an additional prerequisite.
        let chain = [
            ("finish", vec![4, 2, 2], vec![]),
            ("dryer", vec![1, 2], vec![3]),
            ("bath", vec![3], vec![2, 4]),
            ("mine", vec![], vec![1]),
            ("remote", vec![5], vec![1]),
        ];
        assert_eq!(
            blocked_inputs(chain.clone(), [99]),
            [
                ("finish", vec![4, 2]),
                ("dryer", vec![2]),
                ("bath", vec![3]),
                ("remote", vec![5]),
            ]
        );
        assert_eq!(blocked_inputs(chain.clone(), [3]), [("remote", vec![5])]);
        assert!(blocked_inputs(chain, [2, 5]).is_empty());
    }
}
