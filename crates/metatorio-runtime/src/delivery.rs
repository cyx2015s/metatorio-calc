//! Editor identity guards for frozen physical deliveries.
use crate::{FactorySnapshot, ScopedSolution};
use metatorio_factorio_engine::{SolveResult, delivery::replay};
use metatorio_factorio_output::{Settlement, Solution};
#[cfg(test)]
mod tests;

impl FactorySnapshot {
    // A calculation has already resolved the profile, activity bindings
    // and budgets. Only recheck identity, then replay the measured ports.
    fn check_delivery(&self, result: &ScopedSolution) -> Result<(), String> {
        if result.project != self.project
            || result.report.context_generation != Some(self.context_generation)
            || !result.belongs_to(self.version())
        {
            return Err("求解结果与工厂快照的工作区、项目、版本或数据目录不符。".into());
        }
        Ok(())
    }
    /// Read a cached result with the production rules captured by this snapshot.
    pub fn delivery<'a>(&'a self, result: &'a ScopedSolution) -> Result<Solution<'a>, String> {
        self.check_delivery(result)?;
        replay(&self.factory_inputs(), self.name(), result)
    }

    /// Check a detached result against the current physical rows and
    /// boundary receipts. This cannot certify edits, budgets or provenance,
    /// and never grants a provider a live activity binding.
    pub fn settlement(&self, result: &SolveResult) -> Result<Settlement, String> {
        Ok(replay(&self.factory_inputs(), self.name(), result)?.settlement)
    }
}
