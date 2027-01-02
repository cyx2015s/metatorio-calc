//! Import metadata is a discovery rule, not a promise of local self-sufficiency.
//! Keep failures visible while checking every successful plan and metamorphic
//! properties of best-module selection. Never import the target to force a pass.
use super::*;
use metatorio_data::ItemComponent;
#[cfg(feature = "highs")]
use std::io::Write;

#[cfg(feature = "highs")]
const QUALITIES: [&str; 5] = ["normal", "uncommon", "rare", "epic", "legendary"];

#[derive(Debug, Clone)]
struct ImportTarget {
    asset: &'static str,
    item: String,
    planet: String,
    kind: String,
}

fn import_targets() -> &'static [ImportTarget] {
    static TARGETS: OnceLock<Vec<ImportTarget>> = OnceLock::new();
    TARGETS.get_or_init(|| {
        let mut targets = Vec::new();
        for asset in [BASE, MODDED] {
            let raw: Value = serde_json::from_slice(
                &std::fs::read(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../assets")
                        .join(asset),
                )
                .unwrap(),
            )
            .unwrap();
            for (kind, group) in raw.as_object().unwrap() {
                let Some(group) = group.as_object() else {
                    continue;
                };
                for (item, prototype) in group {
                    // ItemComponent supplies a default of nauvis even when the
                    // field was absent. Inspect the raw field first, deliberately.
                    let Some(planet) = prototype["default_import_location"].as_str() else {
                        continue;
                    };
                    if planet == "aquilo" {
                        continue;
                    }
                    if store(asset)
                        .get(PrototypeGroup::Item, item)
                        .and_then(|r| r.component::<ItemComponent>())
                        .is_none()
                    {
                        continue;
                    }
                    assert!(
                        store(asset).get(PrototypeGroup::Planet, planet).is_some(),
                        "{asset}/{item}: unknown import planet {planet}"
                    );
                    targets.push(ImportTarget {
                        asset,
                        item: item.clone(),
                        planet: planet.into(),
                        kind: kind.clone(),
                    });
                }
            }
        }
        targets.sort_by(|a, b| (a.asset, &a.planet, &a.item).cmp(&(b.asset, &b.planet, &b.item)));
        targets
    })
}

#[cfg(feature = "highs")]
fn env_number(name: &str, fallback: usize) -> usize {
    std::env::var(name)
        .ok()
        .map(|s| {
            s.parse()
                .unwrap_or_else(|_| panic!("{name} must be an integer"))
        })
        .unwrap_or(fallback)
}

#[cfg(feature = "highs")]
fn selected_targets() -> Vec<&'static ImportTarget> {
    let wanted = std::env::var("AUTOPLAN_ITEMS").ok();
    let asset = std::env::var("AUTOPLAN_ASSET").ok();
    let targets: Vec<_> = import_targets()
        .iter()
        .filter(|target| {
            asset.as_deref().is_none_or(|asset| target.asset == asset)
                && wanted
                    .as_deref()
                    .is_none_or(|names| names.split(',').any(|name| name.trim() == target.item))
        })
        .collect();
    assert!(
        !targets.is_empty(),
        "no import-location targets match the selection"
    );
    targets
}

#[cfg(feature = "highs")]
fn needs_remote_biter_eggs(item: &ImportTarget) -> bool {
    item.asset == BASE
        && matches!(
            item.item.as_str(),
            "overgrowth-jellynut-soil" | "overgrowth-yumako-soil"
        )
}

// The count is all speed modules in the group, not modules per tower.
fn beacon_layout(count: usize, share: f64, beacon_quality: &str, module_quality: &str) -> Value {
    assert!(count > 0 && share >= 1.0);
    json!([{"beacon":{"id":"beacon","quality":beacon_quality},"count":count,"share":share,
        "modules":[{"module":{"id":"speed-module-3","quality":module_quality},"count":count*2}]}])
}

#[cfg(feature = "highs")]
#[derive(Debug, Clone)]
struct Configuration {
    major: &'static str,
    target: &'static str,
    best: bool,
    layout: usize,
}

