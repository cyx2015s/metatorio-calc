//! An independent producer with two modes on the same mod-owned chest.
//! The game dump has no recipe to make plates. Only the downstream press
//! is a native recipe and eligible for delayed module pricing.
#![cfg(feature = "highs")]

#[path = "process_families/facets.rs"]
mod facets;
#[path = "support/planner.rs"]
mod planner;
#[path = "process_families/quality.rs"]
mod quality;
#[path = "process_families/research.rs"]
mod research;
#[path = "process_families/resources.rs"]
mod resources;
#[path = "process_families/terrain.rs"]
mod terrain;

use ecs_app::App;
use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, LocalActivity, LocatedDualVar, Location, Process,
    ProcessKey, Processes,
    expand::{expand, port_flows, port_flows_components},
};
use metatorio_data::store::{PrototypeCatalog, PrototypeStore};
use metatorio_games::{Games, Preference, Provider, Source};
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::{
    analysis::{AnalysisQuery, AnalysisResult, AnalysisScope},
    factorio::{
        self,
        processes::{self, Mechanism},
    },
    solve::PlanMethod,
    *,
};
use planner::PlanMode;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

// The Rust provider and the Lua example work against the same customer order.
const DUMP: &[u8] = include_bytes!("../../../example/extensions/sorter/dump.json");
const SAMPLE: Source<'static> = Source {
    document: include_str!("../../../example/extensions/sorter/sample.metatorio"),
    data: Some(DUMP),
};

fn raw() -> Value {
    serde_json::from_slice(DUMP).unwrap()
}

fn item(name: &str) -> DualVar {
    DualVar::Item(name.into())
}

#[derive(Default)]
struct Sorter {
    calls: Arc<AtomicUsize>,
    fault: &'static str,
    tile: Option<&'static str>,
    permit: Option<processes::ResourceId>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Drive {
    Fast,
    Quiet,
}

impl Mechanism for Sorter {
    type Choice = Drive;
    type Output = Process;
    fn generate(&self, source: &PrototypeCatalog) -> Result<Vec<Drive>, String> {
        if source.entity("sorter").is_none() {
            return Ok(vec![]);
        }
        Ok(vec![
            Drive::Fast,
            if self.fault == "duplicate" {
                Drive::Fast
            } else {
                Drive::Quiet
            },
        ])
    }

    fn expand(&self, data: &PrototypeCatalog, drive: &Drive) -> Result<Process, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let (q, watts) = match drive {
            Drive::Fast => (3., 3e6),
            Drive::Quiet if self.fault == "missing" => return Err("incomplete".into()),
            Drive::Quiet => (1., 0.5e6),
        };
        let mut p = Process {
            required_tile: self.tile.map(str::to_owned),
            machine: if data.entity("sorter-2").is_some() {
                "sorter-2"
            } else {
                "sorter"
            }
            .into(),
            watts,
            ports: vec![
                (item("ore"), -q),
                (item("plate"), q),
                (item("die"), -2. * q),
                (item("die"), 2. * q),
            ],
        };
        if let Some(id) = &self.permit {
            p.ports.push((DualVar::Resource(id.clone()), -q));
        }
        match self.fault {
            "free" => p.machine = "press".into(),
            "grade" => p.machine.quality = "missing".into(),
            "cost" => p.watts = -1.,
            "hidden" => p.ports.push((DualVar::Electricity, 1.)),
            "private" => p.ports.push((DualVar::HeatSupply, 1.)),
            "internal" => p.ports.push((DualVar::private::<Sorter>(1), 1.)),
            "custom" => p.ports.push((
                DualVar::Custom {
                    name: "permit".into(),
                },
                1.,
            )),
            "unknown" => p.ports.push((item("missing"), 1.)),
            "twice" => p.ports.push((item("die"), 1.)),
            "nan" => p.ports[0].1 = f64::NAN,
            _ => (),
        }
        Ok(p)
    }
}

fn installed(producer: impl Mechanism, revision: u32) -> Games {
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::provider(
        "sorter",
        revision,
        "Sorting",
        "Scripted press feed",
        producer,
    ));
    app.try_finish(Games::assemble).unwrap()
}

fn document() -> Value {
    let mut sample: Value = serde_json::from_str(SAMPLE.document).unwrap();
    sample["projects"][0]["context_id"] = json!("book");
    json!({"projects": sample["projects"].take()})
}

// In-memory variations can introduce new capabilities. The file decoder
// checks the manifest when the workspace is saved and opened again.
fn setup(mut doc: Value, games: Games, dump: Value) -> Runtime {
    assert!(doc.get("schema_version").is_none());
    let projects = serde_json::from_value(doc["projects"].take()).unwrap();
    mount(AppDocument::from_projects(projects), games, dump)
}

fn reopen(saved: Value, games: Games, dump: Value) -> Runtime {
    let file = ProjectImport::parse(&saved.to_string()).unwrap();
    mount(file.into_document().unwrap(), games, dump)
}

