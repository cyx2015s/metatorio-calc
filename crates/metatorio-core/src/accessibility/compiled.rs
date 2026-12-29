//! Compile the declarative requirements once per installed catalog.
//!
//! A leaf plays two roles. It contributes to an All/Any expression as soon
//! as it becomes true. It also schedules an evaluation of the *whole* rule
//! when it reaches the front of the queue, even if a different alternative
//! satisfied that rule. The second traversal preserves the displayed order.
//! Milestone distance counts a whole rule as one hop, regardless of nesting.
use super::{AIndexSet, Accessible, Requirement};
use std::collections::HashMap;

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

#[derive(Default, Debug)]
pub(super) struct Program {
    names: AIndexSet<Accessible>,
    links: Vec<Links>,
    // Gate 0..outputs is the root of each declared rule. Additional
    // gates are nested expressions, each with exactly one parent.
    outputs: usize,
    parents: Vec<usize>,
    remaining: Vec<usize>,
    roots: Vec<usize>,
    // Placement gates alone may be satisfied by relaxing terrain. They
    // still share the parent All with equipment, grades and materials.
    placement: Vec<Watch>,
}

impl Program {
    pub(super) fn compile(
        declared: Vec<Accessible>,
        extra: &[Accessible],
        rule: impl Fn(&Accessible) -> Requirement,
    ) -> Self {
        let mut names: AIndexSet<_> = declared.into_iter().collect();
        let outputs = names.len();
        // Orphaned references can carry a milestone path or a forced
        // input, but must never acquire their own automatic unlock.
        names.extend(extra.iter().cloned());
        let mut program = Self {
            links: (0..names.len()).map(|_| Links::default()).collect(),
            names,
            outputs,
            remaining: vec![0; outputs],
            ..Default::default()
        };
        let mut node = 0;
        while node < program.names.len() {
            let requirement = rule(&program.names[node]);
            if node < outputs {
                if matches!(requirement, Requirement::All(ref list) if list.is_empty()) {
                    program.roots.push(node);
                }
                program.wire(node, node, requirement);
            } else {
                program.dependencies(node, requirement);
            }
            node += 1;
        }
        program
    }

    fn dependency(&mut self, output: usize, name: Accessible) -> usize {
        let (input, new) = self.names.insert_full(name);
        if new {
            self.links.push(Links::default());
        }
        self.links[output].needs.push(input);
        input
    }

    fn dependencies(&mut self, output: usize, rule: Requirement) {
        match rule {
            Requirement::Node(name) => {
                self.dependency(output, name);
            }
            Requirement::Sites(sites) => {
                for site in sites {
                    self.dependency(output, site);
                }
            }
            Requirement::Any(list) | Requirement::All(list) => {
                for child in list {
                    self.dependencies(output, child);
                }
            }
        }
    }

    fn wire(&mut self, output: usize, gate: usize, rule: Requirement) {
        let (needed, children) = match rule {
            Requirement::All(list) => (list.len(), list),
            Requirement::Any(list) => (1, list),
            Requirement::Sites(sites) => {
                self.placement.push(Watch { output, gate });
                (1, sites.into_iter().map(Requirement::Node).collect())
            }
            Requirement::Node(_) => (1, vec![rule]),
        };
        self.remaining[gate] = needed;
        for child in children {
            match child {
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

    pub(super) fn knows(&self, name: &Accessible) -> bool {
        self.names.contains(name)
    }

    pub(super) fn resolve(
        &self,
        blocked: &AIndexSet<Accessible>,
        ignore_surface_conditions: bool,
        seeds: impl FnOnce(&mut dyn FnMut(Accessible)),
    ) -> AIndexSet<Accessible> {
        let mut run = Run {
            program: self,
            remaining: self.remaining.clone(),
            seen: vec![false; self.names.len()],
            queue: Vec::new(),
            visible: AIndexSet::default(),
        };
        for name in blocked {
            if let Some(node) = self.names.get_index_of(name) {
                run.seen[node] = true;
            }
        }
        if ignore_surface_conditions {
            for &Watch { output, gate } in &self.placement {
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
        let mut head = 0;
        while head < run.queue.len() {
            let input = run.queue[head];
            head += 1;
            for &Watch { output, .. } in &self.links[input].watches {
                if run.remaining[output] == 0 {
                    run.enqueue(output);
                }
            }
        }
        run.visible
    }

    /// Forward distances for all origins. Scratch space is reused between
    /// searches and the caller only receives distances between milestones.
    pub(super) fn distances(
        &self,
        milestones: &[Accessible],
    ) -> HashMap<Accessible, HashMap<Accessible, usize>> {
        let ids: Vec<_> = milestones
            .iter()
            .map(|m| self.names.get_index_of(m).unwrap())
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

struct Run<'a> {
    program: &'a Program,
    remaining: Vec<usize>,
    seen: Vec<bool>,
    queue: Vec<usize>,
    visible: AIndexSet<Accessible>,
}

impl Run<'_> {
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
        let item = |name: &str| Accessible::Item(name.into());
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
            let result = rules.resolve(&AIndexSet::default(), false, |emit| {
                for (i, x) in inputs.iter().enumerate() {
                    if mask & (1 << i) != 0 {
                        emit(x.clone());
                        emit(x.clone());
                    }
                }
            });
            assert_eq!(result.contains(&d), mask & 4 != 0 && mask & 3 != 0);
        }
        assert_eq!(calls.get(), 4);
    }
}
