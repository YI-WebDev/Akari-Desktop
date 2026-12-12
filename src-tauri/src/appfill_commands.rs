//! The commands of filling another app (docs/APP-FILL.md §5.4).
//!
//! | Command | Window | What it carries |
//! |---|---|---|
//! | `appfill_view` | `picker` | nothing in; the view out (no secret) |
//! | `appfill_subscribe` | `picker` | the window's own channel, for "look again" |
//! | `appfill_choose` | `picker` | ticket, item id, `login` or `totp` |
//! | `appfill_copy` | `picker` | ticket, item id, `password`, `username` or `totp` |
//! | `appfill_cancel` | `picker` | ticket, or nothing for a notice |
//! | `appfill_layout` | `picker` | the size of the menu |
//! | `appfill_drag` | `picker` | nothing; moves the window while the mouse button is down |
//! | `appfill_reply` | `main` | the answer to a request Rust sent |
//!
//! Each one is limited to its window twice: by the capability files and by
//! the label check in [`AppFill`], which the tests call directly. None takes
//! a window handle, a process id or a path, and none returns a secret.

use std::sync::Arc;

use akari_appfill::ports::UiPrefs;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{Runtime, State, Webview};

use crate::appfill::AppFill;
use crate::commands::{AppState, CmdError};
use crate::picker;

type CmdResult<T> = Result<T, CmdError>;

/// Runs a call that waits for the coordinator thread off the async runtime.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| CmdError::new("INTERNAL", "the request was dropped"))?
}

#[tauri::command]
pub async fn appfill_view<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    fill: State<'_, Arc<AppFill>>,
) -> CmdResult<Value> {
    fill.view(webview.label(), || {
        let (language, theme) = state.ui_prefs();
        UiPrefs { language, theme }
    })
}

#[tauri::command]
pub async fn appfill_subscribe<R: Runtime>(
    webview: Webview<R>,
    fill: State<'_, Arc<AppFill>>,
    channel: Channel<Value>,
) -> CmdResult<()> {
    fill.subscribe(webview.label(), channel)
}

#[tauri::command]
pub async fn appfill_choose<R: Runtime>(
    webview: Webview<R>,
    fill: State<'_, Arc<AppFill>>,
    ticket: String,
    item_id: String,
    kind: String,
) -> CmdResult<()> {
    let (fill, label) = (Arc::clone(&fill), webview.label().to_owned());
    blocking(move || fill.choose(&label, ticket, item_id, &kind)).await
}

#[tauri::command]
pub async fn appfill_copy<R: Runtime>(
    webview: Webview<R>,
    fill: State<'_, Arc<AppFill>>,
    ticket: String,
    item_id: String,
    field: String,
) -> CmdResult<()> {
    let (fill, label) = (Arc::clone(&fill), webview.label().to_owned());
    blocking(move || fill.copy(&label, ticket, item_id, &field)).await
}

#[tauri::command]
pub async fn appfill_cancel<R: Runtime>(
    webview: Webview<R>,
    fill: State<'_, Arc<AppFill>>,
    ticket: Option<String>,
) -> CmdResult<()> {
    fill.cancel(webview.label(), ticket)
}

#[tauri::command]
pub async fn appfill_layout<R: Runtime>(
    webview: Webview<R>,
    fill: State<'_, Arc<AppFill>>,
    width: f64,
    height: f64,
) -> CmdResult<()> {
    fill.layout(webview.label(), width, height)
}

/// Moves the window with the mouse, like dragging a title bar. Started here
/// rather than on the coordinator thread, which may be busy filling: a move
/// that starts after the button is up would keep the window on the cursor.
#[tauri::command]
pub async fn appfill_drag<R: Runtime>(webview: Webview<R>, fill: State<'_, Arc<AppFill>>) -> CmdResult<()> {
    fill.drag(webview.label())?;
    if picker::primary_button_down() {
        webview.window().start_dragging().map_err(|_| CmdError::new("INTERNAL", "could not move the window"))?;
    }
    Ok(())
}

/// The page's answer to a request from Rust. `data` may hold the values of
/// one login: it goes straight to the relay, which moves them into wiped
/// buffers or wipes them. Never log this command's arguments.
#[tauri::command]
pub async fn appfill_reply<R: Runtime>(
    webview: Webview<R>,
    fill: State<'_, Arc<AppFill>>,
    req_id: String,
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
) -> CmdResult<()> {
    fill.reply(webview.label(), &req_id, ok, data, error.as_deref())
}
