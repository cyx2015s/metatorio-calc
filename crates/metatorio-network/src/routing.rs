//! The LP reports a rate at each port, not a producer/consumer pairing.
//! Estimate one such pairing by proportional mixing. Do not mix distinct
//! grades before the actual transfer that makes them interchangeable.
use crate::{FlowEdge, Graph, Node, Role};
use metatorio_sparse::{AIndexMap, CompensatedSum};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt::Debug,
    hash::Hash,
    sync::Arc,
};

#[derive(Default)]
struct Port {
    // Node IDs refer to physical or boundary nodes. A producer can reach
    // this port along more than one path of directed transfers.
    supply: BTreeMap<usize, f64>,
    demand: Vec<(usize, f64)>,
    // Transfers refer to other ports and don't imply physical equipment.
    transfers: Vec<(usize, f64)>,
    incoming: usize,
    surplus: Option<f64>,
}

/// Build a graph of inter-activity shipments from a solved sparse matrix.
/// The caller declares boundary receipts, including unused surplus. Local
/// returns are netted **only within a row and a single material**; gross
/// ports and startup inventory still belong to the physical plan.
pub struct Routing<A, M> {
    nodes: Vec<Node<A>>,
    ports: AIndexMap<M, Port>,
    // One scratch row, reused across all activities and boundary receipts.
    terms: AIndexMap<M, CompensatedSum>,
}

impl<A, M> Default for Routing<A, M> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            ports: AIndexMap::default(),
            terms: AIndexMap::default(),
        }
    }
}

impl<A, M: Debug + Eq + Hash + Clone> Routing<A, M> {
    /// Each coefficient is signed per unit of work. Aggregate before
    /// multiplying by the solved work rate, as for the original column.
    /// The installed-unit equivalent used to score splits can differ from
    /// this rate. A boundary receipt may use zero units.
    pub fn node(
        &mut self,
        data: A,
        role: Role,
        units: f64,
        work: f64,
        coefficients: impl IntoIterator<Item = (M, f64)>,
    ) -> Result<usize, String> {
        let id = self.nodes.len();
        if !units.is_finite() || units < 0. || !work.is_finite() || work <= 0. {
            return Err(format!("网络节点 {id} 的负荷或工作速率无效"));
        }
        self.terms.clear();
        for (key, coefficient) in coefficients {
            self.terms.entry(key).or_default().add(coefficient);
        }
        let mut distinct_outputs = 0;
        for (key, sum) in &self.terms {
            let coefficient = sum.value();
            let rate = coefficient * work;
            if !rate.is_finite() || (coefficient != 0. && rate == 0.) {
                return Err(format!("网络节点 {id} 的 {key:?} 物流量超出可表示范围"));
            }
            if rate > 0. {
                if role == Role::Demand {
                    return Err(format!("需求节点 {id} 不能提供 {key:?}"));
                }
                distinct_outputs += 1;
            }
        }
        for (key, sum) in self.terms.drain(..) {
            let rate = sum.value() * work;
            if rate > 0. {
                self.ports.entry(key).or_default().supply.insert(id, rate);
            } else if rate < 0. {
                self.ports.entry(key).or_default().demand.push((id, -rate));
            }
        }
        self.nodes.push(Node {
            data,
            role,
            units,
            distinct_outputs,
        });
        Ok(id)
    }

    /// A one-to-one quantity transfer, e.g. a point temperature into an
    /// accepted range. Reactions with yield or cycles must use real nodes.
    pub fn transfer(&mut self, from: M, to: M, amount: f64) -> Result<(), String> {
        if !amount.is_finite() || amount <= 0. || from == to {
            return Err(format!("物料转换 {from:?} → {to:?} 的方向或流量无效"));
        }
        self.ports.entry(to.clone()).or_default().incoming += 1;
        let to = self.ports.get_index_of(&to).unwrap();
        self.ports
            .entry(from)
            .or_default()
            .transfers
            .push((to, amount));
        Ok(())
    }

