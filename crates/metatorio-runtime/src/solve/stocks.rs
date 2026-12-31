//! The physical compiler owns its compact IDs. Both pricing and readout
//! borrow declarations from that same owner, never a global interner.
use super::{RuntimeError, check_solve_cancelled};
use crate::flow::{FlowKey, FlowView};
pub(crate) use metatorio_core::dimensions::Stock;
use metatorio_core::{
    AIndexMap, DualVar, FlowId, Location, PrototypeWorld,
    dimensions::{Balances, Domain},
};
use metatorio_data::store::PrototypeStore;
use metatorio_production::{BalanceModel, FlowSpec, ProductionSolution, TargetSpec, Trade};
use metatorio_solver::{IndexKey, Sparse};

#[derive(Clone, Copy)]
pub(crate) struct Port<'a> {
    pub location: Option<&'a Location>,
    pub flow: &'a DualVar,
    pub dimensions: &'a metatorio_core::dimensions::Dimensions,
}
impl FlowView for Port<'_> {
    fn location(&self) -> Option<&Location> {
        self.location
    }
    fn dimensions(&self) -> &metatorio_core::dimensions::Dimensions {
        self.dimensions
    }
    fn flow(&self) -> &DualVar {
        self.flow
    }
}

/// Native analysis can borrow the original declarations. The compact
/// matrix and the restricted master both use the expansion's read table.
pub(crate) trait Lookup<K> {
    fn read<'a>(&'a self, key: &'a K) -> Port<'a>;
}
impl<K: FlowView> Lookup<K> for () {
    fn read<'a>(&'a self, k: &'a K) -> Port<'a> {
        Port {
            location: k.location(),
            flow: k.flow(),
            dimensions: k.dimensions(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct StockBook {
    bindings: Balances,
    sites: AIndexMap<Location, Domain>,
    ambient: Domain,
}

impl Lookup<Stock> for StockBook {
    fn read<'a>(&'a self, k: &Stock) -> Port<'a> {
        let balance = self
            .bindings
            .get(*k)
            .expect("stock from another physical model");
        Port {
            location: balance.dimension::<Location>(),
            flow: balance.flow,
            dimensions: balance.dimensions,
        }
    }
}

impl StockBook {
    pub fn new(store: &PrototypeStore) -> Self {
        let mut bindings = Balances::new(PrototypeWorld::new(store));
        let ambient = bindings.domain([]).expect("ambient domain");
        Self {
            bindings,
            ambient,
            sites: Default::default(),
        }
    }
    pub fn world(&self) -> &PrototypeWorld {
        self.bindings.world()
    }
    pub fn bind(&mut self, flow: &DualVar) -> Result<FlowId, RuntimeError> {
        self.bindings.bind(flow).map_err(RuntimeError::InvalidValue)
    }
    pub fn key(&self, id: FlowId) -> &DualVar {
        self.world().flow(id).expect("local flow")
    }

    pub fn expose<K: FlowKey>(&self, k: &Stock) -> K {
        let port = self.read(k);
        K::from_port(&port).expect("same physical scope")
    }
    fn site(&mut self, site: Option<&Location>) -> Result<Domain, RuntimeError> {
        let Some(site) = site else {
            return Ok(self.ambient);
        };
        if let Some(&domain) = self.sites.get(site) {
            return Ok(domain);
        }
        let domain = self
            .bindings
            .site(site)
            .map_err(RuntimeError::InvalidValue)?;
        self.sites.insert(site.clone(), domain);
        Ok(domain)
    }
    pub fn stock(&mut self, key: &impl FlowView) -> Result<Stock, RuntimeError> {
        let domain = if key.dimensions().is_empty() {
            self.site(key.location())?
        } else {
            self.bindings
                .address(key.location(), key.dimensions())
                .map_err(RuntimeError::InvalidValue)?
        };
        self.bindings
            .stock(key.flow(), domain)
            .map_err(RuntimeError::InvalidValue)
    }

    #[cfg(feature = "highs")]
    pub fn local(
        &mut self,
        location: Option<&Location>,
        row: Sparse<DualVar>,
    ) -> Result<Sparse<Stock>, RuntimeError> {
        let domain = self.site(location)?;
        let mut out = Sparse::with_capacity_and_hasher(row.len(), Default::default());
        for (flow, amount) in row {
            let id = self
                .bindings
                .stock(&flow, domain)
                .map_err(RuntimeError::InvalidValue)?;
            out.insert(id, amount);
        }
        Ok(out)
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

    pub(crate) fn publish<K: FlowKey, C: IndexKey>(
        &self,
        solution: ProductionSolution<Stock, C>,
    ) -> ProductionSolution<K, C> {
        use ProductionSolution::*;
        let names = |items: Vec<Stock>| items.into_iter().map(|k| self.expose(&k)).collect();
        let trades = |items: Vec<Trade<Stock>>| {
            items
                .into_iter()
                .map(|t| Trade {
                    resource: self.expose(&t.resource),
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
                sum: sum.into_iter().map(|(k, v)| (self.expose(&k), v)).collect(),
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
}

pub(crate) type Prepared<K> = metatorio_production::PreparedTargets<K, super::ExpandedVarId>;
