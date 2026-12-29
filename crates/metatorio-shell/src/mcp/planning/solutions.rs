//! Page before serialization. Both factory kinds and background polls
//! share the status, diagnostics and pagination rules. Only copy the
//! requested rows of a snapshot that may be shared by many readers.
#[cfg(test)]
mod tests;

use super::{McpError, Page, PageReport};
use metatorio_runtime::{
    Diagnostic, ScopedSolution, SolveResult, UniverseSolveResult,
    solve::{ProductionStatus, SolveDiagnostics},
};
use serde_json::{Value, json};

impl PageReport {
    /// Both factory and mechanic views can include a recomputation. Record it
    /// last, after the rows of the requested view and any background plan.
    pub(in crate::mcp) fn finish_read(
        mut self,
        mut value: Value,
        solve: Option<ScopedSolution>,
        revision: u64,
        page: Page,
    ) -> Result<Value, McpError> {
        if let Some(solve) = solve {
            value["solve"] = self.scoped_solve(&solve, page, "solve").map_err(|error| {
                McpError::internal_error(format!("solve 序列化失败: {error}"), None)
            })?;
        }
        value["revision"] = revision.into();
        value["page"] = self.value(page);
        Ok(value)
    }

    pub(in crate::mcp) fn scoped_solve(
        &mut self,
        scoped: &ScopedSolution,
        page: Page,
        path: &str,
    ) -> serde_json::Result<Value> {
        match scoped {
            ScopedSolution::Factory(r) => {
                self.solution(&r.status, &r.report, page, path, |status, report| {
                    SolveResult {
                        revision: r.revision,
                        project: r.project,
                        factory: r.factory,
                        status,
                        report,
                    }
                })
            }
            ScopedSolution::Universe(r) => {
                self.solution(&r.status, &r.report, page, path, |status, report| {
                    UniverseSolveResult {
                        revision: r.revision,
                        project: r.project,
                        universe: r.universe,
                        status,
                        report,
                    }
                })
            }
        }
    }

    fn solution<M: Clone, F: Clone, R: serde::Serialize>(
        &mut self,
        status: &ProductionStatus<M, F>,
        report: &SolveDiagnostics,
        page: Page,
        path: &str,
        build: impl FnOnce(ProductionStatus<M, F>, SolveDiagnostics) -> R,
    ) -> serde_json::Result<Value> {
        let (status, totals) = match status {
            ProductionStatus::Solved {
                cost,
                mechanics,
                flows,
            } => {
                let (mechanics, rows) = page.slice(mechanics);
                let (flows, balances) = page.slice(flows);
                (
                    ProductionStatus::Solved {
                        cost: *cost,
                        mechanics,
                        flows,
                    },
                    [("mechanics", rows), ("flows", balances)],
                )
            }
            ProductionStatus::NotSolved {
                reason,
                description,
                no_provider,
                no_consumer,
            } => {
                let (no_provider, sources) = page.slice(no_provider);
                let (no_consumer, sinks) = page.slice(no_consumer);
                (
                    ProductionStatus::NotSolved {
                        reason: *reason,
                        description: description.clone(),
                        no_provider,
                        no_consumer,
                    },
                    [("no_provider", sources), ("no_consumer", sinks)],
                )
            }
        };
        let (transfers, edges) = page.slice(&report.transfers);
        let (supplies, sources) = page.slice(&report.supplies);
        let (disposals, sinks) = page.slice(&report.disposals);
        let (open_inputs, open) = page.slice(&report.open_inputs);
        let (budgets, limits) = page.slice(&report.budgets);
        let report = SolveDiagnostics {
            accessibility_epoch: report.accessibility_epoch,
            context_generation: report.context_generation,
            solver: report.solver,
            columns: report.columns,
            plan: report.plan.clone(),
            // Always keep limitations and approximation notices visible.
            planning_notices: report.planning_notices.clone(),
            conversion_witnesses: report.conversion_witnesses,
            transfers,
            supplies,
            disposals,
            open_inputs,
            budgets,
        };
        let mut value = serde_json::to_value(build(status, report))?;
        self.solution_totals(&mut value["status"], path, &totals);
        self.solution_totals(
            &mut value["report"],
            &format!("{path}.report"),
            &[
                ("transfers", edges),
                ("supplies", sources),
                ("disposals", sinks),
                ("open_inputs", open),
                ("budgets", limits),
            ],
        );
        Ok(value)
    }

    pub(in crate::mcp) fn plan_failure(&mut self, error: &Diagnostic, page: Page) -> Value {
        let (no_provider, providers) = page.slice(&error.no_provider);
        let (no_consumer, consumers) = page.slice(&error.no_consumer);
        let (flows, flow_count) = page.slice(&error.flows);
        let (located_no_provider, located_sources) = page.slice(&error.located_no_provider);
        let (located_no_consumer, located_sinks) = page.slice(&error.located_no_consumer);
        let mut value = json!(Diagnostic {
            reason: error.reason,
            code: error.code.clone(),
            message: error.message.clone(),
            no_provider,
            no_consumer,
            flows,
            located_no_provider,
            located_no_consumer,
        });
        self.solution_totals(
            &mut value,
            "auto_plan.diagnostic",
            &[
                ("no_provider", providers),
                ("no_consumer", consumers),
                ("flows", flow_count),
                ("located_no_provider", located_sources),
                ("located_no_consumer", located_sinks),
            ],
        );
        value
    }

    fn solution_totals(&mut self, status: &mut Value, path: &str, totals: &[(&str, usize)]) {
        let fields = status.as_object_mut().expect("serialized solution fields");
        for &(key, total) in totals {
            // An empty page of a non-empty optional collection must keep
            // the key and its total even when serde skips an empty Vec.
            if total > 0 && !fields.contains_key(key) {
                fields.insert(key.into(), Value::Array(vec![]));
            }
            self.record_key(fields, key, &format!("{path}.{key}"), total);
        }
    }
}
