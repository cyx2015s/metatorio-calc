use metatorio_lua::inspection::{Rows, Script};
use metatorio_solver::control::CancellationToken;
use serde_json::{Value, json};
use std::{cell::Cell, fs};

fn manifest() -> Value {
    json!({"api":1,"id":"ore:statistics","title":"Ore","script":"stats.lua","data":"items.json"})
}

fn load(source: &str, manifest: Value, data: &str) -> Result<Script, String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("stats.lua"), source).unwrap();
    fs::write(root.join("items.json"), data).unwrap();
    fs::write(root.join("config.json"), manifest.to_string()).unwrap();
    // Both the code and the data must outlive the directory.
    Script::load(&root.join("config.json"))
}

#[test]
fn an_explicit_host_contract_prevents_installing_a_different_games_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(dir.path().join("stats.lua"), "local _ = ...").unwrap();
    fs::write(dir.path().join("items.json"), "{}").unwrap();
    let mut package = manifest();
    fs::write(&path, package.to_string()).unwrap();
    Script::load(&path).unwrap();
    assert!(Script::load_for(&path, "mine/orders/v1").is_err());
    package["kind"] = json!("mine/orders/v1");
    fs::write(&path, package.to_string()).unwrap();
    assert!(Script::load(&path).is_err());
    assert!(Script::load_for(&path, "mine/orders/v2").is_err());
    assert!(Script::load_for(&path, " ").is_err());
    let script = Script::load_for(&path, "mine/orders/v1").unwrap();
    assert_eq!(script.id, "ore:statistics");
    assert!(script.inspect(json!({}), &[]).unwrap().is_none());
}

#[test]
fn each_point_gets_isolated_tables_and_only_requested_rows_cross_the_boundary() {
    let script = load(
        r#"
        local p, api, data = ...
        assert(p.id == "18446744073709551615")
        assert(api.row == nil and api.model == nil and io == nil and os == nil and require == nil)
        assert(not previous)
        previous = true
        assert(p.mechanic_count == 1000000 and p.supply_count == 3)
        local row = p.supply(2)
        assert(api.kind(row.array) == "array" and row.site == api.null)
        row.amount = 999
        assert(data.factor == 2)
        api.fact("purchase", p.supply(2).amount * data.factor, "cr")
        data.factor = 0
        api.note("verified")
        "#,
        manifest(),
        r#"{"factor":2}"#,
    )
    .unwrap();
    let reads = Cell::new(0);
    let tables = [
        Rows {
            name: "mechanic",
            len: 1_000_000,
            get: &|_| panic!("unused"),
        },
        Rows {
            name: "supply",
            len: 3,
            get: &|i| {
                assert_eq!(i, 1);
                reads.set(reads.get() + 1);
                Ok(json!({"amount":3.25, "site":null, "array":[]}))
            },
        },
    ];
    for _ in 0..2 {
        let result = script
            .inspect(json!({"id":u64::MAX.to_string()}), &tables)
            .unwrap()
            .unwrap();
        assert_eq!(result.facts, [("purchase".into(), 6.5, "cr".into())]);
        assert_eq!(result.notes, ["verified"]);
    }
    assert_eq!(reads.get(), 4);
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(
        cancelled
            .scope(|| script.inspect(json!({}), &tables))
            .is_err()
    );
    assert_eq!(reads.get(), 4);
}

#[test]
fn native_ids_do_not_alias_when_a_row_is_materialized() {
    let script = load(
        r#"
        local p, api = ...
        if p.read then
            local row = p.order(1)
            if row.id == row.next then api.note("same order") end
        end
        "#,
        manifest(),
        "{}",
    )
    .unwrap();
    let id = 1_u64 << 63;
    let reads = Cell::new(0);
    let tables = [Rows {
        name: "order",
        len: 1,
        get: &|_| {
            reads.set(reads.get() + 1);
            Ok(json!({"id":id, "next":id+1}))
        },
    }];
    assert!(script.inspect(json!({}), &tables).unwrap().is_none());
    assert_eq!(reads.get(), 0);
    assert!(
        script
            .inspect(json!({"read":true}), &tables)
            .unwrap_err()
            .contains("i64")
    );
    assert_eq!(reads.get(), 1);
    assert!(
        script
            .inspect(json!({"id":u64::MAX}), &[])
            .unwrap_err()
            .contains("i64")
    );
}

#[test]
fn inspector_rows_never_shadow_metadata_or_each_other() {
    let script = load("return", manifest(), "{}").unwrap();
    let row = |name| Rows {
        name,
        len: 1,
        get: &|_| panic!("unexpected read"),
    };
    for (metadata, rows) in [
        (json!({"stock":null}), vec![row("stock")]),
        (json!({"stock_count":99}), vec![row("stock")]),
        (json!({}), vec![row("stock"), row("stock")]),
        (json!({}), vec![row("stock_count"), row("stock")]),
        (json!({}), vec![row("stock"), row("stock_count")]),
    ] {
        assert!(
            script
                .inspect(metadata, &rows)
                .unwrap_err()
                .contains("stock")
        );
    }
    assert!(script.inspect(json!([]), &[]).is_err());
    #[cfg(target_pointer_width = "64")]
    assert!(
        script
            .inspect(
                json!({}),
                &[Rows {
                    len: usize::MAX,
                    ..row("stock")
                }]
            )
            .is_err()
    );
}

