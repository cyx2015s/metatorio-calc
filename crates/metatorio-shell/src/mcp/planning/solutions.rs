//! Page the typed rows first. Keep the runtime serializers for both status
//! encodings and for all unpaged diagnostics. A background solve is shared
//! across polls, so never mutate it or clone its entire status.
#[cfg(test)]
mod tests;

use super::{McpError, Page, PageReport};
use metatorio_runtime::{
    Diagnostic, SolveResult, SolveStatus, UniverseSolveResult, UniverseSolveStatus,
};
use serde_json::{Value, json};

impl PageReport {
    /// Both factory and mechanic views can include a recomputation. Record it
    /// last, after the rows of the requested view and any background plan.
    pub(in crate::mcp) fn finish_read(
        mut self,
        mut value: Value,
        solve: Option<SolveResult>,
        revision: u64,
        page: Page,
    ) -> Result<Value, McpError> {
        if let Some(solve) = solve {
            value["solve"] = self.factory_solve(&solve, page, "solve").map_err(|error| {
                McpError::internal_error(format!("solve 序列化失败: {error}"), None)
            })?;
        }
        value["revision"] = revision.into();
        value["page"] = self.value(page);
        Ok(value)
    }

    pub(in crate::mcp) fn factory_solve(
        &mut self,
        result: &SolveResult,
        page: Page,
        path: &str,
    ) -> serde_json::Result<Value> {
        let SolveStatus::Solved {
            cost,
            mechanics,
            flows,
        } = &result.status
        else {
            // Ordinary not-solved lists have always been returned in full.
            return serde_json::to_value(result);
        };
        let (mechanics, mechanic_count) = page.slice(mechanics);
        let (flows, flow_count) = page.slice(flows);
        let mut value = serde_json::to_value(SolveResult {
            revision: result.revision,
            project: result.project,
            factory: result.factory,
            status: SolveStatus::Solved {
                cost: *cost,
                mechanics,
                flows,
            },
            report: result.report.clone(),
        })?;
        self.solution_totals(
            &mut value["status"]["solved"],
            path,
            &[("mechanics", mechanic_count), ("flows", flow_count)],
        );
        Ok(value)
    }

    pub(in crate::mcp) fn universe_solve(
        &mut self,
        mut result: UniverseSolveResult,
        page: Page,
    ) -> Value {
        let totals = match &mut result.status {
            UniverseSolveStatus::Solved {
                mechanics, flows, ..
            } => [
                ("mechanics", page.retain_page(mechanics)),
                ("flows", page.retain_page(flows)),
            ],
            UniverseSolveStatus::NotSolved {
                no_provider,
                no_consumer,
                ..
            } => [
                ("no_provider", page.retain_page(no_provider)),
                ("no_consumer", page.retain_page(no_consumer)),
            ],
        };
        let mut value = json!(result);
        self.solution_totals(&mut value["status"], "solve", &totals);
        value
    }

    pub(in crate::mcp) fn plan_failure(&mut self, error: &Diagnostic, page: Page) -> Value {
        let (no_provider, providers) = page.slice(&error.no_provider);
        let (no_consumer, consumers) = page.slice(&error.no_consumer);
        let (flows, flow_count) = page.slice(&error.flows);
        let mut value = json!(Diagnostic {
            code: error.code.clone(),
            message: error.message.clone(),
            no_provider,
            no_consumer,
            flows,
            located_no_provider: error.located_no_provider.clone(),
            located_no_consumer: error.located_no_consumer.clone(),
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
            self.record_key(fields, key, &format!("{path}.{key}"), total);
        }
    }
}
