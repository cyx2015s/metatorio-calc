//! Exercise the catalog and planning tools on the same installation, including
//! collisions that cannot be represented by a single normalized lookup key.
use super::*;
use crate::host::testing::FileHost;
use std::fs;

fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}

async fn fixture() -> FactoryTools {
    let host: Arc<dyn FactorioHost> = Arc::new(FileHost {
        state: FactorioEditor::default(),
        dir: tempfile::tempdir().unwrap(),
    });
    restore_contexts(&host);
    let mut dump: Value = serde_json::from_str(DEMO_DUMP).unwrap();
    dump["planet"] = json!({"nauvis":{}});
    dump["assembling-machine"]["assembling-machine-1"]["collision_box"] = json!([[0, 0], [1, 1]]);
    for id in ["a-b", "a_b", "dual"] {
        dump["item"][id] = json!({"stack_size":100});
    }
    for id in ["steam", "dual"] {
        dump["fluid"][id] = json!({"default_temperature":15,"max_temperature":500});
    }
    dump["module"] = json!({"speed-module-3":{"stack_size":50,"category":"speed","tier":3}});
    dump["beacon"] = json!({"beacon":{"module_slots":2}});
    let path = host.app_data_dir().join("dump.json");
    fs::write(&path, dump.to_string()).unwrap();
    fs::write(
        host.app_data_dir().join("locale.json"),
        json!({
            "item/iron-plate":"steam", "fluid/steam":"蒸汽", "fluid/water":"水",
            "item/a-b":"合金", "item/a_b":"[color=red]合金[/color]",
            "item/dual":"同名", "fluid/dual":"同名",
            "item/speed-module-3":"速度插件", "entity/beacon":"插件塔"
        })
        .to_string(),
    )
    .unwrap();
    load_dump(&host, path.to_string_lossy().into_owned())
        .await
        .unwrap();
    FactoryTools::new(host)
}

#[tokio::test]
async fn auto_plan_writes_literal_and_unambiguous_target_identities() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = fixture().await;
    let searches = payload(
        mcp.localized_names(args(json!({
            "queries":["steam","a b","合金","stea"], "limit_per_query":1
        })))
        .await
        .unwrap(),
    );
    let hits = &searches["results"];
    for (i, names) in [["iron-plate", "steam"], ["a-b", "a_b"], ["a-b", "a_b"]]
        .iter()
        .enumerate()
    {
        let exact = hits[i]["exact"].as_array().unwrap();
        for name in names {
            assert!(exact.iter().any(|hit| hit["name"] == *name), "{searches}");
        }
    }
    assert!(!hits[3]["partial"].as_array().unwrap().is_empty());

    let mut request = json!({"request_id":"resolve"});
    for target in [
        json!({"item":"a b"}),
        json!({"item":"合金","quality":"normal"}),
        json!({"item":"dual"}),
        json!({"item":"同名"}),
        json!({"item":"stea"}),
        // A real fluid ID cannot fall back to an item's translated name.
        json!({"item":"steam","quality":"normal"}),
        json!({"item":"dual","quality":"normal","temperature":[15,500]}),
    ] {
        request["targets"] = json!([target]);
        request["targets"][0]["amount"] = json!(1);
        assert!(
            mcp.auto_plan(args(request.clone())).await.is_err(),
            "{request}"
        );
    }
    let index = payload(mcp.get_planning_state(args(json!({}))).await.unwrap());
    assert_eq!(index["projects"], json!([]));

    let item = |id: &str| json!({"Item":IdWithQuality::from(id)});
    let fluid = |name: &str, lo, hi| {
        json!({"Fluid":{
            "name":name,"temperature":metatorio_core::Temperature::range([lo,hi]).unwrap()
        }})
    };
    let expected = [
        fluid("steam", 15., 500.),
        item("a-b"),
        item("a_b"),
        item("dual"),
        fluid("dual", 165., 165.),
        fluid("water", 15., 100.),
    ];
    request["targets"] = json!([
        {"item":"steam","amount":1}, {"item":"a-b","amount":2}, {"item":"a_b","amount":3},
        {"item":"dual","quality":"normal","amount":4},
        {"item":"同名","temperature":[165,165],"amount":5}, {"item":"水","amount":6}
    ]);
    request["external_inputs"] =
        Value::Array(expected.iter().map(|flow| json!({"flow":flow})).collect());
    let orders = request["targets"].clone();
    let ids = start(&mcp, request).await;
    let state = finish(&mcp, &ids).await;
    assert_solved(&mcp, &ids, &state);
    let result: metatorio_runtime::SolveResult =
        serde_json::from_value(state["auto_plan"]["result"].clone()).unwrap();
    assert_eq!(
        state["scope"]["targets"].as_array().unwrap().len(),
        expected.len()
    );
    for (i, flow) in expected.iter().enumerate() {
        let amount = orders[i]["amount"].as_f64().unwrap();
        assert_eq!(&ids["applied"]["targets"][i]["flow"], flow);
        assert_eq!(ids["applied"]["targets"][i]["amount"], amount);
        let row = &state["scope"]["targets"][i];
        assert_eq!(row["id"], ids["created"]["targets"][i]);
        assert_eq!(&row["flow"], flow);
        assert_eq!(row["amount"], amount);
        // None of these prototypes can be manufactured in this installation.
        let key: DualVar = serde_json::from_value(flow.clone()).unwrap();
        let purchase = result
            .report
            .supplies
            .iter()
            .find(|entry| entry.resource.flow == key)
            .expect("the order needs a real purchase in the same coordinates");
        assert!((purchase.amount - amount).abs() <= 1e-8 * amount);
    }
}