#[cfg(feature = "highs")]
impl Configuration {
    fn arguments(&self, item: &ImportTarget) -> Value {
        let beacons = match self.layout {
            0 => json!([]),
            1 => beacon_layout(8, 8.0, self.major, self.major),
            2 => beacon_layout(6, 6.0, self.major, "normal"),
            3 => beacon_layout(12, 8.0, "legendary", self.major),
            _ => unreachable!(),
        };
        json!({"planet":item.planet,"major_quality":self.major,
            "targets":[{"item":item.item,"quality":self.target,"amount":1.0}],
            "modules":{"best":self.best,"quality":self.major},"beacons":beacons})
    }
}

#[cfg(feature = "highs")]
fn report_file(label: &str, offset: usize) -> std::fs::File {
    // Keep each manual run, including partial reports from a failed sweep.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../local");
    std::fs::create_dir_all(&dir).unwrap();
    let (file, path) = tempfile::Builder::new()
        .prefix(&format!("auto-plan-{label}-{offset}-"))
        .suffix(".jsonl")
        .tempfile_in(dir)
        .unwrap()
        .keep()
        .unwrap();
    eprintln!("report: {}", path.display());
    file
}

#[cfg(feature = "highs")]
struct CaseOutcome {
    cost: Option<f64>,
    uncertified: bool,
}

#[cfg(feature = "highs")]
async fn run_case(
    item: &ImportTarget,
    config: &Configuration,
    output: &mut impl Write,
) -> CaseOutcome {
    let mcp = handler(item.asset);
    let args = config.arguments(item);
    let begun = Instant::now();
    eprintln!(
        "planning {}/{}/{}: {config:?}",
        item.asset, item.planet, item.item
    );
    let ids = start(&mcp, args.clone()).await;
    let state = finish(&mcp, &ids).await;
    let plan = &state["auto_plan"];
    let result = &plan["result"];
    let diagnostic = &plan["diagnostic"];
    // A search limit or backend failure gives no proof of infeasibility.
    let solved = plan["status"] == "done";
    let infeasible = plan["status"] == "failed"
        && plan["changed"] == false
        && diagnostic["code"] == "auto-plan-not-solved"
        && diagnostic["reason"] == "infeasible";
    let failure_kind = if solved {
        None
    } else if infeasible {
        Some("infeasible")
    } else {
        Some("solver-error")
    };
    // Flush the terminal state BEFORE asserting, so the failing case survives
    // even a panic in feasibility verification.
    let row = json!({"asset":item.asset,"kind":item.kind,"item":item.item,"planet":item.planet,
        "major_quality":config.major,"target_quality":config.target,"use_best_modules":config.best,
        "layout":config.layout,"arguments":args,"elapsed_ms":begun.elapsed().as_millis(),
        "status":plan["status"],"changed":plan["changed"],"error":plan["error"],
        "diagnostic":diagnostic,"failure_kind":failure_kind,
        "cost":result["status"]["cost"],"report":result["report"]});
    writeln!(output, "{row}").unwrap();
    output.flush().unwrap();
    if solved {
        let cost = assert_solved(&mcp, &ids, &state);
        let runtime = mcp.host.test_runtime().lock().unwrap();
        let project = runtime
            .state()
            .read_project(ProjectId(ids["project"].as_u64().unwrap()))
            .unwrap();
        let (_, factory) = project.factories().next().unwrap();
        assert_eq!(
            factory.factory_environment().prototypes(None).0,
            Some(item.planet.as_str())
        );
        assert_eq!(
            project.setting::<fields::MajorQuality>().unwrap(),
            config.major
        );
        assert_eq!(
            &factory.target(0).0.flow,
            &DualVar::item(IdWithQuality::new(&item.item, config.target))
        );
        let plans = project.setting::<fields::EnumerateBeacons>().unwrap();
        let requested = args["beacons"].as_array().unwrap();
        assert_eq!(plans.len(), requested.len());
        for (plan, requested) in plans.iter().zip(requested) {
            let beacon = &plan.module_config.beacons[0];
            assert_eq!(beacon.count, requested["count"].as_u64().unwrap() as usize);
            assert_eq!(beacon.share, requested["share"].as_f64().unwrap());
            assert_eq!(beacon.modules[0].1, beacon.count * 2);
            assert_eq!(beacon.beacon.quality, requested["beacon"]["quality"]);
            assert_eq!(
                beacon.modules[0].0.quality,
                requested["modules"][0]["module"]["quality"]
            );
        }
        assert_eq!(
            !project
                .setting::<fields::EnumerateModules>()
                .unwrap()
                .is_empty(),
            config.best
        );
        CaseOutcome {
            cost: Some(cost),
            uncertified: false,
        }
    } else {
        assert_eq!(plan["status"], "failed");
        assert_eq!(plan["changed"], false, "{plan}");
        assert_eq!(plan["error"], diagnostic["message"]);
        assert!(plan["error"].as_str().is_some_and(|s| !s.is_empty()));
        CaseOutcome {
            cost: None,
            uncertified: !infeasible,
        }
    }
}

