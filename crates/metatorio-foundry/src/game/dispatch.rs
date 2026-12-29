//! Optional workshop plugin. Both the load sheet and the chosen export
//! describe the very same optimum, even if two mixers are interchangeable.
//! Uses only the public document and provider APIs.
use super::{
    Document, Estimate, Export, Solution,
    pricing::{OnDemand, Pricer},
};
use crate::{Activity, LOADER_ID};
use ecs_app::App;
use metatorio_activity_io::NativeExport;
use metatorio_games::{Capability, Operation, Provider, Selected, Service};
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc};

pub struct Dispatch;

impl Capability for Dispatch {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "dispatch";
    type Provider = dyn Fn(&Solution<'_>) -> BTreeMap<String, f64> + Send + Sync;
}

#[derive(Serialize)]
struct Sheet<'a> {
    pricer: &'a str,
    exporter: &'a str,
    cost: f64,
    loads: BTreeMap<String, f64>,
    export: NativeExport,
}

impl Operation for Dispatch {
    type Document = Document;
    type Input = OnDemand;

    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        input: OnDemand,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let pricing = selected.required::<Pricer>()?;
        let exporter = selected.required::<Export>()?;
        let pricer = pricing.id();
        let Estimate { model, answer } = document.allocate(pricing, input)?;
        let solution = answer.solution();
        Ok(Estimate {
            model,
            answer: Sheet {
                pricer,
                exporter: exporter.id(),
                cost: solution.plan().cost,
                loads: (selected.provider)(&solution),
                export: (exporter.provider)(solution),
            },
        })
    }
}

/// Add to a host alongside the game. A disabled dependency is reported
/// before planning. An unavailable attachment retains its diagnostic.
pub fn install(app: &mut App) {
    app.provide::<Service>(
        Service::command::<Dispatch>(
            "混料调度单",
            "按需规划一次，列出等效负荷并附上同一方案的导出结果",
        )
        .requires::<Pricer>()
        .requires::<Export>(),
    );
    app.provide::<Provider>(
        Provider::new::<Dispatch>(
            "by-machine",
            "按设备归集",
            "按原生设备 ID 列出正负荷，不向上取整",
            Arc::new(|solution| {
                solution
                    .plan()
                    .amounts
                    .iter()
                    .filter_map(|(activity, &amount)| match activity {
                        Activity::Mix(id) => Some((id.clone(), amount)),
                        Activity::Import(_) => None,
                    })
                    .collect()
            }),
        )
        .preferred(),
    );
}
