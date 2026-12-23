use super::core::{Core, State};
use crate::settings::{PillMode, UiLanguage};
use serde::Serialize;
use serde_json::json;
use std::{io, path::PathBuf, sync::Arc, thread};
use tauri::{
    menu::Menu,
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    App, AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder,
};
use tauri_plugin_updater::UpdaterExt;
#[cfg(windows)]
use windows_sys::Win32::{
    Globalization::GetUserDefaultUILanguage,
    System::{
        Diagnostics::Debug::Beep,
        SystemServices::{LANG_RUSSIAN, LANG_UKRAINIAN},
    },
};

pub(super) const TRAY: &str = "aerra";
const UI_ERROR: &str = "state_error";
/// One WebView2 environment serves every window, so all windows pass the same arguments: wry's
/// defaults plus autoplay and a shared renderer for same-site local windows.
pub(super) const WEBVIEW_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required --renderer-process-limit=2 --process-per-site";

#[cfg(windows)]
pub(super) fn create_captions(app: &App) -> tauri::Result<tauri::WebviewWindow> {
    let ink = WebviewWindowBuilder::new(app, "caption-ink", WebviewUrl::App(PathBuf::from("caption-ink.html")))
        .title("Aerra Voice subtitle text")
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focusable(false)
        .focused(false)
        .visible(false)
        .additional_browser_args(WEBVIEW_ARGS)
        .build()?;
    ink.set_ignore_cursor_events(true)?;
    WebviewWindowBuilder::new(app, "captions", WebviewUrl::App(PathBuf::from("captions.html")))
        .title("Aerra Voice captions")
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focusable(false)
        .focused(false)
        .visible(false)
        .additional_browser_args(WEBVIEW_ARGS)
        .build()
}

