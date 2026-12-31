//! Physical balances span all sites in one branch of the prototype catalog.
//! Only observed roles and states acquire an entity. Stock keeps a shared
//! declaration for reports and metric queries, never for identity.
use super::{RuntimeError, check_solve_cancelled};
use crate::flow::{FlowKey, FlowView};
use metatorio_core::SiteId;
use metatorio_core::{AIndexMap, DualVar, FlowId, Location, PrototypeWorld};
use metatorio_data::store::PrototypeStore;
use metatorio_production::{BalanceModel, FlowSpec, ProductionSolution, TargetSpec, Trade};
use metatorio_solver::{IndexKey, Sparse};
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

#[derive(Debug)]
struct Bound<I, T> {
    id: I,
    source: T,
}

#[derive(Debug, Clone)]
pub(crate) struct Stock {
    port: Arc<Bound<FlowId, DualVar>>,
    site: Option<Arc<Bound<SiteId, Location>>>,
}

impl Stock {
    fn id(&self) -> (FlowId, Option<SiteId>) {
        (self.port.id, self.site.as_ref().map(|s| s.id))
    }
    pub(crate) fn expose<K: FlowKey>(&self) -> K {
        K::from_site(self.location(), self.flow()).expect("same physical scope")
    }
}
impl PartialEq for Stock {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}
impl Eq for Stock {}
impl Hash for Stock {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id().hash(state)
    }
}
impl FlowView for Stock {
    fn flow(&self) -> &DualVar {
        &self.port.source
    }
    fn location(&self) -> Option<&Location> {
        self.site.as_ref().map(|s| &s.source)
    }
}

#[derive(Debug)]
pub(crate) struct StockBook {
    world: PrototypeWorld,
    ports: AIndexMap<DualVar, Arc<Bound<FlowId, DualVar>>>,
    sites: AIndexMap<Location, Arc<Bound<SiteId, Location>>>,
}

impl StockBook {
    pub fn new(store: &PrototypeStore) -> Self {
        Self {
            world: PrototypeWorld::new(store),
            ports: Default::default(),
            sites: Default::default(),
        }
    }
    pub fn world(&self) -> &PrototypeWorld {
        &self.world
    }
    fn port(&mut self, flow: &DualVar) -> Result<&Arc<Bound<FlowId, DualVar>>, RuntimeError> {
        if let Some(i) = self.ports.get_index_of(flow) {
            return Ok(&self.ports[i]);
        }
        let id = self.world.bind(flow).map_err(RuntimeError::InvalidValue)?;
        Ok(self.ports.entry(flow.clone()).or_insert_with_key(|key| {
            Arc::new(Bound {
                id,
                source: key.clone(),
            })
        }))
    }
    pub fn bind(&mut self, flow: &DualVar) -> Result<FlowId, RuntimeError> {
        Ok(self.port(flow)?.id)
    }
    pub fn key(&self, id: FlowId) -> &DualVar {
        self.world.flow(id).expect("local flow")
    }

    pub fn stock(&mut self, key: &impl FlowKey) -> Result<Stock, RuntimeError> {
        let port = self.port(key.flow())?.clone();
        let site = key
            .location()
            .map(|loc| {
                if let Some(site) = self.sites.get(loc) {
                    return Ok::<_, RuntimeError>(site.clone());
                }
                let id = self
                    .world
                    .bind_site(loc)
                    .map_err(RuntimeError::InvalidValue)?;
                let site = Arc::new(Bound {
                    id,
                    source: loc.clone(),
                });
                self.sites.insert(loc.clone(), site.clone());
                Ok(site)
            })
            .transpose()?;
        Ok(Stock { port, site })
    }

    pub fn terms<K: FlowKey>(&mut self, row: Sparse<K>) -> Result<Sparse<Stock>, RuntimeError> {
        let mut out = Sparse::with_capacity_and_hasher(row.len(), Default::default());
        for (port, value) in row {
            out.insert(self.stock(&port)?, value);
        }
        Ok(out)
    }

    pub fn freeze<K: FlowKey, C: IndexKey>(
        &mut self,
        model: BalanceModel<K, C>,
    ) -> Result<BalanceModel<Stock, C>, RuntimeError> {
        let BalanceModel {
            target,
            flows,
            sources,
            sinks,
            unconstrained,
            exact_balance,
            strict_source,
            strict_sink,
            solver,
        } = model;
        let mut columns = AIndexMap::with_capacity_and_hasher(flows.len(), Default::default());
        for (index, (id, spec)) in flows.into_iter().enumerate() {
            if index.is_multiple_of(4096) {
                check_solve_cancelled()?;
            }
            columns.insert(
                id,
                FlowSpec {
                    coefficients: self.terms(spec.coefficients)?,
                    fixed: spec.fixed,
                    cost: spec.cost,
                },
            );
        }
        Ok(BalanceModel {
            target: target
                .into_iter()
                .map(|t| {
                    Ok(TargetSpec {
                        constant: t.constant,
                        coefficients: self.terms(t.coefficients)?,
                    })
                })
                .collect::<Result<_, RuntimeError>>()?,
            flows: columns,
            sources: self.terms(sources)?,
            sinks: self.terms(sinks)?,
            unconstrained: unconstrained
                .iter()
                .map(|k| self.stock(k))
                .collect::<Result<_, _>>()?,
            exact_balance: exact_balance
                .iter()
                .map(|k| self.stock(k))
                .collect::<Result<_, _>>()?,
            strict_source,
            strict_sink,
            solver,
        })
    }
}

pub(crate) fn publish<K: FlowKey, C: IndexKey>(
    solution: ProductionSolution<Stock, C>,
) -> ProductionSolution<K, C> {
    use ProductionSolution::*;
    let names = |items: Vec<Stock>| items.into_iter().map(|k| k.expose()).collect();
    let trades = |items: Vec<Trade<Stock>>| {
        items
            .into_iter()
            .map(|t| Trade {
                resource: t.resource.expose(),
                amount: t.amount,
                cost: t.cost,
            })
            .collect()
    };
    match solution {
        Solved {
            prim,
            sum,
            purchases,
            disposals,
            open_inputs,
            cost,
            report,
        } => Solved {
            prim,
            sum: sum.into_iter().map(|(k, v)| (k.expose(), v)).collect(),
            purchases: trades(purchases),
            disposals: trades(disposals),
            open_inputs: names(open_inputs),
            cost,
            report,
        },
        NotSolved {
            reason,
            no_provider,
            no_consumer,
            description,
        } => NotSolved {
            reason,
            description,
            no_provider: names(no_provider),
            no_consumer: names(no_consumer),
        },
    }
}

pub(crate) type Prepared = metatorio_production::PreparedTargets<Stock, super::ExpandedVarId>;
