//! A community editor needs only the Factorio reader and the game SDK.
use ecs_app::App;
use metatorio_factorio_insights::review::{self, IncludeDisabled, Review, ReviewNote, Status};
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_project::{
    AppMessage, MechanicListAction, ScopeAction, state::RowAnnotation,
};
use metatorio_games::{Editable, Games, Preference, Provider, Session, Writable};
use metatorio_runtime::factorio::{self, Project};
use serde_json::{Value, json};
use std::sync::Arc;

#[path = "../../../tests/support/purchases.rs"]
mod purchases;
const LOCAL: &str = r#"{"project":1,"scope":2}"#;
const ORBIT: &str = r#"{"project":1,"scope":5}"#;
const F: &str = "project/1/factory/2/row/3";
const OFF: &str = "project/1/factory/2/row/4";
const U: &str = "project/1/factory/5/row/6";
const U2: &str = "project/1/factory/5/row/7";
const OTHER: &str = "project/8/factory/9/row/10";

fn fixture() -> Value {
    json!({"schema_version":2, "projects":[
        {"id":1, "factories":[{"id":2, "mechanics":[
            {"id":3,"mechanic":{"type":"generator","temperature":165}},
            {"id":4,"enabled":false,"mechanic":{"type":"generator","temperature":500}}
        ]}], "universes":[{"id":5, "mechanics":[
            {"id":6,"mechanic":{"type":"rocket-export","location":{"kind":"planet","name":"nauvis"}}},
            {"id":7,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"nauvis"}}}
        ]}]},
        {"id":8,"factories":[{"id":9,"mechanics":[{"id":10,"mechanic":{"type":"solar"}}]}]}
    ]})
}

fn games() -> Games {
    App::new()
        .add(factorio::install_game)
        .add(review::install)
        .try_finish(Games::assemble)
        .unwrap()
}

fn open(games: &Games, document: &str, selection: &str) -> Session {
    games
        .open(
            metatorio_factorio_catalog::ID,
            purchases::input(document),
            selection,
        )
        .unwrap()
}

fn native(session: &Session) -> &Project {
    session.read::<Project>().unwrap()
}

fn properties(session: &Session) -> Value {
    let mut form = session.run(Some("review"), None, "{}").unwrap().result;
    assert_eq!(form["type"], "object");
    assert_eq!(form["additionalProperties"], false);
    form["properties"].take()
}

fn edit(session: &Session, change: Value) -> Session {
    session
        .edited("review", None, &change.to_string())
        .unwrap()
        .unwrap()
}

fn first(session: &Session) -> Option<RowAnnotation<ReviewNote>> {
    let p = native(session);
    let view = p.runtime().state().read_snapshot();
    let owner = view
        .scope(p.id(), p.scope())
        .unwrap()
        .row_entity(0)
        .unwrap();
    view.row_annotation(owner).unwrap()
}

#[test]
fn a_note_and_one_link_survive_an_unaware_writer_in_both_directions() {
    let games = games();
    let plain = App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    for (selection, owner, target) in [(LOCAL, F, U), (ORBIT, U, F)] {
        let source = open(&games, &fixture().to_string(), selection);
        let fields = properties(&source);
        let rows = fields["row"]["oneOf"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["const"], owner);
        let links = fields["related"]["oneOf"].as_array().unwrap();
        assert_eq!(links.len(), 5); // one list, four rows plus explicit unlink
        assert!(links.iter().any(|r| r["const"] == target));
        assert!(!links.iter().any(|r| r["const"] == OTHER));
        let pending = edit(
            &source,
            json!({"row":owner,"status":"pending","note":" A\nB ","related":target}),
        );
        assert!(first(&source).is_none());
        assert_eq!(first(&pending).unwrap().value.status, Status::Pending);
        let checked = edit(&pending, json!({"row":owner,"status":"reviewed"}));
        let repeat = json!({"row":owner, "status":"reviewed","related":target});
        assert!(
            checked
                .edited("review", Some("standard"), &repeat.to_string())
                .unwrap()
                .is_none()
        );
        assert!(checked.edited("review", None, "{}").unwrap().is_none());
        assert_eq!(native(&checked).context_id(), native(&source).context_id());
        assert!(first(&source).is_none());
        let local = edit(&checked, json!({"include-disabled":"include"}));
        let saved = local.save().unwrap();
        let absent = open(&plain, &saved.document, &saved.selection);
        assert!(absent.run(Some("review"), None, "{}").is_err());
        let copy = absent.save().unwrap();
        let file: Value = serde_json::from_str(&copy.document).unwrap();
        assert_eq!(
            file,
            serde_json::from_str::<Value>(&saved.document).unwrap()
        );
        // The unaware writer must carry both the review and the migrated
        // selections. Additional requirements depend on the actual rows.
        let requires = file["schema_version"]["requires"].as_array().unwrap();
        for capability in [
            "extension-records",
            "ordered-scopes",
            "unified-factories",
            "parameterized-processes",
        ] {
            assert!(requires.iter().any(|key| key == capability));
        }
        assert_eq!(
            file["projects"][0]["row_annotations"][0]["key"],
            "review.status@1"
        );
        let again = open(&games, &copy.document, &copy.selection);
        let now = properties(&again);
        assert_eq!(now["include-disabled"]["default"], "include");
        let title = now["row"]["oneOf"][0]["title"].as_str().unwrap();
        assert!(title.contains("已复核") && title.contains(target));
        let note = first(&again).unwrap();
        assert_eq!(note.value.note, " A\nB ");
        assert_eq!(note.value.status, Status::Reviewed);
        let p = native(&again);
        let project = p.runtime().state().read_project(p.id()).unwrap();
        let (_, peer) = project.scopes().find(|(s, _)| *s != p.scope()).unwrap();
        assert_eq!(note.links, [Some(peer.row_entity(0).unwrap())]);
        let unlinked = edit(
            &again,
            json!({"row":owner,"status":"pending","related":"","note":""}),
        );
        let note = first(&unlinked).unwrap();
        assert!(note.links.is_empty() && note.value.note.is_empty());
        let cleared = edit(&unlinked, json!({"row":owner,"status":"clear"}));
        assert!(first(&cleared).is_none());
    }
}