pub fn setup(app: &App, core: &Arc<Core>) -> Result<(), Box<dyn std::error::Error>> {
    let main = WebviewWindowBuilder::new(app, "main", WebviewUrl::App(PathBuf::from("index.html")))
        .title("Aerra Voice")
        .inner_size(960.0, 680.0)
        .min_inner_size(720.0, 520.0)
        .visible(false)
        .additional_browser_args(WEBVIEW_ARGS);
    // On Windows the page draws the frame (ui/js/titlebar.js). The shadow, the resize edges and snapping stay.
    #[cfg(windows)]
    let main = main.decorations(false).shadow(true);
    let main = main.build()?;
    #[cfg(target_os = "macos")]
    {
        let _ = &main;
        core.set_clipboard_owner(std::process::id() as usize);
    }
    #[cfg(windows)]
    {
        let hwnd = main.hwnd()?.0;
        core.set_clipboard_owner(hwnd as usize);
        // Tauri sets the small window icon. Also supply the large taskbar icon
        // directly from the executable so Explorer need not infer it from a shortcut.
        unsafe {
            use windows_sys::Win32::{
                System::LibraryLoader::GetModuleHandleW,
                UI::WindowsAndMessaging::{
                    LoadIconW, SendMessageW, ICON_BIG, IDI_APPLICATION, WM_SETICON,
                },
            };
            let module = GetModuleHandleW(std::ptr::null());
            if !module.is_null() {
                // The Tauri resource uses ID 32512 (IDI_APPLICATION). LoadIconW returns a shared handle.
                let icon = LoadIconW(module, IDI_APPLICATION);
                if !icon.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
                }
            }
        }
    }
    let pill = WebviewWindowBuilder::new(app, "pill", WebviewUrl::App(PathBuf::from("pill.html")))
        .title("Aerra Voice")
        .inner_size(220.0, 44.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        .visible(false)
        .additional_browser_args(WEBVIEW_ARGS)
        .build()?;
    pill.set_ignore_cursor_events(true)?;
    // Translation popup: clickable but never focused, so the user's app keeps the keyboard.
    WebviewWindowBuilder::new(app, "bubble", WebviewUrl::App(PathBuf::from("bubble.html")))
        .title("Aerra Voice translation")
        .inner_size(BUBBLE_WIDTH, 160.0)
        // Long translations: the user can pull the corner grip to read more at once.
        .resizable(true)
        .min_inner_size(360.0, 140.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        .visible(false)
        .additional_browser_args(WEBVIEW_ARGS)
        .build()?;
    // Quick translate: a small window the user types into, so unlike the popup it takes focus.
    let quick_window = WebviewWindowBuilder::new(app, "quick", WebviewUrl::App(PathBuf::from("quick.html")))
        .title("Aerra Voice quick translate")
        .inner_size(QUICK_WIDTH, QUICK_HEIGHT)
        .min_inner_size(460.0, 320.0)
        .resizable(true)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        // The focused editor must yield to Windows input and language surfaces.
        .always_on_top(!cfg!(windows))
        .skip_taskbar(true)
        .visible(false)
        .additional_browser_args(WEBVIEW_ARGS)
        .build()?;
    #[cfg(windows)]
    {
        quick_input::install(&quick_window)?;
        create_captions(app)?;
    }
    #[cfg(not(windows))]
    let _ = quick_window;
    let handle = app.handle();
    let menu = Menu::new(handle)?;
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or_else(|| io::Error::other("Missing icon"))?;
    TrayIconBuilder::with_id(TRAY)
        .icon(icon)
        .tooltip("Aerra Voice")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| super::tray::clicked(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: tauri::tray::MouseButtonState::Down,
                    ..
                }
            ) {
                super::tray::capture_target();
            }
            if matches!(
                event,
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                let _ = open_main(tray.app_handle(), None);
            }
        })
        .build(app)?;
    if !std::env::args_os().any(|arg| arg == "--background") {
        open_main(handle, None).map_err(io::Error::other)?;
    } else {
        #[cfg(windows)]
        rest_page(handle, false);
    }
    #[cfg(windows)]
    super::tray_style::install(&main);
    super::tray::start(handle, core);
    sync_pill(handle, State::Idle, core.settings().pill_mode);
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn system_language() -> UiLanguage {
    extern "C" {
        fn av_language() -> i32;
    }
    match unsafe { av_language() } {
        1 => UiLanguage::Ru,
        2 => UiLanguage::Uk,
        _ => UiLanguage::En,
    }
}
#[cfg(windows)]
pub(super) fn system_language() -> UiLanguage {
    let primary = u32::from(unsafe { GetUserDefaultUILanguage() }) & 0x03ff;
    match primary {
        LANG_RUSSIAN => UiLanguage::Ru,
        LANG_UKRAINIAN => UiLanguage::Uk,
        _ => UiLanguage::En,
    }
}

/// WebView2 does not notice that its window was minimised or hidden and keeps drawing: the snow of a
/// minimised window took 10% of a core. Tell it, then `document.hidden` is true and the page rests.
#[cfg(windows)]
pub fn rest_page(app: &AppHandle, opening: bool) {
    static RESTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(main) = app.get_webview_window("main") else { return };
    let seen = opening || main.is_visible().unwrap_or(true) && !main.is_minimized().unwrap_or(false);
    if RESTING.swap(!seen, std::sync::atomic::Ordering::AcqRel) != seen {
        return;
    }
    let page: &tauri::Webview = main.as_ref();
    if seen {
        let _ = page.show();
        // The window got the focus while its page could not take it.
        if !opening && main.is_focused().unwrap_or(false) {
            let _ = page.set_focus();
        }
    } else {
        let _ = page.hide();
    }
}

pub fn open_main(app: &AppHandle, page: Option<&str>) -> Result<(), &'static str> {
    let main = app.get_webview_window("main").ok_or(UI_ERROR)?;
    if let Some(page) = page {
        let valid = matches!(
            page.split('/').next(),
            Some("home" | "settings" | "history" | "dictionary")
        ) && page
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'/'));
        if !valid {
            return Err("invalid_setting");
        }
        let hash = serde_json::to_string(&format!("#{page}")).map_err(|_| UI_ERROR)?;
        main.eval(format!("location.hash = {hash}"))
            .map_err(|_| UI_ERROR)?;
    }
    #[cfg(windows)]
    rest_page(app, true);
    main.unminimize().map_err(|_| UI_ERROR)?;
    main.show().map_err(|_| UI_ERROR)?;
    // Restoring a closed window can report a size before it is shown, which puts the page to rest.
    #[cfg(windows)]
    rest_page(app, true);
    main.set_focus().map_err(|_| UI_ERROR)
}

