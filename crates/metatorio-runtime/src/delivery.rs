//! Join a committed solve to its immutable Factorio inputs. Domain consumers
//! need no workspace handle, LP columns, budget AST or serialization DTOs.
use crate::{
    FactoryFrame, SolveResult, SolveSnapshot, SolveStatus,
    analysis::{Indicator, Measure, SolvedLoads},
    boundary::FactoryBoundary,
};
use metatorio_core::{Context, DualVar, GameState};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_output::{Activities, Factory, Solution};

impl SolveSnapshot {
    /// Use the environment returned by this snapshot's solve_with_environment.
    /// Validate the same document and catalogue generation *before* a layout
    /// or network plugin can inspect the sparsely populated activity table.
    pub fn delivery<'a>(
        &'a self,
        result: &'a SolveResult,
        game: &'a GameState,
    ) -> Result<Solution<'a>, String> {
        if result.project != self.project
            || result.revision != self.revision
            || result.report.context_generation != Some(self.context_generation)
            || result.report.accessibility_epoch != self.accessibility_epoch
        {
            return Err("求解结果与工厂快照的项目、版本或数据目录不符。".into());
        }
        let mut delivery = self.frame().delivery(result, &self.store, game)?;
        delivery.label = self.name();
        Ok(delivery)
    }
}

impl FactoryFrame {
    /// Detached calculations have no workspace identity. They must still
    /// provide the complete conversion and trade witnesses of the answer.
    pub fn delivery<'a>(
        &'a self,
        result: &'a SolveResult,
        store: &'a PrototypeStore,
        game: &'a GameState,
    ) -> Result<Solution<'a>, String> {
        let SolveStatus::Solved { flows, .. } = &result.status else {
            return Err("工厂未求解成功。".into());
        };
        crate::validate::check_profile_factory(store, self).map_err(|e| e.to_string())?;
        let settlement = FactoryBoundary::from_result(self, result, store)?.into_settlement();
        let factory = self.physical_inputs(&result.status, store, game)?;
        Ok(Solution {
            label: "Unnamed factory",
            store,
            game,
            factory,
            balances: flows,
            transfers: &result.report.transfers,
            settlement,
        })
    }

    /// Bind all source identities and machine duties without inventing
    /// missing rows or treating an idle provider as available free supply.
    pub fn physical_inputs<'a>(
        &'a self,
        status: &'a SolveStatus,
        store: &'a PrototypeStore,
        game: &'a GameState,
    ) -> Result<Factory<'a>, String> {
        let SolveStatus::Solved {
            mechanics, flows, ..
        } = status
        else {
            return Err("工厂未求解成功。".into());
        };
        let enabled = self.enabled_by_id().map_err(|e| e.to_string())?;
        let activities = Activities::bind(enabled, mechanics)?;
        let loads = SolvedLoads::new(self, activities.clone(), flows, Context::new(store, game));
        let targets = self
            .targets
            .iter()
            .map(|t| &t.flow)
            .chain(
                self.target_expressions
                    .iter()
                    .flat_map(|e| e.active_terms())
                    .map(|t| &t.flow),
            )
            .collect();
        Ok(Factory {
            id: self.id,
            environment: &self.environment,
            activities,
            strict_source: self.strict_source,
            strict_sink: self.strict_sink,
            grid_matters: grid_matters(self),
            targets,
            sources: self
                .external_inputs
                .iter()
                .map(|i| (&i.flow, i.penalty))
                .collect(),
            loads: Box::new(loads),
        })
    }
}

fn grid_matters(f: &FactoryFrame) -> bool {
    let electricity = |flow: &DualVar| *flow == DualVar::Electricity;
    (f.strict_source && !f.external_inputs.iter().any(|e| electricity(&e.flow)))
        || f.targets.iter().any(|t| electricity(&t.flow))
        || f.target_expressions
            .iter()
            .flat_map(|e| e.active_terms())
            .any(|t| electricity(&t.flow))
        || f.budgets.iter().any(|b| match &b.metric {
            Indicator::Power | Indicator::Cost | Indicator::ExternalCost => true,
            Indicator::Supply(source) => electricity(&source.flow),
            Indicator::Linear(def) => def.terms.iter().any(|t| match &t.measure {
                Measure::NetInput(x) | Measure::NetOutput(x) | Measure::Supply(x) => electricity(x),
                _ => false,
            }),
            _ => false,
        })
}
