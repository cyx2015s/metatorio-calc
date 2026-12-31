use super::{Value, fine_plate_order, json, project, propose, run};

fn report(doc: &Value, scope: &Value, capability: &str) -> Value {
    let selection = json!({"scope":scope}).to_string();
    let mut answer = run(
        &[
            "game",
            "factorio",
            "-",
            "--data",
            "dump.json",
            "--capability",
            capability,
            "--selection",
            &selection,
        ],
        Some(&doc.to_string()),
    )
    .unwrap();
    answer["result"]["result"].take()
}

#[test]
fn a_returned_die_needs_an_actual_supply_and_a_working_route() {
    let factory = json!({"factory":2});
    let universe = json!({"universe":3});
    // Each step starts from the full native copy returned by the last one.
    let doc = project(&propose(&fine_plate_order(), &factory, "physical"));
    let mut doc = project(&propose(&doc, &universe, "optimize"));
    let f = &doc["projects"][0]["scopes"][0]["factory"]["mechanics"][0];
    let u = &doc["projects"][0]["scopes"][1]["universe"]["mechanics"][0];
    let local_id = f["id"].clone();
    let located_id = u["id"].clone();
    let site = u["mechanic"]["location"].clone();
    assert_eq!(site, json!({"kind":"planet","name":"nauvis"}));
    let die = json!({"id":"die","quality":"normal"});
    let item = json!({"Item":die});
    let ground = json!({"location":site,"flow":item});
    let orbit = json!({"location":{"kind":"space"},"flow":item});

    let f = &mut doc["projects"][0]["scopes"][0]["factory"];
    f["external_inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":12,"flow":item,"penalty":1}));
    let quoted = report(&doc, &factory, "startup");
    doc["projects"][0]["scopes"][0]["factory"]["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":13,"flow":item,"amount":1}));
    let bought = report(&doc, &factory, "startup");

    // Move only the extra order. The purchase stays in orbit, but now the
    // already enabled drop actually carries a die to the sorter.
    let u = &mut doc["projects"][0]["scopes"][1]["universe"];
    u["mechanics"].as_array_mut().unwrap().push(
        json!({"id":14,"enabled":true,"mechanic":{"type":"orbital-drop","location":site,"item":die}}),
    );
    u["external_inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":15,"flow":orbit,"penalty":1}));
    u["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":16,"flow":orbit,"amount":1}));
    let idle = report(&doc, &universe, "startup");
    doc["projects"][0]["scopes"][1]["universe"]["targets"][1]["flow"] = ground.clone();
    let delivered = report(&doc, &universe, "startup");

    // Six plates/s turn over two dies each. Net die consumption is zero.
    let plain = json!({"location":null,"flow":item});
    for (point, id, resource) in [(&quoted, local_id, &plain), (&idle, located_id, &ground)] {
        assert_eq!(point["active"], 1, "{point}");
        assert_eq!(point["blocked"], 1, "{point}");
        let [gap] = point["missing"].as_array().unwrap().as_slice() else {
            panic!("expected exactly one missing die supply: {point}");
        };
        assert_eq!(gap["mechanic"], id);
        assert_eq!(gap["channel"], "shared");
        assert_eq!(&gap["resource"], resource);
        assert_eq!(gap["intake"], 12.0);
        assert_eq!(gap["returned"], 12.0);
    }
    for (point, active) in [(&bought, 1), (&delivered, 2)] {
        assert_eq!(point["active"], active, "{point}");
        assert_eq!(point["blocked"], 0, "{point}");
        assert_eq!(point["missing"], json!([]));
    }
    for (point, source) in [
        (&quoted, None),
        (&bought, Some(&plain)),
        (&idle, Some(&orbit)),
        (&delivered, Some(&orbit)),
    ] {
        let mut inputs = point["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["resource"]["flow"] == item);
        let expected = source.map(|resource| {
            json!({
                "resource":resource,"purchased":1.0,"open":0.0,"negative_order":0.0
            })
        });
        assert_eq!(inputs.next(), expected.as_ref(), "{point}");
        assert!(inputs.next().is_none(), "{point}");
    }
}