pub fn sync_pill(app: &AppHandle, state: State, mode: PillMode) {
    super::tray::refresh(app);
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let Some(pill) = app.get_webview_window("pill") else {
            return;
        };
        let _ = pill.set_ignore_cursor_events(state != State::Recording);
        // The Translate window shows its dictation itself, and the pill would lie over its Stop key.
        let shown_there = state != State::Idle
            && app.try_state::<std::sync::Arc<super::core::Core>>().is_some_and(|core| core.quick_records())
            && quick_in_front(&app);
        if shown_there || state == State::Idle && mode == PillMode::OnDemand {
            let _ = pill.hide();
            return;
        }
        if let Some(monitor) = app
            .cursor_position()
            .ok()
            .and_then(|cursor| app.monitor_from_point(cursor.x, cursor.y).ok().flatten())
            .or_else(|| app.primary_monitor().ok().flatten())
        {
            let work = monitor.work_area();
            if let Ok(size) = pill.outer_size() {
                let gap = (24.0 * monitor.scale_factor()).round() as i32;
                let x = work.position.x + (work.size.width as i32 - size.width as i32) / 2;
                let y = work.position.y + work.size.height as i32 - size.height as i32 - gap;
                let _ = pill.set_position(PhysicalPosition::new(x, y));
            }
        }
        let _ = pill.show();
    });
}

fn quick_in_front(app: &AppHandle) -> bool {
    let Some(quick) = app.get_webview_window("quick") else { return false };
    #[cfg(windows)]
    let front = quick.hwnd().is_ok_and(|hwnd| crate::inject::foreground() == Some(hwnd.0 as usize));
    #[cfg(not(windows))]
    let front = quick.is_focused().unwrap_or(false);
    front && quick.is_visible().unwrap_or(false)
}

/// The user went to another window while dictating into the Translate window, or came back.
pub fn quick_focus_changed(app: &AppHandle) {
    let core = app.state::<std::sync::Arc<super::core::Core>>().inner().clone();
    if !core.quick_records() {
        return;
    }
    let app = app.clone();
    // Off the main thread, which other threads need while they hold the session. The pause skips the moment in
    // which a language or input window of Windows is in front.
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        sync_pill(&app, core.state(), core.settings().pill_mode);
    });
}

/// Show the idle pill for a moment (the page shows the new translate label), then hide it again
/// unless the pill is always on or a dictation started meanwhile.
pub fn flash_pill(app: &AppHandle, hold_ms: u64) {
    let app = app.clone();
    std::thread::spawn(move || {
        let core = app.state::<std::sync::Arc<super::core::Core>>().inner().clone();
        sync_pill(&app, State::Idle, PillMode::Always);
        std::thread::sleep(std::time::Duration::from_millis(hold_ms));
        let state = core.state();
        sync_pill(&app, state, core.settings().pill_mode);
    });
}

pub fn interactive(app: &AppHandle, on: bool) -> Result<(), &'static str> {
    app.get_webview_window("pill")
        .ok_or(UI_ERROR)?
        .set_ignore_cursor_events(!on)
        .map_err(|_| UI_ERROR)
}

pub fn private_event(
    app: &AppHandle,
    window: &'static str,
    event: &'static str,
    payload: serde_json::Value,
) {
    let data = json!({"event": event, "payload": payload});
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let Some(window) = app.get_webview_window(window) else { return };
        // Tauri 2.13 sends emit_to events to Any listeners in other webviews.
        // Evaluate this dispatch only inside the destination WebView.
        let script = format!(r#"
          (() => {{
            const event = {data};
            const listeners = window.__internal_unstable_listeners_object_id__?.[event.event] || {{}};
            for (const id of Object.getOwnPropertyNames(listeners)) {{
              window.__TAURI_INTERNALS__.runCallback(listeners[id].handlerId, {{...event, id: Number(id)}});
            }}
          }})()
        "#);
        let _ = window.eval(script);
    });
}

