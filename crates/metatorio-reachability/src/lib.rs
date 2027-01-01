//! Compile the declarative requirements once per installed catalog.
//!
//! A leaf plays two roles. It contributes to an All/Any expression as soon
//! as it becomes true. It also schedules an evaluation of the *whole* rule
//! when it reaches the front of the queue, even if a different alternative
//! satisfied that rule. The second traversal preserves the displayed order.
//! Milestone distance counts a whole rule as one hop, regardless of nesting.
use std::{collections::HashMap, hash::Hash};

mod startup;
pub use startup::blocked_inputs;

/// Insertion order is significant for UI traversal and deterministic replay.
pub type Nodes<K> = indexmap::IndexSet<K, ahash::RandomState>;

/// Monotone evidence. Node references participate in the fixed point.
/// Facts are external predicates, fixed for the duration of a run.
/// Empty conjunctions are true and empty disjunctions are false.
#[derive(Clone, Debug)]
pub enum Requirement<K, F> {
    Node(K),
    Fact(F),
    All(Vec<Self>),
    Any(Vec<Self>),
}

#[derive(Debug, Clone, Copy)]
struct Watch {
    output: usize,
    gate: usize,
}

#[derive(Default, Debug)]
struct Links {
    needs: Vec<usize>,
    watches: Vec<Watch>,
}

/// A frozen set of rules, independent of any one selection of initial inputs.
#[derive(Debug)]
pub struct Program<K, F> {
    names: Nodes<K>,
    links: Vec<Links>,
    // Gate 0..outputs is the root of each declared rule. Additional
    // gates are nested expressions, each with exactly one parent.
    outputs: usize,
    parents: Vec<usize>,
    remaining: Vec<usize>,
    roots: Vec<usize>,
    external: Vec<(F, Watch)>,
}

impl<K: Eq + Hash + Clone, F> Program<K, F> {
    /// Each declared output receives one rule. Other names are traversed
    /// for distances and forcing, but never automatically produced. The
    /// caller must supply a finite closure of referenced names.
    pub fn compile(
        declared: Vec<K>,
        extra: &[K],
        mut rule: impl FnMut(&K) -> Requirement<K, F>,
    ) -> Self {
        let mut names: Nodes<_> = declared.into_iter().collect();
        let outputs = names.len();
        // Orphaned references can carry a milestone path or a forced
        // input, but must never acquire their own automatic unlock.
        names.extend(extra.iter().cloned());
        let mut program = Self {
            links: (0..names.len()).map(|_| Links::default()).collect(),
            names,
            outputs,
            remaining: vec![0; outputs],
            parents: Vec::new(),
            roots: Vec::new(),
            external: Vec::new(),
        };
        let mut node = 0;
        while node < program.names.len() {
            let requirement = rule(&program.names[node]);
            if node < outputs {
                program.wire(node, node, requirement);
                // Constants can occur below the root. A satisfied rule
                // with no incoming events would otherwise never fire.
                if program.remaining[node] == 0 {
                    program.roots.push(node);
                }
            } else {
                program.dependencies(node, requirement);
            }
            node += 1;
        }
        program
    }

    fn dependency(&mut self, output: usize, name: K) -> usize {
        let (input, new) = self.names.insert_full(name);
        if new {
            self.links.push(Links::default());
        }
        self.links[output].needs.push(input);
        input
    }

    fn dependencies(&mut self, output: usize, rule: Requirement<K, F>) {
        match rule {
            Requirement::Node(name) => {
                self.dependency(output, name);
            }
            Requirement::Fact(_) => {}
            Requirement::Any(list) | Requirement::All(list) => {
                for child in list {
                    self.dependencies(output, child);
                }
            }
        }
    }

