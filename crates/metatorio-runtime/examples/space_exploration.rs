//! Evaluate the installed Space Exploration context, without modifying its cache.
//! cargo run -p metatorio-runtime --example space_exploration -- <context directory> <output directory>

use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, AppMessage, ExternalInput, ExternalInputId, FactoryDocument, FactoryId,
    FactorySettings, FlowTarget, HistoryAction, ProjectDocument, ProjectId, ProjectSettings,
    Runtime, SettingAction, SolveStatus, TargetId,
    analysis::{
        AnalysisQuery, AnalysisResult, AnalysisScope, AnalysisSnapshot, Indicator, RecipeStatus,
        Resource,
    },
    settings::fields,
    write_document_file,
};
use serde_json::Value;
use std::{env, fs, path::PathBuf};

fn normal(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let context = PathBuf::from(args.next().ok_or("请指定已加载的太空探索上下文目录")?);
    let output = PathBuf::from(args.next().ok_or("请指定报告输出目录")?);
    let meta: Value = serde_json::from_slice(&fs::read(context.join("context.json"))?)?;
    let raw: Value = serde_json::from_slice(&fs::read(context.join("data-raw-dump.json"))?)?;
    let packs = raw["lab"]["se-space-science-lab"]["inputs"]
        .as_array()
        .ok_or("未找到太空探索实验室")?;
    // Guard the scenario definitions if a newer mod pack reorders lab inputs.
    let expected = [
        (0, "automation-science-pack"),
        (1, "logistic-science-pack"),
        (2, "military-science-pack"),
        (3, "chemical-science-pack"),
        (6, "production-science-pack"),
        (7, "utility-science-pack"),
        (24, "se-deep-space-science-pack-1"),
        (25, "se-deep-space-science-pack-2"),
        (26, "se-deep-space-science-pack-3"),
        (27, "se-deep-space-science-pack-4"),
    ];
    if packs.len() != 28 || expected.iter().any(|&(i, name)| packs[i] != name) {
        return Err("科研包集合或顺序已变更，请核对示例的交付目标".into());
    }
    let id = meta["id"].as_str().ok_or("缺少上下文 id")?.to_string();
    let store = PrototypeStore::load(&raw).map_err(|e| e.to_string())?;
    let mut project = ProjectDocument {
        id: ProjectId(1),
        name: "太空探索 · 配方边际分析".into(),
        context_id: Some(id.clone()),
        settings: ProjectSettings {
            all_accessible: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut next = 100u64;
    for (i, (title, selected, import_cost)) in [
        ("六色科研 · 各 120/min", vec![0, 1, 2, 3, 6, 7], 0.),
        ("全科研 · 各 60/min", (0..packs.len()).collect(), 0.),
        ("深空四级 · 60/min", vec![packs.len() - 1], 0.),
        ("全科研 · 脚本产物加价", (0..packs.len()).collect(), 100.),
        ("新地星 · 四色各 60/min", vec![0, 1, 2, 3], 0.),
        (
            "深空四种 · 各 60/min",
            (packs.len() - 4..packs.len()).collect(),
            0.,
        ),
        ("本地六色 · 各 120/min", vec![0, 1, 2, 3, 6, 7], 0.),
    ]
    .into_iter()
    .enumerate()
    {
        let mut doc = FactoryDocument {
            id: FactoryId(2 + i as u64),
            name: title.into(),
            strict_source: true,
            settings: FactorySettings {
                planet: Some("nauvis".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        for index in selected {
            let name = packs[index].as_str().ok_or("缺少科研包名")?;
            next += 1;
            doc.targets.push(FlowTarget {
                id: TargetId(next),
                flow: DualVar::item(normal(name)),
                amount: if i == 0 || i == 6 { 2. } else { 1. },
            });
        }
        // The dump models only Nauvis. Pool distant natural deposits as resource
        // entities: the corresponding mining operations still have to run.
        if i != 4 && i != 6 {
            let mut sources: Vec<_> = raw["resource"]
                .as_object()
                .ok_or("缺少矿藏")?
                .keys()
                .filter(|n| !n.ends_with("-sealed"))
                .collect();
            sources.sort();
            for name in sources {
                next += 1;
                doc.external_inputs.push(ExternalInput {
                    id: ExternalInputId(next),
                    flow: DualVar::entity(normal(name)),
                    penalty: 1.,
                });
            }
            // Produced by script events rather than regular recipes.
            for name in [
                "se-satellite-telemetry",
                "se-belt-probe-data",
                "se-star-probe-data",
                "se-void-probe-data",
                "se-arcosphere",
            ] {
                next += 1;
                doc.external_inputs.push(ExternalInput {
                    id: ExternalInputId(next),
                    flow: DualVar::item(normal(name)),
                    penalty: import_cost,
                });
            }
        }
        project.scopes.push(doc.into());
    }
    let document = AppDocument {
        projects: vec![project],
        ..Default::default()
    };
    let mut runtime = Runtime::from_document(document.clone())?;
    runtime.install_context(id, store)?;
    fs::create_dir_all(&output)?;
    let six = FactoryId(2);
    let strict = runtime.analysis_snapshot(ProjectId(1), AnalysisScope::Factory(six))?;
    match strict.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {}) {
        Ok(_) => println!("Nauvis with surface conditions: feasible"),
        Err(error) => println!("Nauvis with surface conditions: {error}"),
    }
    let local = runtime.analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(6)))?;
    let local = local.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})?;
    fs::write(
        output.join("prices-ground.json"),
        serde_json::to_vec(&local)?,
    )?;
    let mut ground = runtime.document_for_save(ProjectId(1))?;
    ground.projects[0].name = "太空探索 · 本地四色与常规表面".into();
    ground.projects[0]
        .scopes
        .retain(|s| s.id() == FactoryId(6).into());
    write_document_file(&ground, &output.join("ground.metatorio"))?;
    runtime.dispatch(AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::replace::<fields::IgnoreSurfaceConditions>(true),
    })?;
    write_document_file(
        &runtime.document_for_save(ProjectId(1))?,
        &output.join("space-exploration.metatorio"),
    )?;
    for (i, doc) in document.projects[0].factories().enumerate() {
        let snapshot = runtime.analysis_snapshot(ProjectId(1), AnalysisScope::Factory(doc.id))?;
        let report = match snapshot.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {}) {
            Ok(report) => report,
            Err(e) if i == 6 => {
                println!("No offworld resource imports: {e}");
                continue;
            }
            Err(e) => return Err(format!("{}: {e}", doc.name).into()),
        };
        if let AnalysisResult::RecipeLoss(prices) = &report.result {
            println!(
                "{}: {} cols / {} rows, cost {:.9}, dual {:.9}, max |x·rc| {:.2e}, max violation {:.2e}",
                doc.name,
                report.variables,
                report.constraints,
                prices.cost,
                prices.dual_cost,
                prices.max_complementarity,
                prices.max_dual_violation
            );
            for status in [
                RecipeStatus::Used,
                RecipeStatus::Marginal,
                RecipeStatus::Loss,
                RecipeStatus::Unpriced,
                RecipeStatus::Numerical,
            ] {
                println!(
                    "  {status:?} {}",
                    prices.recipes.iter().filter(|r| r.status == status).count()
                );
            }
        }
        fs::write(
            output.join(format!("prices-{i}.json")),
            serde_json::to_vec(&report)?,
        )?;
    }
    let snapshot = runtime.analysis_snapshot(ProjectId(1), AnalysisScope::Factory(FactoryId(2)))?;
    let query = AnalysisQuery::Frontier {
        x: Indicator::Supply(Resource {
            location: None,
            flow: DualVar::entity(normal("iron-ore")),
        }),
        y: Indicator::Power,
        budgets: vec![],
        budget: 64,
        tolerance: 1e-6,
    };
    let report = snapshot.analyze(true, &query, |_, _| {})?;
    fs::write(output.join("frontier.json"), serde_json::to_vec(&report)?)?;
    // Compare the entire file after undo/redo, including unrelated factories.
    let baseline = runtime.state().read_snapshot().export_document();
    if let AnalysisResult::Frontier(f) = &report.result {
        println!(
            "six science: {} points in {} LP solves, {} pending",
            f.points.len(),
            f.solves,
            f.pending
        );
        for (i, p) in f.points.iter().enumerate() {
            println!(
                "  {i}: {:.9} iron/s, {:.9} MW, cost {:.8}",
                p.x, p.y, p.cost
            );
            // Undo invalidates project caches. Never reuse a stale analysis token.
            runtime
                .analysis_task(ProjectId(1), AnalysisScope::Factory(six))?
                .resolve()?
                .analyze_run(true, query.clone(), |_, _| {})?
                .apply(&mut runtime, i)?;
            let selected = runtime.state().read_snapshot().export_document();
            let solved = runtime.solve(ProjectId(1), six)?;
            if let SolveStatus::Solved { flows, cost, .. } = &solved.status {
                let targets = &selected.projects[0].factories().next().unwrap().targets;
                for target in targets {
                    let delivered = flows
                        .iter()
                        .find(|f| f.resource.is_balance(&target.flow))
                        .map(|f| f.amount)
                        .unwrap_or_default();
                    assert!(
                        (delivered - target.amount).abs() < 1e-6,
                        "{} delivered {delivered}",
                        i
                    );
                }
                let iron = flows
                    .iter()
                    .find(|f| f.resource.is_balance(&DualVar::entity(normal("iron-ore"))))
                    .map(|f| -f.amount)
                    .unwrap_or_default();
                assert!((iron - p.x).abs() < 1e-5, "replay iron {iron} vs {}", p.x);
                assert!(
                    (cost - p.cost).abs() < 1e-6 * p.cost.abs().max(1.),
                    "replay cost {cost} vs {}",
                    p.cost
                );
                println!("     replay cost {cost:.8}, {} targets OK", targets.len());
            } else {
                return Err(format!("replay {i} failed: {:?}", solved.status).into());
            }
            let check = runtime
                .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(six))?
                .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})?;
            let AnalysisResult::RecipeLoss(prices) = check.result else {
                unreachable!()
            };
            assert_eq!(prices.budgets.len(), 2);
            assert_eq!(solved.report.budgets.len(), 2);
            for (b, v) in solved.report.budgets.iter().zip([p.x, p.y]) {
                assert!((b.value - v).abs() < 1e-5 && b.excess < 1e-5);
            }
            for (b, v) in prices.budgets.iter().zip([p.x, p.y]) {
                assert!(
                    (b.usage.value - v).abs() < 1e-5,
                    "applied metric {} vs {v}",
                    b.usage.value
                );
            }
            if i == 0 {
                let quotes = runtime
                    .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(six))?
                    .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})?;
                let AnalysisResult::RecipeLoss(q) = &quotes.result else {
                    unreachable!()
                };
                assert!((q.cost - p.cost).abs() < 1e-5 && q.quotes);
                let missing = q
                    .recipes
                    .iter()
                    .filter(|r| r.status == RecipeStatus::MissingPrice)
                    .count();
                let negative = q
                    .recipes
                    .iter()
                    .filter(|r| r.status == RecipeStatus::Opportunity)
                    .count();
                println!(
                    "     quoted {} extra configurations ({missing} missing prices, {negative} negative)",
                    q.recipes.len()
                );
                fs::write(output.join("quotes-0.json"), serde_json::to_vec(&quotes)?)?;
            }
            fs::write(
                output.join(format!("applied-prices-{i}.json")),
                serde_json::to_vec(&prices)?,
            )?;
            fs::write(
                output.join(format!("replay-{i}.json")),
                serde_json::to_vec(&solved)?,
            )?;
            let mut point = selected.clone();
            point.projects[0].name = format!("太空探索 · 六色科研折点 {}", i + 1);
            point.projects[0].scopes.retain(|s| s.id() == six.into());
            write_document_file(&point, &output.join(format!("point-{i}.metatorio")))?;
            runtime.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })?;
            assert_eq!(runtime.state().read_snapshot().export_document(), baseline);
            runtime.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            })?;
            assert_eq!(runtime.state().read_snapshot().export_document(), selected);
            runtime.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })?;
        }
    }
    // A second document opens with all columns already present. "Current"
    // and "all candidates" must give the same prices on that document.
    let full = FactoryId(3);
    let source = runtime.factory_task(ProjectId(1), full)?.resolve()?;
    let candidates = metatorio_runtime::solve::factory_candidates(&source)?;
    println!("Materialising {} mechanisms", candidates.len());
    AnalysisSnapshot::Factory(source).publish(&mut runtime, &candidates)?;
    let current = runtime
        .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(full))?
        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})?;
    let AnalysisResult::RecipeLoss(current) = &current.result else {
        unreachable!()
    };
    let saved: Value = serde_json::from_slice(&fs::read(output.join("prices-1.json"))?)?;
    let reference = &saved["result"]["recipe-loss"];
    assert_eq!(
        reference["recipes"].as_array().unwrap().len(),
        current.recipes.len()
    );
    assert!((reference["cost"].as_f64().unwrap() - current.cost).abs() < 1e-5);
    for (a, b) in current
        .recipes
        .iter()
        .zip(reference["recipes"].as_array().unwrap())
    {
        assert_eq!(a.recipe.id, b["recipe"]["id"]);
        assert!(
            (a.reduced_cost.unwrap() - b["reduced_cost"].as_f64().unwrap()).abs()
                < 1e-6 * a.reduced_cost.unwrap().abs().max(1.)
        );
    }
    let mut materialised = runtime.document_for_save(ProjectId(1))?;
    materialised.projects[0]
        .scopes
        .retain(|s| s.id() == full.into());
    materialised.projects[0].name = "太空探索 · 全科研定价".into();
    write_document_file(&materialised, &output.join("current-factory.metatorio"))?;
    println!(
        "Verified {} reduced costs using current-factory scope",
        current.recipes.len()
    );
    verify_script_inputs(&mut runtime, full, &output)?;
    // Compare a fresh project's native technology inference with the
    // all-accessible survey. The surface toggle must not grant missing tech.
    runtime.dispatch(AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::replace::<fields::AllAccessible>(false),
    })?;
    let mut controls = vec![];
    for (tag, ignore) in [("default", false), ("default-relaxed", true)] {
        runtime.dispatch(AppMessage::Settings {
            project: ProjectId(1),
            target: None,
            action: SettingAction::replace::<fields::IgnoreSurfaceConditions>(ignore),
        })?;
        let factory = FactoryId(6); // Four science packs without imports.
        let snapshot = runtime.factory_task(ProjectId(1), factory)?.resolve()?;
        let candidates = metatorio_runtime::solve::factory_candidates(&snapshot)?;
        let ids = candidates
            .iter()
            .filter_map(|m| m.references().recipe.map(|r| r.id.as_str()))
            .collect::<std::collections::BTreeSet<_>>();
        println!(
            "{tag}: {} mechanisms, {} distinct recipes",
            candidates.len(),
            ids.len()
        );
        let query = runtime.analysis_snapshot(ProjectId(1), AnalysisScope::Factory(factory))?;
        let error = match query.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {}) {
            Ok(report) => {
                fs::write(
                    output.join(format!("prices-{tag}.json")),
                    serde_json::to_vec(&report)?,
                )?;
                None
            }
            Err(error) => {
                println!("{tag}: {error}");
                Some(error.to_string())
            }
        };
        controls.push(serde_json::json!({"tag": tag, "error":error, "recipes":ids,"mechanisms":candidates.len()}));
        AnalysisSnapshot::Factory(snapshot).publish(&mut runtime, &candidates)?;
        let mut project = runtime.document_for_save(ProjectId(1))?;
        project.projects[0]
            .scopes
            .retain(|s| s.id() == factory.into());
        project.projects[0].name = if ignore {
            "太空探索 · 默认科技放宽表面"
        } else {
            "太空探索 · 默认科技与表面"
        }
        .into();
        write_document_file(&project, &output.join(format!("{tag}.metatorio")))?;
        runtime.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })?;
    }
    fs::write(output.join("controls.json"), serde_json::to_vec(&controls)?)?;
    // Use the same import path as the app. All exports deliberately share
    // project IDs, so importing into the working runtime also exercises ID
    // remapping and detects stale references to targets or budgets.
    let mut exports = vec![
        ("current-factory".to_owned(), "prices-1".to_owned()),
        (
            "script-inputs".to_owned(),
            "prices-script-inputs".to_owned(),
        ),
        ("default".to_owned(), "prices-default".to_owned()),
        (
            "default-relaxed".to_owned(),
            "prices-default-relaxed".to_owned(),
        ),
        ("ground".to_owned(), "prices-ground".to_owned()),
    ];
    if let AnalysisResult::Frontier(frontier) = &report.result {
        for i in 0..frontier.points.len() {
            exports.push((format!("point-{i}"), format!("applied-prices-{i}")));
        }
    }
    runtime.load_document_file(output.join("space-exploration.metatorio"))?;
    assert_eq!(
        runtime
            .state()
            .project_rows()
            .last()
            .unwrap()
            .scopes()
            .len(),
        document.projects[0].scopes.len()
    );
    for (name, reference) in &exports {
        runtime.load_document_file(output.join(format!("{name}.metatorio")))?;
        let project = runtime.state().project_rows().last().unwrap();
        assert_ne!(project.id(), ProjectId(1));
        assert_eq!(project.scopes().len(), 1);
        let (scope, _) = project.scopes().next().unwrap();
        let imported = runtime.analysis_snapshot(project.id(), scope)?.analyze(
            name == "ground",
            &AnalysisQuery::RecipeLoss,
            |_, _| {},
        )?;
        let AnalysisResult::RecipeLoss(actual) = &imported.result else {
            unreachable!()
        };
        let data: Value =
            serde_json::from_slice(&fs::read(output.join(format!("{reference}.json")))?)?;
        let expected = data.pointer("/result/recipe-loss").unwrap_or(&data);
        let cost = expected["cost"].as_f64().ok_or("缺少对照成本")?;
        assert!(
            (cost - actual.cost).abs() < 1e-6 * cost.abs().max(1.),
            "{name}"
        );
        assert_eq!(
            actual.recipes.len(),
            expected["recipes"].as_array().ok_or("缺少定价明细")?.len(),
            "{name}"
        );
    }
    println!(
        "Verified import of {} projects and replayed {} factories",
        exports.len() + 1,
        exports.len()
    );
    verify_universe(&mut runtime, &output, query)?;
    Ok(())
}