fn mount(document: AppDocument, games: Games, dump: Value) -> Runtime {
    let mut rt = Runtime::from_document(document).unwrap();
    rt.install_games(games).unwrap();
    let store = PrototypeStore::load_with(&dump, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("book".into(), store).unwrap();
    rt
}

fn close(cost: f64, expected: f64) {
    assert!((cost - expected).abs() < 1e-8, "{cost} != {expected}");
}

fn check_loads(
    rt: &Runtime,
    scope: AnalysisScope,
    loads: impl IntoIterator<Item = (MechanicId, f64, f64)>,
) {
    let site = (scope == U.into()).then(|| Location::planet("nauvis"));
    let rows = rt.state().read_scope(P, scope).unwrap();
    let mut expected =
        std::collections::BTreeMap::from([("fast", 1.), ("quiet", 3.), ("gear", 3.)]);
    assert_eq!(rows.len(), expected.len());
    for (id, amount, cost) in loads {
        let row = rows.rows().find(|row| row.id == id).unwrap();
        assert!(row.enabled);
        assert_eq!(row.location, site.as_ref());
        let local = row.local().unwrap();
        let key = match (local.process, local.recipe) {
            (Some(process), None) => {
                assert_eq!(local.machine.unwrap(), &IdWithQuality::from("sorter"));
                assert!(matches!(process.id.as_str(), "fast" | "quiet"));
                process.id.as_str()
            }
            (None, Some(recipe)) => {
                assert_eq!(recipe, &IdWithQuality::from("gear"));
                assert_eq!(local.machine.unwrap(), &IdWithQuality::from("press"));
                assert_eq!(
                    local.modules.unwrap().modules,
                    [IdWithQuality::from("fast")]
                );
                "gear"
            }
            _ => panic!("unexpected mechanism {id:?} in {scope:?}"),
        };
        close(cost, 1.);
        close(amount, expected.remove(key).unwrap());
    }
    assert!(expected.is_empty(), "{scope:?} missing loads: {expected:?}");
}

fn check_replay(rt: &mut Runtime) {
    let SolveStatus::Solved {
        cost, mechanics, ..
    } = rt.solve_factory(P, F).unwrap().status
    else {
        panic!()
    };
    close(cost, 10.);
    check_loads(
        rt,
        F.into(),
        mechanics
            .into_iter()
            .map(|m| (m.mechanic, m.amount, m.cost)),
    );
    let UniverseSolveStatus::Solved {
        cost, mechanics, ..
    } = rt.solve_universe(P, U).unwrap().status
    else {
        panic!()
    };
    close(cost, 10.);
    check_loads(
        rt,
        U.into(),
        mechanics.into_iter().map(|m| {
            assert_eq!(m.location, Location::planet("nauvis"));
            (m.mechanic, m.amount, m.cost)
        }),
    );
}

fn check_prices(rt: &Runtime) {
    // Near q=6 gears/s and B=4.5 MW, 3x+y=q and 3x+y/2=B.
    // Presses and ore each cost q/2, so x+y+q = (8q-4B)/3.
    for (scope, site) in [
        (F.into(), None),
        (U.into(), Some(Location::planet("nauvis"))),
    ] {
        let result = rt
            .analysis_snapshot(P, scope)
            .unwrap()
            .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = result.result else {
            panic!()
        };
        close(prices.cost, 10.);
        close(prices.dual_cost, 10.);
        let [target] = prices.target_prices.as_slice() else {
            panic!("{prices:?}")
        };
        let [term] = target.terms.as_slice() else {
            panic!("{target:?}")
        };
        assert_eq!(term.resource.flow, item("gear"));
        assert_eq!(term.resource.location, site);
        close(target.constant, 6.);
        close(term.coefficient, 1.);
        close(target.price, 8. / 3.);
        let [power] = prices.budgets.as_slice() else {
            panic!("{prices:?}")
        };
        assert_eq!(power.budget.metric, analysis::Indicator::Power);
        close(power.usage.value, 4.5);
        close(power.max_price.unwrap(), -4. / 3.);
    }
}

fn check_saved_modes(file: &Value) {
    let project = &file["projects"][0];
    for scope in ["factories", "universes"] {
        let rows = project[scope][0]["mechanics"].as_array().unwrap();
        let mut expected = std::collections::BTreeSet::from(["fast", "quiet"]);
        for row in rows {
            let mut machine = &row["mechanic"];
            if scope == "universes" {
                assert_eq!(machine["type"], "local");
                assert_eq!(machine["location"], json!(Location::planet("nauvis")));
                machine = &machine["mechanic"];
            }
            if machine["type"] == "process" {
                let id = machine["process"]["id"].as_str().unwrap();
                assert!(expected.remove(id), "{scope}: {machine}");
                assert_eq!(
                    *machine,
                    json!({
                        "type":"process", "machine":{"id":"sorter","quality":"normal"},
                        "process":{"provider":"sorter","revision":3,"id":id}
                    })
                );
            }
        }
        assert!(expected.is_empty(), "{scope} missing modes: {expected:?}");
    }
}

#[test]
fn installed_processes_survive_planning_pricing_and_document_round_trip() {
    // 3x + y = 6 at minimum cost. The 4.5 MW cap implies x <= 1,
    // so x + y >= 4. Three fast-module presses plus six purchased
    // ore at 0.5 each give a lower bound of 10, attained at (1,3).
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let family = Sorter::default();
        let calls = family.calls.clone();
        let games = installed(family, 3);
        let mut rt = setup(document(), games.clone(), raw());
        mode.install(&mut rt);
        let local = rt.auto_plan(P, F).unwrap();
        let joint = rt.auto_plan_universe(P, U).unwrap();
        for plan in [local.report.plan.unwrap(), joint.report.plan.unwrap()] {
            close(plan.objective, 10.);
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(plan.method, PlanMethod::ColumnGeneration{added_columns,..} if added_columns>0),
                    "{:?}",
                    plan.method
                ),
            }
        }
        check_replay(&mut rt);
        rt.undo().unwrap();
        assert!(rt.state().read_scope(P, U.into()).unwrap().is_empty());
        rt.redo().unwrap();
        check_replay(&mut rt);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("order.metatorio");
        let saved = rt.document_for_save(P).unwrap();
        write_document_file(&saved, &path).unwrap();
        check_saved_modes(&parse_document_file(&path).unwrap());
        let loaded = ProjectImport::read(&path).unwrap().into_document().unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "exactly one physical expansion per key"
        );
        let mut reloaded = mount(loaded.clone(), games.clone(), raw());
        check_replay(&mut reloaded);
        check_prices(&reloaded);
        assert_eq!(calls.load(Ordering::Relaxed), 4);
        for alternative in [factorio::bundled(), installed(Sorter::default(), 4)] {
            let mut broken = mount(loaded.clone(), alternative, raw());
            let before = broken.state().read_snapshot();
            let store = broken.context_store_by_id("book").unwrap();
            for scope in [F.into(), U.into()] {
                let rows = broken.state().read_scope(P, scope).unwrap();
                let keys: Vec<_> = rows
                    .rows()
                    .filter_map(|row| row.local().unwrap().process)
                    .collect();
                assert_eq!(keys.len(), 2);
                for key in keys {
                    assert_eq!(key.revision, 3);
                    assert!(key.get(store).is_err(), "{key}");
                }
            }
            assert!(broken.solve_factory(P, F).is_err());
            assert!(broken.solve_universe(P, U).is_err());
            assert!(broken.auto_plan(P, F).is_err());
            assert!(broken.auto_plan_universe(P, U).is_err());
            assert!(before.is_current(broken.state()));
            assert_eq!(broken.document_for_save(P).unwrap(), saved);
        }
    }
}

