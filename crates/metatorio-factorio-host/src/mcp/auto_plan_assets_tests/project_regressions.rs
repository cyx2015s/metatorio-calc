use super::*;
use std::io::Write;

/// User's two-mechanism factory, evaluated without changing its external inputs.
/// The mod dump is deliberately supplied outside the repository fixture.
#[tokio::test]
#[ignore = "requires AMMONIA_CONTEXT_DUMP; real modded quantum-dot regression"]
async fn ammonia_quantum_dot_existing_and_auto_plan() {
    use metatorio_factorio_project::AppDocument;
    use metatorio_runtime::Runtime;
    let _permit = GATE.acquire().await.unwrap();
    let path = std::env::var_os("AMMONIA_CONTEXT_DUMP").expect("AMMONIA_CONTEXT_DUMP");
    let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let context = PrototypeStore::load(&dump).unwrap();
    let template: AppDocument =
        serde_json::from_str(include_str!("fixtures/ammonia-quantum-dot.json")).unwrap();
    let report = std::env::var_os("AMMONIA_TEST_REPORT").expect("AMMONIA_TEST_REPORT");
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(report)
        .unwrap();
    let mut failures = Vec::new();
    let space_control = std::env::var("AMMONIA_TEST_SURFACE").is_ok();
    let preserve_control = std::env::var("AMMONIA_PRESERVE_EXISTING").as_deref() == Ok("1");
    for strict in [false, true] {
        for auto in [false, true] {
            // The saved non-strict case is enough to prove the environment
            // mismatch. Strict original-environment search is a separate hard LP.
            if !space_control && !preserve_control && strict && auto {
                continue;
            }
            if std::env::var("AMMONIA_EXISTING_ONLY").as_deref() == Ok("1") && auto {
                continue;
            }
            let mut document = template.clone();
            let project = &mut document.projects[0];
            let project_id = project.id;
            project.planning.preserve_existing_mechanics = preserve_control;
            project.context_id = Some("asset".into());
            let factory = project.factories_mut().next().unwrap();
            let factory_id = factory.id;
            factory.strict_sink = strict;
            if let Ok(surface) = std::env::var("AMMONIA_TEST_SURFACE") {
                factory.settings.surface = Some(surface);
                // The space control must not inherit free planetary deposits.
                factory.settings.planet = None;
            }
            let mut runtime = Runtime::from_document(document).unwrap();
            runtime
                .install_context("asset".into(), context.clone())
                .unwrap();
            let begun = Instant::now();
            eprintln!("[AMMONIA] strict={strict} auto={auto}");
            let result = if auto {
                runtime.auto_plan(project_id, factory_id)
            } else {
                runtime.solve(project_id, factory_id)
            };
            let record = match result {
                Ok(result) => {
                    if !matches!(result.status, SolveStatus::Solved { .. }) {
                        failures.push(format!("strict={strict} auto={auto}: {:?}", result.status));
                    }
                    json!({"result":result})
                }
                Err(error) => {
                    if !space_control && !preserve_control && auto {
                        assert!(error.to_string().contains("quantum-dot-catalyst"));
                        assert!(error.to_string().contains("地表条件"));
                    } else {
                        failures.push(format!("strict={strict} auto={auto}: {error}"));
                    }
                    json!({"error":error.to_string()})
                }
            };
            let record = json!({"strict":strict,"auto":auto,"elapsed_ms":begun.elapsed().as_millis(),"outcome":record});
            serde_json::to_writer(&mut output, &record).unwrap();
            writeln!(output).unwrap();
            output.flush().unwrap();
            eprintln!(
                "[AMMONIA] finished strict={strict} auto={auto} ms={}",
                begun.elapsed().as_millis()
            );
        }
    }
    assert!(failures.is_empty(), "quantum-dot failures: {failures:?}");
}

