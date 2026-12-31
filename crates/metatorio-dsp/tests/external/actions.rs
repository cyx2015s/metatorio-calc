//! A third-party editor reserves working equipment for the jet used by this
//! result. No built-in DSP editor, selection key or copy format is involved.
use super::*;
use metatorio_dsp::{
    Document, GAME,
    order::{Draft, RecordedLine},
    report::plan_editor,
};
use metatorio_games::{Capability, Editor, Preference, Selected, Service};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

const AUTO: &str = r#"{"automatic":true,"method":"full"}"#;

struct Reserve;
impl Capability for Reserve {
    const GAME: &'static str = GAME;
    const ID: &'static str = "reserve";
    type Provider = f64; // capacity allowance over measured utilization
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Reservation {
    configured: Vec<RecordedLine>,
    line: RecordedLine,
    measured: f64,
}

impl Editor for Reserve {
    type Document = Document;
    type Change = Reservation;

    fn edit(
        doc: &Document,
        draft: &mut Draft,
        policy: Selected<'_, Self>,
        r: Reservation,
    ) -> Result<(), String> {
        doc.verify_configured(&r.configured)?;
        if r.line.kind != "jet" {
            return Err("only jets can be reserved".into());
        }
        draft.append_recorded(RecordedLine {
            max_machines: Some(r.measured * policy.provider),
            ..r.line
        });
        Ok(())
    }
}

fn service(calls: Arc<AtomicUsize>) -> Service {
    plan_editor::<Reserve>(
        "Reserve",
        "Reserve one more jet",
        move |doc, plan, editor| {
            calls.fetch_add(1, Relaxed);
            if *editor.provider <= 0. {
                return Err("invalid allowance".into());
            }
            let extra = plan
                .lines
                .iter()
                .find(|r| !r.candidate.configured && r.candidate.line.kind == "jet");
            Ok(extra.map(|r| {
                (
                    editor.label().into(),
                    Reservation {
                        configured: doc.configured_lines(),
                        line: r.candidate.line.clone(),
                        measured: r.machines,
                    },
                )
            }))
        },
    )
}

fn policy(id: &str, factor: f64) -> Provider {
    Provider::new::<Reserve>(id, id, "Reserve machines", Arc::new(factor))
}

pub(super) fn install(app: &mut App) {
    app.provide::<Service>(service(Arc::default()));
    app.provide::<Provider>(policy("measured", 1.).preferred());
}

#[tokio::test]
async fn host_adopts_a_large_replay_without_resending_or_replanning_it() -> Result<(), String> {
    use metatorio_workspace::{
        Companion, DocumentHost, GameDocumentEdit, edit_game_document, open_game_document,
        query_game_document, save_game_document,
    };

    let jet = Jet::default();
    let generations = jet.generations.clone();
    let app = application(jet).add(install);
    #[cfg(feature = "editors")]
    let app = app
        .add(metatorio_dsp::tools::adopt::install)
        .add(metatorio_dsp::tools::worksheet::install);
    let registry = app.try_finish(Games::assemble).unwrap();

    // Idle configurations must survive adoption, including their physical
    // replay. The optimal plan still needs just one new device type.
    let mut order = project();
    let lines = order["lines"].as_array_mut().unwrap();
    for seconds in 1..=512 {
        lines.push(
            json!({"kind":"jet","choice":{"device":3,"setup_seconds":seconds},"max_machines":0}),
        );
    }
    let source = open(&registry, order.clone())?;
    let offers = source.query(None, None, AUTO)?.view.unwrap().edits;
    assert_eq!(offers.len(), 1 + usize::from(cfg!(feature = "editors")));
    assert!(offers.iter().all(|o| o.input.len() > 128 * 1024));
    let reserve = offers.iter().find(|o| o.capability == Reserve::ID).unwrap();
    let replay = saved_order(&apply_offer(&source, reserve));

    let host = DocumentHost::new(registry);
    let load = |document, selection| {
        open_game_document(
            host.panel(),
            "open".into(),
            GAME.into(),
            document,
            selection,
            |_| {
                Ok(Some(Companion {
                    name: "jet.json".into(),
                    bytes: catalog(),
                }))
            },
        )
    };
    let ticket = load(order.to_string(), "{}".into()).await?.unwrap();
    let query = query_game_document(
        &host,
        "solve".into(),
        ticket.session.clone(),
        None,
        None,
        AUTO.into(),
    )
    .await?;
    assert!(serde_json::to_vec(&query).unwrap().len() < reserve.input.len());
    assert!(query.view.unwrap().edits.is_empty());
    assert_eq!(query.actions.len(), offers.len());
    let action = query
        .actions
        .into_iter()
        .find(|a| a.capability == Reserve::ID)
        .unwrap();
    assert_eq!(action.provider, reserve.provider);
    let next = edit_game_document(
        &host,
        "use".into(),
        ticket.session,
        GameDocumentEdit::Adopt { id: action.id },
    )
    .await?;
    assert!(next.modified && next.can_undo);
    let saved = save_game_document(&host, "save".into(), next.session).await?;
    let reopened = games().open(
        GAME,
        Source {
            document: &saved.document,
            data: Some(&catalog()),
        },
        &saved.selection,
    )?;
    let actual = saved_order(&reopened);
    assert_eq!(actual, replay);
    let prior = saved_order(&source);
    let configured = prior["lines"].as_array().unwrap();
    let lines = actual["lines"].as_array().unwrap();
    assert_eq!(lines.len(), configured.len() + 1);
    assert_eq!(&lines[..configured.len()], configured);
    let added = lines.last().unwrap();
    assert_eq!(added["choice"]["device"], 4);
    assert_eq!(added["max_machines"], 2.);
    assert_eq!(reopened.run(None, None, "{}")?.result["objective"], 10.5);

    #[cfg(feature = "editors")]
    {
        use metatorio_games::worksheet::RowEdit;
        let ticket = load(saved.document, saved.selection).await?.unwrap();
        let sheet = async |session: String| {
            let query = query_game_document(
                &host,
                "read".into(),
                session,
                Some("worksheet".into()),
                None,
                "{}".into(),
            )
            .await?;
            Ok::<_, String>(query.worksheet.unwrap())
        };
        fn rows<'a>(
            sheet: &'a metatorio_games::worksheet::Worksheet,
            group: &str,
        ) -> &'a [metatorio_games::worksheet::SheetRow] {
            &sheet.groups.iter().find(|g| g.id == group).unwrap().rows
        }
        let change = |session, edits: Vec<RowEdit>| {
            edit_game_document(
                &host,
                "change".into(),
                session,
                GameDocumentEdit::Apply {
                    capability: "worksheet".into(),
                    provider: None,
                    input: serde_json::to_string(&edits).unwrap(),
                },
            )
        };
        let read = async |session: String| {
            let copy = save_game_document(&host, "copy".into(), session).await?;
            Ok::<_, String>(serde_json::from_str::<Value>(&copy.document).unwrap())
        };

