//! A desktop game document lives for the lifetime of its analysis dialog.
//! Its native source and provider registry are read once. The main editor,
//! history, selected factory and game data stay independent of this session.
use super::{AppState, Running, run_read_task};
use metatorio_games::{Session, Source};
use std::sync::Arc;

/// One bounded slot. A replacement invalidates readers of the old document;
/// a late file dialog or a slow import cannot publish into the new slot.
pub(super) enum OpenGame {
    Opening(String),
    Ready {
        ticket: String,
        document: Arc<Session>,
    },
}

// Tickets are assigned by the host, independent of a caller's reusable
// task ID. Encode them as text for JS even above Number.MAX_SAFE_INTEGER.
fn next_ticket() -> Result<String, String> {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Relaxed, Relaxed, |id| id.checked_add(1))
        .map(|n| n.to_string())
        .map_err(|_| "文档会话编号已用尽".into())
}

const STALE: &str = "游戏文档已关闭或被替换，请重新打开";

/// A companion is chosen through a native host prompt. Only the basename
/// is displayed, and no path or ambient access reaches a game plugin.
pub struct Companion {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct GameDocumentTicket {
    pub session: String,
    pub data_name: Option<String>,
}

/// The host supplies the picker, including cancellation (None). Never hold
/// an analysis or editor lock while prompting, reading or running plugins.
pub async fn open_game_document(
    state: &AppState,
    run_id: String,
    game: String,
    document: String,
    selection: String,
    pick: impl FnOnce(&str) -> Result<Option<Companion>, String> + Send + 'static,
) -> Result<Option<GameDocumentTicket>, String> {
    let games = state.games()?;
    let data = games.companion(&game)?;
    let running = Running::begin(state, &run_id)?;
    let previous = {
        let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
        if running.token.is_cancelled() {
            return Err(STALE.into());
        }
        let previous = jobs.game.replace(OpenGame::Opening(run_id.clone()));
        if let Some(OpenGame::Opening(old)) = &previous
            && let Some(token) = jobs.active.get(old)
        {
            token.cancel();
        }
        previous
    };
    let token = running.token.clone();
    let opened = running
        .compute(move || {
            drop(previous);
            let file = match data {
                Some(label) => match pick(label)? {
                    Some(file) => Some(file),
                    None => return Ok::<_, String>(None),
                },
                None => None,
            };
            if token.is_cancelled() {
                return Err(STALE.into());
            }
            let source = Source {
                document: &document,
                data: file.as_ref().map(|f| f.bytes.as_slice()),
            };
            let native = games.open(&game, source, &selection)?;
            Ok(Some((Arc::new(native), file.map(|f| f.name))))
        })
        .await?;
    let Some((session, data_name)) = opened else {
        return Ok(None);
    };
    let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
    if running.token.is_cancelled()
        || !matches!(&jobs.game, Some(OpenGame::Opening(id)) if *id == run_id)
    {
        return Err(STALE.into());
    }
    let ticket = next_ticket()?;
    jobs.game = Some(OpenGame::Ready {
        ticket: ticket.clone(),
        document: session,
    });
    Ok(Some(GameDocumentTicket {
        session: ticket,
        data_name,
    }))
}

fn current(state: &AppState, id: &str) -> Result<Arc<Session>, String> {
    let jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
    match &jobs.game {
        Some(OpenGame::Ready { ticket, document }) if ticket == id => Ok(document.clone()),
        _ => Err(STALE.into()),
    }
}

/// A late close is idempotent and can never release a newer document.
pub fn close_game_document(state: &AppState, session: &str) -> Result<(), String> {
    let mut jobs = state.analyses.lock().map_err(|_| "分析任务锁已损坏")?;
    if matches!(&jobs.game, Some(OpenGame::Ready {ticket, ..}) if ticket == session) {
        let removed = jobs.game.take();
        drop(jobs);
        drop(removed);
    }
    Ok(())
}

/// Return text all the way through WebView. A JS JSON round-trip would
/// round large identifiers and long numeric tokens in third-party results.
pub async fn query_game_document(
    state: &AppState,
    run_id: String,
    session: String,
    capability: Option<String>,
    provider: Option<String>,
    input: String,
) -> Result<String, String> {
    let opened = current(state, &session)?;
    let reader = opened.clone();
    let reply = run_read_task(state, &run_id, move || {
        let reply = reader.run(capability.as_deref(), provider.as_deref(), &input)?;
        serde_json::to_string_pretty(&reply).map_err(|e| e.to_string())
    })
    .await?;
    if !Arc::ptr_eq(&current(state, &session)?, &opened) {
        return Err(STALE.into());
    }
    Ok(reply)
}