    fn wire(&mut self, output: usize, gate: usize, rule: Requirement<K, F>) {
        let (needed, children) = match rule {
            Requirement::All(list) => (list.len(), list),
            Requirement::Any(list) => (1, list),
            Requirement::Node(_) | Requirement::Fact(_) => (1, vec![rule]),
        };
        self.remaining[gate] = needed;
        for child in children {
            match child {
                Requirement::Fact(fact) => self.external.push((fact, Watch { output, gate })),
                Requirement::Node(name) => {
                    // Keep repeated occurrences. A single input can satisfy
                    // several terms of an All, or several alternative routes.
                    let input = self.dependency(output, name);
                    self.links[input].watches.push(Watch { output, gate });
                }
                _ => {
                    let sub = self.remaining.len();
                    self.remaining.push(0);
                    self.parents.push(gate);
                    self.wire(output, sub, child);
                    if self.remaining[sub] == 0 {
                        // A nested empty All is a constant true.
                        self.remaining[gate] = self.remaining[gate].saturating_sub(1);
                    }
                }
            }
        }
    }

    pub fn knows(&self, name: &K) -> bool {
        self.names.contains(name)
    }

    pub fn resolve(
        &self,
        blocked: &Nodes<K>,
        grants: impl Fn(&F) -> bool,
        seeds: impl FnOnce(&mut dyn FnMut(K)),
    ) -> Nodes<K> {
        self.resolve_with(blocked, grants, seeds, |_| {})
    }

    /// Add run-local alternatives between known nodes. Each alternative
    /// requires all its inputs. Its output joins the same queue as the
    /// compiled rules, so neither kind can bootstrap an unseeded cycle.
    pub fn resolve_with(
        &self,
        blocked: &Nodes<K>,
        grants: impl Fn(&F) -> bool,
        seeds: impl FnOnce(&mut dyn FnMut(K)),
        alternatives: impl FnOnce(&mut dyn FnMut(K, &[K])),
    ) -> Nodes<K> {
        let mut run = Run {
            program: self,
            remaining: self.remaining.clone(),
            seen: vec![false; self.names.len()],
            queue: Vec::new(),
            visible: Nodes::default(),
        };
        for name in blocked {
            if let Some(node) = self.names.get_index_of(name) {
                run.seen[node] = true;
            }
        }
        for (fact, watch) in &self.external {
            if grants(fact) {
                let Watch { output, gate } = *watch;
                run.satisfy(gate);
                if run.remaining[output] == 0 {
                    run.enqueue(output);
                }
            }
        }
        seeds(&mut |name| match self.names.get_index_of(&name) {
            Some(node) => run.enqueue(node),
            None if !blocked.contains(&name) => {
                run.visible.insert(name);
            }
            None => {}
        });
        for &root in &self.roots {
            run.enqueue(root);
        }
        let mut extra = HashMap::<usize, Vec<usize>>::new();
        let mut clauses = Vec::new();
        alternatives(&mut |target, inputs| {
            let Some(output) = self.names.get_index_of(&target) else {
                return;
            };
            if inputs.is_empty() {
                run.enqueue(output);
            } else {
                let clause = clauses.len();
                clauses.push((output, inputs.len()));
                for name in inputs {
                    // An unknown dependency never contributes to this count.
                    if let Some(input) = self.names.get_index_of(name) {
                        extra.entry(input).or_default().push(clause);
                    }
                }
            }
        });
        let mut head = 0;
        while head < run.queue.len() {
            let input = run.queue[head];
            head += 1;
            for &Watch { output, .. } in &self.links[input].watches {
                if run.remaining[output] == 0 {
                    run.enqueue(output);
                }
            }
            if !extra.is_empty()
                && let Some(watches) = extra.get(&input)
            {
                for &clause in watches {
                    let (output, remaining) = &mut clauses[clause];
                    *remaining -= 1;
                    if *remaining == 0 {
                        run.enqueue(*output);
                    }
                }
            }
        }
        run.visible
    }

