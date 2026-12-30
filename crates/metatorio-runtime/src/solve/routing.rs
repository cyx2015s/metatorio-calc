//! Match physical supplies before projecting them to public resource totals.
//! Anonymous fuel emissions and indivisible launch batches both require
//! directed matching: exchanging through a public balance would lose identity.
//! Nothing in this file changes the production LP or teaches it about a game.
use super::{ExpandedVarId, RuntimeError, combustion, rockets};
use crate::flow::FlowKey as Key;
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use metatorio_production::{BalanceModel, ProductionSolution, TargetSpec};
use metatorio_solver::Sparse;

/// Disposal and assignment columns are invisible to machine loads. Recover
/// the public physical surplus from their solution, in its original unit.
#[derive(Debug)]
pub(crate) struct Routing<K> {
    pub(crate) fuel: combustion::Routing<K>,
    pub(super) vent: Vec<(ExpandedVarId, K, f64)>,
    pub(crate) exclusive: Vec<[ExpandedVarId; 2]>,
    private_rockets: bool,
    terminals: u64,
}
impl<K> Default for Routing<K> {
    fn default() -> Self {
        Self {
            fuel: Default::default(),
            vent: vec![],
            exclusive: vec![],
            private_rockets: false,
            terminals: 0,
        }
    }
}

pub(super) enum Exit<K> {
    Closed,
    Discard,
    Target(K),
}

impl<K: Key> Routing<K> {
    pub fn ambiguous(&self) -> bool {
        !self.exclusive.is_empty()
    }

    /// Net export B/unit = z + u - v. Only true exports can discharge z
    /// metered units. With a single resource target its sign is known.
    /// For coupled expressions enforce z*v=0 to prevent exporting a physical
    /// lot and reimporting it under a different identity at the same site.
    pub(super) fn terminal(
        &mut self,
        targets: &mut Vec<TargetSpec<K>>,
        dest: &K,
        unit: f64,
        exact: bool,
        emit: &mut impl FnMut(Sparse<K>) -> ExpandedVarId,
    ) -> Exit<K> {
        let mut mentioned = false;
        let mut exporting = None;
        for t in targets.iter() {
            if let Some(&c) = t.coefficients.get(dest) {
                mentioned = true;
                if c != 0. && t.coefficients.values().filter(|&&v| v != 0.).count() == 1 {
                    exporting = Some(
                        t.constant != 0. && t.constant.is_sign_positive() == c.is_sign_positive(),
                    );
                    break;
                }
            }
        }
        if !mentioned {
            return if exact { Exit::Closed } else { Exit::Discard };
        };
        if exporting == Some(false) {
            return Exit::Closed;
        }
        struct Net;
        struct Export;
        self.terminals += 1;
        let balance = dest.at_site(DualVar::private::<Net>(self.terminals));
        targets.push(TargetSpec {
            constant: 0.,
            coefficients: [(dest.clone(), 1. / unit), (balance.clone(), -1.)]
                .into_iter()
                .collect(),
        });
        emit([(balance.clone(), 1.)].into_iter().collect()); // u
        if exporting.is_some() {
            return Exit::Target(balance);
        }
        let metered = dest.at_site(DualVar::private::<Export>(self.terminals));
        let z = emit(
            [(metered.clone(), -1.), (balance.clone(), 1.)]
                .into_iter()
                .collect(),
        );
        let v = emit([(balance, -1.)].into_iter().collect());
        self.exclusive.push([z, v]);
        Exit::Target(metered)
    }

    pub fn active(&self) -> bool {
        self.private_rockets || self.fuel.active()
    }

    pub fn decode(
        &self,
        result: &mut ProductionSolution<K, ExpandedVarId>,
    ) -> Result<combustion::Receipts, RuntimeError> {
        if self.active() {
            match result {
                ProductionSolution::NotSolved {
                    no_provider,
                    no_consumer,
                    ..
                } => {
                    no_provider.retain(|k| !k.flow().internal());
                    no_consumer.retain(|k| !k.flow().internal());
                }
                ProductionSolution::Solved { prim, sum, .. } => {
                    sum.retain(|k, _| !k.flow().internal());
                    for (id, key, unit) in &self.vent {
                        if let Some(qty) = prim.get(id).filter(|&&v| v != 0.) {
                            *sum.entry(key.clone()).or_default() += unit * qty;
                        }
                    }
                }
            }
        }
        self.fuel.decode(result)
    }
}

/// Both physical scopes assemble and publish the same kinds of transfers,
/// using one sequence of column IDs. Pricing can omit the receipt table.
pub(crate) fn with_conversions<K: Key>(
    store: &PrototypeStore,
    problem: &mut BalanceModel<K, ExpandedVarId>,
    fuel: combustion::Inputs,
    pending: impl IntoIterator<Item = K>,
    mut record: Option<&mut super::conversion::Connections>,
) -> Result<Routing<K>, RuntimeError> {
    if let Some(record) = &mut record {
        record.boundary = crate::boundary::Boundary::capture(problem);
    }
    let mut conversions = (0..).map(ExpandedVarId::Conversion);
    let mut next = || conversions.next().unwrap();
    super::conversion::append(
        problem,
        store,
        record.as_deref_mut().map(|r| &mut r.transfers),
        &mut next,
    );

    let mut routing = Routing::default();
    routing.fuel = fuel.lower(problem, &mut next, &mut routing, record.as_deref_mut())?;
    let mut sites = super::classify_balances(problem, record.as_deref_mut());
    sites.extend(pending);
    routing.private_rockets = if !sites.is_empty() {
        rockets::lower(
            store,
            problem,
            sites,
            &mut routing,
            record.map(|r| &mut r.transfers),
            next,
        )?
    } else {
        problem
            .exact_balance
            .iter()
            .any(|port| rockets::blocked(port.flow()))
    };
    Ok(routing)
}
