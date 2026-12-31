//! Exercise the public host calls with a lightweight third-party reader.
//! File operations run only in fresh temporary directories.
use super::*;
use ecs_app::App;
use metatorio_games::{
    Capability, Document, Editor, Empty, Game, Games, Preference, Provider, Service, Writable,
};
use std::sync::{Mutex, mpsc};
use tokio::sync::oneshot;

type Wait = Box<dyn FnOnce() + Send>;

fn gate() -> (Wait, oneshot::Receiver<()>, mpsc::Sender<()>) {
    let (entered, started) = oneshot::channel();
    let (release, wait) = mpsc::channel();
    let pause = move || {
        entered.send(()).unwrap();
        wait.recv_timeout(std::time::Duration::from_secs(30))
            .unwrap();
    };
    (Box::new(pause), started, release)
}

struct Note {
    games: Games,
    text: String,
    before_reply: Mutex<Option<Wait>>,
}

impl Document for Note {
    const GAME: &'static str = "test-note";
    const DATA: Option<&'static str> = Some("attachment");
    const EXAMPLE: Option<&'static str> = Some("a new note");
    type Selection = Empty;
    type Solve = Empty;

    fn open(
        games: &Games,
        _: &mut metatorio_games::Slots<'_>,
        source: Source<'_>,
        _: Empty,
    ) -> Result<Self, String> {
        if source.document.is_empty() {
            return Err("empty note".into());
        }
        Ok(Self {
            games: games.clone(),
            text: source.document.to_owned(),
            before_reply: Mutex::new(None),
        })
    }

    fn protect_source(&self) -> bool {
        self.text == "legacy"
    }
    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        if let Some(wait) = self.before_reply.lock().unwrap().take() {
            wait();
        }
        Ok(metatorio_games::present(self.text.clone(), |value| {
            let mut view = metatorio_games::ReportView::default();
            if value == "choices" || value == "locked" {
                let mut offer = |games: &Games, provider: Option<&str>, text: &str| {
                    let editor = games.select::<Rename>(provider).unwrap();
                    view.propose(editor, "Use name", &text.to_owned());
                };
                // The same caption and input from a previous installation
                // must not displace the current offer, in either order.
                let foreign = registry();
                let mut changed = self.games.clone();
                changed
                    .set_preference(Note::GAME, Rename::ID, Preference::Provider("copy".into()))
                    .unwrap();
                offer(&foreign, None, "rename");
                offer(&self.games, None, "rename");
                offer(&self.games, Some("copy"), "copy");
                offer(&changed, None, "copy");
                // Reject conflicts from both before grouping valid captions.
                offer(&foreign, None, "stale");
                offer(&changed, None, "stale");
            }
            view
        }))
    }
}

fn host() -> DocumentHost {
    DocumentHost::new(registry())
}

fn registry() -> Games {
    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Note>("Notes", "Test reader"));
    app.provide::<Service>(Service::editor::<Rename>("Edit", "Change text"));
    app.provide::<Provider>(
        Provider::new::<Rename>("rename", "Rename", "Edit note text", Arc::new(())).preferred(),
    );
    app.provide::<Provider>(Provider::new::<Rename>(
        "copy",
        "Copy",
        "Alternative name",
        Arc::new(()),
    ));
    app.provide::<Service>(Service::proposal::<Repeat>("Repeat", "Repeat this note"));
    app.provide::<Provider>(
        Provider::new::<Repeat>("repeat", "Repeat", "Copy", Arc::default()).preferred(),
    );
    app.try_finish(Games::assemble).unwrap()
}

#[tokio::test]
async fn an_unadvertised_directory_cannot_trigger_a_picker_or_use_a_file_instead() {
    let state = host();
    let result = open_local_game_document(
        state.panel(),
        "open".into(),
        Note::GAME.into(),
        DocumentSource::Text("note".into()),
        "{}".into(),
        true,
        |_| panic!("the game has no directory reader"),
    )
    .await;
    assert!(result.unwrap_err().contains("不支持从本地目录导入"));
}

fn attachment() -> Option<Companion> {
    Some(Companion {
        name: "attachment".into(),
        bytes: vec![1],
    })
}

async fn open_ticket(state: &DocumentHost, text: &str) -> Result<GameDocumentTicket, String> {
    // Exercise re-use of the same task key across successes and failures.
    open_game_document(
        state.panel(),
        "open".into(),
        Note::GAME.into(),
        text.into(),
        "{}".into(),
        |_| Ok(attachment()),
    )
    .await?
    .ok_or_else(|| "unexpected picker cancellation".into())
}