    /// Forward distances for all origins. Scratch space is reused between
    /// searches. Unknown origins and unreachable targets have no entry.
    pub fn distances(&self, milestones: &[K]) -> HashMap<K, HashMap<K, usize>> {
        let ids: Vec<_> = milestones
            .iter()
            .filter_map(|m| self.names.get_index_of(m))
            .collect();
        let mut dist = vec![usize::MAX; self.names.len()];
        let mut queue = Vec::new();
        let mut result = HashMap::with_capacity(ids.len());
        for &origin in &ids {
            dist[origin] = 0;
            queue.push(origin);
            let mut head = 0;
            while head < queue.len() {
                let node = queue[head];
                head += 1;
                for &dep in &self.links[node].needs {
                    if dist[dep] == usize::MAX {
                        dist[dep] = dist[node] + 1;
                        queue.push(dep);
                    }
                }
            }
            let mut row = HashMap::new();
            for &target in &ids {
                if dist[target] != usize::MAX && target != origin {
                    row.insert(self.names[target].clone(), dist[target]);
                }
            }
            result.insert(self.names[origin].clone(), row);
            for node in queue.drain(..) {
                dist[node] = usize::MAX;
            }
        }
        result
    }
}

struct Run<'a, K, F> {
    program: &'a Program<K, F>,
    remaining: Vec<usize>,
    seen: Vec<bool>,
    queue: Vec<usize>,
    visible: Nodes<K>,
}

impl<K: Eq + Hash + Clone, F> Run<'_, K, F> {
    fn enqueue(&mut self, node: usize) {
        if self.seen[node] {
            return;
        }
        self.seen[node] = true;
        self.queue.push(node);
        self.visible.insert(self.program.names[node].clone());
        for watch in &self.program.links[node].watches {
            self.satisfy(watch.gate);
        }
    }

    fn satisfy(&mut self, mut gate: usize) {
        while self.remaining[gate] != 0 {
            self.remaining[gate] -= 1;
            if self.remaining[gate] != 0 || gate < self.program.outputs {
                break;
            }
            // A gate emits at most one event, even if several inputs
            // become true at the same time.
            gate = self.program.parents[gate - self.program.outputs];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Requirement::{All, Any, Node};
    use std::cell::Cell;

    #[test]
    fn repeated_alternatives_propagate_once_and_reuse_their_gates() {
        let item = |name: &str| name.to_owned();
        let a = item("a");
        let b = item("b");
        let c = item("c");
        let d = item("d");
        let calls = Cell::new(0);
        let inputs = [a.clone(), b.clone(), c.clone()];
        let rules = Program::compile(vec![d.clone()], &[], |node| {
            calls.set(calls.get() + 1);
            if node == &d {
                // One alternative has two equal inputs. Another is true
                // as soon as b is present. Neither can stand in for c.
                All(vec![
                    Any(vec![
                        All(vec![Node(a.clone()), Node(a.clone())]),
                        All(vec![All(vec![]), Node(b.clone())]),
                        Any(vec![]),
                    ]),
                    Node(c.clone()),
                ])
            } else {
                All(vec![])
            }
        });
        for mask in 0..8 {
            let result = rules.resolve(
                &Nodes::default(),
                |_: &()| false,
                |emit| {
                    for (i, x) in inputs.iter().enumerate() {
                        if mask & (1 << i) != 0 {
                            emit(x.clone());
                            emit(x.clone());
                        }
                    }
                },
            );
            assert_eq!(result.contains(&d), mask & 4 != 0 && mask & 3 != 0);
        }
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn facts_do_not_bypass_other_prerequisites_or_seed_a_cycle() {
        use Requirement::Fact;
        let rules = Program::compile(vec![0, 1, 2, 3, 4], &[], |k| match *k {
            0 => Any(vec![All(vec![])]),
            1 => All(vec![Fact("permission"), Node(0)]),
            2 => Any(vec![Node(1), Node(3)]),
            3 => Node(2),
            4 => All(vec![Node(3), Node(7)]),
            _ => All(vec![]),
        });
        let visible = |allow, blocked: &[i32], seeds: &[i32]| {
            rules.resolve(
                &blocked.iter().copied().collect(),
                |&p| allow && p == "permission",
                |emit| {
                    for &seed in seeds {
                        emit(seed);
                    }
                },
            )
        };
        assert_eq!(visible(false, &[], &[]).as_slice(), &[0]);
        assert!(visible(true, &[0], &[0]).is_empty());
        assert_eq!(visible(true, &[], &[]).as_slice(), &[0, 1, 2, 3]);
        assert!(visible(false, &[], &[7, 3]).contains(&4));
        assert_eq!(rules.distances(&[0, 4])[&4][&0], 4);
    }
}
