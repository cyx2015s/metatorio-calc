//! Page before serialization. Both factory kinds and background polls
//! share the status, diagnostics and pagination rules. Only copy the
//! requested rows of a snapshot that may be shared by many readers.
#[cfg(test)]
mod tests;

use super::{McpError, Page, PageReport};
use metatorio_runtime::{Diagnostic, SolveResult, SolveStatus, solve::SolveDiagnostics};
use serde_json::{Value, json};

impl PageReport {
    /// Both factory and mechanic views can include a recomputation. Record it
    /// last, after the rows of the requested view and any background plan.
    pub(in crate::mcp) fn finish_read(
        mut self,
        mut value: Value,
        solve: Option<&SolveResult>,
        revision: u64,
        page: Page,
    ) -> Result<Value, McpError> {
        if let Some(solve) = solve {
            value["solve"] = self.solution(solve, page, "solve").map_err(|error| {
                McpError::internal_error(format!("solve 序列化失败: {error}"), None)
            })?;
        }
        value["revision"] = revision.into();
        value["page"] = self.value(page);
        Ok(value)
    }

    pub(in crate::mcp) fn solution(
        &mut self,
        result: &SolveResult,
        page: Page,
        path: &str,
    ) -> serde_json::Result<Value> {
        let report = &result.report;
        let (status, totals) = match &result.status {
            SolveStatus::Solved {
                cost,
                mechanics,
                flows,
            } => {
                let (mechanics, rows) = page.slice(mechanics);
                let (flows, balances) = page.slice(flows);
                (
                    SolveStatus::Solved {
                        cost: *cost,
                        mechanics,
                        flows,
                    },
                    [("mechanics", rows), ("flows", balances)],
                )
            }
            SolveStatus::NotSolved {
                reason,
                description,
                no_provider,
                no_consumer,
            } => {
                let (no_provider, sources) = page.slice(no_provider);
                let (no_consumer, sinks) = page.slice(no_consumer);
                (
                    SolveStatus::NotSolved {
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
        let (boundary, ports) = page.slice(&report.boundary);
        let (budgets, limits) = page.slice(&report.budgets);
        let report = SolveDiagnostics {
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
            boundary,
            budgets,
        };
        let mut value = serde_json::to_value(SolveResult {
            revision: result.revision,
            project: result.project,
            scope: result.scope,
            status,
            report,
        })?;
        self.solution_totals(&mut value["status"], path, &totals);
        self.solution_totals(
            &mut value["report"],
            &format!("{path}.report"),
            &[
                ("transfers", edges),
                ("supplies", sources),
                ("disposals", sinks),
                ("boundary", ports),
                ("budgets", limits),
            ],
        );
        Ok(value)
    }

    pub(in crate::mcp) fn plan_failure(&mut self, error: &Diagnostic, page: Page) -> Value {
        let (no_provider, providers) = page.slice(&error.no_provider);
        let (no_consumer, consumers) = page.slice(&error.no_consumer);
        let (flows, flow_count) = page.slice(&error.flows);
        let mut value = json!(Diagnostic {
            reason: error.reason,
            code: error.code.clone(),
            message: error.message.clone(),
            no_provider,
            no_consumer,
            flows,
        });
        self.solution_totals(
            &mut value,
            "auto_plan.diagnostic",
            &[
                ("no_provider", providers),
                ("no_consumer", consumers),
                ("flows", flow_count),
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