    /// Settled excess is not an order, a disposal or a shipment.
    pub fn surplus(&mut self, key: M, amount: f64) -> Result<(), String> {
        if !amount.is_finite() || amount < 0. {
            return Err(format!("{key:?} 的剩余量无效"));
        }
        let port = self.ports.entry(key.clone()).or_default();
        if port.surplus.is_some() {
            return Err(format!("{key:?} 的剩余量重复"));
        }
        port.surplus = Some(amount);
        Ok(())
    }

    pub fn has_source(&self, key: &M) -> bool {
        self.ports
            .get(key)
            .is_some_and(|port| !port.supply.is_empty() || port.incoming != 0)
    }

    /// Check the solved receipts and assign each demand to producers.
    /// The caller maps positive rates to a comparable transport weight.
    pub fn finish(self, weight: impl Fn(&M, f64) -> f64) -> Result<Graph<A, M>, String> {
        let Self {
            nodes, mut ports, ..
        } = self;
        let mut edges = Vec::new();
        // Transfer order is independent of enumeration in the LP.
        let mut queue = ports
            .values()
            .enumerate()
            .filter_map(|(i, p)| (p.incoming == 0).then_some(i))
            .collect::<VecDeque<_>>();
        let mut left = ports.len();
        while let Some(i) = queue.pop_front() {
            metatorio_tasks::check_cancelled().map_err(|e| e.to_string())?;
            left -= 1;
            let (key, port) = ports.get_index_mut(i).unwrap();
            let port = std::mem::take(port);
            let total = port
                .supply
                .values()
                .copied()
                .sum::<CompensatedSum>()
                .value();
            let outgoing = port
                .demand
                .iter()
                .chain(&port.transfers)
                .map(|&(_, amount)| amount)
                .chain(port.surplus)
                .sum::<CompensatedSum>()
                .value();
            // A missing source cannot be repaired by increasing the other
            // suppliers. Equally, missing demand is not evidence of surplus.
            // Keep the relative check for very small solved shipments.
            if !total.is_finite() || !outgoing.is_finite() || outgoing - total > 2e-7 * outgoing {
                return Err(format!("求解结果缺少 {key:?} 的有效来源"));
            }
            if total - outgoing > 2e-7 * total {
                return Err(format!("求解结果缺少 {key:?} 的有效去向或剩余量"));
            }
            let allocate = |supply: f64, demand: f64| {
                // Stay within both sides' capacities even across a tiny
                // LP residual. Form the better scaled ratio first.
                supply.min(demand) * (supply.max(demand) / total.max(outgoing))
            };
            let material = Arc::new(key.clone());
            for (to, demand) in port.demand {
                for (&from, &supply) in &port.supply {
                    if from == to {
                        continue;
                    }
                    let rate = allocate(supply, demand);
                    let logistics_weight = weight(key, rate);
                    if !rate.is_finite()
                        || rate <= 0.
                        || !logistics_weight.is_finite()
                        || logistics_weight <= 0.
                    {
                        return Err(format!("{key:?} 物流量或权重超出可表示范围"));
                    }
                    edges.push(FlowEdge {
                        from,
                        to,
                        material: material.clone(),
                        rate,
                        logistics_weight,
                    });
                }
            }
            for (to, amount) in port.transfers {
                let next = &mut ports[to];
                for (&from, &supply) in &port.supply {
                    let share = allocate(supply, amount);
                    if share <= 0. || !share.is_finite() {
                        return Err("求解结果的物料转换份额超出可表示范围".into());
                    }
                    *next.supply.entry(from).or_default() += share;
                }
                next.incoming -= 1;
                if next.incoming == 0 {
                    queue.push_back(to);
                }
            }
        }
        if left != 0 {
            return Err("求解结果中的物料转换形成循环".into());
        }
        Ok(Graph { nodes, edges })
    }
}
