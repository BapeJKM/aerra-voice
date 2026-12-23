use super::{
    core::{lock, Core, IpcError, IpcResult, Status},
    shell,
};
use crate::{
    audio::{self, Microphone},
    engines::{self, CloudModel},
    history::{Item, Stats},
    hotkey::{Action, Captured},
    inject,
    models::ModelInfo,
    secrets,
    settings::{Provider, Settings},
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::{AppHandle, State};

type AppCore<'a> = State<'a, Arc<Core>>;

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> IpcResult<T> + Send + 'static,
) -> IpcResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| IpcError::from("state_error"))?
}

#[tauri::command]
pub fn get_cleanup_prompts() -> Value {
    serde_json::json!({"standard":crate::postprocess::STANDARD,"tuned":crate::postprocess::TUNED})
}

#[tauri::command]
pub async fn get_settings(core: AppCore<'_>, window: tauri::WebviewWindow) -> IpcResult<Settings> {
    let pill = window.label() != "main";
    let core = Arc::clone(core.inner());
    blocking(move || {
        let settings = core.settings();
        if !pill {
            core.report_storage_state();
            // The release smoke check waits for the main webview to connect.
            #[cfg(target_os = "macos")]
            if std::env::args_os().any(|arg| arg == "--smoke-test") {
                println!("main-webview-connected");
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
        }
        Ok(if pill {
            Core::pill_settings(settings)
        } else {
            settings
        })
    })
    .await
}

#[tauri::command]
pub async fn update_settings(core: AppCore<'_>, window: tauri::WebviewWindow, patch: Value) -> IpcResult<Settings> {
    let core = Arc::clone(core.inner());
    let main = window.label() == "main";
    if !main && ["/translate/prompts", "/translate/cloud_glossary", "/translate/cache_parts",
        "/save_history", "/use_dictionary", "/cloud_dictionary"].iter().any(|key| patch.pointer(key).is_some()) {
        return Err("invalid_setting".into());
    }
    blocking(move || core.update(patch).map(|s| if main { s } else { Core::pill_settings(s) })).await
}

#[tauri::command]
pub async fn get_status(core: AppCore<'_>) -> IpcResult<Status> {
    let core = Arc::clone(core.inner());
    blocking(move || Ok(core.status())).await
}

#[tauri::command]
pub async fn list_microphones() -> IpcResult<Vec<Microphone>> {
    blocking(|| audio::microphones().map_err(Into::into)).await
}

#[tauri::command]
pub async fn start_mic_test(core: AppCore<'_>) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.audio.mic_test(true).map_err(Into::into)).await
}

#[tauri::command]
pub async fn stop_mic_test(core: AppCore<'_>) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.audio.mic_test(false).map_err(Into::into)).await
}

#[tauri::command]
pub async fn list_models(core: AppCore<'_>, editing: Option<bool>, preview: Option<bool>, translating: Option<bool>) -> IpcResult<Vec<ModelInfo>> {
    let core = Arc::clone(core.inner());
    blocking(move || Ok(if translating.unwrap_or(false) {
        core.models.filtered_catalog(None, preview.unwrap_or(false), true)
    } else if preview.unwrap_or(false) {
        core.models.catalog(editing, true)
    } else {
        core.models.list(editing)
    })).await
}

#[tauri::command]
pub async fn list_cleanup_models(core: AppCore<'_>) -> IpcResult<Vec<CloudModel>> {
    let core = Arc::clone(core.inner());
    blocking(move || Ok(core.engines.cloud.list_cleanup_models()?)).await
}

#[tauri::command]
pub async fn list_cloud_models(core: AppCore<'_>) -> IpcResult<Vec<CloudModel>> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        let (models, partial) = core
            .engines
            .cloud
            .list_cloud_models(&core.settings().cloud_model)?;
        if partial {
            core.notify("info", "catalog_partial");
        }
        core.refresh_tray();
        Ok(models)
    })
    .await
}

#[tauri::command]
pub fn download_model(core: AppCore<'_>, id: String) -> IpcResult<()> {
    let listener = Arc::downgrade(core.inner());
    core.models
        .download(
            &id,
            Arc::new(move |event| {
                if let Some(core) = listener.upgrade() {
                    core.model_event(event);
                }
            }),
        )
        .map_err(Into::into)
}

#[tauri::command]
pub fn cancel_download(core: AppCore<'_>, id: String) -> IpcResult<()> {
    core.models.cancel(&id).map_err(Into::into)
}

