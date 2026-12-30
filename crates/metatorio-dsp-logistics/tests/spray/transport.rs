//! An external transport provider can share a collection belt at a mine
//! without pooling its output with a different mine across the map.
use super::*;
use metatorio_dsp::mechanism::Direction;
use metatorio_dsp_logistics::delivery::{DeliveryAnalysis, Routing};
use metatorio_games::Provider;
use std::{collections::BTreeMap, sync::Arc};

fn by_site(input: Routing<'_>) -> Result<Vec<Vec<usize>>, String> {
    let Routing { plan, cuts, .. } = input;
    let mut local = BTreeMap::<_, Vec<usize>>::new();
    let mut dedicated = Vec::new();
    for (i, cut) in cuts.iter().enumerate() {
        let process = &plan.lines[cut.line].candidate.process;
        if let Some(site) = &process.site
            && cut.direction == Direction::Product
            && !cut.independent
        {
            local.entry((site, cut.material)).or_default().push(i);
        } else {
            dedicated.push(vec![i]);
        }
    }
    dedicated.extend(local.into_values());
    Ok(dedicated)
}

// This author only pools two local outputs with a researched splitter.
// The double-stacked variant of this design also needs an automatic piler.
// These are the policy's own requirements, not universal rules for belts.
fn merge(input: Routing<'_>) -> Result<Vec<Vec<usize>>, String> {
    use metatorio_dsp::catalog::{Item, Piler, Splitter};
    let world = input.context.catalog.world();
    let available = |e| {
        world
            .get::<Item>(e)
            .is_some_and(|i| input.context.equipment_unlocked(i.id))
    };
    let junction = world.iter::<Splitter>().any(|(e, _)| available(e));
    let stacker = world.iter::<Piler>().any(|(e, _)| available(e));
    if junction && (input.reference.stack == 1 || stacker) {
        by_site(input)
    } else {
        Ok((0..input.cuts.len()).map(|i| vec![i]).collect())
    }
}

fn collector() -> Provider {
    Provider::new::<DeliveryAnalysis>(
        "local",
        "Local collection",
        "Share output belts at an available junction within each site",
        Arc::new(merge),
    )
}

fn mines(data: &[u8], split: bool) -> Session {
    let mut app = App::new().add(metatorio_dsp::install_core);
    app.provide::<Provider>(collector());
    let site = |id: &str, positions: u32| {
        json!({"id":id,"positions":positions,
            "deposit":{"kind":"ore","vein":1,"coverage":[{"machine":8,"nodes":6},{"machine":9,"nodes":6}]}
        })
    };
    let sites = if split {
        vec![site("west", 1), site("east", 1)]
    } else {
        vec![site("west", 2)]
    };
    // An idle installed line precedes the miners. Cut indices must refer
    // to the active plan rather than the input order.
    let order = json!({
        "targets":[{"item":1,"per_second":6},{"item":2,"per_second":3}],
        "sites":sites,
        "lines":[
            {"kind":"make","choice":{"recipe":1,"machine":6},"max_machines":0},
            {"kind":"extract","choice":{"machine":8,"site":"west"},"max_machines":1},
            {"kind":"extract","choice":{"machine":9,"site":if split {"east"} else {"west"}},"max_machines":1},
            {"kind":"fractionate","choice":{"machine":10,"method":2,"belt":3}}
        ]
    });
    read_data(app, &order.to_string(), data).unwrap()
}

fn mining_catalog() -> Vec<u8> {
    let mut data: Value = serde_json::from_slice(&catalog()).unwrap();
    data["items"]
        .as_array_mut()
        .unwrap()
        .extend([8, 9, 10, 11, 12].map(item));
    data["veins"] = json!([{"id":1,"name":"ore","product":1,"mining_ticks":60}]);
    data["fractionation"] =
        json!([{"id":2,"name":"loop","feed":1,"product":2,"successes":1,"trials":4}]);
    let power = json!({"work_j_per_tick":10,"idle_j_per_tick":1});
    data["equipment"].as_array_mut().unwrap().extend([
        json!({"item":8,"power":power,"miner":{"source":"vein","period_ticks":120},
            "connections":{"direct":1,"inserters":0}}),
        json!({"item":9,"power":power,"miner":{"source":"vein","period_ticks":60},
            "connections":{"direct":9,"inserters":0},
            "station":{"stellar":false,"max_item_count":5000,"max_item_kinds":1,
            "max_drone_count":0,"max_ship_count":0,"max_energy_acc":0,"collector":false,
            "collect_speed":0,"vein_collector":true}}),
        json!({"item":10,"power":power,"fractionator":{"feed_buffer":4,"product_buffer":1,"return_buffer":3}}),
        json!({"item":11,"splitter":{}}),
        json!({"item":12,"belt":{"cargo_per_second":5}}),
    ]);
    serde_json::to_vec(&data).unwrap()
}

