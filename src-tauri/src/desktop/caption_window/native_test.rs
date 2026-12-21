//! Exercise the actual WebView, capabilities and private events without opening a mic,
//! registering shortcuts, accessing settings or competing with the installed instance.
use super::{place, shell, Rect};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows_sys::Win32::{
    Graphics::Gdi::{CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion},
    UI::WindowsAndMessaging::{GetForegroundWindow, IsWindowVisible},
};

#[tauri::command]
fn caption_status() -> Value {
    json!({"session":1,"phase":"listening","language":"auto","source":"Test",
           "error_key":null,"theme":"system","ui_language":"en"})
}

fn area(window: &WebviewWindow) -> [i32; 4] {
    // The work area the page lays out in: the window's size when the test opens it.
    static AREA: std::sync::OnceLock<[i32; 4]> = std::sync::OnceLock::new();
    *AREA.get_or_init(|| {
        let p = window.outer_position().unwrap();
        let s = window.inner_size().unwrap();
        [p.x, p.y, s.width as i32, s.height as i32]
    })
}

#[tauri::command]
fn caption_layout(app: AppHandle, window: WebviewWindow, session: u64, frame: Rect, rects: Vec<Rect>) {
    if app.state::<AtomicBool>().swap(true, Ordering::AcqRel) {
        return;
    }
    let foreground = unsafe { GetForegroundWindow() };
    if session != 1
        || rects.len() != 2
        || window.label() != "captions"
        || place(&window, area(&window), frame, &rects).is_err()
    {
        app.exit(10);
        return;
    }
    let hwnd = window.hwnd().unwrap().0;
    let [x, y, r, b] = rects[0];
    let (x, y, r, b) = (x - frame[0], y - frame[1], r - frame[0], b - frame[1]);
    let valid = unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        let ok = IsWindowVisible(hwnd) != 0
            && foreground == GetForegroundWindow()
            && GetWindowRgn(hwnd, region) != 0
            && PtInRegion(region, 0, 0) == 0
            && PtInRegion(region, (x + r) / 2, (y + b) / 2) != 0;
        DeleteObject(region);
        ok
    };
    if !valid {
        app.exit(11);
        return;
    }
    for (id, segment, text) in [(1, 1, "Local test"), (0, 2, "Stale"), (1, 1, "Duplicate")] {
        shell::private_event(
            &app,
            "captions",
            "caption_cue",
            json!({"session":id,"segment":segment,"revision":1,"group":0,"text":text}),
        );
    }
    let _ = window.eval(r#"setTimeout(() => {
        const done = action => window.__TAURI__.core.invoke('control_captions',{session:1,action});
        const text = document.querySelector('.cc-text');
        if (text?.textContent !== 'Local test') return done('fail');
        document.querySelector('.cc-book').click();
        getSelection().setBaseAndExtent(text.firstChild,6,text.firstChild,10);
        text.dispatchEvent(new MouseEvent('mouseup',{bubbles:true}));
        const timer = setInterval(() => {
            const button = document.querySelector('.study-actions .primary');
            if (button && !button.hidden && !button.disabled) button.click();
            if (document.querySelector('.study-message')?.textContent === 'translated') {
                clearInterval(timer);
                document.querySelector('.cc-book').click();
                done(document.querySelector('.cc-study') ? 'fail' : 'pass');
            }
        }, 100);
    }, 250)"#);
}

#[tauri::command]
fn study_languages() -> Value {
    json!(["Russian"])
}

#[tauri::command]
fn study_translate(term: String, before: String, after: String, target: String) -> Value {
    let ok = term == "test" && before == "Local " && after.is_empty() && target == "Russian";
    json!({"translation": if ok { "translated" } else { "wrong selection" }, "detected":"English"})
}

#[tauri::command]
fn control_captions(app: AppHandle, action: String) {
    app.exit(if action == "pass" { 0 } else { 12 });
}

#[test]
#[ignore = "opens a non-activating Windows overlay on an interactive desktop"]
fn caption_webview_receives_only_current_text_and_keeps_focus() {
    let app = tauri::Builder::default()
        .any_thread()
        .manage(AtomicBool::new(false))
        .invoke_handler(tauri::generate_handler![
            self::caption_status,
            self::study_languages,
            self::study_translate,
            self::caption_layout,
            self::control_captions
        ])
        .setup(|app| {
            shell::create_captions(app)?;
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(12));
                handle.exit(13);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .unwrap();
    assert_eq!(
        app.run_return(|_, _| {}),
        0,
        "10 layout, 11 focus/region, 12 text, 13 timeout"
    );
}
