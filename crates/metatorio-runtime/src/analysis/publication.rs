//! Bind an applicable frontier to the run which computed it.
//! Serialized reports and plugin observations never supply rows or limits.
use super::*;
use metatorio_factorio_project::{BudgetEdit, DispatchResult};

/// 一次分析的不可变输入和结果。宿主保管本对象，只把报告副本交给外部。
/// 折点的约束、候选及目标由本次运行决定。
///
/// ```compile_fail
/// use metatorio_runtime::analysis::AnalysisRun;
/// fn replace(run: &mut AnalysisRun) {
///     run.report().revision = 0;
/// }
/// ```
pub struct AnalysisRun {
    source: FactorySnapshot,
    candidates: bool,
    query: AnalysisQuery,
    report: AnalysisReport,
}

impl FactorySnapshot {
    /// 需要应用结果时，保留运行对象。只读分析也可以直接调用 FactorySnapshot::analyze。
    pub fn analyze_run(
        self,
        candidates: bool,
        query: AnalysisQuery,
        progress: impl FnMut(usize, usize),
    ) -> Result<AnalysisRun, RuntimeError> {
        let report = self.analyze(candidates, &query, progress)?;
        Ok(AnalysisRun {
            source: self,
            candidates,
            query,
            report,
        })
    }
}

impl AnalysisReport {
    /// Live runs and standalone reports publish all observations together.
    pub(super) fn annotate_frontier(
        &mut self,
        inspect: impl FnMut(&PlanPoint) -> Result<Vec<PlanInspection>, String>,
    ) -> Result<(), String> {
        let AnalysisResult::Frontier(frontier) = &mut self.result else {
            return Ok(());
        };
        let observations = frontier
            .points
            .iter()
            .map(inspect)
            .collect::<Result<Vec<_>, _>>()?;
        // The last inspector may finish after the host requested cancellation.
        // Once replacement starts, no error can expose a partially updated report.
        metatorio_tasks::check_cancelled()?;
        for (point, annotations) in frontier.points.iter_mut().zip(observations) {
            point.inspections = annotations;
        }
        Ok(())
    }
}

impl AnalysisRun {
    pub fn report(&self) -> &AnalysisReport {
        &self.report
    }

    pub fn into_report(self) -> AnalysisReport {
        self.report
    }

    /// 先在运行时锁内取得当前代次，再在锁外核对插件字段。
    pub fn report_check<'a>(&'a self, runtime: &Runtime) -> impl FnOnce() -> bool + use<'a> {
        self.source.report_check(
            runtime,
            matches!(self.report.result, AnalysisResult::Frontier(_)),
        )
    }

    /// 插件只能为本次分析附加观察结果。所有折点均成功时才替换注解。
    pub fn inspect_points(
        &mut self,
        mut inspect: impl FnMut(
            &FactorySnapshot,
            bool,
            &PlanPoint,
        ) -> Result<Vec<PlanInspection>, String>,
    ) -> Result<(), String> {
        self.report
            .annotate_frontier(|point| inspect(&self.source, self.candidates, point))
    }

    pub fn apply(
        &self,
        runtime: &mut Runtime,
        index: usize,
    ) -> Result<DispatchResult, RuntimeError> {
        self.prepare_point(index, None)?(runtime)
    }

    /// 从只读结果借用所选折点的机制，只复制将要调整的预算。
    /// 返回的操作在同一临界区内核对输入代次、编辑基线并提交。
    pub fn prepare_point(
        &self,
        index: usize,
        expected: Option<Vec<Budget>>,
    ) -> Result<
        impl FnOnce(&mut Runtime) -> Result<DispatchResult, RuntimeError> + use<'_>,
        RuntimeError,
    > {
        let (AnalysisQuery::Frontier { x, y, budgets, .. }, AnalysisResult::Frontier(frontier)) =
            (&self.query, &self.report.result)
        else {
            return Err(RuntimeError::InvalidOperation("只有前沿方案可以应用"));
        };
        let point = frontier
            .points
            .get(index)
            .ok_or(RuntimeError::InvalidOperation("没有这个前沿折点"))?;
        let mut budgets = budgets.clone();
        // The ordinary objective already minimises cost. Cap the other axes at
        // the chosen efficient values and retain all user-specified intervals.
        for (metric, value) in [(x, point.x), (y, point.y)] {
            if metric != &Indicator::Cost {
                let meter = metric.meter();
                let cap = budgets
                    .iter()
                    .filter(|b| b.metric.meter() == meter && b.penalty.is_none())
                    .filter_map(|b| b.min)
                    .fold(value, f64::max);
                if let Some(b) = budgets
                    .iter_mut()
                    .find(|b| b.metric.meter() == meter && b.penalty.is_none())
                {
                    // A solution may differ from a lower bound by a few ulps.
                    b.max = Some(b.max.map_or(cap, |max| cap.min(max)));
                } else {
                    budgets.push(Budget {
                        metric: metric.clone(),
                        min: None,
                        max: Some(value),
                        penalty: None,
                    });
                }
            }
        }

        self.source.prepare_frontier(
            BudgetEdit { budgets, expected },
            self.candidates.then_some(point.mechanics.as_slice()),
        )
    }
}
