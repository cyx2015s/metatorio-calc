//! Exercise the public host registration, catalog import and saved-key
//! boundaries, including HiGHS planning and reopening independent examples.
//! No game installation or operating-system settings.

#[path = "processes/barge.rs"]
mod barge;
#[path = "processes/condenser.rs"]
mod condenser;
#[path = "processes/intakes.rs"]
mod intakes;
#[path = "processes/logistics.rs"]
mod logistics;
#[path = "processes/routes.rs"]
mod routes;
#[path = "processes/shore.rs"]
mod shore;

use ecs_app::App;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction::Select;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::processes::{DualVar, IdWithQuality, ResourceId, Temperature};
use metatorio_factorio_lua::install_processes;
use metatorio_factorio_model::ProjectId;
use metatorio_factorio_project::ProjectImport;
use metatorio_games::{Games, Session, Source, select_providers};
use metatorio_runtime::{
    Runtime,
    factorio::{self, ProjectLoader},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../example/extensions/sorter/dump.json")).unwrap()
}

fn trial_catalog() -> Value {
    let mut dump = fixture();
    dump["quality"]["normal"]["next"] = json!("rare");
    dump["quality"]["rare"] = json!({"level":2});
    dump["fluid"]["steam"] =
        json!({"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"});
    dump
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/sorter/manifest.json")
}

fn install(path: &Path) -> Result<Games, String> {
    let mut app = App::new().add(factorio::install);
    install_processes(&mut app, [path])?;
    app.try_finish(Games::assemble)
}

fn load(games: &Games, dump: &Value) -> Result<PrototypeStore, String> {
    let loader = ProjectLoader::for_games(games)?;
    PrototypeStore::load_with(dump, |b| loader.catalog_passes().attach(b))
        .map_err(|e| e.to_string())
}

fn import(games: &Games, data: &str, project: &str) -> Runtime {
    let mut runtime = Runtime::new();
    runtime.install_games(games.clone()).unwrap();
    let dump = metatorio_data::dump::Source::new(data.as_bytes());
    let context = dump.id().to_owned();
    let parsed = dump
        .parse_with(|b| runtime.catalog_passes().attach(b))
        .unwrap();
    runtime
        .install_context(context.clone(), parsed.store)
        .unwrap();
    runtime.set_active_context(Some(context));
    runtime
        .import_project_file(ProjectImport::parse(project).unwrap())
        .unwrap();
    runtime
}

fn reopen(games: &Games, rt: &Runtime, project: ProjectId, data: &str) -> Session {
    let saved = serde_json::to_string(&rt.document_for_save(project).unwrap()).unwrap();
    games
        .open(
            "factorio",
            Source {
                document: &saved,
                data: Some(data.as_bytes()),
            },
            "{}",
        )
        .unwrap()
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

fn selection(
    provider: &str,
    revision: u32,
    id: &str,
) -> metatorio_factorio_catalog::preset::MechanicAction {
    serde_json::from_value(json!({"select":{"role":"process","value":{
        "provider":provider, "revision":revision, "id":id
    }}}))
    .unwrap()
}

fn script(dir: &Path, source: &str) -> PathBuf {
    let path = dir.join("manifest.json");
    fs::write(
        &path,
        json!({
            "api":1, "kind":"factorio-processes", "id":"trial", "revision":7,
            "title":"Trial", "description":"Test compiler", "script":"main.lua"
        })
        .to_string(),
    )
    .unwrap();
    fs::write(dir.join("main.lua"), source).unwrap();
    path
}

#[test]
fn lua_ports_keep_the_same_resource_contract_as_native_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let path = script(
        dir.path(),
        r#"
        local api = ...
        local permit = {namespace="甲/乙", id="验收@1", revision=2}
        local token = {namespace="甲", id="乙/验收@1", revision=2}
        return api.array{{
            id="control", title="Inspection", machine="sorter", watts=0,
            ports=api.array{
                {kind="resource", resource=permit, rate=2},
                {kind="resource", resource=token, rate=-1},
                {kind="resource", resource=token, rate=1}
            }
        }}
    "#,
    );
    let store = load(&install(&path).unwrap(), &fixture()).unwrap();
    let Select(SelectionEdit::Process(key)) = selection("trial", 7, "control") else {
        unreachable!()
    };
    let mode = key.get(&store).unwrap();
    let permit = DualVar::resource(ResourceId::new("甲/乙", 2, "验收@1").unwrap());
    let token = DualVar::resource(ResourceId::new("甲", 2, "乙/验收@1").unwrap());
    assert_eq!(mode.net()[&permit], 2.);
    assert_eq!(mode.returns(), &[(token, -1., 1.)]);
    assert_eq!(mode.items_per_second(), 0.);
}