#[tauri::command]
pub async fn delete_model(core: AppCore<'_>, id: String) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        core.delete_model(&id)?;
        core.emit_status();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn has_api_key(provider: Provider) -> IpcResult<bool> {
    blocking(move || Ok(secrets::get(provider)?.is_some())).await
}

#[tauri::command]
pub async fn set_api_key(core: AppCore<'_>, provider: Provider, key: String) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        secrets::set(provider, &key)?;
        core.emit_status();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn delete_api_key(core: AppCore<'_>, provider: Provider) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        secrets::delete(provider)?;
        core.emit_status();
        Ok(())
    })
    .await
}

#[derive(Serialize)]
pub struct KeyCheck {
    ok: bool,
    message_key: &'static str,
    /// Spend and limit when the key works.
    usage: Option<engines::KeyLimit>,
}

#[tauri::command]
pub async fn check_api_key(provider: Provider) -> IpcResult<KeyCheck> {
    let Provider::Openrouter = provider;
    blocking(|| {
        let result = engines::check_key();
        let message_key = match &result {
            Ok(_) => "key_ok",
            Err("invalid_key") => "invalid_key",
            Err("key_missing") => "key_missing",
            Err("balance_empty") => "balance_empty",
            Err("rate_limited") => "rate_limited",
            Err(_) => "network_error",
        };
        Ok(KeyCheck {
            ok: result.is_ok(),
            message_key,
            usage: result.ok(),
        })
    })
    .await
}

#[tauri::command]
pub async fn capture_hotkey(
    core: AppCore<'_>,
    app: AppHandle,
    ticket: u64,
) -> IpcResult<Vec<String>> {
    let core = Arc::clone(core.inner());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let receiver = core.hook.capture(ticket)?;
    blocking(move || {
        while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
            let Ok(event) = receiver.recv_timeout(remaining) else {
                break;
            };
            match event {
                Captured::Preview(label) => shell::private_event(
                    &app,
                    "main",
                    "hotkey_preview",
                    serde_json::json!({ "ticket":ticket,"label": label }),
                ),
                Captured::Finished(keys) => return Ok(keys),
                Captured::Cancelled => return Err("cancelled".into()),
            }
        }
        let _ = core.hook.cancel_capture(ticket);
        Err("cancelled".into())
    })
    .await
}

#[tauri::command]
pub fn capture_key(core: AppCore<'_>, ticket: u64, id: String, down: bool) -> IpcResult<()> {
    core.hook.capture_key(ticket, &id, down).map_err(Into::into)
}

#[tauri::command]
pub fn cancel_capture(core: AppCore<'_>, ticket: u64) -> IpcResult<()> {
    core.hook.cancel_capture(ticket).map_err(Into::into)
}

#[tauri::command]
pub async fn reopen_translation(app: AppHandle, core: AppCore<'_>, id: String) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        let mut history = lock(&core.history);
        history.refresh().map_err(|_| "history_io")?;
        let item = history.translation(&id).ok_or("history_io")?;
        drop(history);
        shell::open_saved(&app, Some(item));
        Ok(())
    }).await
}

#[cfg(windows)]
#[tauri::command]
pub async fn corrections(window: tauri::WebviewWindow, core: AppCore<'_>,
    action: super::corrections::Action) -> IpcResult<super::corrections::State> {
    if window.label() != "main" { return Err("correction_unavailable".into()); }
    let core = Arc::clone(core.inner());
    blocking(move || core.change_corrections(action)).await
}

#[tauri::command]
pub async fn get_history(window: tauri::WebviewWindow, core: AppCore<'_>, limit: Option<usize>, offset: Option<usize>) -> IpcResult<Vec<Item>> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        let mut history = lock(&core.history);
        history.refresh().map_err(|_| "history_io")?;
        let (start, count) = (offset.unwrap_or(0), limit.unwrap_or(500));
        Ok(match window.label() {
            "quick" => history.translations().skip(start).take(count).cloned().collect(),
            "main" => history.page(start, count),
            _ => return Err("invalid_setting".into()),
        })
    }).await
}

