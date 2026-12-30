use super::{Value, fine_plate_order, json, run};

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

fn planned_row(doc: &Value, scope: &Value) -> Value {
    let plan = report(doc, scope, "plan");
    let rows = plan["mechanics"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{plan}");
    rows[0].clone()
}

#[test]
fn a_returned_die_needs_an_actual_supply_and_a_working_route() {
    let mut doc = fine_plate_order();
    let factory = json!({"factory":2});
    let universe = json!({"universe":3});
    let local = planned_row(&doc, &factory);
    let located = planned_row(&doc, &universe);
    let site = &located["location"];
    assert_eq!(site, &json!({"kind":"planet","name":"nauvis"}));
    let die = json!({"id":"die","quality":"normal"});
    let item = json!({"Item":die});
    let ground = json!({"location":site,"flow":item});
    let orbit = json!({"location":{"kind":"space"},"flow":item});

    doc["schema_version"]["requires"] = json!(["process-keys"]);
    let f = &mut doc["projects"][0]["factories"][0];
    f["mechanics"] = json!([{"id":10,"enabled":true,"mechanic":local["mechanic"]}]);
    f["external_inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":12,"flow":item,"penalty":1}));
    let quoted = report(&doc, &factory, "startup");
    doc["projects"][0]["factories"][0]["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":13,"flow":item,"amount":1}));
    let bought = report(&doc, &factory, "startup");

    // Move only the extra order. The purchase stays in orbit, but now the
    // already enabled drop actually carries a die to the sorter.
    let u = &mut doc["projects"][0]["universes"][0];
    u["mechanics"] = json!([
        {"id":11,"enabled":true,"mechanic":{"type":"local","location":site,"mechanic":located["mechanic"]}},
        {"id":14,"enabled":true,"mechanic":{"type":"orbital-drop","location":site,"item":die}}
    ]);
    u["external_inputs"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":15,"flow":orbit,"penalty":1}));
    u["targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":16,"flow":orbit,"amount":1}));
    let idle = report(&doc, &universe, "startup");
    doc["projects"][0]["universes"][0]["targets"][1]["flow"] = ground.clone();
    let delivered = report(&doc, &universe, "startup");

    // Six plates/s turn over two dies each. Net die consumption is zero.
    let plain = json!({"location":null,"flow":item});
    for (point, id, resource) in [(&quoted, 10, &plain), (&idle, 11, &ground)] {
        assert_eq!(point["active"], 1, "{point}");
        assert_eq!(point["blocked"], 1, "{point}");
        assert_eq!(
            point["missing"],
            json!([{
                "mechanic":id,"resource":resource,"intake":12.0,"returned":12.0
            }])
        );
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
