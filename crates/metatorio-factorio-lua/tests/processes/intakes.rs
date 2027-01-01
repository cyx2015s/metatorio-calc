use super::{import, install, near, reopen};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_games::Preference;
use metatorio_runtime::factorio::Project;
use std::path::Path;

const DATA: &str = include_str!("../../../../example/extensions/intakes/dump.json");
const PROJECT: &str = include_str!("../../../../example/extensions/intakes/sample.metatorio");
const ORDER: &str = include_str!("../../../../example/extensions/intakes/vapor.metatorio");

#[test]
fn one_pump_on_one_tile_can_need_both_an_explicit_and_a_bound_mode() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/intakes/manifest.json");
    let p = ProjectId(1);
    let f = FactoryId(2);

    // Same pump and same operating mode on two freshwater tiles. The
    // material rows cannot determine this split, only the bound meter can.
    use serde_json::{Value, json};
    let mut doc: Value = serde_json::from_str(PROJECT).unwrap();
    doc["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .push(json!("process-measures"));
    doc["projects"][0]["planning"]["alternative_count"] = json!(1);
    doc["projects"][0]["scopes"][0]["budgets"] = json!([{
      "metric":{"linear":{"version":1,"id":"intakes:lake","label":"湖泊细筛负荷","unit":"台","assumptions":[],
        "terms":[{"factor":1,"measure":{"mode":{"provider":"intakes","revision":1,"id":"screen","tile":"lake"}}}]}},
      "min":0.4,"max":0.4
    }]);
    for plan in ["physical", "optimize"] {
        let mut games = install(&manifest).unwrap();
        games
            .set_preference("factorio", "plan", Preference::Provider(plan.into()))
            .unwrap();
        let mut runtime = import(&games, DATA, &doc.to_string());
        let outcome = runtime.auto_plan(p, f).unwrap();
        near(outcome.report.plan.as_ref().unwrap().objective, 4.4);
        let session = reopen(&games, &runtime, p, DATA);
        let replay = session.read::<Project>().unwrap().runtime();
        let solved = replay.solve(p, f).unwrap().into_result();
        let SolveStatus::Solved {
            cost,
            mechanics,
            flows,
            ..
        } = solved.status
        else {
            panic!("cannot replay {plan} plan")
        };
        near(cost, 4.4);
        let power = metatorio_factorio_catalog::processes::DualVar::electricity();
        near(
            flows
                .iter()
                .find(|r| r.resource.flow == power)
                .unwrap()
                .amount,
            -24000.,
        );
        let scope = replay.state().read_scope(p, f.into()).unwrap();
        assert_eq!(scope.len(), 3);
        for (mode, tile, count) in [
            ("dredge", None, 1.),
            ("screen", Some("deepwater"), 0.6),
            ("screen", Some("lake"), 0.4),
        ] {
            let row = scope
                .rows()
                .find(|row| {
                    row.content
                        .process
                        .is_some_and(|k| k.provider == "intakes" && k.id == mode)
                        && row.content.tile.map(String::as_str) == tile
                })
                .unwrap();
            near(
                mechanics
                    .iter()
                    .find(|m| m.mechanic == row.id)
                    .unwrap()
                    .amount,
                count,
            );
        }
    }
}