        // Delete the first jet before changing the last, and swap suppliers.
        // All addresses refer to the original sheet, including the second
        // supplier whose item is temporarily duplicated in the draft.
        let original = sheet(ticket.session.clone()).await?;
        let configured = rows(&original, "lines");
        let supplies = rows(&original, "supplies");
        assert_eq!(configured.len(), lines.len());
        let adopted = configured.last().unwrap();
        assert_eq!(adopted.values["max_machines"], "2");
        let swap = |a: usize, b: usize| RowEdit::Set {
            group: "supplies".into(),
            row: Some(supplies[a].id.clone()),
            values: supplies[b].values.clone(),
        };
        let reduced = change(
            ticket.session,
            vec![
                RowEdit::Remove {
                    group: "lines".into(),
                    row: configured[0].id.clone(),
                },
                RowEdit::Set {
                    group: "lines".into(),
                    row: Some(adopted.id.clone()),
                    values: [("max_machines".into(), "1".into())].into(),
                },
                swap(0, 1),
                swap(1, 0),
            ],
        )
        .await?;
        let mut expected = actual.clone();
        expected["lines"][lines.len() - 1]["max_machines"] = json!(1.);
        expected["lines"].as_array_mut().unwrap().remove(0);
        expected["supplies"].as_array_mut().unwrap().swap(0, 1);
        let order = read(reduced.session.clone()).await?;
        assert_eq!(order, expected);
        // One part from the reserved device, three bought at five each.
        assert_eq!(
            open(&games(), order)?.run(None, None, "{}")?.result["objective"],
            17.
        );
        let restored = edit_game_document(
            &host,
            "undo".into(),
            reduced.session,
            GameDocumentEdit::Undo {},
        )
        .await?;
        assert_eq!(read(restored.session.clone()).await?, actual);