#[cfg(target_os = "macos")]
pub fn sound(start: bool) {
    thread::spawn(move || {
        let _ = std::process::Command::new("/usr/bin/afplay")
            .arg(if start {
                "/System/Library/Sounds/Tink.aiff"
            } else {
                "/System/Library/Sounds/Pop.aiff"
            })
            .status();
    });
}
#[cfg(windows)]
pub fn sound(start: bool) {
    thread::spawn(move || unsafe {
        Beep(if start { 750 } else { 500 }, 50);
    });
}

#[derive(Serialize)]
pub struct UpdateStatus {
    available: bool,
    version: Option<String>,
}

fn updater(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Updater>, &'static str> {
    let (Some(endpoint), Some(key)) = (
        option_env!("AERRA_VOICE_UPDATE_URL"),
        option_env!("AERRA_VOICE_UPDATE_PUBKEY"),
    ) else {
        return Ok(None);
    };
    let endpoint = url::Url::parse(endpoint).map_err(|_| "network_error")?;
    if endpoint.scheme() != "https" || key.trim().is_empty() {
        return Err("network_error");
    }
    app.updater_builder()
        .pubkey(key)
        .endpoints(vec![endpoint])
        .map_err(|_| "network_error")?
        .build()
        .map(Some)
        .map_err(|_| "network_error")
}

pub async fn check_update(app: &AppHandle) -> Result<UpdateStatus, &'static str> {
    if super::startup::packaged() {
        // The Microsoft Store updates its package, and package files are read-only.
        return Err("update_store");
    }
    let update = match updater(app)? {
        Some(updater) => updater.check().await.map_err(|_| "network_error")?,
        None => return Err("update_unavailable"),
    };
    let version = update.map(|update| update.version);
    if let Some(version) = &version {
        let _ = app.emit("update_available", json!({"version": version}));
    }
    Ok(UpdateStatus {
        available: version.is_some(),
        version,
    })
}

pub async fn install_update(app: &AppHandle) -> Result<(), &'static str> {
    if super::startup::packaged() {
        return Err("update_store");
    }
    static DOWNLOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _download = DOWNLOAD.try_lock().map_err(|_| "update_busy")?;
    let core = app.state::<Arc<Core>>();
    if matches!(core.state(), State::Recording | State::Transcribing) {
        return Err("cancelled");
    }
    let update = updater(app)?
        .ok_or("network_error")?
        .check()
        .await
        .map_err(|_| "network_error")?
        .ok_or("network_error")?;
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|_| "network_error")?;
    let _reservation = core.reserve_update()?;
    core.restore_audio();
    if !crate::inject::wait_for_restore().await {
        return Err("cancelled");
    }
    update.install(bytes).map_err(|_| "network_error")?;
    app.restart();
}

/// Help pages and the report email the interface may open, by name. The webview never passes a URL itself.
pub(crate) fn link_url(link: &str) -> Option<&'static str> {
    Some(match link {
        "openrouter" => "https://openrouter.ai/",
        "openrouter_keys" => "https://openrouter.ai/settings/keys",
        "openrouter_credits" => "https://openrouter.ai/settings/credits",
        "privacy" => "https://voice.aerra.io/privacy",
        // Store policy 11.16. The user writes and sends the email: nothing is attached for them.
        "report_ai" => concat!(
            "mailto:contact.aerra.ai@gmail.com?subject=Aerra%20Voice%20",
            env!("CARGO_PKG_VERSION"),
            "%3A%20AI%20output"
        ),
        _ => return None,
    })
}

/// Open a page from `link_url` in the default browser, or the email in the mail program.
pub fn open_link(link: &str) -> Result<(), &'static str> {
    let url = link_url(link).ok_or("invalid_setting")?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (verb, target) = (wide("open"), wide(url));
        // ShellExecuteW reports success with a value above 32.
        let result = unsafe {
            ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
        };
        if result as isize <= 32 {
            return Err("open_failed");
        }
    }
    #[cfg(target_os = "macos")]
    std::process::Command::new("open")
        .arg(url)
        .status()
        .ok()
        .filter(|status| status.success())
        .ok_or("open_failed")?;
    Ok(())
}

