#![cfg(feature = "highs")]

use ecs_app::App;
use metatorio_foundry::{
    Orientation, Project,
    game::{
        Document, contracts,
        pricing::{Allocation, OnDemand, Pricer},
    },
};
use metatorio_foundry_layout::{
    Blueprint, Grid, Site, from_solution, install, install_service, rows, verify,
};
use metatorio_games::{Games, Preference, Provider, Source};
use std::sync::Arc;

const ORDER: &str = include_str!("../../metatorio-foundry/fixtures/brass-oriented.json");
const YES: &str = r#"{"allow_approximate":true}"#;

fn project() -> Project {
    serde_json::from_str(ORDER).unwrap()
}

fn allocation(document: &Document) -> Allocation<'_> {
    let g = App::new()
        .add(metatorio_foundry::install)
        .try_finish(Games::assemble)
        .unwrap();
    document
        .allocate(
            g.select::<Pricer>(None).unwrap(),
            OnDemand {
                allow_approximate: true,
            },
        )
        .unwrap()
        .answer
}

fn near(got: f64, expected: f64) {
    assert!(
        (got - expected).abs() < 1e-9,
        "got {got}, expected {expected}"
    );
}

#[test]
fn optional_command_works_with_no_default_game_providers() {
    let source = Source {
        document: ORDER,
        data: None,
    };
    let base = App::new()
        .add(contracts)
        .try_finish(Games::assemble)
        .unwrap();
    let plain = base.open("foundry", source, "{}").unwrap();
    assert!(plain.run(Some("blueprint"), None, YES).is_err());
    assert_eq!(
        plain.run(None, None, YES).unwrap().result["answer"]["cost"],
        625.
    );
    let mut games = App::new()
        .add(install)
        .add(contracts)
        .try_finish(Games::assemble)
        .unwrap();
    let menu = games.descriptors();
    let service = menu[0]
        .capabilities
        .iter()
        .find(|s| s.id == "blueprint")
        .unwrap();
    let form = &service.input_schema.as_ref().unwrap()["properties"];
    assert_eq!(form["allow_approximate"]["default"], false);
    assert_eq!(form["require_installed_stress"]["default"], false);
    assert_eq!(form["max_width"]["minimum"], 1);
    let session = games.open("foundry", source, "{}").unwrap();
    let invoke = |input| session.run(Some("blueprint"), None, input);
    assert!(
        invoke("{}")
            .unwrap_err()
            .contains("approximation-not-authorized")
    );
    for bad in [
        r#"{"allow_approximate":true,"max_width":0}"#,
        r#"{"allow_approximate":true,"width":100}"#,
        r#"{"allow_approximate":true,"max_width":11,"max_width":12}"#,
        r#"{"allow_approximate":true,"max_height":3}"#,
        r#"{"allow_approximate":true,"max_width":100,"max_height":80}"#,
        r#"{"allow_approximate":true,"solver":"missing"}"#,
    ] {
        assert!(invoke(bad).is_err(), "{bad}");
    }
    let good = invoke(r#"{"allow_approximate":true,"max_width":100,"max_height":160,"require_installed_stress":true}"#).unwrap();
    assert_eq!(good.provider.as_deref(), Some("rows"));
    assert_eq!(good.result["model"]["fidelity"], "approximate");
    let answer = &good.result["answer"];
    assert_eq!(answer["installed_machines"], 625);
    assert_eq!(answer["space"]["width"], 100);
    assert_eq!(answer["space"]["height"], 140);
    assert_eq!(answer["space"]["machine_tiles"], "8250");
    assert_eq!(answer["space"]["reserved_tiles"], "5750");
    games
        .set_preference("foundry", "blueprint", Preference::Disabled)
        .unwrap();
    let after = games.open("foundry", source, "{}").unwrap();
    assert!(after.run(Some("blueprint"), Some("rows"), YES).is_err());
    assert!(after.run(None, None, YES).is_ok());
}

#[test]
fn a_replacement_submits_placements_only_and_cannot_certify_an_overlap() {
    let mut app = App::new().add(contracts).add(install_service);
    for (id, overlap) in [("columns", false), ("broken", true)] {
        app.provide::<Provider>(Provider::new::<Blueprint>(
            id,
            id,
            "test",
            Arc::new(move |mixers, _| {
                let mut x = 0;
                Ok(mixers
                    .iter()
                    .map(|m| {
                        let grid = Grid {
                            machine: m.machine.into(),
                            origin: [x, 0],
                            columns: 1,
                            rows: m.count,
                        };
                        if !overlap {
                            x += m.cell[0];
                        }
                        grid
                    })
                    .collect())
            }),
        ));
    }
    let games = app.try_finish(Games::assemble).unwrap();
    let session = games
        .open(
            "foundry",
            Source {
                document: ORDER,
                data: None,
            },
            "{}",
        )
        .unwrap();
    let run = |p| session.run(Some("blueprint"), Some(p), YES);
    assert!(run("rows").is_err());
    assert!(run("broken").unwrap_err().contains("重叠"));
    let valid = run("columns").unwrap();
    let answer = &valid.result["answer"];
    assert_eq!(answer["space"]["width"], 9);
    assert_eq!(answer["space"]["height"], 2500);
    assert_eq!(answer["installed_tools"], 625);
}

#[test]
fn continuous_optimum_and_integer_connected_load_can_disagree() {
    let mut p = project();
    p.target_per_second = 100.1;
    let d = Document::try_from(p).unwrap();
    let a = allocation(&d);
    let solution = a.solution();
    let l = from_solution(&solution, Site::default(), &rows).unwrap();
    assert!(l.column_generation);
    // Output requires a+2b+3c=750.75. Available stress gives 2b+7c<=249.25.
    // Minimizing a+b+c maximizes b+2c, hence c=0, b=124.625, a=501.5.
    assert_eq!(l.mixers.len(), 2);
    near(l.mixers[0].equivalents, 501.5);
    near(l.mixers[1].equivalents, 124.625);
    near(l.continuous_cost, 626.125);
    assert_eq!(l.installed_tools, 502 + 125);
    near(l.mixers[0].utilization, 501.5 / 502.);
    near(l.boundary.delivered_per_second, 100.1);
    let n = l.networks.iter().find(|n| n.network == "mill").unwrap();
    near(n.used, 1000.);
    near(n.installed, 1002.);
    near(n.overload, 2.);
    assert!(l.notes.iter().any(|note| note.contains("超出")));
    let strict = Site {
        require_installed_stress: true,
        ..Site::default()
    };
    // 503 + 124 * 2 = 751 nominal speed at 999 stress is another feasible mix.
    // This check must reject only the submitted layout, not the whole order.
    let error = verify(&solution, strict, l.grids).unwrap_err();
    assert!(error.contains("1002") && error.contains("本次取整"));
}

#[test]
fn two_ingredients_plus_fuel_share_one_purchase_but_not_one_port() {
    let mut p = project();
    p.selected_machine = Some("mixer@1".into());
    p.target_per_second = 2.;
    for s in &mut p.recipe.inputs {
        s.item = p.fuel.item.clone();
    }
    let f = &mut p.machines[0].footprint;
    f.orientation = Some(Orientation::MirrorEast);
    f.north_inputs.push(2);
    let d = Document::try_from(p).unwrap();
    let a = allocation(&d);
    let solution = a.solution();
    let site = Site {
        max_height: Some(10),
        ..Site::default()
    };
    let l = from_solution(&solution, site, &rows).unwrap();
    assert_eq!(l.installed_tools, 15);
    assert_eq!([l.space.width, l.space.height], [40, 10]);
    let m = &l.mixers[0];
    assert_eq!(m.size, [3, 5]);
    assert_eq!(m.cell, [5, 5]);
    assert_eq!(m.offset, [1, 0]);
    assert_eq!(m.ports[0].port.tile, [2, 4]);
    assert_eq!(m.ports[0].port.exterior, [3, 4]);
    assert_eq!(m.ports[1].port.tile, [2, 0]);
    assert!(m.ports[2].port.item.is_none());
    near(m.ports[2].per_second, 0.);
    assert_eq!(m.ports[4].port.exterior, [-1, 2]);
    for port in &m.ports[3..] {
        near(port.per_second, 2. / (15. * 3.));
    }
    near(l.boundary.delivered_per_second, 2.);
    assert_eq!(l.boundary.imports.len(), 1);
    let e = &l.boundary.imports[0];
    near(e.ingredient_per_second, 2.);
    near(e.fuel_per_second, 300. / 1600.);
    near(e.purchased_per_second, 2.1875);
}

#[test]
fn compact_verification_checks_access_strips_counts_ids_and_extreme_coordinates() {
    let mut p = project();
    p.selected_machine = Some("mixer@1".into());
    p.target_per_second = 2.;
    p.machines[0].footprint.orientation = None;
    let d = Document::try_from(p).unwrap();
    let a = allocation(&d);
    let solution = a.solution();
    let test = |grids| verify(&solution, Site::default(), grids);
    let row = |origin, columns| Grid {
        machine: "mixer@1".into(),
        origin,
        columns,
        rows: 1,
    };
    let valid = test(vec![row([0, 0], 10), row([0, 5], 5)]).unwrap();
    assert!(valid.mixers[0].implicit_north);
    assert_eq!(valid.mixers[0].ports[0].port.exterior, [0, -1]);
    // The bodies don't touch. Only the exterior strips share y = 4.
    let overlap = test(vec![row([0, 0], 10), row([0, 4], 5)]).unwrap_err();
    assert!(overlap.contains("重叠"));
    for bad in [
        vec![],
        vec![row([0, 0], 14)],
        vec![row([0, 0], 16)],
        vec![row([0, 0], 15), row([0, 5], 0)],
        vec![row([u64::MAX - 5, 0], 15)],
        vec![Grid {
            rows: u64::MAX,
            ..row([0, 0], 2)
        }],
        vec![Grid {
            machine: "ghost".into(),
            ..row([0, 0], 15)
        }],
    ] {
        assert!(test(bad).is_err());
    }
}

#[test]
fn hundreds_of_millions_of_machines_stay_compact() {
    let mut p = project();
    p.selected_machine = Some("mixer@1".into());
    p.target_per_second = 100_000_000.;
    p.networks[0].capacity = 1_000_000_000.;
    let d = Document::try_from(p).unwrap();
    let a = allocation(&d);
    let l = from_solution(&a.solution(), Site::default(), &rows).unwrap();
    assert_eq!(l.installed_machines, 750_000_000);
    assert_eq!(l.space.machine_tiles, 11_250_000_000);
    assert!(l.grids.len() <= 2);
    assert_eq!(
        l.grids.iter().map(|g| g.columns * g.rows).sum::<u64>(),
        750_000_000
    );
    assert!(serde_json::to_vec(&l).unwrap().len() < 8192);
}
