//! Analyse one solved production plan. A graph uses local node indices;
//! its payload and receiving material identity remain the caller's types.
//! A game can submit measured edges directly or mix solved net flows at
//! each resource with [Routing]. Partitioning never invokes a solver.
use std::sync::Arc;

mod partition;
mod routing;
pub use partition::{
    Attribution, NodePlacement, PartitionResult, SplitCostConfig, fafp_ns_partition,
    louvain_baseline,
};
pub use routing::Routing;

/// Only declared demand can seed a production area. Both ends of a trade,
/// a disposal or a fixed external installation may be outside the regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Activity,
    Boundary,
    Demand,
}

#[derive(Clone, Debug)]
pub struct Node<A> {
    /// E.g. a stable activity ID, a source or an order. Never a join on a label.
    pub data: A,
    pub role: Role,
    /// Solved units subject to rounding if this activity is split. Zero
    /// lets a passive activity relay shipments without seeding equipment.
    pub units: f64,
    /// Number of different outputs before dispatching to consumers.
    pub distinct_outputs: usize,
}

#[derive(Clone, Debug)]
pub struct FlowEdge<M> {
    pub from: usize,
    pub to: usize,
    /// The receiving port's identity after all directed conversions.
    /// Many proportional estimates may share a single key.
    pub material: Arc<M>,
    pub rate: f64,
    /// A common additive unit chosen by the application, e.g. pieces/s.
    pub logistics_weight: f64,
}

#[derive(Clone, Debug)]
pub struct Graph<A, M> {
    pub nodes: Vec<Node<A>>,
    pub edges: Vec<FlowEdge<M>>,
}

impl<A, M> Graph<A, M> {
    // Check endpoints and scales for directly supplied graphs too.
    fn check(&self) -> Result<(), String> {
        for (i, node) in self.nodes.iter().enumerate() {
            if !node.units.is_finite() || node.units < 0. {
                return Err(format!("网络节点 {i} 负荷无效"));
            }
        }
        let mut weight = 0.;
        for (i, e) in self.edges.iter().enumerate() {
            if e.from >= self.nodes.len()
                || e.to >= self.nodes.len()
                || e.from == e.to
                || self.nodes[e.from].role == Role::Demand
                || !e.rate.is_finite()
                || e.rate <= 0.
                || !e.logistics_weight.is_finite()
                || e.logistics_weight <= 0.
            {
                return Err(format!("物流边 {i} 端点、数量或权重无效"));
            }
            weight += e.logistics_weight;
        }
        if !weight.is_finite() {
            return Err("物流权重总和超出可表示范围".into());
        }
        Ok(())
    }

    // Iterative Tarjan. A long production chain must not consume the
    // host worker's call stack. External boundaries never join a cycle.
    // Components are emitted downstream first, including isolated nodes.
    fn tarjan_sccs(&self) -> Vec<Vec<usize>> {
        let n = self.nodes.len();
        let mut adj = vec![Vec::new(); n];
        for e in &self.edges {
            if self.nodes[e.from].role == Role::Activity && self.nodes[e.to].role == Role::Activity
            {
                adj[e.from].push(e.to);
            }
        }
        let mut next = 0usize;
        let mut index = vec![usize::MAX; n];
        let mut low = vec![0; n];
        let mut pending = vec![false; n];
        let mut stack = Vec::new();
        let mut frames = Vec::new();
        let mut sccs = Vec::new();
        for start in 0..n {
            if self.nodes[start].role != Role::Activity || index[start] != usize::MAX {
                continue;
            }
            frames.push((start, 0usize));
            while let Some(&mut (u, ref mut cursor)) = frames.last_mut() {
                if index[u] == usize::MAX {
                    index[u] = next;
                    low[u] = next;
                    next += 1;
                    pending[u] = true;
                    stack.push(u);
                }
                if let Some(&v) = adj[u].get(*cursor) {
                    *cursor += 1;
                    if index[v] == usize::MAX {
                        frames.push((v, 0));
                    } else if pending[v] {
                        low[u] = low[u].min(index[v]);
                    }
                    continue;
                }
                frames.pop();
                if let Some(&(parent, _)) = frames.last() {
                    low[parent] = low[parent].min(low[u]);
                }
                if low[u] == index[u] {
                    let mut component = Vec::new();
                    while let Some(v) = stack.pop() {
                        pending[v] = false;
                        component.push(v);
                        if v == u {
                            break;
                        }
                    }
                    sccs.push(component);
                }
            }
        }
        sccs
    }
}