#[test]
fn candidate_frontier_cannot_replace_enabled_retired_processes() {
    let mut old = setup(document(), installed(Sorter::default(), 3), raw());
    for scope in [F.into(), U.into()] {
        old.auto_plan_scope(P, scope).unwrap();
    }
    let saved = old.document_for_save(P).unwrap();
    let mut rt = mount(saved.clone(), installed(Sorter::default(), 4), raw());
    let adopt = |rt: &mut Runtime, scope| {
        let query = AnalysisQuery::Frontier {
            x: analysis::Indicator::Cost,
            y: analysis::Indicator::Power,
            budgets: rt.state().read_scope(P, scope).unwrap().budgets().to_vec(),
            budget: 16,
            tolerance: 1e-7,
        };
        let run = rt
            .analysis_snapshot(P, scope)?
            .analyze_run(true, query, |_, _| {})?;
        let AnalysisResult::Frontier(frontier) = &run.report().result else {
            panic!()
        };
        close(frontier.points[0].cost, 10.);
        close(frontier.points[0].y, 4.5);
        run.apply(rt, 0)
    };

    // The new provider offers the same modes on the same machine. Replacing
    // the whole list must not silently upgrade an enabled authored choice.
    let before = rt.input_version();
    for scope in [F.into(), U.into()] {
        assert!(adopt(&mut rt, scope).is_err(), "{scope:?}");
        assert_eq!(rt.input_version(), before);
        assert_eq!(rt.document_for_save(P).unwrap(), saved);
    }

    for scope in [F.into(), U.into()] {
        let modes = |rt: &Runtime, revision| {
            let rows = rt.state().read_scope(P, scope).unwrap();
            let mut ids = Vec::new();
            for row in rows.rows() {
                if let Some(key) = row.local().unwrap().process {
                    assert!(row.enabled);
                    assert_eq!(key.provider, "sorter");
                    assert_eq!(key.revision, revision);
                    ids.push(row.id);
                }
            }
            assert_eq!(ids.len(), 2);
            ids
        };
        for mechanic in modes(&rt, 3) {
            rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                    mechanic,
                    enabled: false,
                }),
            ))
            .unwrap();
        }
        assert!(adopt(&mut rt, scope).unwrap().changed);
        modes(&rt, 4);
    }
    check_replay(&mut rt);
}