#[test]
fn uncapped_mining_preserves_work_but_cannot_certify_installation() {
    let data = mining_catalog();
    let open = |order: &Value| {
        read_data(
            App::new().add(metatorio_dsp::install_core),
            &order.to_string(),
            &data,
        )
    };
    let deliver = |session: &Session, strict: bool| {
        let request = json!({"transport":{"belt":3},"require_site_capacity":strict});
        session
            .run(Some("transport"), None, &request.to_string())
            .map(|reply| reply.result)
    };
    // At 20x mining speed one miner produces 60/s. The single direct
    // outlet can carry at most 40/s even with four items per cargo.
    let mut order = json!({
        "targets":[{"item":1,"per_second":90}],
        "rules":{"mining_speed":20},
        "sites":[{"id":"west","deposit":{"kind":"ore","vein":1,
            "coverage":[{"machine":8,"nodes":6}]}}],
        "lines":[{"kind":"extract","choice":{"machine":8,"site":"west"}}]
    });
    assert!(open(&order).is_err()); // Omitted positions cannot silently remove a limit.
    order["sites"][0]["positions"] = json!(0);
    assert!(open(&order).is_err());
    order["sites"][0]["positions"] = json!(1);
    assert!(open(&order).unwrap().run(None, None, "{}").is_err());

    order["sites"][0]["positions"] = Value::Null;
    let saved = open(&order).unwrap().save().unwrap().document;
    let mut file: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(file["sites"][0].get("positions"), Some(&Value::Null));
    let reopened = open(&file).unwrap();
    let plan = deliver(&reopened, false).unwrap();
    let load = &plan["plan"]["sites"][0];
    assert_eq!(load["active"], 1.5);
    assert_eq!(load["minimum_installed"], 2);
    assert_eq!(load.get("positions"), Some(&Value::Null));
    assert_eq!(load.get("shortfall"), Some(&Value::Null));
    assert!((plan["plan"]["rated_kw"].as_f64().unwrap() - 0.9).abs() < 1e-12);
    assert_eq!(plan["cuts"][0]["per_second"], 90.);
    assert_eq!(plan["sites"][0]["minimum"], 3);
    assert_eq!(plan["sites"][0].get("available"), Some(&Value::Null));
    assert_eq!(plan["sites"][0].get("shortfall"), Some(&Value::Null));
    assert!(deliver(&reopened, true).is_err());
    #[cfg(feature = "highs")]
    {
        let mut automatic = order.clone();
        automatic["lines"] = json!([]);
        let generated = open(&automatic)
            .unwrap()
            .run(None, None, r#"{"automatic":true,"method":"columns"}"#)
            .unwrap()
            .result;
        assert_eq!(generated["sites"], plan["plan"]["sites"]);
    }
    file["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .retain(|key| key != "unbounded-site-positions");
    assert!(open(&file).is_err());

    order["sites"][0]["positions"] = json!(2);
    let two = open(&order).unwrap();
    let report = deliver(&two, false).unwrap();
    assert_eq!(report["plan"]["sites"][0]["shortfall"], 0);
    assert_eq!(report["sites"][0]["shortfall"], 1);
    assert!(deliver(&two, true).is_err());
    order["sites"][0]["positions"] = json!(3);
    let certified = deliver(&open(&order).unwrap(), true).unwrap();
    assert_eq!(certified["sites"][0]["shortfall"], 0);
    assert_eq!(certified["cuts"], plan["cuts"]);
}

#[test]
fn identical_cuts_use_the_solved_sites_and_preserve_the_gross_loop() {
    let data = mining_catalog();
    let run = |session: &Session, provider: &str, belt, stack| {
        let input = json!({"solve":{"allow_approximate":true},"transport":{"belt":belt,"stack":stack},"require_site_capacity":true});
        let reply = session
            .run(Some("transport"), Some(provider), &input.to_string())
            .unwrap();
        assert_eq!(reply.provider.as_deref(), Some(provider));
        reply.result
    };
    let together = mines(&data, false);
    let apart = mines(&data, true);
    let shared = run(&together, "local", 3, 1);
    let separate = run(&apart, "local", 3, 1);
    // These were the entire inputs of a routing provider before it could
    // borrow the active plan. The reference belt carries 10 items/s.
    assert_eq!(shared["capacity"], 10.);
    assert_eq!(shared["capacity"], separate["capacity"]);
    assert_eq!(shared["cuts"], separate["cuts"]);
    // The two miners deliver 3 + 6. The tower feeds 12 and returns 9,
    // so its gross input alone requires two lanes despite using only 3.
    let cuts = shared["cuts"].as_array().unwrap();
    let expected = [
        (Direction::Product, 3., 1, false),
        (Direction::Product, 6., 1, false),
        (Direction::Feed, 12., 2, true),
        (Direction::Return, 9., 1, true),
        (Direction::Product, 3., 1, false),
    ];
    assert_eq!(cuts.len(), expected.len());
    for (cut, (direction, rate, lanes, independent)) in cuts.iter().zip(expected) {
        assert_eq!(cut["direction"], json!(direction));
        assert_eq!(cut["per_second"], rate);
        assert_eq!(cut["minimum_lanes"], lanes);
        assert_eq!(cut["independent"], independent);
    }
    let trunks = shared["trunks"].as_array().unwrap();
    assert_eq!(trunks.len(), 4);
    let mine = trunks.iter().find(|t| t["cuts"] == json!([0, 1])).unwrap();
    assert_eq!(mine["per_second"], 9.);
    assert_eq!(mine["minimum_lanes"], 1);
    assert_eq!(separate["trunks"].as_array().unwrap().len(), 5);
    // Same site and capacity, but the author's double-stack junction
    // needs a piler which this installation lacks.
    let stacked = run(&together, "local", 12, 2);
    for field in ["capacity", "cuts", "plan"] {
        assert_eq!(stacked[field], shared[field]);
    }
    assert_eq!(stacked["trunks"].as_array().unwrap().len(), 5);
    // The built-in unrestricted strategy can pool both sites. Changing
    // the strategy must leave the production solution untouched.
    let unrestricted = run(&apart, "trunks", 3, 1);
    assert_eq!(unrestricted["plan"], separate["plan"]);
    assert_eq!(unrestricted["trunks"].as_array().unwrap().len(), 4);
}

#[cfg(feature = "installation")]
#[test]
#[ignore = "requires a local unmodified Windows installation in METATORIO_DSP_ROOT"]
fn independent_merge_tool_uses_buildable_roles_and_the_actual_reference_belt() {
    use metatorio_dsp_logistics::delivery;
    let mut app = App::new()
        .add(metatorio_dsp::install_core)
        .add(delivery::contract);
    app.provide::<Provider>(collector().preferred());
    let host = app.try_finish(Games::assemble).unwrap();
    let dir = std::path::PathBuf::from(std::env::var_os("METATORIO_DSP_ROOT").unwrap());
    let mut order: Value =
        serde_json::from_str(include_str!("../../../metatorio-dsp/examples/iron.json")).unwrap();
    order["sites"][0]["positions"] = json!(2);
    order["targets"] = json!([{"item":1001,"per_second":9}]);
    let mut miner = order["lines"][0].clone();
    miner["max_machines"] = json!(1);
    order["lines"][0] = miner.clone();
    miner["choice"]["machine"] = json!(2316);
    order["lines"][1] = miner;
    let mut proven = None;
    for (extra, expected) in [
        (&[][..], [2, 2]),
        (&[1602], [1, 2]),
        (&[1602, 1607], [1, 1]),
    ] {
        // 1120 unlocks a four-port tank. Counting anchors alone would
        // wrongly permit merging in the first pair of runs.
        let mut progress = vec![1001, 1304, 1601, 1603, 1120];
        progress.extend_from_slice(extra);
        order["rules"] = json!({"researched":progress});
        let doc = host
            .open_directory("dsp", &order.to_string(), &dir, "{}")
            .unwrap();
        for ((belt, stack), groups) in [(2002, 1), (2001, 2)].into_iter().zip(expected) {
            let raw = json!({"transport":{"belt":belt,"stack":stack},"require_site_capacity":true});
            let output = doc.run(Some("transport"), None, &raw.to_string()).unwrap();
            assert_eq!(output.provider.as_deref(), Some("local"));
            let d = output.result;
            assert_eq!(d["capacity"], 12.);
            assert_eq!(d["trunks"].as_array().unwrap().len(), groups);
            let rates: Vec<_> = d["cuts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|cut| cut["per_second"].as_f64().unwrap())
                .collect();
            assert_eq!(rates, [3., 6.]);
            assert_eq!(d["plan"], *proven.get_or_insert_with(|| d["plan"].clone()));
        }
    }
}
