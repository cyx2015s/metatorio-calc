//! The example uses one basket and two tiles with *the same fluid*.
//! No recipe, pump or other supply can produce any of its three items.
use super::{Games, Select, SelectionEdit, install, load, selection};
use metatorio_games::{Preference, Source};
use metatorio_runtime::{
    FactoryId, ProjectId, ProjectImport, Runtime, SolveStatus,
    factorio::{Project, processes::DualVar},
    solve::factory_candidates,
};
use serde_json::{Value, json};
use std::path::Path;

const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/shore"
);
const PROJECT: &str = include_str!("../../../../example/extensions/shore/sample.metatorio");
const DATA: &str = include_str!("../../../../example/extensions/shore/dump.json");
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn games() -> Games {
    install(&Path::new(DIR).join("manifest.json")).unwrap()
}

#[test]
fn gear_selects_a_tile_and_never_implies_a_fluid_port() {
    let games = games();
    let mut dump: Value = serde_json::from_str(DATA).unwrap();
    let store = load(&games, &dump).unwrap();
    // A missing tile and a dry tile both withdraw the corresponding gear.
    dump["tile"].as_object_mut().unwrap().remove("water");
    dump["tile"]["deepwater"] = json!({});
    let dry = load(&games, &dump).unwrap();
    let absent = load(&games, &json!({})).unwrap();
    for (id, tile, item, rate) in [
        ("rake", "water", "algae", 2.),
        ("trap", "water", "raw-fish", 3.),
        ("dredge", "deepwater", "pearl", 1.),
    ] {
        let Select(SelectionEdit::Process(key)) = selection("shore", 1, id) else {
            unreachable!()
        };
        let mode = key.get(&store).unwrap();
        assert_eq!(mode.machine().id, "shore-basket");
        assert_eq!(mode.required_tile(), Some(tile));
        assert_eq!(mode.intake_rate(), None);
        assert_eq!(mode.facets().next().unwrap().value, id);
        assert_eq!(mode.net()[&DualVar::item(item.into())], rate);
        assert_eq!(mode.net().len(), if id == "trap" { 2 } else { 1 });
        if id == "trap" {
            assert_eq!(mode.net()[&DualVar::item("algae".into())], -1.);
        }
        assert!(key.get(&dry).is_err());
        assert!(key.get(&absent).is_err());
    }
}

#[test]
fn graph_and_planner_share_terrain_but_relaxing_it_never_unlocks_the_machine() {
    let games = games();
    for (tile, relax, unlocked, shallow, deep) in [
        ("water", false, true, true, false),
        ("deepwater", false, true, false, true),
        ("deepwater", true, true, true, true),
        ("water", true, false, false, false),
    ] {
        let mut dump: Value = serde_json::from_str(DATA).unwrap();
        dump["planet"]["nauvis"]["map_gen_settings"]["autoplace_settings"]["tile"]["settings"] =
            json!({(tile):{}});
        let mut doc: Value = serde_json::from_str(PROJECT).unwrap();
        let project = &mut doc["projects"][0];
        project["planning"]["ignore_surface_conditions"] = json!(relax);
        project["settings"]["milestones"][0]["unlocked"] = json!(unlocked);
        let data = serde_json::to_vec(&dump).unwrap();
        let input = Source {
            document: &doc.to_string(),
            data: Some(&data),
        };
        let session = games.open("factorio", input, "{}").unwrap();
        let runtime = session.read::<Project>().unwrap().runtime();
        let access = runtime.project_accessibility(P).unwrap();
        let candidates = factory_candidates(&runtime.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        let mut ids = candidates
            .iter()
            .filter_map(|row| row.components().process.map(|key| key.id.as_str()))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let mut expected = Vec::new();
        if deep {
            expected.push("dredge");
        }
        if shallow {
            expected.extend(["rake", "trap"]);
        }
        assert_eq!(
            ids, expected,
            "tile {tile}, relax {relax}, unlock {unlocked}"
        );
        assert_eq!(access.is_item_accessible("algae"), shallow);
        assert_eq!(access.is_item_accessible("raw-fish"), shallow);
        assert_eq!(access.is_item_accessible("pearl"), deep);
    }
}

#[test]
fn highs_needs_both_shallow_water_choices_and_replays_their_saved_keys() {
    for provider in ["physical", "optimize"] {
        let mut games = games();
        games
            .set_preference("factorio", "plan", Preference::Provider(provider.into()))
            .unwrap();
        let mut runtime = Runtime::new();
        runtime.install_games(games.clone()).unwrap();
        let dump = metatorio_data::dump::Source::new(DATA.as_bytes());
        let context = dump.id().to_owned();
        let parsed = dump
            .parse_with(|b| runtime.catalog_passes().attach(b))
            .unwrap();
        runtime
            .install_context(context.clone(), parsed.store)
            .unwrap();
        runtime.set_active_context(Some(context));
        runtime
            .import_project_file(ProjectImport::parse(PROJECT).unwrap())
            .unwrap();
        let plan = runtime.auto_plan(P, F).unwrap();
        // 6 fish/s need two traps. Their two algae/s require one rake.
        // Each basket costs one square, with no external supplies.
        assert!((plan.report.plan.as_ref().unwrap().objective - 3.).abs() < 1e-8);
        let file = serde_json::to_string(&runtime.document_for_save(P).unwrap()).unwrap();
        assert!(!file.contains("required_tile"));
        let input = Source {
            document: &file,
            data: Some(DATA.as_bytes()),
        };
        let session = games.open("factorio", input, "{}").unwrap();
        let replay = session.read::<Project>().unwrap().runtime();
        let solved = replay.solve(P, F).unwrap().into_result();
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = solved.status
        else {
            panic!("failed to replay {provider} plan")
        };
        assert!((cost - 3.).abs() < 1e-8);
        let scope = replay.state().read_scope(P, F.into()).unwrap();
        assert_eq!(scope.len(), 2);
        for (id, count) in [("rake", 1.), ("trap", 2.)] {
            let row = scope
                .rows()
                .find(|row| row.local().unwrap().process.unwrap().id == id)
                .unwrap();
            let solution = mechanics.iter().find(|m| m.mechanic == row.id).unwrap();
            assert!((solution.amount - count).abs() < 1e-8);
        }
    }
}