#[tokio::test]
#[ignore = "requires unique LP_BENCH_REPORT; optional LP_BENCH_PROJECT; serialized real-asset benchmark"]
async fn project_file_auto_plan_benchmark() {
    use metatorio_factorio_project::AppDocument;
    use metatorio_runtime::Runtime;
    let _permit = GATE.acquire().await.unwrap();
    let begun = Instant::now();
    let context = if let Some(path) = std::env::var_os("LP_BENCH_CONTEXT_DUMP") {
        let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        PrototypeStore::load(&dump).unwrap()
    } else {
        store(BASE).clone()
    };
    let mut document: AppDocument = if let Some(path) = std::env::var_os("LP_BENCH_PROJECT") {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    } else {
        serde_json::from_str(include_str!("fixtures/legendary-biter-prod.json")).unwrap()
    };
    let project = &mut document.projects[0];
    project.context_id = Some("asset".into());
    let project_id = project.id;
    let solver = project.settings.solver;
    let factory = project
        .factories_mut()
        .next()
        .expect("LP_BENCH_PROJECT requires a factory");
    let factory_id = factory.id;
    let item = std::env::var("LP_BENCH_TARGET").ok();
    let quality = std::env::var("LP_BENCH_QUALITY").ok();
    if item.is_some() || quality.is_some() {
        let flow = &mut factory.targets[0].flow.flow;
        let target = flow
            .item_id()
            .expect("LP_BENCH_TARGET and LP_BENCH_QUALITY require an item target");
        *flow = DualVar::item(IdWithQuality::new(
            item.unwrap_or_else(|| target.id.clone()),
            quality.unwrap_or_else(|| target.quality.clone()),
        ));
    }
    let targets = json!(factory.targets);
    // A saved factory can override the project backend. Do not benchmark a
    // different solver or create an empty report on a rejected input.
    let effective = factory
        .overrides
        .value::<fields::Solver>()
        .copied()
        .unwrap_or(solver);
    assert_eq!(
        effective,
        metatorio_solver::LpSolver::Highs,
        "LP_BENCH_PROJECT requires HiGHS for the first factory. Check the project and factory overrides in a copy of the input."
    );
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(std::env::var_os("LP_BENCH_REPORT").expect("LP_BENCH_REPORT"))
        .unwrap();
    let input = serde_json::to_value(&project).unwrap();
    let mut runtime = Runtime::from_document(document).unwrap();
    runtime.install_context("asset".into(), context).unwrap();
    let load_ms = begun.elapsed().as_millis();
    eprintln!("[PROJECT-BENCH] load_ms={load_ms} targets={targets}");
    let begun = Instant::now();
    let result = runtime.auto_plan(project_id, factory_id);
    let outcome = match &result {
        Ok(value) => json!({"result": value}),
        Err(error) => json!({"error": error.to_string()}),
    };
    let elapsed_ms = begun.elapsed().as_millis();
    serde_json::to_writer(
        &mut output,
        &json!({"load_ms":load_ms,"elapsed_ms":elapsed_ms,"input":input,"outcome":outcome,
            "document_after":runtime.document_for_save(project_id).ok()}),
    )
    .unwrap();
    output.flush().unwrap();
    eprintln!("[PROJECT-BENCH] auto_plan_ms={elapsed_ms}");
    let result = result.expect("project replay must return a result");
    assert_eq!(result.report.solver, metatorio_solver::LpSolver::Highs);
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
}

#[tokio::test]
#[ignore = "full lengden legendary LDS 120/s; serialized real-asset optimization benchmark"]
async fn lengden_legendary_lds_auto_plan() {
    use metatorio_factorio_project::AppDocument;
    use metatorio_runtime::Runtime;
    let _permit = GATE.acquire().await.unwrap();
    let context = if let Some(path) = std::env::var_os("LENGDEN_CONTEXT_DUMP") {
        let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        PrototypeStore::load(&dump).unwrap()
    } else {
        store(BASE).clone()
    };
    let mut document: AppDocument =
        serde_json::from_str(include_str!("fixtures/lengden-legendary-lds.json")).unwrap();
    let project = &mut document.projects[0];
    project.context_id = Some("asset".into());
    let project_id = project.id;
    let factory_id = project.factories().next().unwrap().id;
    let missing_machines: Vec<_> = project
        .planning
        .machine_preferences
        .iter()
        .filter(|m| {
            context
                .get(metatorio_data::store::PrototypeGroup::Entity, &m.id)
                .is_none()
        })
        .map(|m| m.id.clone())
        .collect();
    let settings = serde_json::to_value(&project.settings).unwrap();
    eprintln!(
        "[LENGDEN] missing machine preferences={} target=legendary low-density-structure 120/s",
        missing_machines.len()
    );
    let mut runtime = Runtime::from_document(document).unwrap();
    runtime.install_context("asset".into(), context).unwrap();
    let begun = Instant::now();
    let result = runtime.auto_plan(project_id, factory_id);
    let record = match &result {
        Ok(result) => json!({"result":result}),
        Err(error) => json!({"error":error.to_string()}),
    };
    let record = json!({"elapsed_ms":begun.elapsed().as_millis(),"missing_machine_preferences":missing_machines,"project_settings":settings,"outcome":record});
    let path = std::env::var_os("LENGDEN_TEST_REPORT").expect("LENGDEN_TEST_REPORT");
    serde_json::to_writer_pretty(
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap(),
        &record,
    )
    .unwrap();
    let result = result.expect("lengden auto-plan must have a result");
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
    eprintln!("[LENGDEN] solved ms={}", begun.elapsed().as_millis());
}
