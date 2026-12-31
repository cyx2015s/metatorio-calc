//! Analyse the same native decisions as a full solve, including shared
//! limits. A non-basic activity also needs its own exact process identity.
use crate::{
    Document,
    mechanism::Candidate,
    model::{Activity, AnalysisModel, AnalysisOptions, ModelBindings, Resource, require_backend},
    order::Line,
};
use metatorio_insights::{Named, Report};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// 同时评估自动规划允许的所有生产方式。
    #[serde(default)]
    #[schemars(title = "自动规划")]
    pub automatic: bool,
    #[serde(default)]
    #[schemars(title = "求解器", schema_with = "LpSolver::available_schema")]
    pub solver: LpSolver,
    /// 估算候选可能改变边际价格，即使最终没有使用。
    #[serde(default)]
    #[schemars(title = "允许估算")]
    pub allow_approximate: bool,
}

impl Options {
    /// For providers using the requested LP backend. Independent algorithms
    /// can compile the same catalogue with [Document::analysis_model].
    pub fn prepare<'a>(&self, document: &'a Document) -> Result<AnalysisModel<'a>, String> {
        require_backend(self.solver)?;
        document.analysis_model(AnalysisOptions {
            automatic: self.automatic,
            allow_approximate: self.allow_approximate,
        })
    }
}

#[derive(Serialize)]
pub struct LineKey {
    /// Zero-based index used by line limits within this report only.
    pub index: usize,
    pub configured: bool,
    pub line: Line,
}

pub type PriceReport = Report<Resource, Activity<LineKey>, Options>;
pub type Marginals = metatorio_insights::Marginals<Document, Options, PriceReport>;

pub fn install(app: &mut ecs_app::App) {
    Marginals::install(app, prices);
}

fn prices(document: &Document, input: Options) -> Result<PriceReport, String> {
    let model = input.prepare(document)?;
    let bindings = model.bindings;
    let mut report = metatorio_insights::analyze(
        model.program,
        input.solver,
        input,
        |row| bindings.resource(row),
        |column| bindings.activity(column),
    )
    .map_err(|e| bindings.describe(e))?;
    report.notes.extend(bindings.into_notes());
    Ok(report)
}

impl ModelBindings<'_> {
    fn line(&self, i: usize) -> Result<(&Candidate, String), String> {
        let c = self
            .choices
            .candidates
            .get(i)
            .ok_or_else(|| format!("未知产线索引 {i}"))?;
        Ok((
            c,
            format!("#{} · {} · {}", i + 1, c.process.title, c.process.machine),
        ))
    }

    /// Preserve native units, including capacities declared by other plugins.
    pub fn resource(&self, resource: Resource) -> Result<Named<Resource>, String> {
        let (title, unit) = match &resource {
            Resource::Material(m) => (m.label(self.catalog)?, "个/秒"),
            Resource::Site(id) => (format!("矿区 {id}"), "位置"),
            Resource::RatedPower => ("额定工作功率".to_owned(), "kW"),
            Resource::PurchaseLimit(id) => (
                format!("外供上限 · {}", self.catalog.item(*id)?.name),
                "个/秒",
            ),
            Resource::LineLimit(i) => (format!("设备上限 · {}", self.line(*i)?.1), "台"),
            Resource::Capacity(id) => {
                let cap = self
                    .choices
                    .capacities
                    .get(id)
                    .ok_or_else(|| format!("未知容量 {id}"))?;
                (format!("{} · {id}", cap.label), cap.unit.as_str())
            }
        };
        Ok(Named::new(resource, title, unit))
    }

    /// Include the exact selection even when the decision has zero load.
    pub fn activity(&self, activity: Activity) -> Result<Named<Activity<LineKey>>, String> {
        Ok(match activity {
            Activity::Purchase(id) => Named::new(
                Activity::Purchase(id),
                format!("外购 · {}", self.catalog.item(id)?.name),
                "个/秒",
            ),
            Activity::Run(index) => {
                let (c, label) = self.line(index)?;
                Named::new(
                    Activity::Run(LineKey {
                        index,
                        configured: c.configured,
                        line: c.line.clone(),
                    }),
                    label,
                    format!("{}/秒", c.process.unit),
                )
            }
        })
    }

    /// Even unused estimated lines may affect a marginal price.
    pub fn into_notes(self) -> Vec<String> {
        let mut notes =
            vec!["价格来自连续稳态模型，不能据此推断整机占位、初装或运输可行性。".to_owned()];
        notes.extend(self.excluded.iter().map(|group| group.note()));
        let assumptions: BTreeSet<_> = self
            .choices
            .candidates
            .into_iter()
            .filter_map(|c| c.process.approximation)
            .collect();
        notes.extend(assumptions);
        notes
    }
}