#[tauri::command]
pub async fn delete_history_item(core: AppCore<'_>, id: String) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        let mut history = lock(&core.history);
        history.delete(&id).map_err(|_| "history_io")?;
        #[cfg(windows)]
        lock(&core.recent).forget(&id);
        drop(history);
        crate::translate::clear_parts();
        core.invalidate_quick_history();
        core.refresh_tray();
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn translation_cache_size() -> usize { crate::translate::part_count() }

#[tauri::command]
pub fn clear_translation_cache() { crate::translate::clear_parts(); }

#[tauri::command]
pub async fn clear_history(core: AppCore<'_>) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.clear_history()).await
}

#[tauri::command]
pub async fn get_stats(core: AppCore<'_>) -> IpcResult<Stats> {
    let core = Arc::clone(core.inner());
    blocking(move || Ok(lock(&core.history).stats())).await
}

#[tauri::command]
pub async fn copy_text(core: AppCore<'_>, text: String) -> IpcResult<()> {
    let hwnd = core.clipboard_owner()?;
    blocking(move || inject::copy(hwnd, &text).map_err(Into::into)).await
}

#[tauri::command]
pub async fn list_translate_languages(core: AppCore<'_>) -> IpcResult<Vec<String>> {
    let tr = core.settings().translate;
    if tr.local_model.is_some() {
        return Ok(crate::translate::CODES.iter().map(|(name, _)| name.to_string()).collect());
    }
    let saved = tr.favorites;
    // Offline: the saved favorites keep the pickers usable.
    blocking(move || Ok(crate::translate::languages().unwrap_or(saved))).await
}

#[tauri::command]
pub async fn replace_with_translation(core: AppCore<'_>, id: String) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.replace_with_translation(&id).map_err(Into::into)).await
}

#[tauri::command]
pub async fn list_speech_models(core: AppCore<'_>) -> IpcResult<Vec<engines::SpeechModel>> {
    let core = Arc::clone(core.inner());
    blocking(move || Ok(core.engines.cloud.list_speech_models()?)).await
}

#[tauri::command]
pub async fn set_default_voice(core: AppCore<'_>, voice: crate::settings::DefaultVoice) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.update(serde_json::json!({"translate":{"default_voice":voice}})).map(|_| ())).await
}

#[tauri::command]
pub async fn speak_text(
    core: AppCore<'_>,
    text: String,
    language: Option<String>,
    voice: Option<String>,
) -> IpcResult<tauri::ipc::Response> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        speech_response(&core, &text, language.as_deref(), voice.as_deref())
    })
    .await
}

pub(super) fn speech_response(
    core: &Core,
    text: &str,
    language: Option<&str>,
    voice: Option<&str>,
) -> IpcResult<tauri::ipc::Response> {
    let mut settings = core.settings().translate;
    // A manual ID may have been entered before the list arrived.
    // Use the local catalog when available. Never wait for a refresh to play audio.
    if let Some(id) = &settings.speech_model {
        if let Some(format) = core.engines.cloud.cached_speech_format(id) {
            settings.speech_format = format;
        }
    }
    crate::translate::speak(text, language, voice, &settings)
        .map(tauri::ipc::Response::new)
        .map_err(Into::into)
}

/// Quick-translate window: `{ id, translation, detected, target }`. `on_text` gets the text as it is written.
#[tauri::command]
pub async fn quick_translate(
    core: AppCore<'_>,
    text: String,
    source: Option<String>,
    target: Option<String>,
    group: Option<String>,
    id: Option<String>,
    on_text: tauri::ipc::Channel<String>,
) -> IpcResult<Value> {
    let core = Arc::clone(core.inner());
    let session = crate::translate::part_session();
    let settings = core.settings();
    let cancel = core.quick_request(id);
    blocking(move || {
        let show = |text: &str| { let _ = on_text.send(text.to_owned()); };
        core.quick_translate(&text, source.as_deref(), target.as_deref(), group, session, settings, cancel, show)
            .map_err(Into::into)
    })
    .await
}

/// One part of a long text in the Translate window: `{ text, detected, target }`. `on_text` gets the text as it is written.
#[tauri::command]
pub async fn quick_translate_part(
    core: AppCore<'_>,
    text: String,
    source: Option<String>,
    target: String,
    context: Option<Value>,
    fresh: Option<bool>,
    id: String,
    on_text: tauri::ipc::Channel<String>,
) -> IpcResult<Value> {
    let core = Arc::clone(core.inner());
    let session = crate::translate::part_session();
    let cancel = core.quick_request(Some(id));
    blocking(move || {
        let show = |text: &str| { let _ = on_text.send(text.to_owned()); };
        core.quick_part(&text, source.as_deref(), &target, context, fresh.unwrap_or(false), session, &cancel, show).map_err(Into::into)
    })
    .await
}