#[test]
fn editor_changes_only_the_selected_mode_and_distinguishes_disabled_aliases() {
    let mut doc = document();
    // Existing disabled rows are exclusions only in preserve mode.
    doc["projects"][0]["planning"]["preserve_existing_mechanics"] = json!(true);
    let mut rt = setup(doc, installed(Sorter::default(), 3), raw());
    let key = |id: &str| ProcessKey {
        provider: "sorter".into(),
        id: id.into(),
        revision: 3,
    };
    let quiet = NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(key("quiet"))));
    let add = AppMessage::edit(P, F, quiet.at(None));
    let id = rt.dispatch(add).unwrap().created.mechanics[0];
    let edit = |action| {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: id,
                action,
            },
        )
    };
    rt.dispatch(edit(MechanicAction::Select(SelectionEdit::Process(key(
        "fast",
    )))))
    .unwrap();
    for action in [
        MechanicAction::Select(SelectionEdit::Machine("press".into())),
        MechanicAction::Select(SelectionEdit::Process(key("bogus"))),
    ] {
        assert!(rt.dispatch(edit(action)).is_err());
    }
    let before = rt.state().read_snapshot();
    assert!(
        rt.dispatch(AppMessage::edit(
            P,
            F,
            NewMechanic {
                kind: MechanicKind::Process.into(),
                fields: vec![
                    MechanicAction::Select(SelectionEdit::Process(key("quiet"))),
                    MechanicAction::Select(SelectionEdit::Process(key("fast")))
                ],
            }
            .replace(id)
        ))
        .is_err()
    );
    assert!(before.is_current(rt.state()));
    let row = rt
        .state()
        .read_scope(P, F.into())
        .unwrap()
        .row(0)
        .local()
        .unwrap();
    assert_eq!(row.machine.unwrap().id, "sorter");
    assert_eq!(row.process.unwrap().id, "fast");
    // The same extension may choose another host in a different mod set.
    // An active row must be rebound explicitly, a disabled operating point
    // must stay excluded without silently rewriting the recorded device.
    let updated = |rt: &Runtime| {
        let mut dump = raw();
        dump["container"]["sorter-2"] = dump["container"]["sorter"].clone();
        mount(
            rt.document_for_save(P).unwrap(),
            installed(Sorter::default(), 3),
            dump,
        )
    };
    assert!(updated(&rt).auto_plan(P, F).is_err());
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: id,
            enabled: false,
        }),
    ))
    .unwrap();
    let mut changed = updated(&rt);
    for (rt, device) in [(&mut rt, "sorter"), (&mut changed, "sorter-2")] {
        let plan = rt.auto_plan(P, F).unwrap().report.plan.unwrap();
        close(plan.objective, 12.); // Six quiet lanes, three presses and ore.
        let rows = rt.state().read_scope(P, F.into()).unwrap();
        assert!(!rows.row(0).enabled);
        assert_eq!(rows.row(0).local().unwrap().machine.unwrap().id, "sorter");
        assert_eq!(
            rows.rows()
                .filter(|r| r.enabled)
                .filter_map(|r| {
                    let c = r.local()?;
                    Some((c.process?.id.as_str(), c.machine?.id.as_str()))
                })
                .collect::<Vec<_>>(),
            [("quiet", device)]
        );
    }
}

#[test]
fn recalibrated_zero_cannot_duplicate_or_reenable_a_disabled_mode() {
    struct Dial([f64; 2]);

    impl Mechanism for Dial {
        type Choice = [f64; 1];
        type Output = Process;
        fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<Self::Choice>, String> {
            Ok(self.0.map(|offset| [offset]).into())
        }
        fn expand(
            &self,
            data: &PrototypeCatalog,
            &[offset]: &Self::Choice,
        ) -> Result<Process, String> {
            let drive = if offset == 0. {
                Drive::Fast
            } else {
                Drive::Quiet
            };
            Sorter::default().expand(data, &drive)
        }
    }

    let bad = Runtime::with_games(installed(Dial([-0., 0.]), 3)).unwrap();
    assert!(PrototypeStore::load_with(&raw(), |b| bad.catalog_passes().attach(b)).is_err());

    let mut doc = document();
    doc["projects"][0]["planning"]["preserve_existing_mechanics"] = json!(true);
    let mut rt = setup(doc, installed(Dial([0., 1.]), 3), raw());
    let legacy: ProcessKey =
        serde_json::from_value(json!({"provider":"sorter","revision":3,"id":"[-0.0]"})).unwrap();
    let add = NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(legacy)));
    let mechanic = rt
        .dispatch(AppMessage::edit(P, F, add.at(None)))
        .unwrap()
        .created
        .mechanics[0];
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic,
            enabled: false,
        }),
    ))
    .unwrap();
    let saved = serde_json::to_value(rt.document_for_save(P).unwrap()).unwrap();
    let mut restored = reopen(saved, installed(Dial([-0., 1.]), 3), raw());
    for session in [&mut rt, &mut restored] {
        close(
            session
                .auto_plan(P, F)
                .unwrap()
                .report
                .plan
                .unwrap()
                .objective,
            12.,
        );
        assert!(
            !session
                .state()
                .read_scope(P, F.into())
                .unwrap()
                .row(0)
                .enabled
        );
    }
}

#[test]
fn editor_and_delivery_share_equipment_and_gross_returns() {
    let mut data = raw();
    data["container"]["sorter"]["heating_energy"] = json!("2kJ");
    let rt = setup(document(), installed(Sorter::default(), 3), data);
    let store = rt.context_store_by_id("book").unwrap();
    let selected = Processes::choices(store)
        .find(|m| m.process.id == "fast")
        .unwrap();
    let row = LocalActivity::process(selected);
    let game = GameState {
        entities_require_heating: true,
        ..Default::default()
    };
    let ctx = Context::new(store, &game);
    let [column] = expand([((), &row)], &ctx)
        .variables
        .try_into()
        .unwrap_or_else(|_: Vec<_>| panic!());
    assert_eq!(column.cost, 1.);
    assert_eq!(column.flow[&DualVar::Electricity], -3e6);
    assert_eq!(column.flow[&item("plate")], 3.);
    assert!(!column.flow.contains_key(&item("die")));
    let gross = port_flows(&row, &ctx).unwrap();
    assert_eq!(gross[0][&item("die")], -6.);
    assert_eq!(gross[1][&item("die")], 6.);
    assert_eq!(gross[0][&DualVar::Electricity], -3e6);
    assert_eq!(gross[0][&DualVar::Heat], -120_000.);
    assert_eq!(column.flow[&DualVar::Heat], gross[0][&DualVar::Heat]);
}