#[test]
fn the_form_uses_repaired_addresses_not_rounded_or_original_numbers() {
    let games = games();
    let mut file = fixture();
    let rows = &mut file["projects"][0]["factories"][0]["mechanics"];
    rows[0]["id"] = json!(9_007_199_254_740_993u64);
    rows[1]["id"] = json!(9_007_199_254_740_991u64);
    let source = open(&games, &file.to_string(), LOCAL);
    let fields = properties(&source);
    let choices = &fields["row"]["oneOf"];
    let key = choices[0]["const"].as_str().unwrap();
    assert_eq!(
        choices[1]["const"],
        "project/1/factory/2/row/9007199254740991"
    );
    for other in ["9007199254740993", "9007199254740992"] {
        let stale = format!("project/1/factory/2/row/{other}");
        assert_ne!(key, stale);
        let bad = json!({"row":stale,"status":"pending"});
        assert!(source.edited("review", None, &bad.to_string()).is_err());
    }
    let marked = edit(
        &source,
        json!({"row":key,"status":"pending","related":choices[1]["const"]}),
    );
    let file = marked.save().unwrap();
    let again = open(&games, &file.document, &file.selection);
    let p = native(&again);
    let scope = p.runtime().state().read_scope(p.id(), p.scope()).unwrap();
    assert_eq!(first(&again).unwrap().links, [scope.row_entity(1)]);
}

