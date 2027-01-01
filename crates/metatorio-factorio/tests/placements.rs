//! Exercise optional consumers at the composition root. The Lua loader
//! and the network provider need no dependencies on each other.
#![cfg(all(feature = "lua", feature = "network", feature = "highs"))]

use metatorio_factorio::{install_core, install_network, install_processes};
use metatorio_factorio_catalog::processes::{DualVar, Location, Resource};
use metatorio_games::{Games, Source};
use metatorio_runtime::factorio::Project;
use std::path::Path;

#[test]
fn a_fixed_pump_still_relays_the_two_distinct_steam_inventories() -> Result<(), String> {
    let mut app = ecs_app::App::new().add(install_core).add(install_network);
    let extension = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/intakes");
    install_processes(&mut app, [extension.join("manifest.json")])?;
    let games = app.try_finish(Games::assemble)?;
    let opened = games.open(
        "factorio",
        Source {
            document: include_str!("../../../example/extensions/intakes/vapor.metatorio"),
            data: Some(include_bytes!(
                "../../../example/extensions/intakes/dump.json"
            )),
        },
        "{}",
    )?;
    let (_, offer) = opened.preview(Some("plan"), None, "{}")?;
    let accepted = offer
        .expect("the empty factory needs one pumping station")
        .next;
    let project = accepted.read::<Project>().unwrap();
    let frame = project
        .runtime()
        .factory_snapshot(project.id(), project.scope())
        .unwrap();
    let solution = frame.solve().unwrap();
    let graph =
        metatorio_factorio_network::extract_factory_graph(&frame.delivery(&solution)?, 45.)?;
    let stations: Vec<_> = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.data.mechanic_id().is_some())
        .collect();
    let [(station, _)] = stations.as_slice() else {
        panic!("expected one station")
    };
    let port = |site: &str, fluid: &str, temperature: i32| {
        let resource = Resource::new(
            Location::planet(site),
            DualVar::fluid(fluid.into(), [temperature.into(); 2]),
        );
        graph
            .edges
            .iter()
            .filter(|edge| *edge.material == resource)
            .map(|edge| {
                if edge.from == *station {
                    edge.rate
                } else {
                    assert_eq!(edge.to, *station);
                    -edge.rate
                }
            })
            .sum::<f64>()
    };
    for (site, fluid, t, expected) in [
        ("nauvis", "brine", 25, 30.),
        ("nauvis", "steam", 338, -1.),
        ("vulcanus", "steam", 338, 1.),
    ] {
        assert!(
            (port(site, fluid, t) - expected).abs() < 1e-8,
            "{site} {fluid} {t}"
        );
    }
    Ok(())
}
