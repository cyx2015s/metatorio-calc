//! Compare science pack costs from an installed Space Exploration dump.
//! These scenarios pool distant deposits on Nauvis and buy five scripted outputs.
//! Site discovery adds the built-in orbital candidates, not SE's scripted transport.
//! For a separate synthetic Lua model with explicit stocks see example/extensions/se-logistics.
//! cargo run -p metatorio-runtime --example space_exploration -- <context directory> <output directory>

use metatorio_core::Resource;
use metatorio_core::{DualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::{
    SolveResult, SolveStatus,
    analysis::{AnalysisQuery, AnalysisResult, PlanPoint, RecipeStatus},
};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, ProjectId, TargetId, budget::Indicator,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, FactoryDocument, FactorySettings, HistoryAction, ProjectDocument,
    ProjectSettings, SettingAction, settings::fields, write_document_file,
};
use metatorio_runtime::Runtime;
use serde_json::Value;
use std::{env, fs, path::PathBuf};

fn iron_ore() -> Resource {
    DualVar::entity("iron-ore".into()).into()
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
                flow: DualVar::item(name.into()).into(),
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
                    flow: DualVar::entity(name.as_str().into()).into(),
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
                    flow: DualVar::item(name.into()).into(),
                    penalty: import_cost,
                });
            }
        }
        project.scopes.push(doc);
    }
    let mut runtime = Runtime::from_document(AppDocument::from_projects(vec![project]))?;
    runtime.install_context(id, store)?;
    fs::create_dir_all(&output)?;
    let six = FactoryId(2);
    let strict = runtime.factory_snapshot(ProjectId(1), six)?;
    match strict.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {}) {
        Ok(_) => println!("Nauvis with surface conditions: feasible"),
        Err(error) => println!("Nauvis with surface conditions: {error}"),
    }
    let local = runtime.factory_snapshot(ProjectId(1), FactoryId(6))?;
    let local = local.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})?;
    fs::write(
        output.join("prices-ground.json"),
        serde_json::to_vec(&local)?,
    )?;
    let mut ground = runtime.document_for_save(ProjectId(1))?;
    ground.projects[0].name = "太空探索 · 本地四色与常规表面".into();
    ground.projects[0].scopes.retain(|s| s.id == FactoryId(6));
    write_document_file(&ground, &output.join("ground.metatorio"))?;
    runtime.dispatch(AppMessage::Settings {
        project: ProjectId(1),
        target: None,
        action: SettingAction::replace::<fields::IgnoreSurfaceConditions>(true),
    })?;
    let mut baseline = runtime.document_for_save(ProjectId(1))?;
    write_document_file(&baseline, &output.join("space-exploration.metatorio"))?;
    for (i, doc) in baseline.projects[0].scopes.iter().enumerate() {
        let snapshot = runtime.factory_snapshot(ProjectId(1), doc.id)?;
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
    let snapshot = runtime.factory_snapshot(ProjectId(1), six)?;
    let query = AnalysisQuery::Frontier {
        x: Indicator::Supply(iron_ore()),
        y: Indicator::Power,
        budgets: vec![],
        budget: 64,
        tolerance: 1e-6,
    };
    let report = snapshot.analyze(true, &query, |_, _| {})?;
    fs::write(output.join("frontier.json"), serde_json::to_vec(&report)?)?;
    // Compare the entire file after undo/redo, including unrelated factories.
    if let AnalysisResult::Frontier(f) = &report.result {
        let requested = baseline.projects[0]
            .scopes
            .iter()
            .find(|f| f.id == six)
            .unwrap();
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
                .factory_snapshot(ProjectId(1), six)?
                .analyze_run(true, query.clone(), |_, _| {})?
                .apply(&mut runtime, i)?;
            let selected = runtime.state().read_snapshot().export_document();
            let solved = runtime.solve(ProjectId(1), six)?;
            let cost = verify_delivery(requested, &solved, p)?;
            println!(
                "     replay cost {cost:.8}, {} targets OK",
                requested.targets.len()
            );
            let check = runtime.factory_snapshot(ProjectId(1), six)?.analyze(
                false,
                &AnalysisQuery::RecipeLoss,
                |_, _| {},
            )?;
            let AnalysisResult::RecipeLoss(prices) = check.result else {
                unreachable!()
            };
            assert_eq!(prices.budgets.len(), 2);
            for (b, v) in prices.budgets.iter().zip([p.x, p.y]) {
                assert!(
                    (b.usage.value - v).abs() < 1e-5,
                    "applied metric {} vs {v}",
                    b.usage.value
                );
            }
            if i == 0 {
                let quotes = runtime.factory_snapshot(ProjectId(1), six)?.analyze(
                    false,
                    &AnalysisQuery::RecipeQuotes,
                    |_, _| {},
                )?;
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
            point.projects[0].scopes.retain(|s| s.id == six);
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
    let source = runtime.factory_snapshot(ProjectId(1), full)?;
    let candidates = metatorio_runtime::solve::factory_candidates(&source)?;
    println!("Materialising {} mechanisms", candidates.len());
    source.publish(&mut runtime, &candidates)?;
    let current = runtime.factory_snapshot(ProjectId(1), full)?.analyze(
        false,
        &AnalysisQuery::RecipeLoss,
        |_, _| {},
    )?;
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
    materialised.projects[0].scopes.retain(|s| s.id == full);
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
        let snapshot = runtime.factory_snapshot(ProjectId(1), factory)?;
        let candidates = metatorio_runtime::solve::factory_candidates(&snapshot)?;
        let ids = candidates
            .iter()
            .filter_map(|m| m.components().recipe.map(|r| r.id.as_str()))
            .collect::<std::collections::BTreeSet<_>>();
        println!(
            "{tag}: {} mechanisms, {} distinct recipes",
            candidates.len(),
            ids.len()
        );
        let error = match snapshot.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {}) {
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
        snapshot.publish(&mut runtime, &candidates)?;
        let mut project = runtime.document_for_save(ProjectId(1))?;
        project.projects[0].scopes.retain(|s| s.id == factory);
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
        baseline.projects[0].scopes.len()
    );
    for (name, reference) in &exports {
        runtime.load_document_file(output.join(format!("{name}.metatorio")))?;
        let project = runtime.state().project_rows().last().unwrap();
        assert_ne!(project.id(), ProjectId(1));
        assert_eq!(project.scopes().len(), 1);
        let (scope, _) = project.scopes().next().unwrap();
        let imported = runtime.factory_snapshot(project.id(), scope)?.analyze(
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
    // Keep the report exporter's historical filenames. Only candidate discovery
    // changes. Orders, supplies and the frontier metric still follow Nauvis.
    let project = &mut baseline.projects[0];
    project.name = "太空探索 · 六色科研与轨道候选".into();
    project.scopes.retain(|f| f.id == six);
    project.scopes[0].discover_sites = true;
    write_document_file(&baseline, &output.join("universe.metatorio"))?;
    verify_orbital_candidates(&mut runtime, &output, &query)?;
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
    use metatorio_factorio_model::budget::{Budget, LinearIndicator};
    let metric = LinearIndicator::parse(include_str!(
        "../../../example/extensions/se-script-inputs.json"
    ))?;
    let before = runtime.state().read_snapshot().export_document();
    runtime.dispatch(AppMessage::edit(
        ProjectId(1),
        factory,
        metatorio_factorio_project::ScopeAction::SetBudgets(
            metatorio_factorio_project::BudgetEdit {
                expected: Some(vec![]),
                budgets: vec![Budget {
                    metric: Indicator::Linear(Box::new(metric)),
                    min: None,
                    max: Some(0.),
                    penalty: Some(100.),
                }],
            },
        ),
    ))?;
    let report = runtime.factory_snapshot(ProjectId(1), factory)?.analyze(
        false,
        &AnalysisQuery::RecipeLoss,
        |_, _| {},
    )?;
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
    doc.projects[0].scopes.retain(|s| s.id == factory);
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

/// Compare physical deliveries after trade with the six science orders and
/// the actual purchase of iron ore with the first coordinate of the frontier.
fn verify_delivery(
    factory: &FactoryDocument,
    result: &SolveResult,
    point: &PlanPoint,
) -> Result<f64, Box<dyn std::error::Error>> {
    let SolveStatus::Solved { cost, .. } = result.status else {
        return Err(format!("{} 折点求解失败：{:?}", factory.name, result.status).into());
    };
    assert_eq!(result.scope, factory.id);
    assert!((cost - point.cost).abs() <= 1e-6 * point.cost.abs().max(1.));
    let home = factory.settings.environment().default_location();
    assert_eq!(home, Some(Location::planet("nauvis")));
    assert_eq!(factory.targets.len(), 6);
    for target in &factory.targets {
        let requested = target.flow.balance_key_at(home.as_ref());
        let delivered = result
            .report
            .boundary
            .iter()
            .find(|entry| entry.resource.balance_key_at(None) == requested)
            .ok_or("缺少科研包交付记录")?;
        assert!((delivered.amount - target.amount).abs() < 1e-6);
    }
    let ore = iron_ore().at_default(home.as_ref());
    let purchased: f64 = result
        .report
        .supplies
        .iter()
        .filter(|s| s.resource == ore)
        .map(|s| s.amount)
        .sum();
    assert!((purchased - point.x).abs() < 1e-5);
    assert_eq!(result.report.budgets.len(), 2);
    for (b, v) in result.report.budgets.iter().zip([point.x, point.y]) {
        assert!((b.value - v).abs() < 1e-5 && b.excess < 1e-5);
    }
    Ok(cost)
}

/// Large cargo penalties can destabilise a frontier vertex. Check the
/// selected network both immediately after adoption and after reopening.
fn verify_orbital_candidates(
    runtime: &mut Runtime,
    output: &std::path::Path,
    query: &AnalysisQuery,
) -> Result<(), Box<dyn std::error::Error>> {
    runtime.load_document_file(output.join("universe.metatorio"))?;
    let project = runtime.state().project_rows().last().unwrap();
    let (scope, factory) = project.scopes().next().unwrap();
    assert!(factory.discover_sites());
    let pid = project.id();
    let snapshot = runtime.factory_snapshot(pid, scope)?;
    let report = snapshot.analyze(true, query, |_, _| {})?;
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
    let requested = &baseline.projects.last().unwrap().scopes[0];
    for (index, vertex) in curve.points.iter().enumerate() {
        runtime
            .factory_snapshot(pid, scope)?
            .analyze_run(true, query.clone(), |_, _| {})?
            .apply(runtime, index)?;
        let result = runtime.solve(pid, scope)?;
        let saved = runtime.document_for_save(pid)?;
        let cost = verify_delivery(requested, &result, vertex)?;
        let replay = runtime.factory_snapshot(pid, scope)?.analyze(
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
        let path = output.join(format!("universe-point-{index}.metatorio"));
        write_document_file(&saved, &path)?;
        let mut reopened = Runtime::new();
        reopened.load_document_file(&path)?;
        assert_eq!(reopened.document_for_save(pid)?, saved);
        let game = saved.projects[0].context_id.clone().ok_or("缺少上下文")?;
        reopened.install_context(game, runtime.context_store(pid)?.clone())?;
        let restored = reopened.solve(pid, scope)?;
        let actual = verify_delivery(requested, &restored, vertex)?;
        assert!((actual - cost).abs() <= 1e-6 * cost.abs().max(1.));
        println!(
            "With orbital candidates #{}: replay cost {}, dual {}, 6 targets OK",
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
