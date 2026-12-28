//! External hosts opt into the combined command separately from pricing.
use super::*;
use metatorio_foundry::{
    Orientation,
    game::{
        candidates::{Candidates, Selection},
        dispatch::Dispatch,
        pricing::Pricer,
    },
};
use metatorio_games::Source;

const CONSENT: &str = r#"{"allow_approximate":true}"#;

#[test]
fn equal_cost_mirrored_mixers_keep_the_exact_selected_layout_and_allocation() {
    let mut p: Project = serde_json::from_str(ORDER).unwrap();
    let mut other = p.machines[1].clone();
    other.id = "twin".into();
    other.footprint.orientation = Some(Orientation::MirrorWest);
    p.machines.push(other);
    let raw = serde_json::to_string(&p).unwrap();
    let source = Source {
        document: &raw,
        data: None,
    };

    let mut app = App::new()
        .add(game::install)
        .add(community::install)
        .add(game::dispatch::install);
    let calls = Arc::new(AtomicUsize::new(0));
    for (policy, prefer) in [("original", "mixer@2"), ("mirrored", "twin")] {
        let counter = calls.clone();
        app.provide::<Provider>(Provider::new::<Candidates>(
            policy,
            policy,
            "Keep the specified representative of a tie",
            Arc::new(move |mixers| {
                counter.fetch_add(1, Ordering::Relaxed);
                let i = mixers
                    .iter()
                    .position(|m| m.machine().id == prefer)
                    .unwrap();
                Ok(Selection::Representatives(
                    mixers
                        .iter()
                        .enumerate()
                        .map(|(j, m)| if mixers[i].can_replace(m) { i } else { j })
                        .collect(),
                ))
            }),
        ));
    }
    let mut host = app.try_finish(Games::assemble).unwrap();
    host.set_preference(LOADER_ID, Pricer::ID, Preference::Provider("best".into()))
        .unwrap();
    let mut open = |policy: &str| {
        host.set_preference(
            LOADER_ID,
            Candidates::ID,
            Preference::Provider(policy.into()),
        )
        .unwrap();
        host.open(LOADER_ID, source, "{}").unwrap()
    };
    let original = open("original");
    let mirrored = open("mirrored");
    let edited = original
        .edited(
            game::Parameters::ID,
            None,
            r#"{"orientation/mixer@2":"mirror-east"}"#,
        )
        .unwrap()
        .unwrap();
    assert!(
        original
            .run(Some(Dispatch::ID), None, "{}")
            .unwrap_err()
            .contains("approximation-not-authorized")
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    // Each choice has the same 625 optimum. A separate full solve on
    // the unedited file cannot produce the right assembly for both.
    for (session, chosen, orientation) in [
        (original, "mixer@2", "east"),
        (mirrored, "twin", "mirror-west"),
        (edited, "mixer@2", "mirror-east"),
    ] {
        let reply = session.run(Some(Dispatch::ID), None, CONSENT).unwrap();
        assert_eq!(calls.swap(0, Ordering::Relaxed), 1);
        let answer = &reply.result["answer"];
        assert_eq!(answer["pricer"], "best");
        assert_eq!(answer["exporter"], EQUIPMENT);
        assert!((answer["cost"].as_f64().unwrap() - 625.).abs() < 1e-6);
        let loads = &answer["loads"];
        assert_eq!(loads.as_object().unwrap().len(), 2);
        assert!((loads["mixer@1"].as_f64().unwrap() - 500.).abs() < 1e-6);
        assert!((loads[chosen].as_f64().unwrap() - 125.).abs() < 1e-6);
        let export = &answer["export"];
        assert_eq!(export["status"], "ready");
        let manifest: Value = serde_json::from_str(export["json"].as_str().unwrap()).unwrap();
        assert_eq!(manifest["column_generation"], true);
        assert_eq!(manifest["cost"], answer["cost"]);
        let machines = manifest["equipment"].as_array().unwrap();
        assert_eq!(machines.len(), 2);
        for entry in machines {
            let id = entry["machine"]["id"].as_str().unwrap();
            assert_eq!(entry["equivalents"], loads[id]);
        }
        let selected = machines
            .iter()
            .find(|m| m["machine"]["id"] == chosen)
            .unwrap();
        assert_eq!(selected["layout"]["orientation"], orientation);
    }
}

#[test]
fn an_unsupported_attachment_keeps_the_solve_but_missing_dependencies_block_dispatch() {
    assert!(games().select::<Dispatch>(None).is_err());
    let mut app = App::new().add(game::install).add(game::dispatch::install);
    app.provide::<Provider>(Provider::new::<Export>(
        "whole",
        "Whole devices",
        "Refuse a continuous estimate",
        Arc::new(|_| NativeExport::Unavailable {
            reason: "requires integer equipment".into(),
        }),
    ));
    let mut host = app.try_finish(Games::assemble).unwrap();
    host.set_preference(LOADER_ID, Export::ID, Preference::Provider("whole".into()))
        .unwrap();
    let run = |host: &Games| {
        host.open(
            LOADER_ID,
            Source {
                document: ORDER,
                data: None,
            },
            "{}",
        )
        .unwrap()
        .run(Some(Dispatch::ID), None, CONSENT)
    };
    let reply = run(&host).unwrap();
    let answer = &reply.result["answer"];
    assert_eq!(answer["exporter"], "whole");
    assert_eq!(answer["export"]["status"], "unavailable");
    assert_eq!(answer["export"]["reason"], "requires integer equipment");
    assert!((answer["cost"].as_f64().unwrap() - 625.).abs() < 1e-6);
    for dependency in [Candidates::ID, Pricer::ID, Export::ID] {
        let mut changed = host.clone();
        changed
            .set_preference(LOADER_ID, dependency, Preference::Disabled)
            .unwrap();
        let error = run(&changed).unwrap_err();
        assert!(
            error.contains(dependency) && error.contains("已禁用"),
            "{error}"
        );
    }
}
