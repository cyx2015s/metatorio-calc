//! Only hand-written unit fixtures may reconstruct an incomplete witness.
use super::*;
use metatorio_core::GameState;
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{SolveResult, SolveSnapshot, SolveStatus, boundary::FactoryBoundary};
use std::collections::HashMap;

impl<'a> ProductionDemand<'a> {
    pub(crate) fn from_snapshot(
        snapshot: &'a SolveSnapshot,
        result: &'a SolveResult,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        Self::from_solution(
            snapshot
                .delivery(result, game)
                .map_err(ExtractError::TargetBalance)?,
            registry,
        )
    }

    #[cfg(feature = "highs")]
    pub(crate) fn from_result(
        factory: &'a FactoryFrame,
        result: &'a SolveResult,
        store: &'a PrototypeStore,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        Self::from_solution(
            factory
                .delivery(result, store, game)
                .map_err(ExtractError::TargetBalance)?,
            registry,
        )
    }

    pub(crate) fn extract(
        frame: &'a FactoryFrame,
        status: &'a SolveStatus,
        store: &'a PrototypeStore,
        registry: &'a FluidPortRegistry,
        game: &'a GameState,
    ) -> Result<Self, ExtractError> {
        metatorio_runtime::validate::check_profile_factory(store, frame)
            .map_err(|error| ExtractError::Mechanic(error.to_string()))?;
        let SolveStatus::Solved { flows, .. } = status else {
            return Err(ExtractError::NotSolved(format!("{status:?}")));
        };
        let factory = frame
            .physical_inputs(status, store, game)
            .map_err(ExtractError::Fuel)?;
        Self::read(
            Solution {
                label: "Unnamed factory",
                store,
                game,
                factory,
                balances: flows,
                settlement: Settlement::default(),
                transfers: &[],
            },
            registry,
            Some(frame),
        )
    }
}

pub(super) fn incomplete(
    factory: &FactoryFrame,
    flows: &[FlowBalance],
    rows: &[ProductionRow<'_>],
) -> Result<Settlement, ExtractError> {
    // A hand-written witness may omit the physical balance of an expression
    // member. Never substitute a port for a missing trade on real solves.
    let mut net = HashMap::<&DualVar, CompensatedSum>::new();
    if !factory.target_expressions.is_empty() {
        for row in rows.iter().filter(|row| !row.allocated()) {
            for (flow, rate) in row.ports() {
                net.entry(flow).or_default().add(rate);
            }
        }
    }
    Ok(
        FactoryBoundary::from_status(factory, flows, |flow| net.get(flow).map(|s| s.value()))
            .map_err(ExtractError::TargetBalance)?
            .into_settlement(),
    )
}
