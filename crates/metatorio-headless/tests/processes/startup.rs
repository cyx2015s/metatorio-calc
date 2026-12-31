use super::{Value, document, fine_plate_order, json, propose, run, table};

fn startup(doc: &Value, scope: u64) -> Value {
    let selection = json!({"scope":scope}).to_string();
    let mut answer = run(
        &[
            "game",
            "factorio",
            "-",
            "--data",
            "dump.json",
            "--capability",
            "startup",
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
    // Each step starts from the full native copy returned by the last one.
    let doc = document(&propose(&fine_plate_order(), 2, "physical")["saved"]);
    let mut doc = document(&propose(&doc, 3, "optimize")["saved"]);
    let site = json!({"kind":"planet","name":"nauvis"});
    let die = json!({"id":"die","quality":"normal"});
    let item = json!({"Item":die});
    let ground = json!({"location":site,"flow":item});
    let orbit = json!({"location":{"kind":"space"},"flow":item});

    // Both unqualified resources in table 2 must bind to its default planet.
    let f = table(&mut doc, 2);
    let local_id = f["mechanics"][0]["id"].clone();
    f["external_inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":12,"flow":{"flow":item},"penalty":1}));
    let quoted = startup(&doc, 2);
    table(&mut doc, 2)["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":13,"flow":{"flow":item},"amount":1}));
    let bought = startup(&doc, 2);

    // Move only the extra order. The purchase stays in orbit, but now the
    // already enabled drop actually carries a die to the sorter.
    doc["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .push(json!("parameterized-processes"));
    let u = table(&mut doc, 3);
    let located_id = u["mechanics"][0]["id"].clone();
    assert_eq!(u["mechanics"][0]["mechanic"]["location"], site);
    u["mechanics"].as_array_mut().unwrap().push(json!({
        "id":14, "mechanic":{"location":site, "activity":{
            "type":"process", "process":{"provider":"orbital","revision":1,"id":"orbital-drop"},
            "peer":{"kind":"space"}, "item":die
        }}
    }));
    u["external_inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":15,"flow":orbit,"penalty":1}));
    u["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":16,"flow":orbit,"amount":1}));
    let idle = startup(&doc, 3);
    table(&mut doc, 3)["targets"][1]["flow"] = ground.clone();
    let delivered = startup(&doc, 3);

    // Six plates/s turn over two dies each. Net die consumption is zero.
    for (point, id) in [(&quoted, local_id), (&idle, located_id)] {
        assert_eq!(point["active"], 1, "{point}");
        assert_eq!(point["blocked"], 1, "{point}");
        let [gap] = point["missing"].as_array().unwrap().as_slice() else {
            panic!("expected exactly one missing die supply: {point}");
        };
        assert_eq!(gap["mechanic"], id);
        assert_eq!(gap["channel"], "shared");
        assert_eq!(gap["resource"], ground);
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
        (&bought, Some(&ground)),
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
