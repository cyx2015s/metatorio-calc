//! Bind a complete solve to its own World before sharing it with providers.
//! Settlement can also be checked offline. Binding live entities cannot.
use crate::{SolveResult, SolveSnapshot, SolveStatus};
use metatorio_core::GameState;
use metatorio_factorio_output::{Activities, Solution};

impl SolveSnapshot {
    /// Read a cached result with the production rules captured by this snapshot.
    pub fn delivery<'a>(&'a self, result: &'a SolveResult) -> Result<Solution<'a>, String> {
        self.bind_solution(result, self.game_state())
    }

    /// A fresh computation can move its exact game state directly into
    /// the handoff. Callers outside the runtime cannot substitute another.
    pub(crate) fn bind_solution<'a>(
        &'a self,
        result: &'a SolveResult,
        game: GameState,
    ) -> Result<Solution<'a>, String> {
        if result.project != self.project
            || result.revision != self.revision
            || result.report.context_generation != Some(self.context_generation)
            || result.report.source != Some(self.version())
        {
            return Err("求解结果与工厂快照的工作区、项目、版本或数据目录不符。".into());
        }
        let SolveStatus::Solved { mechanics, .. } = &result.status else {
            return Err("工厂未求解成功。".into());
        };
        let frame = self.frame();
        crate::validate::check_profile_factory(&self.store, frame).map_err(|e| e.to_string())?;
        let settlement = frame.settlement(result, &self.store)?;
        let enabled = frame.enabled_by_id().map_err(|e| e.to_string())?;
        Ok(Solution {
            factory: frame.id,
            label: self.name(),
            environment: &frame.environment,
            store: &self.store,
            game,
            activities: Activities::bind(enabled, mechanics, &self.store)?,
            transfers: &result.report.transfers,
            settlement,
        })
    }
}