#[tokio::test]
async fn auto_plan_typed_fields_reject_aliases_and_ordinary_items_atomically() {
    let _permit = GATE.acquire().await.unwrap();
    let mcp = fixture().await;
    let valid = json!({"request_id":"typed","targets":[{"item":"iron-plate","amount":1}],
        "external_inputs":[{"flow":{"Item":IdWithQuality::from("iron-plate")}}]});
    let id = |name: &str| IdWithQuality::from(name);
    let before = payload(mcp.get_planning_state(args(json!({}))).await.unwrap());
    for (field, value, hint) in [
        ("modules", json!({"exclude":[id("iron-plate")]}), None),
        (
            "modules",
            json!({"exclude":[id("速度插件")]}),
            Some("speed-module-3"),
        ),
        (
            "modules",
            json!({"exclude":[id("speed-module-99")]}),
            Some("speed-module-3"),
        ),
        (
            "modules",
            json!({"exclude":[id("zzzzzzzz")]}),
            Some("localized_names"),
        ),
        ("beacons", json!([{"beacon":id("插件塔")}]), Some("beacon")),
        (
            "beacons",
            json!([{"beacon":id("beacon"),"modules":[{"module":id("速度插件")}]}]),
            Some("speed-module-3"),
        ),
        (
            "external_inputs",
            json!([{"flow":{"Item":id("steam")}}]),
            Some("iron-plate"),
        ),
        (
            "external_inputs",
            json!([{"flow":{"Item":id("iron-plte")}}]),
            Some("iron-plate"),
        ),
        (
            "external_inputs",
            json!([{"flow":{"Fluid":{"name":"蒸汽","temperature":[15,500]}}}]),
            Some("steam"),
        ),
        (
            "external_inputs",
            json!([{"flow":{"Fluid":{"name":"watter","temperature":[15,15]}}}]),
            Some("water"),
        ),
    ] {
        let mut request = valid.clone();
        request[field] = value;
        let error = mcp
            .auto_plan(args(request.clone()))
            .await
            .expect_err("invalid typed ID");
        if let Some(hint) = hint {
            assert!(error.message.contains(hint), "{request}: {error}");
        }
        let after = payload(mcp.get_planning_state(args(json!({}))).await.unwrap());
        assert_eq!(after, before, "{request}");
    }
    let ids = start(&mcp, valid).await;
    assert_ne!(ids["idempotent_replay"], true);
    let state = finish(&mcp, &ids).await;
    assert_eq!(
        state["scope"]["external_inputs"][0]["flow"]["Item"]["id"],
        "iron-plate"
    );
    assert_solved(&mcp, &ids, &state);
}
