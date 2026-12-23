#[cfg(windows)]
pub mod captions;
#[cfg(windows)]
pub(crate) mod caption_window;
#[cfg(windows)]
mod caption_memory;
#[cfg(windows)]
mod caption_history;
#[cfg(windows)]
mod study;
#[cfg(windows)]
mod prompt_field;
mod commands;
mod core;
#[cfg(windows)]
mod context;
#[cfg(windows)]
mod corrections;
mod destination;
mod profile;
#[cfg(windows)]
pub(crate) mod navigation;
mod editor;
mod local_translation;
mod hardware;
mod live_typing;
mod quick_typing;
#[cfg(windows)]
pub(crate) mod layout;
mod shell;
mod startup;
mod tray;
#[cfg(windows)]
mod tray_style;

use self::core::Core;
use std::sync::Arc;
#[cfg(windows)]
use std::{io, path::PathBuf};
use tauri::{Manager, RunEvent, WindowEvent};

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            let _ = shell::open_main(app, None);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--background"]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            let root = app.path().data_dir()?;
            #[cfg(windows)]
            let root = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| io::Error::other("Missing APPDATA"))?;
            let core = Core::open(
                app.handle().clone(),
                root.join("AerraVoice"),
                root.join("VoiceTyper"),
            )?;
            app.manage(Arc::clone(&core));
            shell::setup(app, &core)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(windows)]
            if matches!(window.label(), "captions" | "caption-ink") {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    caption_window::close(window.app_handle(), None);
                } else if matches!(event, WindowEvent::Destroyed) {
                    caption_window::close(window.app_handle(), None);
                }
            }
            // The indicator stands in for the Translate window's own status only while another window is in front.
            if window.label() == "quick" && matches!(event, WindowEvent::Focused(_)) {
                shell::quick_focus_changed(window.app_handle());
            }
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                    #[cfg(windows)]
                    shell::rest_page(window.app_handle(), false);
                }
                // Minimised and restored windows report a new size.
                #[cfg(windows)]
                if matches!(event, WindowEvent::Resized(_)) {
                    shell::rest_page(window.app_handle(), false);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            #[cfg(windows)]
            caption_window::caption_status,
            #[cfg(windows)]
            caption_window::caption_keep,
            #[cfg(windows)]
            caption_window::caption_log,
            #[cfg(windows)]
            study::study_languages,
            #[cfg(windows)]
            study::study_translate,
            #[cfg(windows)]
            study::study_words,
            #[cfg(windows)]
            caption_window::speak_caption,
            #[cfg(windows)]
            caption_window::list_caption_apps,
            #[cfg(windows)]
            caption_window::start_captions,
            #[cfg(windows)]
            caption_window::toggle_captions,
            #[cfg(windows)]
            caption_window::control_captions,
            #[cfg(windows)]
            caption_window::caption_layout,
            commands::get_settings,
            commands::update_settings,
            commands::get_status,
            commands::list_microphones,
            commands::start_mic_test,
            commands::stop_mic_test,
            commands::list_models,
            commands::list_cloud_models,
            commands::get_cleanup_prompts,
            commands::list_cleanup_models,
            commands::download_model,
            commands::cancel_download,
            commands::delete_model,
            commands::has_api_key,
            commands::set_api_key,
            commands::delete_api_key,
            commands::check_api_key,
            commands::capture_hotkey,
            commands::capture_key,
            commands::cancel_capture,
            commands::reopen_translation,
            #[cfg(windows)]
            commands::corrections,
            commands::get_history,
            commands::delete_history_item,
            commands::clear_history,
            commands::translation_cache_size,
            commands::clear_translation_cache,
            commands::get_stats,
            commands::copy_text,
            commands::start_dictation,
            commands::lock_dictation,
            commands::stop_dictation,
            commands::cancel_dictation,
            commands::set_pill_interactive,
            commands::open_main_window,
            commands::open_link,
            commands::quick_dictation,
            commands::check_update,
            commands::install_update,
            commands::list_translate_languages,
            commands::replace_with_translation,
            commands::close_bubble,
            commands::list_speech_models,
            commands::set_default_voice,
            commands::speak_text,
            commands::quick_translate,
            commands::quick_translate_part,
            commands::stop_quick_translation,
            commands::quick_estimate,
            commands::keep_quick_translation,
            #[cfg(windows)]
            layout::quick::quick_layout_suggest,
            #[cfg(windows)]
            layout::quick::quick_layout_applied,
            commands::lookup_term,
            commands::alternatives_available,
            commands::translation_options,
            commands::ipa_text,
            commands::close_quick,
        ])
        .build(tauri::generate_context!())
        .expect("Aerra Voice setup");
    app.run(|app, event| {
        #[cfg(target_os = "macos")]
        match &event {
            RunEvent::Reopen { .. } => {
                let _ = shell::open_main(app, None);
            }
            RunEvent::Exit => {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    core.shutdown_editor();
                }
            }
            _ => {}
        }
        if let RunEvent::ExitRequested { api, code, .. } = event {
            if let Some(core) = app.try_state::<Arc<Core>>() {
                if !core.inner().prepare_exit(code.unwrap_or(0)) {
                    api.prevent_exit();
                }
            }
        }
    });
}