async fn open(state: &DocumentHost, text: &str) -> Result<String, String> {
    Ok(open_ticket(state, text).await?.session)
}

async fn read(state: &DocumentHost, ticket: &str) -> Result<serde_json::Value, String> {
    let reply =
        query_game_document(state, "read".into(), ticket.into(), None, None, "{}".into()).await?;
    let json: serde_json::Value = serde_json::from_str(&reply.raw).unwrap();
    Ok(json["result"].clone())
}

#[tokio::test]
async fn an_empty_file_cannot_silently_open_the_starter_in_its_place() {
    let state = host();
    let load = |text| {
        open_selected(
            state.panel(),
            "open".into(),
            Note::GAME.into(),
            text,
            "{}".into(),
            |_| Ok(attachment().map(Chosen::File)),
        )
    };
    let starter = load(DocumentSource::Starter).await.unwrap().unwrap();
    assert!(load(DocumentSource::Text(String::new())).await.is_err());
    assert_eq!(read(&state, &starter.session).await.unwrap(), "a new note");
}

#[tokio::test]
async fn a_slow_tab_can_finish_after_another_tab_and_a_panel_replacement() {
    let state = host();
    let panel = open(&state, "old panel").await.unwrap();
    let (pause, started, release) = gate();
    let first = open_game_document(
        state.new_tab(),
        "first".into(),
        Note::GAME.into(),
        "A".into(),
        "{}".into(),
        move |_| {
            pause();
            Ok(attachment())
        },
    );
    let meanwhile = async {
        started.await.unwrap();
        let other = open_game_document(
            state.new_tab(),
            "second".into(),
            Note::GAME.into(),
            "B".into(),
            "{}".into(),
            |_| Ok(attachment()),
        )
        .await
        .unwrap()
        .unwrap();
        let edited = change(&state, &other.session, rename("B2")).await.unwrap();
        let current_panel = open(&state, "new panel").await.unwrap();
        close_game_document(&state, &other.session).unwrap();
        release.send(()).unwrap();
        (edited, current_panel)
    };
    let (first, (second, new_panel)) = tokio::join!(first, meanwhile);
    let first = first.unwrap().unwrap().session;
    assert!(read(&state, &panel).await.is_err());
    assert_eq!(read(&state, &first).await.unwrap(), "A");
    close_game_document(&state, &first).unwrap();
    assert!(read(&state, &first).await.is_err());
    assert_eq!(read(&state, &second.session).await.unwrap(), "B2");
    let undone = change(&state, &second.session, GameDocumentEdit::Undo {})
        .await
        .unwrap();
    assert_eq!(read(&state, &undone.session).await.unwrap(), "B");
    assert_eq!(read(&state, &new_panel).await.unwrap(), "new panel");
}

#[tokio::test]
async fn failed_replacement_keeps_the_original_session_and_ticket() {
    let state = host();
    let old = open(&state, "A").await.unwrap();
    let reader = current(&state, &old).unwrap();
    for fail in [false, true] {
        let result = open_game_document(
            state.panel(),
            "open".into(),
            Note::GAME.into(),
            "B".into(),
            "{}".into(),
            move |_| {
                if fail {
                    Err("picker failed".into())
                } else {
                    Ok(None)
                }
            },
        )
        .await;
        if fail {
            assert!(result.unwrap_err().contains("picker failed"));
        } else {
            assert!(result.unwrap().is_none());
        }
        assert!(Arc::ptr_eq(&reader, &current(&state, &old).unwrap()));
    }
    assert!(open(&state, "").await.unwrap_err().contains("empty note"));
    assert!(Arc::ptr_eq(&reader, &current(&state, &old).unwrap()));
    assert_eq!(read(&state, &old).await.unwrap(), "A");
}

