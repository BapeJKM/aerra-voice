//! The controls own only interactive pixels. The second WebView is always
//! transparent to input, including when a different application has focus.
use super::{hide, lock, place, shell, AppHandle, Manager, Rect, WebviewWindow};
use serde::Deserialize;
use serde_json::json;
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

#[derive(Deserialize)]
pub(crate) struct Ink {
    pub text: String,
    pub style: Vec<String>,
}

struct Watch {
    session: u64,
    hidden: bool,
    regions: Vec<Rect>,
    restore: mpsc::SyncSender<()>,
}
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

fn inside(regions: &[Rect], x: i32, y: i32) -> bool {
    regions
        .iter()
        .any(|&[l, t, r, b]| l <= x && x < r && t <= y && y < b)
}

// Called by the existing mouse hook. Never wait, retain pointer coordinates,
// synthesize input or suppress the underlying click.
pub(crate) fn press(x: i32, y: i32) {
    let Ok(state) = WATCH.try_lock() else { return };
    if let Some(w) = state.as_ref().filter(|w| w.hidden && inside(&w.regions, x, y)) {
        let _ = w.restore.try_send(());
    }
}

fn watch(app: &AppHandle, session: u64, hidden: bool, regions: Vec<Rect>) {
    let mut state = lock(&WATCH);
    if let Some(w) = state.as_mut().filter(|w| w.session == session) {
        w.hidden = hidden;
        w.regions = regions;
        return;
    }
    let (restore, rx) = mpsc::sync_channel(1);
    *state = Some(Watch {
        session,
        hidden,
        regions,
        restore,
    });
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut dim = None;
        loop {
            let click = match rx.recv_timeout(Duration::from_millis(55)) {
                Ok(()) => true,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => false,
            };
            let mut cursor = POINT { x: 0, y: 0 };
            let valid = unsafe { GetCursorPos(&mut cursor) } != 0;
            let (over, hidden) = {
                let state = lock(&WATCH);
                let Some(w) = state.as_ref().filter(|w| w.session == session) else {
                    break;
                };
                (valid && inside(&w.regions, cursor.x, cursor.y), w.hidden)
            };
            if click && hidden {
                shell::private_event(
                    &handle,
                    "captions",
                    "caption_controls",
                    json!({"session":session,"action":"restore"}),
                );
            }
            if dim != Some(over) {
                if let Some(window) = handle.get_webview_window("caption-ink") {
                    let _ = window.eval(if over {
                        "document.body.style.opacity='.18'"
                    } else {
                        "document.body.style.opacity='1'"
                    });
                }
                dim = Some(over);
            }
        }
    });
}

pub(super) fn clear(app: &AppHandle) {
    *lock(&WATCH) = None;
    if let Some(window) = app.get_webview_window("caption-ink") {
        hide(&window);
        let _ = window.eval("delete window.pendingCaptions;document.body?.replaceChildren()");
    }
}

pub(super) fn render(
    window: &WebviewWindow,
    area: Rect,
    frame: Rect,
    rects: &[Rect],
    ink: &[Ink],
    hidden: bool,
    session: u64,
    changed: bool,
) -> Result<(), &'static str> {
    if ink.len() > 2 || ink.len() > rects.len() || rects.len() > 5 {
        return Err("invalid_setting");
    }
    let app = window.app_handle();
    let layer = app.get_webview_window("caption-ink").ok_or("state_error")?;
    let (text, controls) = rects.split_at(ink.len());
    if changed {
        place(window, area, frame, controls)?;
    }
    if text.is_empty() {
        if changed {
            clear(app);
        }
        return Ok(());
    }
    let mut regions = Vec::new();
    let mut lines = Vec::new();
    for (&[l, t, r, b], part) in text.iter().zip(ink) {
        if part.style.len() != 5 || part.style.iter().any(|v| v.len() > 64) {
            return Err("invalid_setting");
        }
        regions.push([l + area[0], t + area[1], r + area[0], b + area[1]]);
        lines.push(json!({"text":part.text,"style":part.style,"rect":[l-frame[0],t-frame[1],r-l,b-t]}));
    }
    let data = serde_json::Value::Array(lines);
    layer
        .eval(format!(
            "window.drawCaptions ? window.drawCaptions({data}) : (window.pendingCaptions={data})"
        ))
        .map_err(|_| "state_error")?;
    if changed {
        place(&layer, area, frame, text)?;
    }
    watch(app, session, hidden, regions);
    Ok(())
}