/// All supply variables are nonnegative. With the five direct import prices
/// set to zero, charging 100 per unit above a combined limit of zero is
/// mathematically identical to scenario 3. Exercise both independent paths.
fn verify_script_inputs(
    runtime: &mut Runtime,
    factory: FactoryId,
    output: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use metatorio_runtime::analysis::{Budget, LinearIndicator};
    let metric = LinearIndicator::parse(include_str!(
        "../../../example/extensions/se-script-inputs.json"
    ))?;
    let before = runtime.state().read_snapshot().export_document();
    runtime.dispatch(AppMessage::edit(
        ProjectId(1),
        factory,
        metatorio_runtime::ScopeAction::SetBudgets(metatorio_runtime::BudgetEdit {
            expected: Some(vec![]),
            budgets: vec![Budget {
                metric: Indicator::Linear(Box::new(metric)),
                min: None,
                max: Some(0.),
                penalty: Some(100.),
            }],
        }),
    ))?;
    let report = runtime
        .analysis_snapshot(ProjectId(1), AnalysisScope::Factory(factory))?
        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})?;
    let AnalysisResult::RecipeLoss(actual) = &report.result else {
        unreachable!()
    };
    let data: Value = serde_json::from_slice(&fs::read(output.join("prices-3.json"))?)?;
    let reference = data["result"]["recipe-loss"]["cost"]
        .as_f64()
        .ok_or("缺少加价对照")?;
    assert_eq!(actual.budgets.len(), 1);
    let usage = &actual.budgets[0].usage;
    assert!(usage.value > 0. && (usage.charge - 100. * usage.value).abs() < 1e-6);
    assert!(
        (reference - actual.cost).abs() < 1e-5,
        "{reference} vs {}",
        actual.cost
    );
    let solved = runtime.solve(ProjectId(1), factory)?;
    let SolveStatus::Solved { cost, .. } = solved.status else {
        return Err("外部指标工厂无法求解".into());
    };
    assert!((reference - cost).abs() < 1e-5);
    assert!((solved.report.budgets[0].value - usage.value).abs() < 1e-6);
    fs::write(
        output.join("prices-script-inputs.json"),
        serde_json::to_vec(&report)?,
    )?;
    let mut doc = runtime.document_for_save(ProjectId(1))?;
    doc.projects[0].name = "太空探索 · 脚本产物外供".into();
    doc.projects[0].scopes.retain(|s| s.id() == factory.into());
    write_document_file(&doc, &output.join("script-inputs.metatorio"))?;
    runtime.dispatch(AppMessage::History {
        project: None,
        action: HistoryAction::Undo,
    })?;
    assert_eq!(runtime.state().read_snapshot().export_document(), before);
    println!(
        "Verified scripted inputs {:.9}/s, charge {:.9}, cost {:.9} vs {:.9} direct",
        usage.value, usage.charge, actual.cost, reference
    );
    Ok(())
}