#[cfg(feature = "highs")]
pub(super) async fn run_import_location_sweep() {
    let _permit = GATE.acquire().await.unwrap();
    let offset = env_number("AUTOPLAN_SWEEP_OFFSET", 0);
    let limit = env_number("AUTOPLAN_SWEEP_LIMIT", usize::MAX);
    let mut output = report_file("import-locations", offset);
    let config = Configuration {
        major: "normal",
        target: "normal",
        best: false,
        layout: 0,
    };
    let mut tested = 0;
    let mut solved = 0;
    let mut unexpected = Vec::new();
    for item in selected_targets().into_iter().skip(offset).take(limit) {
        let outcome = run_case(item, &config, &mut output).await;
        let cost = outcome.cost;
        solved += usize::from(cost.is_some());
        if outcome.uncertified || (cost.is_none() && !needs_remote_biter_eggs(item)) {
            unexpected.push(format!("{}/{}/{}", item.asset, item.planet, item.item));
        }
        tested += 1;
    }
    assert!(
        tested > 0 && solved > 0,
        "empty or entirely infeasible import-location survey"
    );
    eprintln!(
        "import-location totals: {solved} solved, {} failed, {tested} tested",
        tested - solved
    );
    assert!(
        unexpected.is_empty(),
        "normal-quality local supply regression(s): {unexpected:#?}"
    );
}

/// Full = 5 major qualities x 5 target qualities x best on/off x 4
/// beacon layouts. Smoke = all 5 qualities on each axis in 20 configurations.
#[cfg(feature = "highs")]
fn configurations(profile: &str) -> Vec<Configuration> {
    let mut cases = Vec::new();
    match profile {
        "full" => {
            for major in QUALITIES {
                for target in QUALITIES {
                    for layout in 0..4 {
                        for best in [false, true] {
                            cases.push(Configuration {
                                major,
                                target,
                                best,
                                layout,
                            });
                        }
                    }
                }
            }
        }
        "smoke" => {
            for quality in QUALITIES {
                for (major, target, layout) in [(quality, "normal", 1), ("normal", quality, 0)] {
                    for best in [false, true] {
                        cases.push(Configuration {
                            major,
                            target,
                            best,
                            layout,
                        });
                    }
                }
            }
        }
        _ => panic!("AUTOPLAN_MATRIX_PROFILE must be full or smoke"),
    }
    cases
}