#[test]
fn a_remote_coproduct_of_a_bound_source_supplies_an_unlisted_inlet_grade() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let path = super::script(
        dir.path(),
        r#"
        local api = ...
local remote = {kind="planet", name="vulcanus"}
local function pump(id,cost)
  return {id=id, title=id, machine="intake", watts=0, base_cost=cost,
    required_site={kind="planet",name="nauvis"}, tile_output={rate=50},
    ports=api.array{{kind="fluid",name="steam",rate=1,temperature=api.array{338,338},location=remote}}}
end
return api.array{
  pump("backup",5), pump("thermal",0),
          {id="dry", title="干燥", required_site=remote, base_cost=1,
           ports=api.array{{kind="fluid",name="steam",rate=-1,temperature=api.array{165,500},track_temperature=true},
                           {kind="item",name="sand",rate=1}}}
        }
    "#,
    );
    let mut data: Value = serde_json::from_str(DATA).unwrap();
    data["planet"]["vulcanus"] = json!({});
    data["fluid"]["steam"] =
        json!({"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"});
    let mut doc: Value = serde_json::from_str(PROJECT).unwrap();
    let scope = &mut doc["projects"][0]["scopes"][0];
    let targets = scope["targets"].as_array_mut().unwrap();
    targets.pop();
    // No local demand or credit for the produced water. Only the remote
    // steam bid can make the cheaper, delayed pump profitable.
    targets.remove(0);
    targets[0]["flow"]["location"] = json!({"kind":"planet","name":"vulcanus"});
    scope["strict_sink"] = json!(false);
    data["planet"]["nauvis"]["map_gen_settings"]["autoplace_settings"]["tile"]["settings"] =
        json!({"lake":{}});

    for provider in ["physical", "optimize"] {
        let mut games = install(&path).unwrap();
        games
            .set_preference("factorio", "plan", Preference::Provider(provider.into()))
            .unwrap();
        let mut runtime = import(&games, &data.to_string(), &doc.to_string());
        let p = ProjectId(1);
        let f = FactoryId(2);
        let solved = runtime.auto_plan(p, f).unwrap();
        let plan = solved.report.plan.as_ref().unwrap();
        near(plan.objective, 3.2);
        if provider == "optimize" {
            assert!(
                matches!(
                    plan.method,
                    metatorio_factorio_engine::PlanMethod::ColumnGeneration {
                        added_columns: 1..,
                        ..
                    }
                ),
                "{plan:?}"
            );
        }
        let scope = runtime.state().read_scope(p, f.into()).unwrap();
        let pump = scope
            .rows()
            .find(|r| r.content.process.is_some_and(|k| k.id == "thermal"))
            .unwrap();
        assert_eq!(pump.content.tile.map(String::as_str), Some("lake"));
        let dry = scope
            .rows()
            .find(|row| row.content.process.is_some_and(|key| key.id == "dry"))
            .unwrap();
        assert_eq!(dry.content.input, Some(&Some(338.into())));
    }
}