/// Retain the six targets and supplies on Nauvis while adding the orbital
/// columns. This is a numerical regression, separate from the single-factory
/// survey: large cargo penalties can destabilise the cost solve at a vertex.
fn verify_universe(
    runtime: &mut Runtime,
    output: &std::path::Path,
    mut query: AnalysisQuery,
) -> Result<(), Box<dyn std::error::Error>> {
    use metatorio_core::{LocatedDualVar, Location};
    use metatorio_runtime::{UniverseDocument, UniverseId, document::LocatedExternalInput};

    let mut document: AppDocument =
        serde_json::from_slice(&fs::read(output.join("space-exploration.metatorio"))?)?;
    let project = &mut document.projects[0];
    let metatorio_runtime::StoredScope::Factory(six) = project.scopes.remove(0) else {
        return Err("expected a local factory".into());
    };
    project.scopes.clear();
    project.name = "太空探索 · 六色科研与轨道候选".into();
    let planet = Location::planet("nauvis");
    let located = |flow| LocatedDualVar::new(planet.clone(), flow);
    project.scopes.push(
        UniverseDocument {
            id: UniverseId(six.id.0),
            name: six.name,
            strict_source: true,
            targets: six
                .targets
                .into_iter()
                .map(|t| FlowTarget {
                    id: t.id,
                    flow: located(t.flow),
                    amount: t.amount,
                })
                .collect(),
            external_inputs: six
                .external_inputs
                .into_iter()
                .map(|s| LocatedExternalInput {
                    id: s.id,
                    flow: located(s.flow),
                    penalty: s.penalty,
                })
                .collect(),
            ..Default::default()
        }
        .into(),
    );
    let file = output.join("universe.metatorio");
    write_document_file(&document, &file)?;
    runtime.load_document_file(&file)?;
    let project = runtime.state().project_rows().last().unwrap();
    let (uid, _) = project.universes().next().unwrap();
    let scope = AnalysisScope::Universe(uid);
    let pid = project.id();
    let AnalysisQuery::Frontier {
        x: Indicator::Supply(iron),
        ..
    } = &mut query
    else {
        unreachable!()
    };
    iron.location = Some(planet);
    let snapshot = runtime.analysis_snapshot(pid, scope)?;
    let report = snapshot.analyze(true, &query, |_, _| {})?;
    fs::write(
        output.join("universe-frontier.json"),
        serde_json::to_vec(&report)?,
    )?;
    let AnalysisResult::Frontier(curve) = &report.result else {
        unreachable!()
    };
    assert_eq!(curve.pending, 0);
    assert!(curve.points.len() >= 2);
    let baseline = runtime.state().read_snapshot().export_document();
    for (index, vertex) in curve.points.iter().enumerate() {
        runtime
            .analysis_task(pid, scope)?
            .resolve()?
            .analyze_run(true, query.clone(), |_, _| {})?
            .apply(runtime, index)?;
        let result = runtime.solve(pid, uid)?;
        let metatorio_runtime::SolveStatus::Solved { cost, flows, .. } = &result.status else {
            return Err(format!("宇宙工厂折点 {} 求解失败：{:?}", index + 1, result.status).into());
        };
        assert!((*cost - vertex.cost).abs() <= 1e-6 * vertex.cost.abs().max(1.));
        let targets = runtime
            .state()
            .read_scope(pid, scope)
            .ok_or("找不到已导入的宇宙工厂")?;
        for i in 0..targets.target_count() {
            let (location, flow, amount) = targets.target(i);
            let actual = flows
                .iter()
                .find(|f| f.resource.location.as_ref() == location && &f.resource.flow == flow)
                .map_or(0., |f| f.amount);
            assert!((actual - amount).abs() < 1e-6);
        }
        let replay = runtime.analysis_snapshot(pid, scope)?.analyze(
            false,
            &AnalysisQuery::RecipeLoss,
            |_, _| {},
        )?;
        let AnalysisResult::RecipeLoss(prices) = &replay.result else {
            unreachable!()
        };
        assert_eq!(prices.budgets.len(), 2);
        assert!((prices.cost - vertex.cost).abs() <= 1e-6 * vertex.cost.abs().max(1.));
        assert!((prices.budgets[0].usage.value - vertex.x).abs() < 1e-6);
        assert!((prices.budgets[1].usage.value - vertex.y).abs() < 1e-6);
        // Unlike the empty starting template, these snapshots contain the
        // selected production network and both applied constraints. Exercise
        // the same file and fresh runtime an independent host will open.
        let saved = runtime.document_for_save(pid)?;
        let path = output.join(format!("universe-point-{index}.metatorio"));
        write_document_file(&saved, &path)?;
        let mut reopened = Runtime::new();
        reopened.load_document_file(&path)?;
        assert_eq!(reopened.document_for_save(pid)?, saved);
        let game = saved.projects[0].context_id.clone().ok_or("缺少上下文")?;
        reopened.install_context(game, runtime.context_store(pid)?.clone())?;
        let restored = reopened.solve(pid, uid)?;
        let metatorio_runtime::SolveStatus::Solved { cost: actual, .. } = restored.status else {
            return Err(format!("重新打开宇宙工厂折点 {} 后求解失败", index + 1).into());
        };
        assert!((actual - cost).abs() <= 1e-6 * cost.abs().max(1.));
        println!(
            "Universe #{}: replay cost {}, dual {}, 6 targets OK",
            index + 1,
            prices.cost,
            prices.dual_cost
        );
        runtime.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })?;
        assert_eq!(runtime.state().read_snapshot().export_document(), baseline);
    }
    Ok(())
}
