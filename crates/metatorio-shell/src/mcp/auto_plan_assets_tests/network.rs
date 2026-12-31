//! Manual solve, no automatic planning or external asset dependencies.
use super::*;
use crate::extensions::Extensions;
use ecs_app::App;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::{
    MechanicId, RuntimeState,
    factorio::network::{
        FactoryClusterAnchor, FactoryClusterMember, FactoryClusterReport, FactoryClusterZone,
        Network, Solution,
    },
};

fn setup() -> MetatorioMcp {
    // This test hot-swaps algorithms, not the host's inspection fields.
    let state = AppState::with_extensions(
        Extensions::assemble(
            App::new()
                .add(crate::activities::loaders::install)
                .add(metatorio_runtime::factorio::install)
                .add(metatorio_runtime::factorio::network::install_service)
                .add(metatorio_factorio_network::install_providers::<Network>),
        )
        .unwrap(),
    );
    let recipe = |id: &str, ingredients: Value| {
        json!({
            "category":"crafting","energy_required":1,"enabled":true,
            "ingredients":ingredients,"allow_productivity":true,"maximum_productivity":3,
            "results":[{"type":"item","name":id,"amount":1}]
        })
    };
    let plate = json!([{"type":"item","name":"plate","amount":1}]);
    // One die is used and returned on the same machine. The production
    // column has no net die coefficient and the network needs no shipment.
    let die = json!({"type":"item","name":"die","amount":1});
    let mut gear = recipe("gear", plate.clone());
    gear["ingredients"]
        .as_array_mut()
        .unwrap()
        .push(die.clone());
    gear["results"].as_array_mut().unwrap().push(die);
    let dump = json!({
        "quality":{"normal":{"level":0}},
        "item":{"plate":{"stack_size":100},"gear":{"stack_size":100},"cable":{"stack_size":100},
                "die":{"stack_size":1},"spare":{"stack_size":1}},
        "assembling-machine":{"mill":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "allowed_effects":["productivity"],"energy_source":{"type":"void"},
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe":{"plate":recipe("plate",json!([])),"gear":gear,
                  "cable":recipe("cable",plate)}
    });
    let row = |id: u64, recipe: &str| {
        json!({"id":id,"enabled":true,"mechanic":{"activity":{
            "type":"recipe","recipe":IdWithQuality::from(recipe),"machine":IdWithQuality::from("mill")
        }}})
    };
    let doc = metatorio_runtime::AppDocument::from_projects(serde_json::from_value(json!([{
        "id":1,"context_id":"test","scopes":[{"id":2,"strict_source":true,
            "overrides":[{"field":"recipe_productivity","value":[{"recipe":"plate","productivity":1.0}]}],
            "mechanics":[row(3,"plate"),row(4,"gear"),row(5,"cable")],
            "targets":[{"id":6,"amount":90.0,"flow":{"flow":{"Item":IdWithQuality::from("gear")}}},
                       {"id":7,"amount":90.0,"flow":{"flow":{"Item":IdWithQuality::from("cable")}}}]
        },
        {"id":8,"mechanics":[row(9,"plate")]}]
    }])).unwrap());
    {
        let mut runtime = state.runtime.lock().unwrap();
        let store =
            PrototypeStore::load_with(&dump, |b| runtime.catalog_passes().attach(b)).unwrap();
        runtime.install_context("test".into(), store).unwrap();
        runtime
            .replace_workspace(RuntimeState::new(doc).unwrap())
            .unwrap();
    }
    MetatorioMcp::for_tests(Arc::new(TestHost { state }))
}

fn request(args: Value) -> Parameters<crate::mcp::network::Request> {
    Parameters(serde_json::from_value(args).unwrap())
}