#[test]
fn a_removed_link_stays_broken_until_the_author_reassigns_it() {
    let games = games();
    let source = open(&games, &fixture().to_string(), LOCAL);
    let marked = edit(&source, json!({"row":F,"status":"pending","related":U}));
    let orbit = open(&games, &marked.save().unwrap().document, ORBIT);
    let p = native(&orbit);
    // Another editor really deletes the referenced entity. Its neighbour
    // shifts into position zero and must not silently become the target.
    let removed = p
        .propose(|draft| {
            let action = MechanicListAction::Remove {
                mechanic: MechanicId(6),
            };
            draft
                .dispatch(AppMessage::edit(
                    p.id(),
                    p.scope(),
                    ScopeAction::MechanicList(action),
                ))
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .unwrap()
        .unwrap();
    let broken = open(&games, &removed.save().unwrap(), LOCAL);
    assert!(
        properties(&broken)["row"]["oneOf"][0]["title"]
            .as_str()
            .unwrap()
            .contains("关联已断开")
    );
    let checked = edit(&broken, json!({"row":F,"status":"reviewed"}));
    assert_eq!(first(&checked).unwrap().links, [None]);
    let repaired = edit(&checked, json!({"row":F,"status":"reviewed","related":U2}));
    assert!(
        properties(&repaired)["row"]["oneOf"][0]["title"]
            .as_str()
            .unwrap()
            .contains(U2)
    );
}

#[test]
fn visibility_is_per_scope_and_cannot_be_escalated_in_a_row_edit() {
    let games = games();
    let mut file = fixture();
    file["schema_version"] = json!({"game":"factorio","requires":["extension-records"]});
    file["projects"][0]["inspection_settings"] = json!({"review.include-disabled@1":"false"});
    let source = open(&games, &file.to_string(), LOCAL);
    let fields = properties(&source);
    assert_eq!(fields["include-disabled"]["default"], "inherit");
    assert_eq!(fields["row"]["oneOf"].as_array().unwrap().len(), 1);
    let hidden = json!({"row":OFF,"status":"pending"});
    assert!(source.edited("review", None, &hidden.to_string()).is_err());
    let both = json!({"include-disabled":"include","row":OFF,"status":"pending"});
    assert!(source.edited("review", None, &both.to_string()).is_err());
    let visible = edit(&source, json!({"include-disabled":"include"}));
    let with_note = edit(&visible, hidden);
    let inherited = edit(&with_note, json!({"include-disabled":"inherit"}));
    assert_eq!(properties(&inherited), fields);
    let again = edit(&inherited, json!({"include-disabled":"include"}));
    assert!(
        properties(&again)["row"]["oneOf"][1]["title"]
            .as_str()
            .unwrap()
            .contains("待复核")
    );
    let u = open(&games, &again.save().unwrap().document, ORBIT);
    let p = native(&u);
    let scope = p.runtime().state().read_scope(p.id(), p.scope()).unwrap();
    assert!(!*scope.setting::<IncludeDisabled>().unwrap());
    assert!(
        scope
            .inspection_settings()
            .get::<IncludeDisabled>()
            .is_none()
    );
    // Links use the target's own effective setting, not the owner's.
    let u = edit(&u, json!({"row":U,"status":"pending","related":OFF}));
    let f = open(&games, &u.save().unwrap().document, LOCAL);
    let f = edit(&f, json!({"include-disabled":"exclude"}));
    let u = open(&games, &f.save().unwrap().document, ORBIT);
    let fields = properties(&u);
    assert!(
        fields["row"]["oneOf"][0]["title"]
            .as_str()
            .unwrap()
            .contains("关联行已隐藏")
    );
    assert!(
        u.edited(
            "review",
            None,
            &json!({"row":U,"status":"reviewed","related":OFF}).to_string()
        )
        .is_err()
    );
}

#[test]
fn the_selected_provider_controls_direct_writes_as_well_as_choices() {
    let mut app = App::new().add(factorio::install_game).add(review::install);
    app.provide::<Provider>(Provider::new::<Review>(
        "cargo",
        "货运",
        "只复核运输",
        Arc::new(|r| r.content.peer.is_some().then(|| "货运".into())),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference("factorio", "review", Preference::Provider("cargo".into()))
        .unwrap();
    let source = open(&games, &fixture().to_string(), LOCAL);
    assert!(properties(&source).get("row").is_none());
    let change = json!({"row":F,"status":"pending"}).to_string();
    assert!(source.edited("review", None, &change).is_err());
    let orbit = open(&games, &fixture().to_string(), ORBIT);
    assert!(
        orbit
            .edited(
                "review",
                None,
                &json!({"row":U,"status":"pending","related":F}).to_string()
            )
            .is_err()
    );
    games
        .set_preference("factorio", "review", Preference::Disabled)
        .unwrap();
    let marked = source
        .edited("review", Some("standard"), &change)
        .unwrap()
        .unwrap();
    let saved = marked.save().unwrap();
    let blocked = open(&games, &saved.document, &saved.selection);
    assert!(blocked.run(Some("review"), None, "{}").is_err());
    assert!(blocked.edited("review", Some("standard"), &change).is_err());
    assert_eq!(first(&blocked).unwrap().value.status, Status::Pending);
}

#[test]
fn no_partial_or_ambiguous_change_can_erase_a_saved_note() {
    let games = games();
    let source = open(&games, &fixture().to_string(), LOCAL);
    let source = edit(
        &source,
        json!({"row":F,"status":"pending","note":"A","related":U}),
    );
    let saved = source.save().unwrap();
    for invalid in [
        json!({"row":F,"status":"ready"}),
        json!({"row":F,"status":"reviewed","n0te":"B"}),
        json!({"row":F,"status":"clear","note":""}),
        json!({"row":F,"status":"clear","related":""}),
        json!({"row":F,"status":"reviewed","related":null}),
        json!({"row":F,"status":"reviewed","related":F}),
        json!({"row":F,"status":"reviewed","related":OTHER}),
        json!({"row":U,"status":"reviewed"}),
        json!({"row":"project/1/universe/2/row/3","status":"pending"}),
        json!({"row":"project/1/factory/2/row/03","status":"pending"}),
        json!({"row":F,"status":"pending","related":"project/1/factory/+5/row/6"}),
        json!({"row":3,"status":"clear"}),
        json!({"row":F,"note":"B"}),
    ] {
        assert!(
            source.edited("review", None, &invalid.to_string()).is_err(),
            "{invalid}"
        );
    }
    let duplicate = format!(r#"{{"row":"{F}","status":"pending","status":"clear"}}"#);
    assert!(source.edited("review", None, &duplicate).is_err());
    assert_eq!(source.save().unwrap().document, saved.document);
    let mut file: Value = serde_json::from_str(&saved.document).unwrap();
    // The runtime supports arbitrary annotation arity. This schema only
    // supports one link and must not silently truncate an incompatible note.
    file["projects"][0]["row_annotations"][0]["links"]
        .as_array_mut()
        .unwrap()
        .push(Value::Null);
    let bad = open(&games, &file.to_string(), LOCAL);
    assert!(bad.run(Some("review"), None, "{}").is_err());
    assert!(
        bad.edited(
            "review",
            None,
            &json!({"row":F,"status":"clear"}).to_string()
        )
        .is_err()
    );
}