#[test]
fn published_modes_keep_distinct_keys_facets_and_gross_ports_on_each_catalog() {
    let games = install(&example()).unwrap();
    let mut dump = fixture();
    let fine_plate = dump["item"]
        .as_object_mut()
        .unwrap()
        .remove("fine-plate")
        .unwrap();
    let basic = load(&games, &dump).unwrap();
    let item = |id: &str| DualVar::item(id.into());
    for (id, rate, watts) in [("fast", 3., 3e6), ("quiet", 1., 5e5)] {
        let Select(SelectionEdit::Process(key)) = selection("sorter", 3, id) else {
            unreachable!()
        };
        let mode = key.get(&basic).unwrap();
        assert_eq!(mode.required_tile(), None);
        assert_eq!(mode.required_technology(), None);
        assert_eq!(mode.title(), "矿料分拣");
        assert_eq!(
            mode.machine(),
            Some(&IdWithQuality::new("sorter", "normal"))
        );
        assert_eq!(
            mode.facets()
                .map(|f| (f.key.as_str(), f.value.as_str()))
                .collect::<Vec<_>>(),
            [("drive", id), ("screen", "coarse")]
        );
        assert_eq!(mode.net()[&DualVar::electricity()], -watts);
        assert_eq!(mode.net()[&item("ore")], -rate);
        assert_eq!(mode.net()[&item("plate")], rate);
        assert!(!mode.net().contains_key(&item("die")));
        assert_eq!(mode.returns(), &[(item("die"), -2. * rate, 2. * rate)]);
    }
    let Select(SelectionEdit::Process(fine)) = selection("sorter", 3, "quiet-fine") else {
        unreachable!()
    };
    assert!(fine.get(&basic).is_err());
    dump["item"]["fine-plate"] = fine_plate;
    let extended = load(&games, &dump).unwrap();
    let mode = fine.get(&extended).unwrap();
    assert_eq!(mode.net()[&item("fine-plate")], 0.75);
    assert_eq!(mode.facets().nth(1).unwrap().value, "fine");
    assert!(fine.get(&basic).is_err());
    for action in [
        selection("sorter", 3, "fast-fine"),
        selection("sorter", 4, "quiet-fine"),
        selection("other", 3, "quiet-fine"),
    ] {
        let Select(SelectionEdit::Process(key)) = action else {
            unreachable!()
        };
        assert!(key.get(&extended).is_err());
    }
    let no_mod = load(&games, &json!({})).unwrap();
    assert!(fine.get(&no_mod).is_err());
}