#[tokio::test]
async fn split_and_whole_networks_are_real_alternatives_on_one_scoped_solution() {
    let mcp = setup();
    assert!(
        all_tool_names()
            .iter()
            .any(|n| n == "analyze_factory_clusters")
    );
    let result = payload(
        mcp.analyze_factory_clusters(request(json!({
            "project":1,"factory":2
        })))
        .await
        .unwrap(),
    );
    assert_eq!(result["provider"], "fafp-ns");
    assert!(result["run_id"].is_null());
    assert_eq!(result["zones"], 2);
    assert_eq!(result["split_mechanics"], 1);
    assert_eq!(result["inter_zone_links"], 0);
    let plates: Vec<_> = result["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["member"]["mechanic"] == 3)
        .collect();
    assert_eq!(plates.len(), 2);
    let mut anchors: Vec<_> = plates
        .iter()
        .map(|m| m["anchor"]["mechanic"].as_u64().unwrap())
        .collect();
    anchors.sort_unstable();
    assert_eq!(anchors, [4, 5]);
    for plate in plates {
        assert_eq!(plate["member"]["share"], 0.5);
        // Both the solver and the provider must see the local productivity bonus.
        assert_eq!(plate["member"]["machines"], 45.0);
    }
    let whole = crate::app::analyze_factory_clusters(
        &mcp.host,
        ProjectId(1),
        FactoryId(2),
        Some("attribution".into()),
        Some(serde_json::from_value(result["edit_guard"].clone()).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(whole.provider, "attribution");
    assert_eq!(whole.report.split_mechanics, 0);
    assert!(whole.report.inter_zone_transport > 0.0);
    let first = payload(
        mcp.analyze_factory_clusters(request(json!({
            "project":1,"factory":2,"provider":"attribution","limit":1,
            "expected":result["edit_guard"]
        })))
        .await
        .unwrap(),
    );
    let page = payload(
        mcp.analyze_factory_clusters(request(json!({
            "project":1,"factory":2,"provider":"attribution","offset":1,"limit":1,
            "expected":first["edit_guard"],"run_id":first["run_id"]
        })))
        .await
        .unwrap(),
    );
    assert_eq!(page["provider"], "attribution");
    assert_eq!(
        page["inter_zone_transport"],
        whole.report.inter_zone_transport
    );
    assert_eq!(page["members"].as_array().unwrap().len(), 1);
    assert!(page["members"][0]["anchor"]["mechanic"].is_number());
    assert_eq!(page["page"]["totals"]["members"], 3);
    assert_eq!(page["page"]["truncated"], json!(["members"]));
}

// Third-party code needs no FAFP matrices, host handles or serialization.
fn by_machine(input: &Solution<'_>) -> Result<FactoryClusterReport, String> {
    let members = input
        .activities
        .iter()
        .filter_map(|activity| {
            Some(FactoryClusterMember {
                mechanic: activity.row.mechanic,
                name: "mill".into(),
                machines: activity.machines().filter(|&units| units > 0.)?,
                share: 1.0,
            })
        })
        .collect();
    Ok(FactoryClusterReport {
        zones: vec![FactoryClusterZone {
            name: "mill".into(),
            anchor: None,
            members,
        }],
        ..Default::default()
    })
}

fn install(
    mcp: &MetatorioMcp,
    f: impl Fn(&Solution<'_>) -> Result<FactoryClusterReport, String> + Send + Sync + 'static,
) {
    let mut app = App::new()
        .add(metatorio_runtime::factorio::install)
        .add(metatorio_runtime::factorio::network::install_service);
    app.provide::<Provider>(
        Provider::new::<Network>("mill", "By machine", "One shared mill", Arc::new(f)).preferred(),
    );
    let games = app.try_finish(Games::assemble).unwrap();
    mcp.host
        .state()
        .runtime
        .lock()
        .unwrap()
        .install_games(games)
        .unwrap();
}

#[tokio::test]
async fn pages_hold_one_partition_even_if_the_provider_changes_order() {
    use rmcp::{
        RoleServer,
        model::{CallToolRequestParams, CallToolResponse, NumberOrString},
        service::{RequestContext, serve_directly},
    };
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let mcp = setup();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    install(&mcp, move |input| {
        let mut report = by_machine(input)?;
        let members = &mut report.zones[0].members;
        members.sort_by_key(|m| m.mechanic);
        if count.fetch_add(1, Relaxed) % 2 == 1 {
            members.swap(0, 1);
        }
        Ok(report)
    });
    let (server, _client) = tokio::io::duplex(4096);
    let session = serve_directly::<RoleServer, _, _, _, _>(mcp.clone(), server, None);
    let call = async |name: &'static str, args: Value| -> Result<Value, McpError> {
        let Value::Object(arguments) = args else {
            unreachable!()
        };
        let request = CallToolRequestParams::new(name).with_arguments(arguments);
        let ctx = RequestContext::new(NumberOrString::Number(1), session.peer().clone());
        let CallToolResponse::Complete(reply) = mcp.call_tool(request, ctx).await? else {
            panic!("expected a complete reply")
        };
        Ok(payload(reply))
    };
    let read = |args| call("analyze_factory_clusters", args);
    let first = read(json!({"project":1,"factory":2,"limit":1}))
        .await
        .unwrap();
    assert_eq!(first["members"][0]["member"]["mechanic"], 3);
    let ticket = first["run_id"].as_str().unwrap();
    let next = json!({"project":1,"factory":2,"run_id":ticket,"offset":1,"limit":2});
    for (key, value) in [
        ("factory", json!(8)),
        ("provider", json!("other")),
        ("run_id", Value::Null),
    ] {
        let mut wrong = next.clone();
        wrong[key] = value;
        assert!(read(wrong).await.is_err());
    }
    let rest = read(next.clone()).await.unwrap();
    assert_eq!(rest["run_id"], ticket);
    assert_eq!(rest["members"][0]["member"]["mechanic"], 4);
    assert_eq!(rest["members"][1]["member"]["mechanic"], 5);
    call("cancel_analysis", json!({"run_id":ticket}))
        .await
        .unwrap();
    assert!(read(next).await.is_err());
    assert_eq!(calls.load(Relaxed), 1);
}

#[tokio::test]
async fn replacement_and_disabled_networks_do_not_silently_restore_the_stock_algorithm() {
    let mcp = setup();
    install(&mcp, by_machine);
    let read = |provider| {
        mcp.analyze_factory_clusters(request(json!({
            "project":1,"factory":2,"provider":provider,"limit":1
        })))
    };
    let result = payload(read(None).await.unwrap());
    assert_eq!(result["provider"], "mill");
    assert_eq!(result["zones"], 1);
    assert!(result["members"][0]["anchor"].is_null());
    assert_eq!(result["page"]["totals"]["members"], 3);
    assert!(read(Some("fafp-ns")).await.is_err());
    // This test deliberately reinstalls providers in the editor only.
    // The server's detached installation stays pinned to its original set.
    let mut disabled = mcp.host.state().runtime.lock().unwrap().games().clone();
    disabled
        .set_preference("factorio", "network", Preference::Disabled)
        .unwrap();
    mcp.host
        .state()
        .runtime
        .lock()
        .unwrap()
        .install_games(disabled)
        .unwrap();
    let err = read(Some("mill")).await.unwrap_err();
    assert!(err.message.contains("已禁用"), "{err:?}");
    install(&mcp, by_machine);
    let stale = request(json!({"project":1,"factory":2,"run_id":result["run_id"],"offset":1}));
    assert!(mcp.analyze_factory_clusters(stale).await.is_err());
    let old = request(json!({"project":1,"factory":2,"expected":result["edit_guard"]}));
    assert!(
        mcp.analyze_factory_clusters(old)
            .await
            .unwrap_err()
            .message
            .contains("已变化")
    );
}

#[tokio::test]
async fn flow_anchors_belong_to_the_solved_factory_even_at_zero_net_flow() {
    let mcp = setup();
    for (name, valid) in [
        ("gear", true),
        ("plate", true),
        ("die", true),
        ("spare", false),
    ] {
        let flow: metatorio_core::Resource = DualVar::item(IdWithQuality::from(name)).into();
        let anchor = FactoryClusterAnchor::Flow(flow.clone());
        install(&mcp, move |input| {
            // The plate has 180/s on both sides. The die cancels before settlement.
            if name == "plate" {
                assert_eq!(input.settlement.get(&flow).unwrap().solved, Some(0.));
            }
            if name == "die" {
                assert!(input.settlement.get(&flow).is_none());
            }
            let mut report = by_machine(input)?;
            report.zones[0].anchor = Some(anchor.clone());
            Ok(report)
        });
        let answer = mcp
            .analyze_factory_clusters(request(json!({"project":1,"factory":2})))
            .await;
        if valid {
            let result = payload(answer.unwrap());
            assert_eq!(
                result["members"][0]["anchor"]["flow"]["flow"]["Item"]["id"],
                name
            );
        } else {
            assert!(answer.unwrap_err().message.contains("网络分区"));
        }
    }
}

#[tokio::test]
async fn provider_cannot_publish_invalid_members_or_race_a_reinstallation() {
    let mcp = setup();
    let run = || mcp.analyze_factory_clusters(request(json!({"project":1,"factory":2})));
    for mode in 0..6 {
        install(&mcp, move |input| {
            let mut r = by_machine(input)?;
            let m = &mut r.zones[0].members[0];
            match mode {
                0 => m.mechanic = MechanicId(9), // real row in a sibling factory
                1 => m.machines = f64::NAN,
                2 => {
                    m.machines /= 2.;
                    m.share = 0.5;
                }
                3 => r.inter_zone_transport = f64::INFINITY,
                4 => r.zones[0].anchor = Some(FactoryClusterAnchor::Mechanic(MechanicId(9))),
                _ => {
                    r.zones[0].anchor = Some(FactoryClusterAnchor::Flow(DualVar::default().into()))
                }
            }
            Ok(r)
        });
        let err = run().await.unwrap_err();
        assert!(err.message.contains("网络分区"), "{err:?}");
    }
    let host = Arc::downgrade(&mcp.host);
    install(&mcp, move |input| {
        let host = host.upgrade().unwrap();
        // Callback runs off-lock. A new installation leaves all document IDs
        // and the revision untouched but must invalidate this pending result.
        host.state()
            .runtime
            .try_lock()
            .unwrap()
            .install_games(metatorio_runtime::factorio::bundled())
            .unwrap();
        by_machine(input)
    });
    assert!(run().await.unwrap_err().message.contains("已变化"));
}
