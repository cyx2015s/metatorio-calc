//! An external transport provider can share a collection belt at a mine
//! without pooling its output with a different mine across the map.
use super::*;
use metatorio_dsp::{mechanism::Direction, model::Answer};
use metatorio_dsp_logistics::delivery::{Cut, DeliveryAnalysis};
use metatorio_games::Provider;
use std::{collections::BTreeMap, sync::Arc};

fn by_site(plan: &Answer, cuts: &[Cut], _: f64) -> Result<Vec<Vec<usize>>, String> {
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

fn mines(data: &[u8], split: bool) -> Session {
    let mut app = App::new().add(metatorio_dsp::install_core);
    app.provide::<Provider>(Provider::new::<DeliveryAnalysis>(
        "local",
        "Local collection",
        "Share output belts within each site",
        Arc::new(by_site),
    ));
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

#[test]
fn identical_cuts_use_the_solved_sites_and_preserve_the_gross_loop() {
    let mut data: Value = serde_json::from_slice(&catalog()).unwrap();
    data["items"]
        .as_array_mut()
        .unwrap()
        .extend([8, 9, 10].map(item));
    data["veins"] = json!([{"id":1,"name":"ore","product":1,"mining_ticks":60}]);
    data["fractionation"] =
        json!([{"id":2,"name":"loop","feed":1,"product":2,"successes":1,"trials":4}]);
    let power = json!({"work_j_per_tick":10,"idle_j_per_tick":1});
    data["equipment"].as_array_mut().unwrap().extend([
        json!({"item":8,"power":power,"miner":{"source":"vein","period_ticks":120},
            "connections":{"direct":1,"inserters":0,"station":false}}),
        json!({"item":9,"power":power,"miner":{"source":"vein","period_ticks":60},
            "connections":{"direct":9,"inserters":0,"station":true}}),
        json!({"item":10,"power":power,"fractionator":{"feed_buffer":4,"product_buffer":1,"return_buffer":3}}),
    ]);
    let data = serde_json::to_vec(&data).unwrap();
    let run = |session: &Session, provider: &str| {
        let input = r#"{"solve":{"allow_approximate":true},"transport":{"belt":3},"require_site_capacity":true}"#;
        let reply = session
            .run(Some("transport"), Some(provider), input)
            .unwrap();
        assert_eq!(reply.provider.as_deref(), Some(provider));
        reply.result
    };
    let together = mines(&data, false);
    let apart = mines(&data, true);
    let shared = run(&together, "local");
    let separate = run(&apart, "local");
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
    // The built-in unrestricted strategy can pool both sites. Changing
    // the strategy must leave the production solution untouched.
    let unrestricted = run(&apart, "trunks");
    assert_eq!(unrestricted["plan"], separate["plan"]);
    assert_eq!(unrestricted["trunks"].as_array().unwrap().len(), 4);
}
