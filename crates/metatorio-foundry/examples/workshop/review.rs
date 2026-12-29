//! This contract belongs to the workshop. A different game can define
//! different rows and a different script interface without changing the VM.
use ecs_app::App;
use metatorio_foundry::{
    LOADER_ID, Report,
    game::{Document, Estimate, Solve},
};
use metatorio_games::{Capability, Operation, Provider, Selected, Service};
use metatorio_lua::inspection::{Findings, Rows, Script};
use serde::Serialize;
use std::{path::PathBuf, sync::Arc};

struct Review;

impl Capability for Review {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "review";
    type Provider = dyn Fn(&Report<'_>) -> Result<Option<Findings>, String> + Send + Sync;
}

impl Operation for Review {
    type Document = Document;
    type Input = Solve;

    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        input: Solve,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        #[derive(Serialize)]
        struct Reviewed<'a> {
            solution: Estimate<Report<'a>>,
            review: Option<Findings>,
        }
        let solution = document.evaluate(input)?;
        let review = (selected.provider)(&solution.answer)?;
        Ok(Reviewed { solution, review })
    }
}

fn inspect(script: &Script, answer: &Report<'_>) -> Result<Option<Findings>, String> {
    script.inspect(
        serde_json::json!({"cost": answer.cost, "target_per_second": answer.target_per_second}),
        &[
            Rows {
                name: "load",
                len: answer.stress.len(),
                get: &|i| serde_json::to_value(&answer.stress[i]),
            },
            Rows {
                name: "mixer",
                len: answer.equipment.len(),
                get: &|i| serde_json::to_value(&answer.equipment[i]),
            },
        ],
    )
}

// The process owner chooses trusted files. Requests can name only an
// installed provider, including when the document came from standard input.
pub fn install(mut app: App, paths: impl IntoIterator<Item = PathBuf>) -> Result<App, String> {
    app.provide::<Service>(Service::command::<Review>(
        "审阅",
        "对本次估算执行只读检查，结果不参与优化",
    ));
    for path in paths {
        if !path.is_absolute() {
            return Err(format!("审阅清单需要绝对路径 {}", path.display()));
        }
        let script = Script::load_for(&path, "foundry/loads/v1")
            .map_err(|e| format!("{}: {e}", path.display()))?;
        app.provide::<Provider>(Provider::new::<Review>(
            script.id.clone(),
            script.title.clone(),
            "读取本次估算的应力网络和运行设备",
            Arc::new(move |answer| inspect(&script, answer)),
        ));
    }
    Ok(app)
}