fn reject_family(games: Games, fault: &str) {
    let rt = Runtime::with_games(games).unwrap();
    let error = PrototypeStore::load_with(&raw(), |b| rt.catalog_passes().attach(b)).unwrap_err();
    assert_eq!(error.succeeded, 0, "{fault}: {error}");
    assert!(
        error
            .failures
            .iter()
            .any(|(kind, _, reason)| kind == "extension" && reason.contains("sorter")),
        "{fault}: {error}"
    );
}

#[test]
fn invalid_or_incomplete_declarations_never_publish_a_partial_catalog() {
    for fault in [
        "duplicate",
        "missing",
        "free",
        "grade",
        "cost",
        "hidden",
        "private",
        "internal",
        "custom",
        "unknown",
        "twice",
        "nan",
    ] {
        let games = installed(
            Sorter {
                fault,
                ..Default::default()
            },
            3,
        );
        reject_family(games, fault);
    }
}

#[test]
fn standalone_plan_and_committed_rows_publish_the_same_selections() {
    let games = installed(Sorter::default(), 3);
    let mut rt = setup(document(), games.clone(), raw());
    rt.auto_plan(P, F).unwrap();
    rt.auto_plan_universe(P, U).unwrap();
    check_replay(&mut rt);
    for (selection, scope) in [("{}", F.into()), (r#"{"scope":{"universe":3}}"#, U.into())] {
        let open = games.open("factorio", SAMPLE, selection).unwrap();
        let result = open.run(Some("plan"), None, "{}").unwrap().result;
        let result = &result["result"];
        close(result["report"]["plan"]["objective"].as_f64().unwrap(), 10.);
        let mut published = result["mechanics"].as_array().unwrap().clone();
        let rows = rt.state().read_scope(P, scope).unwrap();
        assert_eq!(published.len(), rows.len());
        let press = published
            .iter()
            .find(|r| r["mechanic"]["recipe"]["id"] == "gear")
            .unwrap();
        assert_eq!(
            press["mechanic"]["modules"]["modules"],
            json!([{"id":"fast","quality":"normal"}])
        );
        for row in rows.rows() {
            let saved = row.editor_row();
            let expected = json!(editor::PlanSelection {
                location: saved.location,
                mechanic: saved.mechanic,
            });
            let index = published
                .iter()
                .position(|row| row == &expected)
                .unwrap_or_else(|| panic!("{expected} missing from {published:?}"));
            published.swap_remove(index);
        }
        assert!(published.is_empty(), "{scope:?}: {published:?}");
    }
}

#[test]
fn preferences_and_receipts_bind_the_actual_provider_set_in_both_hosts() {
    let games = installed(Sorter::default(), 3);
    let mut disabled = games.clone();
    disabled
        .set_preference("factorio", "processes", Preference::Disabled)
        .unwrap();
    let mut rt = setup(document(), games.clone(), raw());
    let before = rt.solve_snapshot_inputs(P, F).unwrap();
    assert!(rt.install_games(disabled.clone()).is_err());
    assert!(rt.install_games(installed(Sorter::default(), 3)).is_err());
    assert!(before.current(&rt));
    let mut other = Runtime::with_games(disabled.clone()).unwrap();
    assert!(
        other
            .install_context(
                "other".into(),
                rt.context_store_by_id("book").unwrap().clone()
            )
            .is_err()
    );
    let mut doc: Value = serde_json::from_str(SAMPLE.document).unwrap();
    doc["projects"][0]["context_id"] = json!(metatorio_data::dump::Source::new(DUMP).id());
    let doc = doc.to_string();
    let source = Source {
        document: &doc,
        data: Some(DUMP),
    };
    for (games, expected) in [(games, 2), (disabled, 0)] {
        let open = games.open("factorio", source, "{}").unwrap();
        let project = open.read::<factorio::Project>().unwrap();
        assert_eq!(Processes::choices(project.store()).count(), expected);
        let workspace = setup(document(), games, raw());
        assert_eq!(
            Processes::choices(workspace.context_store_by_id("book").unwrap()).count(),
            expected
        );
    }
}

#[test]
fn disabled_contributions_do_not_execute_or_leak_into_another_family() {
    let mut app = App::new().add(factorio::install);
    let disabled = Sorter {
        fault: "missing",
        ..Default::default()
    };
    let calls = disabled.calls.clone();
    for (id, family) in [
        ("disabled", disabled),
        ("a", Sorter::default()),
        ("b", Sorter::default()),
    ] {
        app.provide::<Provider>(processes::provider(id, 1, id, id, family));
    }
    let mut games = app.try_finish(Games::assemble).unwrap();
    let rt = Runtime::with_games(games.clone()).unwrap();
    assert!(PrototypeStore::load_with(&raw(), |b| rt.catalog_passes().attach(b)).is_err());
    let rejected = calls.load(Ordering::Relaxed);
    assert!(rejected > 0);
    for subset in [vec!["a"], vec!["b"], vec!["a", "b"]] {
        games
            .set_preference(
                "factorio",
                "processes",
                Preference::Contributors(subset.iter().map(|id| id.to_string()).collect()),
            )
            .unwrap();
        let rt = setup(document(), games.clone(), raw());
        let list = Processes::choices(rt.context_store_by_id("book").unwrap())
            .map(|m| m.process.provider)
            .collect::<Vec<_>>();
        assert_eq!(
            list,
            subset
                .iter()
                .flat_map(|id| [id.to_string(), id.to_string()])
                .collect::<Vec<_>>()
        );
        assert_eq!(calls.load(Ordering::Relaxed), rejected);
    }
}

struct Heater;
impl Mechanism for Heater {
    type Choice = String;
    type Output = Process;
    fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<String>, String> {
        Ok(vec!["vapor".into(), "exchanger".into(), "lake".into()])
    }
    fn expand(&self, _: &PrototypeCatalog, choice: &Self::Choice) -> Result<Process, String> {
        let steam = |lo: i32, hi: i32| DualVar::Fluid {
            name: "steam".into(),
            temperature: [lo.into(), hi.into()],
        };
        let ports = match choice.as_str() {
            "vapor" => vec![(item("ore"), -1.), (steam(165, 165), 1.)],
            "exchanger" => vec![
                (steam(175, 185), -1.),
                (steam(205, 205), -1.),
                (steam(205, 205), 1.),
                (item("plate"), 1.),
            ],
            "lake" => vec![(item("ore"), -1.), (steam(215, 215), 1.)],
            _ => unreachable!(),
        };
        Ok(Process {
            required_tile: (choice == "lake").then(|| "lake".into()),
            machine: "sorter".into(),
            watts: 0.,
            ports,
        })
    }
}

fn thermal_press() -> Value {
    let mut data = raw();
    data["tile"] = json!({"lake":{}, "land":{}});
    data["planet"]["nauvis"]["map_gen_settings"] =
        json!({"autoplace_settings":{"tile":{"settings":{"land":{}}}}});
    data["fluid"] =
        json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}});
    data["recipe"]["gear"]["ingredients"] = json!([]);
    data["assembling-machine"]["press"] = json!({
        "crafting_speed":1,"crafting_categories":["crafting"],
        "collision_box":[[0,0],[1,1]],"energy_usage":"150kW",
        "energy_source":{"type":"fluid","fluid_box":{"filter":"steam"},
            "scale_fluid_usage":true,"minimum_input_temperature":120,"maximum_input_temperature":300}
    });
    data
}