#[test]
fn a_spring_requires_the_terrain_but_no_machine_and_preserves_its_return() {
    use super::{Select, SelectionEdit, load, script, selection};
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let manifest = script(
        dir.path(),
        r#"
        local api=...
        local function spring(id, tile, cost)
            return {id=id,title=id,required_tile=tile,base_cost=cost,tile_output={rate=60},
              ports=api.array{{kind="fluid",name="water",temperature=api.array{15,15},rate=-10}}}
        end
        return api.array{spring("fixed","deepwater",1),spring("any",nil,2)}
    "#,
    );
    let games = install(&manifest).unwrap();
    let mut data: Value = serde_json::from_str(DATA).unwrap();
    data.as_object_mut().unwrap().remove("offshore-pump");
    let store = load(&games, &data).unwrap();
    for (id, tile) in [("fixed", None), ("any", Some("lake"))] {
        let Select(SelectionEdit::Process(mut pick)) = selection("trial", 7, id) else {
            unreachable!()
        };
        pick.tile = tile.map(str::to_owned);
        let preview = pick
            .get(&store)
            .unwrap()
            .rated_on(&store, None, tile)
            .unwrap();
        let [(stock, draw, output)] = preview.returns.as_slice() else {
            panic!("lost return")
        };
        near(*draw, -10.);
        near(*output, 60.);
        near(*preview.net.get(stock).unwrap(), 50.);
    }
    let mut doc: Value = serde_json::from_str(PROJECT).unwrap();
    doc["projects"][0]["scopes"][0]["targets"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    let p = ProjectId(1);
    let f = FactoryId(2);
    for (tile, expected) in [("lake", Some(2.)), ("deepwater", Some(1.)), ("dry", None)] {
        data["planet"]["nauvis"]["map_gen_settings"]["autoplace_settings"]["tile"]["settings"] =
            json!({(tile):{}});
        let mut runtime = import(&games, &data.to_string(), &doc.to_string());
        let result = runtime.auto_plan(p, f);
        if let Some(cost) = expected {
            near(
                result.unwrap().report.plan.as_ref().unwrap().objective,
                cost,
            );
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn one_template_binds_a_shore_a_directed_edge_and_an_inlet_temperature() {
    use metatorio_factorio_catalog::processes::Location;
    use metatorio_factorio_model::Diagnostic;
    use metatorio_solver::FailureReason;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/intakes/manifest.json");
    let mut games = install(&manifest).unwrap();
    let (p, f) = (ProjectId(1), FactoryId(2));
    for planner in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(planner.into()))
            .unwrap();
        let mut runtime = import(&games, DATA, ORDER);
        let planned = runtime.auto_plan(p, f).unwrap();
        near(planned.report.plan.as_ref().unwrap().objective, 4.2);
        let session = reopen(&games, &runtime, p, DATA);
        let replay = session.read::<Project>().unwrap().runtime();
        let result = replay.solve(p, f).unwrap().into_result();
        let SolveStatus::Solved { cost, .. } = result.status else {
            panic!("binding lost under {planner}")
        };
        near(cost, 4.2);
        let scope = replay.state().read_scope(p, f.into()).unwrap();
        assert_eq!(scope.len(), 1);
        let pump = scope.rows().next().unwrap().content;
        assert_eq!(pump.tile.map(String::as_str), Some("marsh"));
        assert_eq!(pump.peer, Some(&Location::planet("vulcanus")));
        assert_eq!(pump.input, Some(&Some(338.into())));
        // Neither a different grade nor a different permitted tile can stand in.
        let mut wrong: serde_json::Value = serde_json::from_str(ORDER).unwrap();
        wrong["projects"][0]["scopes"][0]["external_inputs"][1]["flow"]["flow"]["Fluid"]["temperature"] =
            serde_json::json!([350, 350]);
        let err = import(&games, DATA, &wrong.to_string())
            .auto_plan(p, f)
            .unwrap_err();
        assert_eq!(
            Diagnostic::from(err).reason,
            Some(FailureReason::Infeasible)
        );
    }
}

#[test]
fn a_pump_quota_forces_two_strokes_over_the_same_project_connection() {
    use metatorio_factorio_catalog::processes::Location;
    use serde_json::json;

    // Per pump: 30 or 60 brine/s, moving 1 or 2 units of the actual steam
    // grade along an edge. Neither stroke can meet this order on its own.
    let dir = tempfile::tempdir().unwrap();
    let script = super::script(
        dir.path(),
        r#"
        local api = ...
        local line = {namespace="trial",revision=7,id="line"}
        local function stroke(id, n)
          local function steam(side, rate)
            return {kind="fluid",name="steam",["end"]=side,rate=rate,
              temperature=api.array{165,500},track_temperature=true}
          end
          return {id=id,title=id, machine="intake",watts=0,
            connection=line, tile_output={pumping=n/2},
            ports=api.array{steam("host",-n),steam("peer",n)}}
        end
        return api.array{
          {inventory={relations=api.array{{id=line,title="输汽管线"}}}},
          stroke("single",1),stroke("double",2)
        }
    "#,
    );
    let mut doc: serde_json::Value = serde_json::from_str(ORDER).unwrap();
    doc["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .push(json!("process-measures"));
    let project = &mut doc["projects"][0];
    project["settings"]["connections"][0]["relation"] =
        json!({"namespace":"trial","revision":7,"id":"line"});
    // Naming both modes with equal coefficients must not force both
    // columns into the initial master. Distinct coefficients, on the other
    // hand, must survive pricing (the first test meters a single shore).
    let terms:Vec<_>=["single","double"].into_iter().map(|id|
    json!({"factor":1,"measure":{"mode":{"provider":"trial","revision":7,"id":id,"tile":"marsh"}}})
).collect();
    project["scopes"][0]["budgets"] = json!([{"metric":{"linear":{
    "version":1,"id":"trial:marsh","label":"卤水泵","unit":"台","assumptions":[],"terms":terms
}},"min":0.75,"max":0.75}]);
    let mut games = install(&script).unwrap();
    for plan in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(plan.into()))
            .unwrap();
        let mut runtime = import(&games, DATA, &doc.to_string());
        let (p, f) = (ProjectId(1), FactoryId(2));
        let solution = runtime.auto_plan(p, f).unwrap();
        let report = solution.report.plan.as_ref().unwrap();
        near(report.objective, 2. + 0.75 * 2.2);
        if plan == "optimize" {
            assert!(
                matches!(
                    report.method,
                    metatorio_factorio_engine::PlanMethod::ColumnGeneration {
                        added_columns: 1..,
                        ..
                    }
                ),
                "{report:?}"
            );
        }
        let replay = reopen(&games, &runtime, p, DATA);
        let runtime = replay.read::<Project>().unwrap().runtime();
        let outcome = runtime.solve(p, f).unwrap().into_result();
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = outcome.status
        else {
            panic!("lost the two strokes")
        };
        near(cost, report.objective);
        let scope = runtime.state().read_scope(p, f.into()).unwrap();
        assert_eq!(scope.len(), 2);
        for (id, count) in [("single", 0.5), ("double", 0.25)] {
            let pump = scope
                .rows()
                .find(|r| r.content.process.is_some_and(|k| k.id == id))
                .unwrap();
            assert_eq!(pump.content.tile.map(String::as_str), Some("marsh"));
            assert_eq!(pump.content.peer, Some(&Location::planet("vulcanus")));
            assert_eq!(pump.content.input, Some(&Some(338.into())));
            near(
                mechanics
                    .iter()
                    .find(|m| m.mechanic == pump.id)
                    .unwrap()
                    .amount,
                count,
            );
        }
    }
}

/// A local water credit could just be the far end of a transfer. A
/// machine preference for a local well cannot replace that shipment.
#[test]
fn a_shortlist_of_one_source_keeps_the_only_return_route() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let path = super::script(
        dir.path(),
        r#"
local api=...
local remote={kind="planet", name="vulcanus"}
local home={kind="planet", name="nauvis"}
local function brine(n,loc) return {kind="fluid",name="brine",temperature=api.array{25,25},rate=n,location=loc} end
return api.array{
 {id="well",title="source",machine="brine-well",watts=0,required_site=home,required_tile="marsh",ports=api.array{brine(12)}},
 {id="ship",title="ferry",machine="intake",watts=0,required_site=home,required_tile="marsh",ports=api.array{brine(-2,remote),brine(2)}}
}
"#,
    );
    let mut doc: Value = serde_json::from_str(PROJECT).unwrap();
    let p = &mut doc["projects"][0];
    p["planning"]["alternative_count"] = json!(1);
    p["planning"]["machine_preferences"] = json!([{"id":"brine-well","quality":"normal"}]);
    let brine = json!({"Fluid":{"name":"brine","temperature":[25,25]}});
    p["scopes"][0]["targets"] = json!([
      {"id":3,"flow":{"flow":brine},"amount":2},
      {"id":4,"flow":{"location":{"kind":"planet","name":"vulcanus"},"flow":brine},"amount":-2}]);
    for plan in ["physical", "optimize"] {
        let mut games = install(&path).unwrap();
        games
            .set_preference("factorio", "plan", Preference::Provider(plan.into()))
            .unwrap();
        let mut runtime = import(&games, DATA, &doc.to_string());
        let result = runtime.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        // One station at its native 12 kW draw, no production at the well.
        near(result.report.plan.as_ref().unwrap().objective, 2.2);
        let scope = runtime
            .state()
            .read_scope(ProjectId(1), FactoryId(2).into())
            .unwrap();
        assert_eq!(scope.len(), 1);
        assert_eq!(
            scope.rows().next().unwrap().content.process.unwrap().id,
            "ship"
        );
    }
}