#[cfg(test)]
mod link_tests {
    use super::link_url;

    #[test]
    fn only_known_https_pages_open() {
        for name in ["openrouter", "openrouter_keys", "openrouter_credits"] {
            assert!(link_url(name).unwrap().starts_with("https://openrouter.ai/"));
        }
        assert_eq!(link_url("privacy"), Some("https://voice.aerra.io/privacy"));
        assert_eq!(link_url("https://example.com"), None);
        assert_eq!(link_url(""), None);
    }

    #[test]
    fn an_ai_report_carries_the_version_and_no_text() {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            link_url("report_ai").unwrap(),
            format!("mailto:contact.aerra.ai@gmail.com?subject=Aerra%20Voice%20{version}%3A%20AI%20output")
        );
    }
}

const BUBBLE_WIDTH: f64 = 360.0;
/// The tallest the popup grows (the page sizes itself up to this).
const BUBBLE_MAX_HEIGHT: f64 = 420.0;

/// Show the translation popup next to the cursor, inside the monitor's work area.
pub fn show_bubble(app: &AppHandle, payload: serde_json::Value) {
    let _ = app.emit_to("bubble", "translation_ready", payload);
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let Some(bubble) = app.get_webview_window("bubble") else {
            return;
        };
        if let Some((cursor, monitor)) = app.cursor_position().ok().and_then(|c| {
            app.monitor_from_point(c.x, c.y).ok().flatten().map(|m| (c, m))
        }) {
            let scale = monitor.scale_factor();
            let work = monitor.work_area();
            let (w, h) = ((BUBBLE_WIDTH * scale) as i32, (BUBBLE_MAX_HEIGHT * scale) as i32);
            let offset = (12.0 * scale) as i32;
            let right = work.position.x + work.size.width as i32;
            let bottom = work.position.y + work.size.height as i32;
            let x = (cursor.x as i32 + offset).min(right - w).max(work.position.x);
            let y = (cursor.y as i32 + offset).min(bottom - h).max(work.position.y);
            let _ = bubble.set_position(PhysicalPosition::new(x, y));
        }
        let _ = bubble.show();
    });
}

const QUICK_WIDTH: f64 = 520.0;
const QUICK_HEIGHT: f64 = 340.0;

#[cfg(windows)]
mod quick_input {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{SC_KEYMENU, WM_NCDESTROY, WM_SYSCOMMAND},
        },
    };

    pub(super) fn install(window: &tauri::WebviewWindow) -> tauri::Result<()> {
        let hwnd = window.hwnd()?.0;
        if unsafe { SetWindowSubclass(hwnd, Some(handle), 1, 0) } == 0 {
            eprintln!("Quick window menu guard unavailable");
        }
        Ok(())
    }

    // Only the bare Alt menu command is meaningless in this frameless editor.
    // Forward language changes, Alt+Space, Alt+F4 and every key event unchanged.
    fn empty_menu(msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
        msg == WM_SYSCOMMAND && wp & 0xfff0 == SC_KEYMENU as usize && lp == 0
    }

    unsafe extern "system" fn handle(
        hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _: usize,
    ) -> LRESULT {
        if empty_menu(msg, wp, lp) {
            return 0;
        }
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(handle), id);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }

    #[test]
    fn windows_language_and_system_commands_pass_through() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        assert!(empty_menu(WM_SYSCOMMAND, SC_KEYMENU as usize, 0));
        assert!(!empty_menu(WM_SYSCOMMAND, SC_KEYMENU as usize, 32));
        assert!(!empty_menu(WM_SYSCOMMAND, SC_CLOSE as usize, 0));
        for msg in [WM_INPUTLANGCHANGE, WM_INPUTLANGCHANGEREQUEST, WM_SYSKEYDOWN, WM_SYSKEYUP] {
            assert!(!empty_menu(msg, SC_KEYMENU as usize, 0));
        }
    }
}

/// Show the quick-translate window centred on the monitor with the cursor, focused for typing.
pub fn show_quick(app: &AppHandle) {
    open_saved(app, None);
}

pub fn open_saved(app: &AppHandle, item: Option<crate::history::Item>) {
    open_quick(app, item, None);
}