fn sees_grade(rt: &Runtime) -> bool {
    solve::factory_candidates(&rt.solve_snapshot_inputs(P,F).unwrap()).unwrap().iter()
            .any(|row| {
                let r=row.references();
                r.recipe.is_some() && r.machine.unwrap().id == "press"
                  && matches!(r.fuel,Some(metatorio_core::Fuel::Fluid{fluid,temperature:Some(t)}) if fluid=="steam" && f64::from(*t)==165.)
            })
}

fn heaters() -> Games {
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::provider(
        "heat",
        1,
        "Heat",
        "Steam from ore",
        Heater,
    ));
    app.try_finish(Games::assemble).unwrap()
}

#[test]
fn recipe_quotes_observe_only_enabled_net_ports_at_the_selected_site() {
    // Direct purchase keeps the saved base feasible without deploying a
    // heater. Only the ordinary factory has disabled the 165°C setting.
    let mut project: ProjectDocument =
        serde_json::from_value(document()["projects"][0].take()).unwrap();
    project.planning.preserve_existing_mechanics = true;
    let (local, universe) = crate::planner::paired(&mut project);
    local.external_inputs[0].flow = item("gear");
    universe.external_inputs[0].flow.flow = item("gear");
    local.mechanics.push(MechanicEntry {
        id: MechanicId(10),
        enabled: false,
        mechanic: LocalActivity::process(metatorio_core::ProcessMechanic {
            process: ProcessKey::new("heat", 1, &"vapor".to_owned()).unwrap(),
            machine: "sorter".into(),
        }),
    });
    let rt = mount(
        AppDocument::from_projects(vec![project]),
        heaters(),
        thermal_press(),
    );
    for (scope, site) in [
        (AnalysisScope::Factory(F), None),
        (AnalysisScope::Universe(U), Some(Location::planet("nauvis"))),
    ] {
        let snapshot = rt.analysis_snapshot(P, scope).unwrap();
        let eager = snapshot
            .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
            .unwrap();
        let page = snapshot
            .recipe_quotes(|_, _| {})
            .unwrap()
            .page(0, 64, Some("gear"))
            .unwrap();
        for report in [eager, page] {
            let AnalysisResult::RecipeLoss(prices) = report.result else {
                panic!()
            };
            close(prices.cost, 3.);
            let has = |t: i32| {
                let fuel = metatorio_core::Fuel::Fluid {
                    fluid: "steam".into(),
                    temperature: Some(t.into()),
                };
                prices.recipes.iter().any(|r| {
                    r.location == site && r.machine.id == "press" && r.fuel.as_ref() == Some(&fuel)
                })
            };
            assert_eq!(has(165), site.is_some(), "disabled heater in {scope:?}");
            assert!(
                has(175) && has(185),
                "missing requested endpoints in {scope:?}"
            );
            assert!(!has(205), "recirculation offered as steam in {scope:?}");
            assert!(!has(215), "lake-only mode offered on dry land in {scope:?}");
        }
    }
}

