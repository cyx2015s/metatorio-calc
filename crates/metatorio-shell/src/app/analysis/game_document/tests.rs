//! Exercise the public host calls with a lightweight third-party reader.
//! No LP, game data, file system or shared test state.
use super::*;
use crate::{activities::loaders, app::cancel_analysis, extensions::Extensions};
use ecs_app::App;
use metatorio_games::{Document, Empty, Game, Games};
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
    text: String,
    before_reply: Mutex<Option<Wait>>,
}

impl Document for Note {
    const GAME: &'static str = "test-note";
    const DATA: Option<&'static str> = Some("attachment");
    type Selection = Empty;
    type Solve = Empty;

    fn open(_: &Games, source: Source<'_>, _: Empty) -> Result<Self, String> {
        if source.document.is_empty() {
            return Err("empty note".into());
        }
        Ok(Self {
            text: source.document.to_owned(),
            before_reply: Mutex::new(None),
        })
    }

    fn solve(&self, _: Empty) -> Result<impl serde::Serialize, String> {
        if let Some(wait) = self.before_reply.lock().unwrap().take() {
            wait();
        }
        Ok(self.text.clone())
    }
}

fn host() -> AppState {
    let mut app = App::new().add(loaders::install);
    app.provide::<Game>(Game::document::<Note>("Notes", "Test reader"));
    AppState::without_workspace(Extensions::assemble(app).unwrap())
}

fn attachment() -> Option<Companion> {
    Some(Companion {
        name: "attachment".into(),
        bytes: vec![1],
    })
}

async fn open(state: &AppState, text: &str) -> Result<String, String> {
    // Exercise re-use of the same task key across successes and failures.
    open_game_document(
        state,
        "open".into(),
        Note::GAME.into(),
        text.into(),
        "{}".into(),
        |_| Ok(attachment()),
    )
    .await?
    .map(|ticket| ticket.session)
    .ok_or_else(|| "unexpected picker cancellation".into())
}

async fn read(state: &AppState, ticket: &str) -> Result<serde_json::Value, String> {
    let reply =
        query_game_document(state, "read".into(), ticket.into(), None, None, "{}".into()).await?;
    let json: serde_json::Value = serde_json::from_str(&reply).unwrap();
    Ok(json["result"].clone())
}

#[tokio::test]
async fn failed_replacement_keeps_the_original_session_and_ticket() {
    let state = host();
    let old = open(&state, "A").await.unwrap();
    let reader = current(&state, &old).unwrap();
    for fail in [false, true] {
        let result = open_game_document(
            &state,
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
            &state,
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
                Cancel => cancel_analysis(&state, "slow").unwrap(),
                RejectNewer => {
                    // A failed third request still supersedes the slow second request.
                    assert!(open(&state, "").await.unwrap_err().contains("empty note"));
                }
                Close => {
                    close_game_document(&state, &old).unwrap();
                    cancel_analysis(&state, "slow").unwrap();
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