#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "import-location major/target quality and beacon matrix; run with --release"]
async fn stress_import_location_quality_matrix() {
    let _permit = GATE.acquire().await.unwrap();
    let offset = env_number("AUTOPLAN_MATRIX_OFFSET", 0);
    let limit = env_number("AUTOPLAN_MATRIX_LIMIT", usize::MAX);
    let profile = std::env::var("AUTOPLAN_MATRIX_PROFILE").unwrap_or_else(|_| "full".into());
    let mut output = report_file(&format!("quality-{profile}"), offset);
    let targets = selected_targets();
    let cases = configurations(&profile);
    let mut previous = std::collections::HashMap::new();
    let mut unexpected = Vec::new();
    let mut tested = 0;
    let mut solved = 0;
    let mut ordinal = 0;
    for config in cases {
        for item in &targets {
            let index = ordinal;
            ordinal += 1;
            if index < offset || tested >= limit {
                continue;
            }
            let outcome = run_case(item, &config, &mut output).await;
            let cost = outcome.cost;
            solved += usize::from(cost.is_some());
            tested += 1;
            if outcome.uncertified {
                unexpected.push(format!(
                    "{}/{}/{}: uncertified outcome under {config:?}",
                    item.asset, item.planet, item.item
                ));
            }
            if config.target == "normal" && cost.is_none() && !needs_remote_biter_eggs(item) {
                unexpected.push(format!(
                    "{}/{}/{}: normal target became infeasible under {config:?}",
                    item.asset, item.planet, item.item
                ));
            }
            let key = (
                item.asset,
                item.item.clone(),
                config.major,
                config.target,
                config.layout,
            );
            if !config.best {
                previous.insert(key, cost);
            } else if let Some(Some(baseline)) = previous.get(&key) {
                // With best modules the empty-module candidate remains available:
                // adding candidates cannot turn a solved task into an infeasible
                // one or increase the optimal cost.
                match cost {
                    Some(cost) if cost <= *baseline + baseline.abs().max(1.0) * 1e-5 => {}
                    _ => unexpected.push(format!(
                        "{key:?}: without modules={baseline}, with modules={cost:?}"
                    )),
                }
            }
        }
    }
    assert!(tested > 0, "empty quality matrix shard");
    eprintln!(
        "quality matrix totals: {solved} solved, {} failed, {tested} tested",
        tested - solved
    );
    assert!(
        unexpected.is_empty(),
        "quality matrix solver/normal-target/best-module regression(s): {unexpected:#?}"
    );
}

#[cfg(feature = "highs")]
async fn standard_beacon_regression(item_name: &str, best: bool) {
    let _permit = GATE.acquire().await.unwrap();
    let item = import_targets()
        .iter()
        .find(|t| t.asset == BASE && t.item == item_name)
        .unwrap();
    let mut output = Vec::new();
    let config = Configuration {
        major: "normal",
        target: "normal",
        best,
        layout: 1,
    };
    assert!(
        run_case(item, &config, &mut output).await.cost.is_some(),
        "standard beacon regression for {item_name}, best={best}: {}",
        String::from_utf8_lossy(&output)
    );
}