#[test]
fn technology_and_both_sites_gate_discovery_and_downstream_unlocks() {
    use metatorio_factorio_model::{FactoryId, ProjectId};
    use metatorio_runtime::solve::factory_candidates;
    let dir = tempfile::tempdir().unwrap();
    let path = script(
        dir.path(),
        r#"
        local api = ...
        assert(api.lookup("technology", "precision") == true)
        assert(api.lookup("technology", "sorter") == api.null)
        return api.array{
            {id="base", title="Basic", machine="sorter", watts=0,
             ports=api.array{{kind="item", name="ore", rate=1}}},
            {id="foil", title="Precision", machine="sorter", watts=0,
             required_technology="precision",
             required_site={kind="planet", name="forge"},
             ports=api.array{{kind="item", name="ore", rate=-1},
                             {kind="item", name="plate", rate=1,
                              location={kind="space", orbit="relay"}}}}
        }
    "#,
    );
    let games = install(&path).unwrap();
    let mut dump = fixture();
    dump["space-location"] = json!({"relay":{}});
    dump["technology"] = json!({"precision":{"prerequisites":["metallurgy"]}, "metallurgy":{}});
    dump["item"]["plate"]["place_result"] = json!("press");
    let project = ProjectId(1);
    for (tech, forge, relay, pressure, relax) in [
        (false, true, true, 1, false),
        (true, false, true, 1, true),
        (true, true, false, 1, true),
        (true, true, true, 0, false),
        (true, true, true, 0, true),
        (true, true, true, 1, false),
    ] {
        // Another planet with adequate pressure cannot host a fixed device.
        dump["planet"]["forge"] = json!({"surface_properties":{"pressure":pressure}});
        let unlocked = tech && forge && relay && (pressure == 1 || relax);
        // A default environment remains in the search even if its planet is
        // locked. A device anchored there must still respect the lock.
        let home = (!forge).then_some("forge");
        let doc = json!([{"id":project,"context_id":"book","planning":{"ignore_surface_conditions":relax},"settings":{
            "all_accessible":false,
            "milestones":[
                {"node":{"Entity":"sorter"},"unlocked":true},
                {"node":{"Tech":"metallurgy"},"unlocked":tech},
                {"node":{"Planet":"forge"},"unlocked":forge},
                {"node":{"Space":"relay"},"unlocked":relay}
            ]
        },"scopes":[{"id":2,"settings":{"planet":home},"discover_sites":true}]}]);
        let mut rt =
            Runtime::from_document(metatorio_factorio_project::AppDocument::from_projects(
                serde_json::from_value(doc).unwrap(),
            ))
            .unwrap();
        rt.install_games(games.clone()).unwrap();
        let store = PrototypeStore::load_with(&dump, |b| rt.catalog_passes().attach(b)).unwrap();
        let Select(SelectionEdit::Process(key)) = selection("trial", 7, "foil") else {
            unreachable!()
        };
        assert_eq!(
            key.get(&store).unwrap().required_technology(),
            Some("precision")
        );
        rt.install_context("book".into(), store).unwrap();
        let access = rt.project_accessibility(project).unwrap();
        assert!(access.is_item_accessible("ore"));
        assert_eq!(access.is_item_accessible("plate"), unlocked);
        assert_eq!(
            access.is_prototype_accessible(metatorio_data::store::PrototypeGroup::Entity, "press"),
            unlocked
        );
        let rows =
            factory_candidates(&rt.factory_snapshot(project, FactoryId(2)).unwrap()).unwrap();
        assert_eq!(
            rows.iter()
                .any(|r| r.components().process == Some(&key.key)),
            unlocked
        );
    }
}

#[test]
fn a_new_inventory_balance_does_not_prove_a_craft_without_growth_or_a_new_grade() {
    use metatorio_data::store::PrototypeGroup;
    let dir = tempfile::tempdir().unwrap();
    let path = script(
        dir.path(),
        r#"
        local api = ...
        local axis = {namespace="trial", revision=1, id="lane"}
        local function split(name, amount, quality)
            return {id=name, title=name, machine="sorter", watts=0,
                ports=api.array{
                    {kind="item",name=name,rate=-10},
                    {kind="item",name=name,rate=amount,quality=quality,
                     dimensions=api.array{{axis=axis,member="north"}}},
                    {kind="item",name=name,rate=4,
                     dimensions=api.array{{axis=axis,member="south"}}}
                }}
        end
        return api.array{split("die",6), split("plate",7), split("ore",6,"rare")}
    "#,
    );
    let games = install(&path).unwrap();
    let mut dump = trial_catalog();
    dump["technology"] = json!({
        "transfer":{"research_trigger":{"type":"craft-item","item":"die"}},
        "growth":{"research_trigger":{"type":"craft-item","item":"plate"}},
        "upgrade":{"research_trigger":{"type":"craft-item","item":"ore"}}
    });
    let project = json!({"projects":[{"id":1,"settings":{"all_accessible":false,"milestones":[
        {"node":{"Entity":"sorter"},"unlocked":true},
        {"node":{"Quality":"rare"},"unlocked":true},
        {"node":{"Item":"die"},"unlocked":true},
        {"node":{"Item":"plate"},"unlocked":true},
        {"node":{"Item":"ore"},"unlocked":true}
    ]},"factories":[{"id":2}]}]});
    let rt = import(&games, &dump.to_string(), &project.to_string());
    let access = rt
        .project_accessibility(metatorio_factorio_model::ProjectId(1))
        .unwrap();
    let tech = |id| access.is_prototype_accessible(PrototypeGroup::Technology, id);
    assert!(!tech("transfer"));
    assert!(tech("growth"));
    assert!(tech("upgrade"));
}