#[tokio::test]
async fn late_open_never_revives_a_closed_ticket_or_replaces_the_last_good_reader() {
    let state = host();
    let old = open(&state, "A").await.unwrap();
    #[derive(Clone, Copy)]
    enum Interrupt {
        Cancel,
        RejectNewer,
        Close,
    }
    use Interrupt::*;
    for action in [Cancel, RejectNewer, Close] {
        let (pause, started, release) = gate();
        let pending = open_game_document(
            state.panel(),
            "slow".into(),
            Note::GAME.into(),
            "B".into(),
            "{}".into(),
            move |_| {
                pause();
                Ok(attachment())
            },
        );
        let meanwhile = async {
            started.await.unwrap();
            assert_eq!(read(&state, &old).await.unwrap(), "A");
            match action {
                Cancel => state.tasks().cancel("slow").unwrap(),
                RejectNewer => {
                    // A failed third request still supersedes the slow second request.
                    assert!(open(&state, "").await.unwrap_err().contains("empty note"));
                }
                Close => {
                    // Closing the old document by itself is sufficient.
                    close_game_document(&state, &old).unwrap();
                }
            }
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(pending, meanwhile);
        assert!(result.is_err());
        assert_eq!(current(&state, &old).is_ok(), !matches!(action, Close));
    }
}

#[tokio::test]
async fn in_flight_reply_expires_only_after_a_successful_replacement() {
    let state = host();
    let old = open(&state, "A").await.unwrap();
    for replace in [false, true] {
        let (pause, started, release) = gate();
        let reader = current(&state, &old).unwrap();
        *reader.read::<Note>().unwrap().before_reply.lock().unwrap() = Some(pause);
        let meanwhile = async {
            started.await.unwrap();
            let replacement = open(&state, if replace { "B" } else { "" }).await;
            release.send(()).unwrap();
            replacement
        };
        let (reply, replacement) = tokio::join!(read(&state, &old), meanwhile);
        if replace {
            let new = replacement.unwrap();
            assert_ne!(old, new);
            assert_eq!(reply.unwrap_err(), STALE);
            close_game_document(&state, &old).unwrap();
            assert_eq!(read(&state, &new).await.unwrap(), "B");
        } else {
            assert!(replacement.is_err());
            assert_eq!(reply.unwrap(), "A");
        }
    }
}

impl Writable for Note {
    fn save(&self) -> Result<String, String> {
        let pause = self.before_reply.lock().unwrap().take();
        if let Some(wait) = pause {
            wait();
        }
        Ok(self.text.clone())
    }
    fn selection(&self) -> Empty {
        Empty {}
    }
}
struct Rename;
impl Capability for Rename {
    const GAME: &'static str = Note::GAME;
    const ID: &'static str = "rename";
    type Provider = ();
}
impl metatorio_games::Editable for Note {
    type Draft<'a> = String;
    fn propose(
        &self,
        apply: impl FnOnce(&mut String) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut text = self.text.clone();
        apply(&mut text)?;
        if text.is_empty() {
            return Err("empty note".into());
        }
        Ok((self.text != text).then(|| Self {
            games: self.games.clone(),
            text,
            before_reply: Mutex::new(None),
        }))
    }
}
impl Editor for Rename {
    type Document = Note;
    type Change = String;

    fn supports(note: &Note, selected: metatorio_games::Selected<'_, Self>) -> Result<(), String> {
        if note.text == "locked" && selected.id() == "rename" {
            return Err("Copy this note before renaming it".into());
        }
        Ok(())
    }

    fn edit(
        d: &Note,
        text: &mut String,
        _: metatorio_games::Selected<'_, Self>,
        new: String,
    ) -> Result<(), String> {
        let wait = d.before_reply.lock().unwrap().take();
        if let Some(wait) = wait {
            wait();
        }
        *text = new;
        Ok(())
    }
}

fn rename(value: &str) -> GameDocumentEdit {
    GameDocumentEdit::Apply {
        capability: "rename".into(),
        provider: None,
        input: serde_json::to_string(value).unwrap(),
    }
}
async fn change(
    state: &DocumentHost,
    id: &str,
    edit: GameDocumentEdit,
) -> Result<GameDocumentTicket, String> {
    edit_game_document(state, "write".into(), id.to_string(), edit).await
}

#[tokio::test]
async fn editor_support_follows_the_ticket_through_copy_and_undo() {
    let state = host();
    let locked = open_ticket(&state, "locked").await.unwrap();
    let form = |ticket: &GameDocumentTicket, provider: Option<&str>| {
        query_game_document(
            &state,
            "form".into(),
            ticket.session.clone(),
            Some(Rename::ID.into()),
            provider.map(str::to_owned),
            "{}".into(),
        )
    };
    let [blocked] = locked.unavailable.as_slice() else {
        panic!("only the default editor is unavailable");
    };
    assert_eq!(blocked.capability, Rename::ID);
    assert_eq!(blocked.provider, "rename");
    assert_eq!(form(&locked, None).await.unwrap_err(), blocked.reason);
    assert!(form(&locked, Some("copy")).await.is_ok());
    assert_eq!(
        change(&state, &locked.session, rename("bypass"))
            .await
            .unwrap_err(),
        blocked.reason
    );

    // Even if the reader proposes both editors, only the copy is actionable.
    let review = query_game_document(
        &state,
        "read".into(),
        locked.session.clone(),
        None,
        None,
        "{}".into(),
    )
    .await
    .unwrap();
    let [copy]: [_; 1] = review.actions.try_into().unwrap();
    assert_eq!(copy.provider, "copy");
    let edit = GameDocumentEdit::Apply {
        capability: copy.capability,
        provider: Some(copy.provider),
        input: r#""draft""#.into(),
    };
    let draft = change(&state, &locked.session, edit).await.unwrap();
    assert!(draft.unavailable.is_empty());
    assert!(form(&draft, None).await.is_ok());
    assert_eq!(read(&state, &draft.session).await.unwrap(), "draft");

    let undo = change(&state, &draft.session, GameDocumentEdit::Undo {})
        .await
        .unwrap();
    assert_ne!(undo.session, locked.session);
    assert_eq!(undo.unavailable[0].provider, blocked.provider);
    assert_eq!(
        form(&undo, Some("rename")).await.unwrap_err(),
        blocked.reason
    );
    assert!(
        change(&state, &undo.session, rename("still locked"))
            .await
            .is_err()
    );
    assert_eq!(read(&state, &undo.session).await.unwrap(), "locked");
}

#[tokio::test]
async fn competing_edits_are_filtered_individually_and_expire_together() {
    let state = host();
    let original = open(&state, "choices").await.unwrap();
    let proposals =
        |id: String| query_game_document(&state, "read".into(), id, None, None, "{}".into());
    let result = proposals(original.clone()).await.unwrap();
    let [copy, rename]: [_; 2] = result.actions.try_into().unwrap();
    assert_eq!(copy.provider, "copy");
    assert_eq!(rename.provider, "rename");
    let apply = |edit: &metatorio_games::PreparedEdit| GameDocumentEdit::Adopt {
        id: edit.id.clone(),
    };
    let next = change(&state, &original, apply(&rename)).await.unwrap();
    assert_eq!(read(&state, &next.session).await.unwrap(), "rename");
    assert!(change(&state, &original, apply(&copy)).await.is_err());
    let undo = change(&state, &next.session, GameDocumentEdit::Undo {})
        .await
        .unwrap();
    assert!(change(&state, &original, apply(&copy)).await.is_err());
    let fresh = proposals(undo.session.clone()).await.unwrap();
    let copied = change(&state, &undo.session, apply(&fresh.actions[0]))
        .await
        .unwrap();
    assert_eq!(read(&state, &copied.session).await.unwrap(), "copy");
}

#[tokio::test]
async fn replacing_a_review_while_its_editor_runs_preserves_the_new_selection() {
    let state = host();
    let session = open(&state, "choices").await.unwrap();
    let choose = |job: &str| {
        query_game_document(&state, job.into(), session.clone(), None, None, "{}".into())
    };
    let old = choose("old").await.unwrap().actions.pop().unwrap();
    let (pause, started, release) = gate();
    let reader = current(&state, &session).unwrap();
    *reader.read::<Note>().unwrap().before_reply.lock().unwrap() = Some(pause);
    let later = async {
        started.await.unwrap();
        let latest = choose("new").await.unwrap().actions.remove(0);
        release.send(()).unwrap();
        latest
    };
    let (slow, latest) = tokio::join!(
        change(&state, &session, GameDocumentEdit::Adopt { id: old.id }),
        later
    );
    assert!(slow.is_err());
    let live = change(&state, &session, GameDocumentEdit::Adopt { id: latest.id })
        .await
        .unwrap();
    assert_eq!(read(&state, &live.session).await.unwrap(), "copy");
}

#[tokio::test]
async fn undo_reissues_authority_while_rejected_edits_preserve_redo() {
    let state = host();
    let old = open(&state, "A").await.unwrap();
    let initial = current(&state, &old).unwrap();
    let b = change(&state, &old, rename("B")).await.unwrap();
    assert!(b.can_undo && !b.can_redo && b.modified);
    assert_eq!(b.data_name.as_deref(), Some("attachment"));
    let a = change(&state, &b.session, GameDocumentEdit::Undo {})
        .await
        .unwrap();
    assert!(!a.can_undo && a.can_redo && !a.modified);
    assert_ne!(a.session, old);
    assert!(Arc::ptr_eq(&initial, &current(&state, &a.session).unwrap()));
    for expired in [&old, &b.session] {
        assert!(change(&state, expired, rename("C")).await.is_err());
        assert!(
            save_game_document(&state, "save".into(), expired.to_owned())
                .await
                .is_err()
        );
        close_game_document(&state, expired).unwrap();
    }
    assert!(change(&state, &a.session, rename("")).await.is_err());
    assert!(
        change(&state, &a.session, GameDocumentEdit::Undo {})
            .await
            .is_err()
    );
    let same = change(&state, &a.session, rename("A")).await.unwrap();
    assert_eq!(same.session, a.session);
    assert!(same.can_redo);
    let redo = change(&state, &a.session, GameDocumentEdit::Redo {})
        .await
        .unwrap();
    assert_ne!(redo.session, b.session);
    assert_eq!(
        save_game_document(&state, "save".into(), redo.session.clone())
            .await
            .unwrap()
            .document,
        "B"
    );
    let a = change(&state, &redo.session, GameDocumentEdit::Undo {})
        .await
        .unwrap();
    let fork = change(&state, &a.session, rename("branch")).await.unwrap();
    assert!(!fork.can_redo && fork.modified && fork.can_undo);
    assert_eq!(read(&state, &fork.session).await.unwrap(), "branch");
}

#[tokio::test]
async fn stale_or_cancelled_writers_cannot_replace_a_newer_version_or_its_redo() {
    let state = host();
    let mut live = open(&state, "A").await.unwrap();
    for cancel in [true, false] {
        let (pause, started, release) = gate();
        let reader = current(&state, &live).unwrap();
        *reader.read::<Note>().unwrap().before_reply.lock().unwrap() = Some(pause);
        let slow = edit_game_document(&state, "slow".into(), live.clone(), rename("late"));
        let race = async {
            started.await.unwrap();
            let current = if cancel {
                state.tasks().cancel("slow").unwrap();
                live.clone()
            } else {
                let b = change(&state, &live, rename("B")).await.unwrap();
                change(&state, &b.session, GameDocumentEdit::Undo {})
                    .await
                    .unwrap()
                    .session
            };
            release.send(()).unwrap();
            current
        };
        let (result, after) = tokio::join!(slow, race);
        assert!(result.is_err());
        assert_eq!(read(&state, &after).await.unwrap(), "A");
        live = after;
    }
    assert!(
        change(&state, &live, GameDocumentEdit::Redo {})
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_picking_dialog_does_not_authorize_losing_a_concurrent_edit() {
    let state = host();
    let old = open(&state, "A").await.unwrap();
    let (pause, started, release) = gate();
    let opening = open_game_document(
        state.panel(),
        "open".into(),
        Note::GAME.into(),
        "other".into(),
        "{}".into(),
        move |_| {
            pause();
            Ok(attachment())
        },
    );
    let race = async {
        started.await.unwrap();
        let newer = change(&state, &old, rename("B")).await.unwrap();
        release.send(()).unwrap();
        newer
    };
    let (result, newer) = tokio::join!(opening, race);
    assert!(result.is_err());
    assert_eq!(read(&state, &newer.session).await.unwrap(), "B");
}

#[tokio::test]
async fn history_eviction_releases_payloads_and_does_not_forget_changes() {
    let state = host();
    let mut live = open(&state, "A").await.unwrap();
    let initial = Arc::downgrade(&current(&state, &live).unwrap());
    for i in 0..MAX_VERSIONS {
        live = change(&state, &live, rename(&i.to_string()))
            .await
            .unwrap()
            .session;
    }
    assert!(initial.upgrade().is_none());
    for _ in 1..MAX_VERSIONS {
        let previous = change(&state, &live, GameDocumentEdit::Undo {})
            .await
            .unwrap();
        assert!(previous.modified);
        live = previous.session;
    }
    assert!(
        change(&state, &live, GameDocumentEdit::Undo {})
            .await
            .is_err()
    );
    assert_eq!(read(&state, &live).await.unwrap(), "0");
}

#[tokio::test]
async fn stale_picker_does_not_cancel_an_unrelated_user_of_the_same_id() {
    let state = host();
    let ticket = open(&state, "first").await.unwrap();
    let refused = open_game_document(
        state.panel(),
        "old".into(),
        Note::GAME.into(),
        "ignored".into(),
        "{}".into(),
        |_| Ok(None),
    )
    .await
    .unwrap();
    assert!(refused.is_none());
    let other = state.tasks().begin("old").unwrap();
    assert_eq!(read(&state, &ticket).await.unwrap(), "first");
    let replacement = open(&state, "new").await.unwrap();
    assert_eq!(read(&state, &replacement).await.unwrap(), "new");
    assert!(other.check().is_ok());
}

// Both the result and the request are tiny. The private draft can be much
// larger than a presentation or an editor suggestion.
struct Repeat;
impl Capability for Repeat {
    const GAME: &'static str = Note::GAME;
    const ID: &'static str = "repeat";
    type Provider = std::sync::atomic::AtomicUsize;
}

impl metatorio_games::Operation for Repeat {
    type Document = Note;
    type Input = usize;
    fn invoke<'a>(
        d: &'a Note,
        _: metatorio_games::Selected<'a, Self>,
        n: usize,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        Ok(d.text.len() * n)
    }
}

impl metatorio_games::Proposal for Repeat {
    const LABEL: &'static str = "Use";
    fn prepare<'a>(
        d: &'a Note,
        text: &mut <Self::Document as metatorio_games::Editable>::Draft<'_>,
        selected: metatorio_games::Selected<'a, Self>,
        n: usize,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        selected
            .provider
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let wait = d.before_reply.lock().unwrap().take();
        if let Some(wait) = wait {
            wait();
        }
        *text = d.text.repeat(n);
        Ok(text.len())
    }
}

async fn repeat(
    state: &DocumentHost,
    job: &str,
    ticket: &str,
    n: usize,
) -> Result<GameQuery, String> {
    query_game_document(
        state,
        job.into(),
        ticket.into(),
        Some(Repeat::ID.into()),
        None,
        n.to_string(),
    )
    .await
}

#[tokio::test]
async fn adoption_is_the_exact_authorized_version_without_a_second_call_or_editor_payload() {
    use GameDocumentEdit::*;
    let state = host();
    let ticket = open(&state, "AB").await.unwrap();
    let games = state.games().unwrap();
    let calls = games.select::<Repeat>(None).unwrap().provider;
    let copies = 100_000;
    let result = repeat(&state, "one", &ticket, copies).await.unwrap();
    let id = result.actions.into_iter().next().unwrap().id;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result.raw).unwrap()["result"],
        2 * copies
    );
    let saved = save_game_document(&state, "save".into(), ticket.clone())
        .await
        .unwrap();
    assert_eq!(saved.document, "AB");
    assert!(
        change(&state, &ticket, Adopt { id: ticket.clone() })
            .await
            .is_err()
    );
    let adopted = change(&state, &ticket, Adopt { id: id.clone() })
        .await
        .unwrap();
    assert_eq!(
        read(&state, &adopted.session).await.unwrap(),
        "AB".repeat(copies)
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    let undone = change(&state, &adopted.session, Undo {}).await.unwrap();
    assert!(change(&state, &undone.session, Adopt { id }).await.is_err());
    assert!(repeat(&state, "one", &undone.session, 0).await.is_err());
    assert!(
        repeat(&state, "one", &undone.session, 1)
            .await
            .unwrap()
            .actions
            .is_empty()
    );
    let redone = change(&state, &undone.session, Redo {}).await.unwrap();
    assert_eq!(
        read(&state, &redone.session).await.unwrap(),
        "AB".repeat(copies)
    );
}

