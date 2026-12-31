//! Finite columns which cannot be quoted against a single site's prices.
//! Compile the physical choices once, before taking the restricted master.
//! This keeps all conversion witnesses and the scaling of every side row
//! independent of which alternative happens to seed the search.
use super::{ExpandedVarId as Id, Failure, HighsColumnGenMaster, Resource, Stock, limits::Quote};
use crate::ProductionEntry;
use metatorio_data::store::PrototypeStore;
use metatorio_production::{BalanceModel, FlowSpec, column_gen::SideRow};
use metatorio_solver::{AIndexMap, AIndexSet};

type Columns = AIndexMap<Id, (FlowSpec<Stock>, Vec<f64>)>;

#[derive(Default)]
pub(super) struct Alternatives(Columns);

impl Alternatives {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn extract(
        store: &PrototypeStore,
        entries: &[ProductionEntry],
        seed: &mut BalanceModel<Stock, Id>,
        side: &mut [SideRow<Stock, Id>],
    ) -> Result<Self, Failure<Resource>> {
        let catalog = metatorio_core::Processes::active(store);
        if catalog.is_empty() {
            return Ok(Self::default());
        }
        let mut witnessed = AIndexSet::default();
        let mut delayed = AIndexSet::default();
        for (index, entry) in entries.iter().enumerate() {
            if index.is_multiple_of(2048) {
                crate::solve::check_solve_cancelled()?;
            }
            let Some(key) = entry.mechanic.local().and_then(|m| m.process) else {
                continue;
            };
            let mode = key.get(store).map_err(Failure::invalid)?;
            if mode.required_site().is_none() && mode.addressed_ports().is_empty() {
                continue;
            }
            let id = Id::Mechanic(entry.id);
            let Some(spec) = seed.flows.get(&id) else {
                continue;
            };
            if spec.fixed.is_some() {
                continue;
            }
            // Compare *bound*, signed support. The same material sent to
            // two warehouses or received on two axes needs two witnesses.
            // This only defers columns; it never discards one as equivalent.
            let shape: Vec<_> = spec
                .coefficients
                .iter()
                .map(|(&k, &v)| (k, v > 0.))
                .collect();
            if !witnessed.insert(shape) {
                delayed.insert(id);
            }
        }
        if delayed.is_empty() {
            return Ok(Self::default());
        }
        let mut remaining = AIndexMap::default();
        let mut columns = Columns::default();
        for (id, spec) in std::mem::take(&mut seed.flows) {
            if delayed.contains(&id) {
                let rates = side
                    .iter_mut()
                    .map(|row| row.activities.swap_remove(&id).unwrap_or_default())
                    .collect();
                columns.insert(id, (spec, rates));
            } else {
                remaining.insert(id, spec);
            }
        }
        seed.flows = remaining;
        Ok(Self(columns))
    }

    /// Both phases use the exact same coefficients as the complete model.
    /// In particular a remote output budget must enter the reduced cost even
    /// if all local balance prices are zero.
    pub fn admit(
        &mut self,
        master: &mut HighsColumnGenMaster<Stock, Id>,
        quote: &Quote<'_>,
    ) -> Result<bool, Failure<Resource>> {
        let mut winners = Vec::new();
        for (n, (&id, (spec, side))) in self.0.iter().enumerate() {
            if n.is_multiple_of(1024) {
                crate::solve::check_solve_cancelled()?;
            }
            let rc = quote.reduced(spec, side).map_err(Failure::backend)?;
            if super::improves(rc, quote.objective.direct(spec.cost)) {
                winners.push(id);
            }
        }
        let improved = !winners.is_empty();
        for id in winners {
            let (spec, side) = self
                .0
                .swap_remove(&id)
                .expect("one offer per physical column");
            master
                .add_flow_with_side_rows(id, spec.coefficients, spec.cost, &side)
                .map_err(|e| Failure::assembly("追加工作点失败", e))?;
        }
        Ok(improved)
    }
}