#[test]
fn registration_snapshots_code_but_every_import_gets_a_fresh_bounded_view() {
    let dir = tempfile::tempdir().unwrap();
    let path = script(
        dir.path(),
        r#"
        local api = ...
        assert(io == nil and os == nil and require == nil and dofile == nil and debug == nil)
        assert(math.random == nil and load == nil and string.dump == nil)
        assert(not seen)
        seen = true
        assert(api.lookup("entity", "missing") == api.null)
        assert(api.lookup("item", "ore").stack_size == 20)
        local steam = api.lookup("fluid", "steam")
        local rare = api.lookup("quality", "rare")
        assert(rare.level == 2)
        return api.array{{
            id="boil", title="Steam", machine="sorter", quality="rare", watts=0,
            ports=api.array{
                {kind="fluid", name="steam", temperature=api.array{steam.default_temperature, 79.25}, rate=-1},
                {kind="fluid", name="steam", temperature=api.array{steam.max_temperature, steam.max_temperature}, rate=1},
                {kind="item", name="plate", quality="rare", rate=rare.default_multiplier}
            }
        }}
    "#,
    );
    let games = install(&path).unwrap();
    fs::write(dir.path().join("main.lua"), "error('new revision')").unwrap();
    let dump = trial_catalog();
    let Select(SelectionEdit::Process(key)) = selection("trial", 7, "boil") else {
        unreachable!()
    };
    for _ in 0..2 {
        let store = load(&games, &dump).unwrap();
        let mode = key.get(&store).unwrap();
        assert_eq!(mode.machine().unwrap().quality, "rare");
        for (range, expected) in [([15., 79.25], -1.), ([500., 500.], 1.)] {
            assert_eq!(
                mode.net()[&DualVar::fluid("steam".into(), Temperature::range(range).unwrap())],
                expected
            );
        }
        assert_eq!(
            mode.net()[&DualVar::item(IdWithQuality::new("plate", "rare"))],
            1.6
        );
    }
    let newer = install(&path).unwrap();
    let error = load(&newer, &dump).err().unwrap();
    assert!(error.contains("new revision"), "{error}");
    for preference in ["factorio/processes=-", "factorio/processes=offshore"] {
        let selected = select_providers(newer.clone(), preference).unwrap();
        let store = load(&selected, &dump).unwrap();
        assert!(key.get(&store).is_err());
    }
}

#[test]
fn a_bad_manifest_cannot_install_a_prefix_or_silently_claim_other_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = script(dir.path(), "local api = ...; return api.array()");
    install(&path).unwrap();
    let original: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for (field, value) in [
        ("revision", json!(0)),
        ("revision", json!(1.5)),
        ("api", json!(2)),
        ("kind", json!("factorio-profile")),
        ("script", json!("../outside.lua")),
        ("reads", json!(["other"])),
        ("environment", json!(true)),
    ] {
        let mut spec = original.clone();
        spec[field] = value;
        fs::write(&path, spec.to_string()).unwrap();
        assert!(install(&path).is_err(), "{spec}");
    }
    assert!(install(Path::new("relative.json")).is_err());
    let mut app = App::new().add(factorio::install);
    assert!(install_processes(&mut app, [example(), path]).is_err());
    install_processes(&mut app, [example()]).unwrap();
    app.try_finish(Games::assemble).unwrap();
}