#[tokio::test]
async fn only_the_latest_preview_on_a_ticket_can_be_accepted_even_if_an_older_one_finishes_last() {
    use GameDocumentEdit::Adopt;
    let state = host();
    let ticket = open(&state, "A").await.unwrap();
    let old = repeat(&state, "show", &ticket, 2)
        .await
        .unwrap()
        .actions
        .pop()
        .unwrap();
    let (pause, started, release) = gate();
    let reader = current(&state, &ticket).unwrap();
    *reader.read::<Note>().unwrap().before_reply.lock().unwrap() = Some(pause);
    let later = async {
        started.await.unwrap();
        let latest = repeat(&state, "show", &ticket, 4)
            .await
            .unwrap()
            .actions
            .pop()
            .unwrap();
        release.send(()).unwrap();
        latest
    };
    let (slow, latest) = tokio::join!(repeat(&state, "slow", &ticket, 3), later);
    assert!(slow.is_err());
    assert!(change(&state, &ticket, Adopt { id: old.id }).await.is_err());
    let live = change(&state, &ticket, Adopt { id: latest.id })
        .await
        .unwrap();
    assert_eq!(read(&state, &live.session).await.unwrap(), "AAAA");
}

async fn open_note(
    state: &DocumentHost,
    path: &std::path::Path,
) -> Result<GameDocumentTicket, String> {
    open_selected(
        state.new_tab(),
        "read-file".into(),
        Note::GAME.into(),
        DocumentSource::File {
            file: path.to_owned(),
            version: FileRead::Latest,
        },
        "{}".into(),
        |_| Ok(attachment().map(Chosen::File)),
    )
    .await?
    .ok_or_else(|| "unexpected cancellation".into())
}

