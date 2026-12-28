#[path = "../../examples/workshop/review.rs"]
mod review;

use super::{App, Games, LOADER_ID, ORDER, Preference};
use metatorio_games::Source;
use std::path::{Path, PathBuf};

fn registry(paths: impl IntoIterator<Item = PathBuf>) -> Result<Games, String> {
    review::install(App::new().add(metatorio_foundry::install), paths)?.try_finish(Games::assemble)
}

fn manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/workshop/headroom.json")
}

const INPUT: &str = r#"{"allow_approximate":true}"#;

#[test]
fn review_reads_the_same_authorized_loads_and_keeps_the_initial_order_intact() {
    let mut games = registry([manifest()]).unwrap();
    let source = Source {
        document: ORDER,
        data: None,
    };
    let session = games.open(LOADER_ID, source, "{}").unwrap();
    assert!(session.run(Some("review"), None, INPUT).is_err());
    assert!(
        session
            .run(Some("review"), Some("headroom"), "{}")
            .unwrap_err()
            .contains("approximation-not-authorized")
    );
    assert!(
        session
            .run(
                Some("review"),
                Some("headroom"),
                r#"{"allow_approximate":true,"solver":"unknown-backend"}"#,
            )
            .unwrap_err()
            .contains("unknown-backend")
    );
    assert!(
        session
            .run(
                Some("review"),
                Some("headroom"),
                r#"{"allow_approximate":true,"script":"external.lua"}"#
            )
            .is_err()
    );

    let basic = session.run(None, None, INPUT).unwrap().result;
    let reply = session
        .run(Some("review"), Some("headroom"), INPUT)
        .unwrap();
    assert_eq!(reply.provider.as_deref(), Some("headroom"));
    let solution = &reply.result["solution"];
    assert_eq!(solution["model"], basic["model"]);
    assert_eq!(solution["answer"]["solver"], basic["answer"]["solver"]);
    assert!((solution["answer"]["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
    let findings = &reply.result["review"];
    let margin = findings["facts"][0][1].as_f64().unwrap();
    let mill = &solution["answer"]["stress"][0];
    assert_eq!(mill["network"]["id"], "mill");
    assert!((margin - (900. - mill["used"].as_f64().unwrap())).abs() < 1e-8);
    assert!((margin + 100.).abs() < 1e-5);
    assert_eq!(findings["facts"][0][2], "SU");
    assert!(findings["notes"][0].as_str().unwrap().contains("mill"));

    games
        .set_preference(LOADER_ID, "review", Preference::Provider("headroom".into()))
        .unwrap();
    let hand_pick = ORDER.replace(
        r#""selected_machine": null"#,
        r#""selected_machine": "mixer@1""#,
    );
    let manual = games
        .open(
            LOADER_ID,
            Source {
                document: &hand_pick,
                data: None,
            },
            "{}",
        )
        .unwrap();
    let check = manual.run(Some("review"), None, INPUT).unwrap();
    assert!((check.result["review"]["facts"][0][1].as_f64().unwrap() - 150.).abs() < 1e-5);
    assert!(
        check.result["review"]["notes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        session
            .run(Some("review"), Some("headroom"), INPUT)
            .unwrap()
            .result["review"],
        *findings
    );
    games
        .set_preference(LOADER_ID, "review", Preference::Disabled)
        .unwrap();
    let disabled = games.open(LOADER_ID, source, "{}").unwrap();
    assert!(
        disabled
            .run(Some("review"), Some("headroom"), INPUT)
            .is_err()
    );
    assert!(disabled.run(None, None, INPUT).is_ok());
}

#[test]
fn no_script_is_implicit_and_duplicate_provider_ids_are_not_silently_replaced() {
    assert!(registry([PathBuf::from("headroom.json")]).is_err());
    assert!(registry([manifest(), manifest()]).is_err());
    let games = registry([]).unwrap();
    let order = games
        .open(
            LOADER_ID,
            Source {
                document: ORDER,
                data: None,
            },
            "{}",
        )
        .unwrap();
    assert!(order.run(Some("review"), Some("headroom"), INPUT).is_err());
    assert!(order.run(None, None, INPUT).is_ok());
}