#[test]
fn no_partial_findings_or_implicit_conversions_on_error() {
    let table = Rows {
        name: "r",
        len: 1,
        get: &|_| Ok(json!(1)),
    };
    let tables = [table];
    for bad in [
        "p.r(0)",
        "p.r(2)",
        "p.r(-1)",
        "p.r('1')",
        "p.r(1,2)",
        "p.r(0.1)",
        "api.fact('x', 0/0, 'kW')",
        "api.fact('x', math.huge, 'kW')",
        "api.fact('x', '3', 'kW')",
        "api.fact(' ', 2, 'kW')",
        "api.fact('x', 1, '')",
        "api.fact('x', 9007199254740993, 'cr')",
        "api.fact('x', 1, 'cr', 0)",
        "api.note('a','b')",
        "api.note(string.rep('a', 65536))",
        "for i=1,257 do api.fact('x', i, 'x') end",
        "for i=1,33 do api.note('a') end",
        "return true",
        "while true do end",
    ] {
        let source = format!("local p,api=...;api.fact('first', 1, 'cr');{bad}");
        let script = load(&source, manifest(), "{}").unwrap();
        assert!(script.inspect(json!({}), &tables).is_err(), "{bad}");
    }
    let skip = load("return", manifest(), "{}").unwrap();
    assert!(skip.inspect(json!({}), &tables).unwrap().is_none());
    let huge = load("error(string.rep('长', 5000))", manifest(), "{}").unwrap();
    assert!(huge.inspect(json!({}), &tables).unwrap_err().len() <= 4099);
}

#[test]
fn reject_unreadable_installations_before_scheduling_analysis() {
    for (field, value) in [
        ("id", json!("bad name")),
        ("title", json!(" ")),
        ("api", json!(2)),
        ("unknown", json!(true)),
        ("script", json!("../stats.lua")),
        ("data", json!("../items.json")),
        ("data", json!("no.json")),
    ] {
        let mut setup = manifest();
        setup[field] = value;
        assert!(load("return", setup, "{}").is_err(), "{field}");
    }
    assert!(load("??", manifest(), "{}").is_err());
    assert!(load("return", manifest(), r#"{"a":1,"a":2}"#).is_err());
}

#[test]
fn se_exposure_rejects_ambiguous_purchase_filters_before_reading_rows() {
    let source = include_str!("../../../example/extensions/se-exposure.lua");
    let mut definition: Value = serde_json::from_str(include_str!(
        "../../../example/extensions/se-script-inputs.json"
    ))
    .unwrap();
    // Both absent and explicit null locations mean all sites.
    definition["terms"][4]["location"] = Value::Null;
    let read = |i: usize| -> serde_json::Result<Value> {
        let (site, amount, cost) = match i {
            0 => (json!({"kind":"space"}), 2, 14),
            _ => (json!({"kind":"planet","name":"nauvis"}), 6, 3),
        };
        Ok(json!({
            "resource":{"location":site,"flow":{"Item":{"id":"se-arcosphere","quality":"normal"}}},
            "amount":amount,"cost":cost
        }))
    };
    let rows = Rows {
        name: "supply",
        len: 2,
        get: &read,
    };
    let result = load(source, manifest(), &definition.to_string())
        .unwrap()
        .inspect(json!({}), &[rows])
        .unwrap()
        .unwrap();
    assert_eq!(
        result.facts.iter().map(|f| f.1).collect::<Vec<_>>(),
        [8., 17., 2., 75.]
    );

    let check = |bad: Value| {
        let script = load(source, manifest(), &bad.to_string()).unwrap();
        let rows = Rows {
            name: "supply",
            len: 1,
            get: &|_| panic!("invalid definition was used"),
        };
        assert!(script.inspect(json!({}), &[rows]).is_err(), "{bad}");
    };
    for (path, field) in [
        ("", "locations"),
        ("/terms/4", "locations"),
        ("/terms/4/measure", "location"),
        ("/terms/4/measure/supply", "location"),
        ("/terms/4/measure/supply/Item", "location"),
    ] {
        let mut bad = definition.clone();
        bad.pointer_mut(path).unwrap()[field] = json!({"kind":"planet","name":"nauvis"});
        check(bad);
    }
    for (path, value) in [
        ("/terms", json!([])),
        ("/terms", definition["terms"][4].clone()),
        ("/terms/4/location", json!({"kind":"space"})),
        ("/terms/4/measure/supply/Item/quality", json!(1)),
        ("/terms/4/measure/supply/Item/id", json!("")),
        ("/assumptions", json!({})),
    ] {
        let mut bad = definition.clone();
        *bad.pointer_mut(path).unwrap() = value;
        check(bad);
    }
}