pub fn open_selection(app: &AppHandle, item: crate::history::Item, source: usize) {
    open_quick(app, Some(item), Some(source));
}

#[cfg(windows)]
thread_local! {
    static QUICK_SOURCE: std::cell::Cell<Option<(usize, u32)>> = const { std::cell::Cell::new(None) };
}

#[cfg(windows)]
fn source_pid(window: usize) -> u32 {
    let mut pid = 0;
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(window as _, &mut pid) };
    pid
}

fn dismiss_quick(app: &AppHandle, quick: &tauri::WebviewWindow) {
    crate::translate::clear_parts();
    let _ = app.emit_to("quick", "quick_hidden", ());
    #[cfg(windows)]
    if let Some((window, pid)) = QUICK_SOURCE.take() {
        // Never undo Alt+Tab or a click into another application.
        if pid != 0 && source_pid(window) == pid
            && quick.hwnd().is_ok_and(|hwnd| crate::inject::foreground() == Some(hwnd.0 as usize))
        {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(window as _) };
        }
    }
    let _ = quick.hide();
}

fn open_quick(app: &AppHandle, item: Option<crate::history::Item>, source: Option<usize>) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let Some(quick) = app.get_webview_window("quick") else {
            return;
        };
        // A temporary WebView blur must not make a rapid reopen toggle closed.
        #[cfg(windows)]
        let active = quick.hwnd().is_ok_and(|hwnd| crate::inject::foreground() == Some(hwnd.0 as usize));
        #[cfg(not(windows))]
        let active = true;
        if item.is_none() && active && quick.is_visible().unwrap_or(false) {
            // The hotkey again closes it, like a toggle.
            dismiss_quick(&app, &quick);
            return;
        }
        let mut big = false;
        if let Some(monitor) = app
            .cursor_position()
            .ok()
            .and_then(|c| app.monitor_from_point(c.x, c.y).ok().flatten())
            .or_else(|| app.primary_monitor().ok().flatten())
        {
            let scale = monitor.scale_factor();
            let work = monitor.work_area();
            let (w, h) = quick.outer_size()
                .map(|size| (size.width as i32, size.height as i32))
                .unwrap_or(((QUICK_WIDTH * scale) as i32, (QUICK_HEIGHT * scale) as i32));
            let x = work.position.x + (work.size.width as i32 - w).max(0) / 2;
            let y = work.position.y + (work.size.height as i32 - h).max(0) / 3;
            // On the whole screen it stays so. A move would give it the small size back, so it only moves to
            // another monitor, and takes that one whole.
            big = quick.is_maximized().unwrap_or(false);
            let here = quick.current_monitor().ok().flatten().is_some_and(|m| m.position() == monitor.position());
            if !big || !here {
                let _ = quick.set_position(PhysicalPosition::new(x, y));
            }
        }
        let mut payload = serde_json::json!(item);
        if let Some(window) = source {
            // The user may have switched apps while the main thread was busy.
            if crate::inject::foreground() != Some(window) {
                return;
            }
            payload["from_selection"] = serde_json::json!(true);
        }
        #[cfg(windows)]
        QUICK_SOURCE.set(source.map(|window| (window, source_pid(window))));
        crate::translate::clear_parts();
        let _ = quick.show();
        if big && !quick.is_maximized().unwrap_or(true) {
            let _ = quick.maximize();
        }
        let _ = quick.set_focus();
        private_event(&app, "quick", "quick_open", payload);
    });
}

/// Give the Translate window its focus back after its microphone dictation, if it is open.
pub fn refocus_quick(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(quick) = app.get_webview_window("quick") {
            if quick.is_visible().unwrap_or(false) {
                let _ = quick.set_focus();
            }
        }
    });
}

pub fn hide_quick(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window("quick") {
            dismiss_quick(&app, &window);
        }
    });
}

pub fn hide_bubble(app: &AppHandle) {
    // Reading aloud must not go on in a hidden window.
    let _ = app.emit_to("bubble", "bubble_hidden", ());
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(window) = app.get_webview_window("bubble") {
            let _ = window.hide();
        }
    });
}