#[test]
fn scripted_temperature_unlocks_a_real_downstream_thermal_inlet() {
    let data = thermal_press();
    let games = heaters();
    assert!(!sees_grade(&setup(
        document(),
        factorio::bundled(),
        data.clone()
    )));
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = setup(document(), games.clone(), data.clone());
        mode.install(&mut rt);
        assert!(sees_grade(&rt));
        // Each press needs 150 kW. One unit of steam/s carries exactly
        // (165 - 15) kJ/s. Six screens plus six presses plus ore cost 15.
        close(
            rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
            15.,
        );
        close(
            rt.auto_plan_universe(P, U)
                .unwrap()
                .report
                .plan
                .unwrap()
                .objective,
            15.,
        );
    }
}

fn rare_die() -> (Games, Value) {
    struct RareReturn;
    impl Mechanism for RareReturn {
        type Choice = String;
        type Output = Process;
        fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<String>, String> {
            Ok(vec!["precise".into()])
        }
        fn expand(&self, _: &PrototypeCatalog, _: &Self::Choice) -> Result<Process, String> {
            let rare = DualVar::Item(metatorio_core::IdWithQuality::new("die", "rare"));
            Ok(Process {
                required_tile: None,
                machine: "sorter".into(),
                watts: 0.,
                ports: vec![
                    (item("ore"), -1.),
                    (item("plate"), 1.),
                    (rare.clone(), -1.),
                    (rare, 1.),
                ],
            })
        }
    }
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::provider(
        "precision",
        1,
        "Precision",
        "Needs a rare die",
        RareReturn,
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let mut data = raw();
    data["quality"]["normal"]["next"] = json!("rare");
    data["quality"]["rare"] = json!({"level":2});
    (games, data)
}

#[test]
fn the_catalog_owns_device_physics_and_gate_checks_include_balanced_returns() {
    let (games, mut data) = rare_die();
    let rt = setup(document(), games.clone(), data.clone());
    let store = rt.context_store_by_id("book").unwrap();
    let modes = store.resource::<Processes>().unwrap();
    assert_eq!(modes.selectable(|q| q == "normal").count(), 0);
    let mut selected = modes.selectable(|_| true).next().unwrap();
    selected.machine = "press".into();
    let mut doc = document();
    doc["projects"][0]["factories"][0]["mechanics"] =
        json!([{"id":11,"enabled":true,"mechanic":LocalActivity::process(selected)}]);
    let mut forged = setup(doc, games.clone(), data.clone());
    assert!(forged.solve_factory(P, F).is_err());
    assert!(forged.auto_plan(P, F).is_err());
    data["planet"]["nauvis"]["surface_properties"]["pressure"] = json!(0);
    let restricted = setup(document(), games, data.clone());
    let includes = |rt: &Runtime| {
        solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
            .unwrap()
            .iter()
            .any(|row| row.kind() == MechanicKind::Process)
    };
    assert!(includes(&rt));
    assert!(!includes(&restricted));
    let mut dangling = data.clone();
    dangling["quality"].as_object_mut().unwrap().remove("rare");
    assert!(PrototypeStore::load_with(&dangling, |b| rt.catalog_passes().attach(b)).is_err());
    data["container"]["sorter"]["collision_box"] = json!([[1, 1], [0, 0]]);
    assert!(PrototypeStore::load_with(&data, |b| rt.catalog_passes().attach(b)).is_err());
}

#[test]
fn bootstrap_requires_a_catalyst_but_only_net_product_unlocks_a_downstream_machine() {
    use metatorio_core::accessibility::{AccessibilityOptions, Accessible, compute_accessibility};
    let mut data = raw();
    data["item"]["plate"]["place_result"] = json!("press");
    data["fluid"] =
        json!({"plate":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}});
    let games = installed(Sorter::default(), 3);
    let rt = setup(document(), games.clone(), data.clone());
    let store = rt.context_store_by_id("book").unwrap();
    let machine = Accessible::Entity("sorter".into());
    let press = Accessible::Entity("press".into());
    let ore = Accessible::Item("ore".into());
    let die = Accessible::Item("die".into());
    let mut access = AccessibilityOptions::default();
    access
        .forced_accessible
        .extend([machine.clone(), ore.clone()]);
    let empty = compute_accessibility(store, &access);
    assert!(!empty.is_accessible(&die));
    assert!(!empty.is_item_accessible("plate"));
    assert!(!empty.is_accessible(&press));
    access.forced_accessible.insert(die.clone());
    let seeded = compute_accessibility(store, &access);
    assert!(seeded.is_item_accessible("plate"));
    assert!(seeded.is_accessible(&press));
    assert!(seeded.is_item_accessible("gear"));
    assert!(!seeded.is_accessible(&Accessible::Fluid("plate".into())));
    access.forced_inaccessible.insert(Accessible::Electricity);
    assert!(!compute_accessibility(store, &access).is_accessible(&press));

    // A real proposal needs an unlocked press. A non-recipe source can
    // provide its placement item, without changing the LP's steady debt.
    let mut doc = document();
    doc["projects"][0]["settings"]["all_accessible"] = json!(false);
    doc["projects"][0]["settings"]["milestones"] = json!([
        {"node":machine,"unlocked":true},
        {"node":ore,"unlocked":true},
        {"node":die,"unlocked":true},
        {"node":Accessible::Item("fast".into()),"unlocked":true}
    ]);
    let mut rt = setup(doc, games, data);
    let plan = rt.auto_plan(P, F).unwrap();
    let report = plan.report.plan.unwrap();
    close(report.objective, 10.);
    assert!(
        rt.state()
            .read_scope(P, F.into())
            .unwrap()
            .rows()
            .any(|row| row.local().unwrap().process.is_some())
    );
}