#[test]
fn malformed_or_unsupported_declarations_reject_the_entire_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let header = r#"
        local api = ...
        local function mode(id)
            return {id=id, title="Sort", machine="sorter", watts=10,
                facets=api.array{{key="grade", label="Grade", value="a", text="A"}},
                ports=api.array{{kind="item", name="plate", rate=1}}}
        end
        local rows = api.array{mode("ok"), mode("test")}
        local bad = rows[2]
        local axis = {namespace="test", id="lane", revision=1}
        local function route()
            local r = {input={["end"]="host"}, output={["end"]="peer"}}
            rows[2] = {id="send", title="Send", route=r}
            return r
        end
    "#;
    let dump = trial_catalog();
    let compile = |change: &str| {
        let path = script(dir.path(), &format!("{header}\n{change}\nreturn rows"));
        let games = install(&path).unwrap();
        load(&games, &dump)
    };
    let valid = compile("").unwrap();
    for id in ["ok", "test"] {
        let Select(SelectionEdit::Process(key)) = selection("trial", 7, id) else {
            unreachable!()
        };
        let mode = key.get(&valid).unwrap();
        assert_eq!(mode.net()[&DualVar::electricity()], -10.);
        assert_eq!(mode.net()[&DualVar::item("plate".into())], 1.);
    }
    for change in [
        "bad.id='ok'",
        "bad.id=api.null",
        "bad.id='  '",
        "bad.id=api.array{}",
        "bad.id={}",
        "bad.id={route=api.array{'north',api.null}}",
        "bad.id={route=api.array{}}",
        "bad.id={['']='north'}",
        "bad.id={fluid='water',temp=15}; rows[1].id={temp=15,fluid='water'}",
        "api.lookup('catalog','project')",
        "bad.cost=0",
        "bad.machine='press'",
        "bad.base_cost=-1",
        "bad.machine=nil",
        "bad.machine=nil; bad.watts=nil; bad.base_cost=-1",
        "bad.machine=nil; bad.watts=nil; bad.base_cost=0; bad.quality='rare'",
        "bad.ports=api.array{}",
        "bad.route={input={['end']='host'},output={['end']='peer'}}; bad.watts=nil",
        "route().rate=0",
        "route().rate=-1",
        "route().rate=9007199254740993",
        "route().rate=api.null",
        "route().output['end']='host'",
        "route().lift=api.null",
        "route().charges={kilograms=-1}",
        "route().charges={stacks=9007199254740993}",
        "route(); rows[2].required_site={kind='custom', id=axis}",
        "local dock={kind='custom',id=axis}; route().fixed={host=dock,peer=dock}",
        "bad.required_tile=''",
        "bad.required_tile='ore'",
        "bad.required_tile=api.lookup('tile','missing')",
        "bad.required_tile=false",
        "bad.required_tiles=api.array{'water'}",
        "bad.required_technology=''",
        "bad.required_technology='ore'",
        "bad.required_technology=api.lookup('technology','missing')",
        "bad.required_technology=false",
        "bad.required_site=api.null",
        "bad.required_site={kind='planet', name='missing'}",
        "bad.required_site={kind='custom', id=axis, site='extra'}",
        "bad.connection=api.null",
        "bad.ports[1]['end']='peer'",
        "bad.ports[1].track_temperature=true",
        "bad.ports[1].per_degree_from=api.null",
        "bad.inventory={sites=api.array{axis}}",
        "rows[2]={inventory={sites=api.array{{namespace='test',id='dock',revision=0}}}}",
        "rows[2]={inventory={dimensions=api.array{{axis=axis,member=' '}}}}",
        "bad.watts=-1",
        "bad.watts=0/0",
        "bad.watts=9007199254740993",
        "bad.watts=nil",
        "bad.ports[1].rate=0",
        "bad.ports[1].location=api.null",
        "bad.ports[1].location={kind='space', orbit='missing'}",
        "bad.ports[1].location={kind='custom', id={namespace='test',id='lane',revision=0}}",
        "bad.ports[1].dimensions=api.array{{axis=axis,member=''}}",
        "bad.ports[1].dimensions=api.array{{axis=axis,member='a'}, {axis=axis,member='b'}}",
        "bad.ports[1].kind='electricity'",
        "bad.ports[1]={kind='resource',resource={namespace='a',id='air',revision=0},rate=1}",
        "bad.ports[1]={kind='resource',resource={namespace='a',id='',revision=1},rate=1}",
        "bad.ports[1]={kind='resource',resource='a/air@1',rate=1}",
        "bad.ports[1].amount=1",
        "bad.ports[1].quality='absent'",
        "bad.ports[2]=bad.ports[1]",
        "bad.ports[1]={kind='fluid', name='steam', rate=1, temperature=api.array{15,500}}",
        "bad.facets[1].label='other'",
        "bad.facets[1].text='other'",
        "bad.facets[2]=bad.facets[1]",
        "bad.facets[1].default=true",
        "bad.facets[1]=api.array{'grade','Grade','a','A'}",
        "api.lookup('file', 'C:/data')",
        "api.lookup('project', 'anything')",
        "rows[2]=function() end",
        "rows[3]=rows",
        "rows.extra=true",
        "rows={}",
        "rows=api.null",
        "rows=nil",
        "rows[2]=nil; rows[3]=bad",
    ] {
        let error = compile(change)
            .err()
            .unwrap_or_else(|| panic!("accepted {change}"));
        assert!(error.contains("trial"), "{change}: {error}");
    }
}