/// Expected milliseconds until the first words of a translation, null when nothing is known about the model.
#[tauri::command]
pub fn quick_estimate(core: AppCore<'_>, chars: usize) -> Option<u64> { core.quick_estimate(chars) }

/// Ends a request of the Translate window whose answer is no longer needed.
#[tauri::command]
pub fn stop_quick_translation(core: AppCore<'_>, id: String) { core.stop_quick(&id); }

/// History entry of a text that was translated in parts. Returns its id.
#[tauri::command]
pub async fn keep_quick_translation(
    core: AppCore<'_>,
    text: String,
    translation: String,
    target: String,
    detected: Option<String>,
    group: Option<String>,
) -> IpcResult<String> {
    let core = Arc::clone(core.inner());
    blocking(move || {
        crate::selection::check_translation(&text)?;
        Ok(core.keep_quick(translation, text, target, detected, group, None, &core.settings()))
    })
    .await
}

/// Dictionary entry for the Translate window's dictionary button.
#[tauri::command]
pub async fn lookup_term(core: AppCore<'_>, term: String, source: String, target: String) -> IpcResult<Value> {
    if core.settings().translate.local_model.is_some() { return Err("dict_unavailable".into()); }
    blocking(move || crate::translate::dictionary(&term, &source, &target).map_err(Into::into)).await
}

/// IPA of the English side in the Translate window.
#[tauri::command]
pub fn alternatives_available(core: AppCore<'_>) -> bool {
    core.settings().translate.local_model.is_none() && crate::translate::alternatives_available()
}

#[tauri::command]
pub async fn translation_options(core: AppCore<'_>, selection: String, before: String, after: String, original: String, target: String) -> IpcResult<Vec<String>> {
    if core.settings().translate.local_model.is_some() { return Err("invalid_setting".into()); }
    blocking(move || crate::translate::options(&selection, &before, &after, &original, &target).map_err(Into::into)).await
}

#[tauri::command]
pub async fn ipa_text(core: AppCore<'_>, text: String, variant: String) -> IpcResult<String> {
    if core.settings().translate.local_model.is_some() { return Err("ipa_unavailable".into()); }
    blocking(move || crate::translate::ipa(&text, &variant).map_err(Into::into)).await
}

#[tauri::command]
pub fn close_quick(app: tauri::AppHandle) -> IpcResult<()> {
    super::shell::hide_quick(&app);
    Ok(())
}

#[tauri::command]
pub fn close_bubble(core: AppCore<'_>) -> IpcResult<()> {
    core.close_bubble();
    Ok(())
}

#[tauri::command]
pub async fn start_dictation(core: AppCore<'_>) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.action(Action::Start).map_err(Into::into)).await
}

/// The Translate window's microphone: record, then `stop_dictation` puts the text there.
#[tauri::command]
pub async fn quick_dictation(core: AppCore<'_>) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.start_quick().map_err(Into::into)).await
}

#[tauri::command]
pub fn lock_dictation(core: AppCore<'_>) -> IpcResult<()> {
    core.lock_dictation().map_err(Into::into)
}

#[tauri::command]
pub fn stop_dictation(core: AppCore<'_>) -> IpcResult<()> {
    core.inner().action(Action::Stop).map_err(Into::into)
}

#[tauri::command]
pub async fn cancel_dictation(core: AppCore<'_>) -> IpcResult<()> {
    let core = Arc::clone(core.inner());
    blocking(move || core.action(Action::Cancel).map_err(Into::into)).await
}

#[tauri::command]
pub fn set_pill_interactive(app: AppHandle, on: bool) -> IpcResult<()> {
    shell::interactive(&app, on).map_err(Into::into)
}

#[tauri::command]
pub fn open_main_window(app: AppHandle, page: Option<String>) -> IpcResult<()> {
    shell::open_main(&app, page.as_deref()).map_err(Into::into)
}

/// Open one of the fixed help pages in the default browser. The page sends a name, never a URL.
#[tauri::command]
pub fn open_link(link: String) -> IpcResult<()> {
    shell::open_link(&link).map_err(Into::into)
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> IpcResult<shell::UpdateStatus> {
    shell::check_update(&app).await.map_err(Into::into)
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> IpcResult<()> {
    shell::install_update(&app).await.map_err(Into::into)
}