#[test]
fn native_and_declared_returns_have_the_same_bootstrap_and_steady_state() {
    use metatorio_core::accessibility::Accessible;
    // Each machine takes two dies, then either returns both or produces
    // an extra one. Neither route can provide its *first* die. Both can
    // run indefinitely after priming without a continuous die purchase.
    for returned in [2_u32, 3] {
        for scripted in [false, true] {
            let mut data = raw();
            data["recipe"] = json!({});
            data["item"]["plate"]["place_result"] = json!("downstream");
            data["container"]["downstream"] = json!({"inventory_size":1});
            let mut app = App::new().add(factorio::install);
            if scripted {
                app.provide::<Provider>(processes::compiled_provider(
                    "cycle",
                    1,
                    "Cycle",
                    "Die return",
                    move |_| {
                        Ok(vec![processes::Declaration {
                            id: "one".into(),
                            title: "Cycle".into(),
                            facets: vec![],
                            process: Process {
                                required_tile: None,
                                machine: "sorter".into(),
                                watts: 0.,
                                ports: vec![
                                    (item("ore"), -1.),
                                    (item("plate"), 1.),
                                    (item("die"), -2.),
                                    (item("die"), f64::from(returned)),
                                ],
                            },
                        }])
                    },
                ));
            } else {
                data["recipe"]["cycle"] = json!({
                    "enabled":true, "energy_required":1,
                    "ingredients":[{"type":"item","name":"ore","amount":1},
                                   {"type":"item","name":"die","amount":2}],
                    "results":[{"type":"item","name":"plate","amount":1},
                               {"type":"item","name":"die","amount":returned}]
                });
            }
            let games = app.try_finish(Games::assemble).unwrap();
            let mut doc = document();
            let project = &mut doc["projects"][0];
            project["settings"]["all_accessible"] = json!(false);
            let machine = if scripted { "sorter" } else { "press" };
            project["settings"]["milestones"] = json!([
                {"node":Accessible::Entity(machine.into()),"unlocked":true},
                {"node":Accessible::Item("ore".into()),"unlocked":true}
            ]);
            project["planning"]["enumerate_modules"] = json!([]);
            for (scope, id) in [("factories", 10), ("universes", 11)] {
                let flow = |name| {
                    if scope == "factories" {
                        json!(item(name))
                    } else {
                        json!(LocatedDualVar::new(Location::planet("nauvis"), item(name)))
                    }
                };
                let targets = project[scope][0]["targets"].as_array_mut().unwrap();
                targets[0]["flow"] = flow("plate");
                if returned > 2 {
                    targets.push(json!({"id":id,"flow":flow("die"),"amount":6}));
                }
            }
            for fee in [0., 0.25] {
                doc["projects"][0]["settings"]["orbital_transport_costs"] =
                    json!({"item_flow_penalty_per_sec":fee});
                // Each cycle physically handles one ore, one plate, two incoming
                // dies and every returned die, even when the net die flow is zero.
                let expected = 9. + 6. * fee * (4. + f64::from(returned));
                for mode in [PlanMode::Physical, PlanMode::Optimized] {
                    let mut rt = setup(doc.clone(), games.clone(), data.clone());
                    mode.install(&mut rt);
                    let graph = rt.project_accessibility(P).unwrap();
                    assert!(!graph.is_item_accessible("plate"));
                    assert!(!graph.is_item_accessible("die"));
                    assert!(!graph.is_accessible(&Accessible::Entity("downstream".into())));
                    // Six machines and six ore at 0.5, also in the located model.
                    close(
                        rt.auto_plan(P, F).unwrap().report.plan.unwrap().objective,
                        expected,
                    );
                    close(
                        rt.auto_plan_universe(P, U)
                            .unwrap()
                            .report
                            .plan
                            .unwrap()
                            .objective,
                        expected,
                    );
                    let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status
                    else {
                        panic!()
                    };
                    close(cost, expected);
                    let UniverseSolveStatus::Solved { cost, .. } =
                        rt.solve_universe(P, U).unwrap().status
                    else {
                        panic!()
                    };
                    close(cost, expected);
                    let game = GameState::default();
                    let ctx = Context::new(rt.context_store_by_id("book").unwrap(), &game);
                    for scope in [F.into(), U.into()] {
                        let rows = rt.state().read_scope(P, scope).unwrap();
                        assert_eq!(rows.len(), 1);
                        let row = rows.rows().next().unwrap().local().unwrap();
                        assert_eq!(row.process.is_some(), scripted);
                        let gross = port_flows_components(row, &ctx).unwrap();
                        close(gross[0][&item("die")], -2.);
                        close(gross[1][&item("die")], f64::from(returned));
                    }
                }
            }
        }
    }
}
