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

pub fn setup(app: &App, core: &Arc<Core>) -> Result<(), Box<dyn std::error::Error>> {
    let main = WebviewWindowBuilder::new(app, "main", WebviewUrl::App(PathBuf::from("index.html")))
        .title("Aerra Voice")
        .inner_size(960.0, 680.0)
        .min_inner_size(720.0, 520.0)
        .visible(false)
        .build()?;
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
        .build()?;
    pill.set_ignore_cursor_events(true)?;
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
    main.unminimize().map_err(|_| UI_ERROR)?;
    main.show().map_err(|_| UI_ERROR)?;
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
        if state == State::Idle && mode == PillMode::OnDemand {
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