#[tokio::test]
async fn migrated_notes_keep_their_original_through_edits_then_follow_the_saved_copy() {
    let host = host();
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original");
    let copy = dir.path().join("new note");
    std::fs::write(&original, "legacy").unwrap();
    let note = open_note(&host, &original).await.unwrap();
    let changed = change(&host, &note.session, rename("new")).await.unwrap();
    assert!(changed.modified && changed.file.as_ref().unwrap().protected);
    assert!(
        persist_game_document(&host, changed.session.clone(), Some(original.clone()))
            .await
            .is_err()
    );
    let saved = persist_game_document(&host, changed.session, Some(copy.clone()))
        .await
        .unwrap();
    assert!(!saved.modified);
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "new");
    let undo = change(&host, &saved.session, GameDocumentEdit::Undo {})
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "legacy");
    let redo = change(&host, &undo.session, GameDocumentEdit::Redo {})
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(original).unwrap(), "legacy");
    assert!(!redo.modified);
    close_game_document(&host, &redo.session).unwrap();
    let reopened = open_note(&host, &copy).await.unwrap();
    assert_eq!(read(&host, &reopened.session).await.unwrap(), "new");
}

#[tokio::test]
async fn external_change_keeps_the_edit_and_save_as_cannot_steal_a_sibling_file() {
    let host = host();
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let c = dir.path().join("c");
    std::fs::write(&a, "first").unwrap();
    std::fs::write(&b, "second").unwrap();
    let one = open_note(&host, &a).await.unwrap();
    let two = open_note(&host, &b).await.unwrap();
    std::fs::write(&a, "equal").unwrap(); // same byte length
    let pending = change(&host, &one.session, rename("my edit"))
        .await
        .unwrap();
    assert!(pending.modified && pending.file.as_ref().unwrap().error.is_some());
    assert_eq!(read(&host, &pending.session).await.unwrap(), "my edit");
    assert!(
        persist_game_document(&host, pending.session.clone(), Some(b.clone()))
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "second");
    let other = change(&host, &two.session, rename("safe")).await.unwrap();
    assert!(!other.modified);
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "safe");
    let saved = persist_game_document(&host, pending.session, Some(c.clone()))
        .await
        .unwrap();
    assert!(!saved.modified && saved.file.unwrap().error.is_none());
    assert_eq!(std::fs::read_to_string(c).unwrap(), "my edit");
    assert_eq!(std::fs::read_to_string(a).unwrap(), "equal");
}

#[tokio::test]
async fn save_as_must_not_publish_after_an_edit_and_undo_to_the_same_revision() {
    let host = host();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy");
    let session = open(&host, "same").await.unwrap();
    let (pause, started, release) = gate();
    let reader = current(&host, &session).unwrap();
    *reader.read::<Note>().unwrap().before_reply.lock().unwrap() = Some(pause);
    let meanwhile = async {
        started.await.unwrap();
        let next = change(&host, &session, rename("else")).await.unwrap();
        let restored = change(&host, &next.session, GameDocumentEdit::Undo {})
            .await
            .unwrap();
        release.send(()).unwrap();
        restored
    };
    let (write, restored) = tokio::join!(
        persist_game_document(&host, session.clone(), Some(path.clone())),
        meanwhile
    );
    assert!(write.is_err() && !path.exists());
    assert!(restored.file.is_none() && !restored.modified);
    assert_eq!(read(&host, &restored.session).await.unwrap(), "same");
}