/// The specialty smoke sweep previously left these cases
/// unproved (singular hints, dense row guards, or exhausted search budgets).
#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "full specialty recovery sweep, including the unfinished legendary seed case"]
async fn specialty_smoke_internal_errors_have_certified_outcomes() {
    let _permit = GATE.acquire().await.unwrap();
    let mut output = report_file("specialty-certified-outcomes", 0);
    let mut cases = vec![
        (BASE, "recycler", "uncommon", false),
        (BASE, "overgrowth-jellynut-soil", "epic", true),
        (BASE, "overgrowth-yumako-soil", "epic", true),
        (BASE, "artificial-yumako-soil", "epic", true),
        (BASE, "overgrowth-yumako-soil", "legendary", true),
        (BASE, "overgrowth-jellynut-soil", "legendary", true),
    ];
    for target in ["rare", "epic", "legendary"] {
        for best in [false, true] {
            cases.push((MODDED, "stack-inserter", target, best));
        }
    }
    cases.push((BASE, "yumako-seed", "legendary", true));
    let mut uncertified = Vec::new();
    for (asset, name, target, best) in cases {
        let item = import_targets()
            .iter()
            .find(|t| t.asset == asset && t.item == name)
            .unwrap();
        let config = Configuration {
            major: "normal",
            target,
            best,
            layout: 0,
        };
        let outcome = run_case(item, &config, &mut output).await;
        if outcome.uncertified {
            uncertified.push(format!("{name}, {config:?}"));
        }
    }
    assert!(
        uncertified.is_empty(),
        "uncertified specialty outcomes: {uncertified:?}"
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "full heavily modded asset solver regression"]
async fn modded_stack_inserter_quality_solver_regression() {
    let _permit = GATE.acquire().await.unwrap();
    let item = import_targets()
        .iter()
        .find(|t| t.asset == MODDED && t.item == "stack-inserter")
        .unwrap();
    let mut output = report_file("specialty-modded-stack", 0);
    let mut uncertified = Vec::new();
    for target in ["rare", "epic", "legendary"] {
        for best in [false, true] {
            let config = Configuration {
                major: "normal",
                target,
                best,
                layout: 0,
            };
            if run_case(item, &config, &mut output).await.uncertified {
                uncertified.push(format!("{config:?}"));
            }
        }
    }
    assert!(
        uncertified.is_empty(),
        "uncertified modded stack outcomes: {uncertified:?}"
    );
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn agricultural_science_best_modules_standard_beacons_regression() {
    standard_beacon_regression("agricultural-science-pack", true).await;
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn electromagnetic_science_no_modules_standard_beacons_regression() {
    standard_beacon_regression("electromagnetic-science-pack", false).await;
}

/// Match the supplied project: legendary machines/modules, two beacon layouts,
/// ignored productivity bonuses, strict supply and strict output. Keep each
/// quality's outcome even when another case exhausts its solver budget.
#[cfg(feature = "highs")]
#[tokio::test]
#[ignore = "full strict-output Fulgora quality comparison"]
async fn fulgora_strict_quality_comparison() {
    use metatorio_factorio_model::{FlowTarget, TargetId};
    use metatorio_factorio_project::AppDocument;
    use metatorio_runtime::Runtime;
    let _permit = GATE.acquire().await.unwrap();
    let template: AppDocument =
        serde_json::from_str(include_str!("fixtures/fulgora-strict-quality.json")).unwrap();
    let qualities = ["normal", "legendary", "uncommon", "mixed"];
    let requested = std::env::var("FULGORA_TEST_QUALITY").ok();
    if let Some(quality) = requested.as_deref() {
        assert!(
            qualities.contains(&quality),
            "unknown Fulgora quality: {quality}"
        );
    }
    let label =
        std::env::var("FULGORA_TEST_REPORT").unwrap_or_else(|_| "fulgora-strict-quality".into());
    let mut output = report_file(&label, 0);
    let context = if let Some(path) = std::env::var_os("FULGORA_CONTEXT_DUMP") {
        let dump = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        PrototypeStore::load(&dump).unwrap()
    } else {
        store(BASE).clone()
    };
    let mut failed = Vec::new();
    for quality in qualities {
        if requested.as_deref().is_some_and(|wanted| wanted != quality) {
            continue;
        }
        let mut document = template.clone();
        let project = &mut document.projects[0];
        let project_id = project.id;
        let factory = project.factories_mut().next().unwrap();
        let factory_id = factory.id;
        assert!(factory.strict_source && factory.strict_sink);
        if quality != "mixed" {
            factory.target_expressions.clear();
            factory.targets = vec![FlowTarget {
                id: TargetId(10000),
                flow: DualVar::item(IdWithQuality::new("electromagnetic-science-pack", quality))
                    .into(),
                amount: 240.0,
            }];
        }
        let mut runtime = Runtime::from_document(document).unwrap();
        runtime
            .install_context("asset".into(), context.clone())
            .unwrap();
        let begun = Instant::now();
        eprintln!("[FULGORA-STRICT] quality={quality} amount=240");
        let result = runtime.auto_plan(project_id, factory_id);
        let record = match result {
            Ok(result) => {
                assert!(matches!(result.status, SolveStatus::Solved { .. }));
                json!({"quality":quality,"status":"solved","result":result})
            }
            Err(error) => {
                failed.push(format!("{quality}: {error}"));
                json!({"quality":quality,"status":"failed","error":error.to_string()})
            }
        };
        let mut record = record;
        record["elapsed_ms"] = json!(begun.elapsed().as_millis());
        serde_json::to_writer(&mut output, &record).unwrap();
        writeln!(&mut output).unwrap();
        output.flush().unwrap();
        eprintln!(
            "[FULGORA-STRICT] quality={quality} status={} ms={}",
            record["status"], record["elapsed_ms"]
        );
    }
    assert!(failed.is_empty(), "strict Fulgora failures: {failed:?}");
}

#[cfg(feature = "highs")]
#[tokio::test]
async fn legendary_machines_do_not_supply_missing_product_quality() {
    let _permit = GATE.acquire().await.unwrap();
    let mut report = Vec::new();
    for name in [
        "metallurgic-science-pack",
        "agricultural-science-pack",
        "electromagnetic-science-pack",
    ] {
        let item = import_targets()
            .iter()
            .find(|t| t.asset == BASE && t.item == name)
            .unwrap();
        for quality in ["uncommon", "legendary"] {
            let config = Configuration {
                major: "legendary",
                target: quality,
                best: false,
                layout: 0,
            };
            let outcome = run_case(item, &config, &mut report).await;
            assert!(
                outcome.cost.is_none() && !outcome.uncertified,
                "expected infeasibility without a quality source for {name}/{quality}: {}",
                String::from_utf8_lossy(&report)
            );
        }
    }
    let report = String::from_utf8(report).unwrap();
    assert_eq!(report.lines().count(), 6);
    for line in report.lines() {
        let failure: Value = serde_json::from_str(line).unwrap();
        assert_eq!(failure["failure_kind"], "infeasible");
        assert_eq!(failure["diagnostic"]["code"], "auto-plan-not-solved");
        assert_eq!(failure["diagnostic"]["reason"], "infeasible");
    }
}

#[test]
fn explicit_import_locations_include_subtypes_and_exclude_aquilo() {
    let targets = import_targets();
    assert_eq!(targets.iter().filter(|t| t.asset == BASE).count(), 45);
    assert_eq!(targets.iter().filter(|t| t.asset == MODDED).count(), 1);
    assert!(targets.iter().all(|t| t.planet != "aquilo"));
    assert!(targets.iter().all(|t| t.item != "iron-plate")); // absent raw field, defaulted by ItemComponent
    for (item, kind, planet) in [
        ("yumako", "capsule", "gleba"),
        ("tesla-ammo", "ammo", "fulgora"),
        ("teslagun", "gun", "fulgora"),
        ("foundry", "item", "vulcanus"),
    ] {
        assert!(
            targets
                .iter()
                .any(|t| t.asset == BASE && t.item == item && t.kind == kind && t.planet == planet)
        );
    }
}

#[test]
fn beacon_groups_use_total_modules_and_share_building_count() {
    let prototype = store(BASE);
    let game = metatorio_core::GameState {
        qualities: prototype.quality_order().to_vec(),
        max_quality: 4,
        ..Default::default()
    };
    let ctx = metatorio_core::Context::new(prototype, &game);
    let config = |count, share, modules| ModuleConfig {
        modules: Vec::new(),
        beacons: vec![BeaconConfig {
            beacon: IdWithQuality::new("beacon", "normal"),
            count,
            share,
            modules: vec![(IdWithQuality::new("speed-module-3", "normal"), modules)],
        }],
    };
    let full = config(8, 8.0, 16);
    let sparse = config(8, 8.0, 2);
    let id = "assembling-machine-2";
    let host = metatorio_core::modules::machine_host(prototype, id).unwrap();
    let speed = |cfg: &ModuleConfig| cfg.combined_effect(&ctx, id, host).total().speed;
    let full_speed = speed(&full);
    assert!(full_speed > 0.0);
    assert!((full_speed - speed(&sparse) * 8.0).abs() < 1e-9);
    assert!(
        (full.beacon_watts(&ctx, host) - config(1, 1.0, 2).beacon_watts(&ctx, host)).abs() < 1e-9
    );
    for (count, share) in [(6, 6.0), (8, 8.0), (12, 8.0)] {
        let args = beacon_layout(count, share, "normal", "normal");
        assert_eq!(args[0]["modules"][0]["count"], count * 2);
        assert!(args[0]["share"].as_f64().unwrap() >= 1.0);
    }
}