        // Branch from the restored order. With no feed, all four parts
        // must now be purchased from the surviving supplier.
        let current = sheet(restored.session.clone()).await?;
        let feed = &rows(&current, "supplies")[0];
        let branch = change(
            restored.session,
            vec![
                RowEdit::Set {
                    group: "supplies".into(),
                    row: None,
                    values: [
                        ("item".into(), "3".into()),
                        ("cost".into(), "4".into()),
                        ("limit".into(), String::new()),
                    ]
                    .into(),
                },
                RowEdit::Remove {
                    group: "supplies".into(),
                    row: feed.id.clone(),
                },
            ],
        )
        .await?;
        assert!(!branch.can_redo);
        let order = read(branch.session).await?;
        assert_eq!(order["lines"], actual["lines"]);
        assert_eq!(
            order["supplies"],
            json!([{"item":2,"cost":5.},{"item":3,"cost":4.}])
        );
        assert_eq!(
            open(&games(), order)?.run(None, None, "{}")?.result["objective"],
            20.
        );
    }
    assert_eq!(generations.load(Relaxed), 2, "one per automatic solve");
    Ok(())
}

#[test]
fn optional_editors_cannot_change_the_plan_or_rebind_open_documents() {
    let bare = games();
    let pure = open(&bare, project())
        .unwrap()
        .query(None, None, AUTO)
        .unwrap();
    assert!(pure.view.unwrap().edits.is_empty());
    assert!(
        bare.descriptors()[0]
            .capabilities
            .iter()
            .all(|c| !c.is_editor() && c.id != "catalog")
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = application(Jet::default());
    app.provide::<Service>(service(calls.clone()));
    app.provide::<Provider>(policy("double", 2.));
    app.provide::<Provider>(policy("broken", 0.));
    let mut g = app.try_finish(Games::assemble).unwrap();
    let descriptor = |g: &Games| {
        g.descriptors()
            .remove(0)
            .capabilities
            .into_iter()
            .find(|c| c.id == Reserve::ID)
            .unwrap()
    };
    assert!(descriptor(&g).is_editor());
    assert_eq!(descriptor(&g).default_provider, None);
    let query = |s: &Session| {
        let answer = s.query(None, None, AUTO).unwrap();
        assert_eq!(answer.raw, pure.raw);
        answer.view.unwrap()
    };
    let explicit = open(&g, project()).unwrap();
    assert!(query(&explicit).edits.is_empty());
    g.set_preference(GAME, Reserve::ID, Preference::Provider("double".into()))
        .unwrap();
    assert_eq!(descriptor(&g).default_provider.as_deref(), Some("double"));
    let active = open(&g, project()).unwrap();
    active.run(None, None, AUTO).unwrap();
    assert_eq!(
        calls.load(Relaxed),
        0,
        "raw solves do not construct optional reports"
    );
    let [edit]: [_; 1] = query(&active).edits.try_into().unwrap();
    assert_eq!(edit.capability, Reserve::ID);
    assert_eq!(edit.provider, "double");
    let input = serde_json::from_str::<Value>(&edit.input).unwrap();
    assert_eq!(input["line"]["choice"]["device"], 4);
    assert_eq!(input["measured"], 2.);
    assert_eq!(input["line"]["replay"]["machine"], 4);
    let mut stale = input.clone();
    stale["line"]["replay"]["machine_seconds"] = json!(2.);
    assert!(
        active
            .edited(&edit.capability, Some(&edit.provider), &stale.to_string())
            .err()
            .unwrap()
            .contains("不兼容")
    );
    g.set_preference(GAME, Reserve::ID, Preference::Disabled)
        .unwrap();
    assert!(descriptor(&g).unavailable.is_some());
    let disabled = open(&g, project()).unwrap();
    assert!(query(&disabled).edits.is_empty());
    assert!(query(&explicit).edits.is_empty());
    assert_eq!(calls.load(Relaxed), 1);
    let apply = |s: &Session| s.edited(&edit.capability, Some(&edit.provider), &edit.input);
    assert!(apply(&disabled).is_err());
    let changed = apply(&active).unwrap().unwrap();
    let saved = saved_order(&changed);
    assert_eq!(saved["lines"][1]["max_machines"], 4.);
    assert_eq!(
        open(&bare, saved)
            .unwrap()
            .run(None, None, "{}")
            .unwrap()
            .result["objective"],
        10.5
    );
    assert!(
        changed
            .query(None, None, AUTO)
            .unwrap()
            .view
            .unwrap()
            .edits
            .is_empty()
    );
    assert_eq!(
        calls.load(Relaxed),
        2,
        "successor retained the installation"
    );
    g.set_preference(GAME, Reserve::ID, Preference::Provider("broken".into()))
        .unwrap();
    let rejected = query(&open(&g, project()).unwrap());
    assert!(rejected.edits.is_empty());
    assert!(
        rejected
            .notes
            .iter()
            .any(|n| n.contains("invalid allowance"))
    );
}

#[cfg(feature = "editors")]
#[test]
fn independent_offers_are_both_executable_regardless_of_registration_order() {
    use metatorio_dsp::tools::adopt;
    for reverse in [false, true] {
        let app = application(Jet::default());
        let app = if reverse {
            app.add(adopt::install).add(install)
        } else {
            app.add(install).add(adopt::install)
        };
        let mut g = app.try_finish(Games::assemble).unwrap();
        let view = |g: &Games| {
            open(g, project())
                .unwrap()
                .query(None, None, AUTO)
                .unwrap()
                .view
                .unwrap()
        };
        let session = open(&g, project()).unwrap();
        let [adopt, reserve]: [_; 2] = session
            .query(None, None, AUTO)
            .unwrap()
            .view
            .unwrap()
            .edits
            .try_into()
            .unwrap();
        assert_eq!(
            (adopt.capability.as_str(), adopt.provider.as_str()),
            ("adopt", "append")
        );
        assert_eq!(
            (reserve.capability.as_str(), reserve.provider.as_str()),
            (Reserve::ID, "measured")
        );
        // Either alternative must act independently on the same plan. The
        // external editor caps the device, the stock one just appends it.
        for (offer, cap) in [(adopt, Value::Null), (reserve, json!(2.))] {
            let updated = apply_offer(&session, &offer);
            let saved = saved_order(&updated);
            assert_eq!(saved["lines"].as_array().unwrap().len(), 2);
            assert_eq!(saved["lines"][0]["max_machines"], 0.5);
            assert_eq!(saved["lines"][1]["choice"]["device"], 4);
            assert_eq!(saved["lines"][1]["max_machines"], cap);
            assert_eq!(
                updated.run(None, None, "{}").unwrap().result["objective"],
                10.5
            );
        }
        g.set_preference(GAME, "adopt", Preference::Disabled)
            .unwrap();
        let [only]: [_; 1] = view(&g).edits.try_into().unwrap();
        assert_eq!(only.capability, Reserve::ID);
        g.set_preference(GAME, Reserve::ID, Preference::Disabled)
            .unwrap();
        g.set_preference(GAME, "adopt", Preference::Default)
            .unwrap();
        let [only]: [_; 1] = view(&g).edits.try_into().unwrap();
        assert_eq!(only.capability, "adopt");
    }
}
