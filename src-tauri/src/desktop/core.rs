use crate::{
    audio::{self, Audio, SAMPLE_RATE, TAIL},
    ducking,
    engines::{EngineBank, Gpu},
    eta::Estimates,
    history::{History, Item},
    hotkey::{self, Action, Hook},
    inject,
    models::{self, ModelEvent, ModelStore},
    postprocess, secrets,
    selection::{self, Mode, Next, Output},
    settings::{Engine, HotkeyMode, OutputMode, Settings, SettingsStore},
    translate::{self, Target},
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tauri_plugin_autostart::ManagerExt;

use super::{live_typing::LiveTyping, shell};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Recording,
    Transcribing,
    Error,
}

#[derive(Clone, Serialize)]
pub struct Status {
    state: State,
    locked: bool,
    engine: Engine,
    engine_ready: bool,
    not_ready_key: Option<&'static str>,
    hotkey_label: String,
    translate_label: String,
    gpu: Gpu,
    hardware: super::hardware::Hardware,
    version: &'static str,
}

pub struct Core {
    app: AppHandle,
    settings: Mutex<SettingsStore>,
    pub history: Mutex<History>,
    pub models: ModelStore,
    pub engines: EngineBank,
    pub audio: Audio,
    pub hook: Hook,
    ducking: Mutex<Option<ducking::Guard>>,
    estimates: Mutex<Estimates>,
    hardware: super::hardware::Hardware,
    editor: Mutex<super::editor::Editor>,
    session: Mutex<Session>,
    paused: AtomicBool,
    loading: Mutex<[bool; 2]>,
    warmup: Mutex<Arc<AtomicBool>>,
    cancellation: Mutex<Arc<AtomicBool>>,
    clipboard_owner: AtomicUsize,
    log: Mutex<Log>,
    bubble: Mutex<Option<Bubble>>,
}

/// Collapses a Ctrl+A selection when a translate run ends without replacing it.
struct Collapse {
    armed: bool,
    window: usize,
}

impl Drop for Collapse {
    fn drop(&mut self) {
        if self.armed && inject::foreground() == Some(self.window) {
            inject::collapse_selection();
        }
    }
}

/// The translation the popup shows, and the window "Replace" pastes into.
struct Bubble {
    id: String,
    text: String,
    /// Where Replace pastes.
    window: usize,
    /// The foreground window when the popup opened; leaving it closes the popup.
    watch: Option<usize>,
}

impl Core {
    /// Hide the popup when the user moves to another app (it never takes focus itself).
    fn check_bubble_focus(&self) {
        let gone = lock(&self.bubble)
            .as_ref()
            .is_some_and(|b| inject::foreground() != b.watch);
        if gone {
            self.close_bubble();
        }
    }

    /// Ctrl+Alt+L: the next favorite becomes the target; the pill flashes the new label.
    pub fn next_language(&self) -> Result<(), &'static str> {
        let patch = translate::next_language_patch(&self.settings().translate);
        self.update(patch).map_err(|e| e.code)?;
        if lock(&self.session).state == State::Idle {
            shell::flash_pill(&self.app);
        }
        Ok(())
    }

    pub fn close_bubble(&self) {
        if lock(&self.bubble).take().is_some() {
            shell::hide_bubble(&self.app);
        }
    }
}

#[derive(Default)]
struct Session {
    state: State,
    locked: bool,
    installing_update: bool,
    exiting: bool,
    generation: u64,
    recording: Option<Recording>,
    live_target: Option<usize>,
    stop_id: u64,
    pending_stop: Option<PendingStop>,
    /// A text translation (not a dictation) is running: the pill shows its own animation.
    translating: bool,
    /// How long the current error stays on the pill.
    error_hold_ms: u64,
}

#[derive(Clone, Copy)]
struct PendingStop {
    id: u64,
    at: Instant,
    trigger: StopTrigger,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopTrigger {
    Limit,
    Button,
    HotkeyPress,
    HotkeyRelease,
    Toggle,
}

pub struct UpdateReservation<'a>(&'a Mutex<Session>);

impl Session {
    // A second lock press after PTT release commits the recording, just like Stop.
    fn toggle_lock(&mut self, held: bool) -> Option<bool> {
        if self.state != State::Recording
            || self.pending_stop.is_some()
            || self.recording.as_ref()?.settings.hotkey.mode != HotkeyMode::Ptt
        {
            return None;
        }
        if !held && !self.locked {
            return None;
        }
        self.locked = !self.locked;
        Some(!held)
    }

    fn should_stop(&self, trigger: StopTrigger) -> bool {
        self.state == State::Recording
            && self.recording.is_some()
            && self.pending_stop.is_none_or(|stop| {
                trigger == StopTrigger::Button
                    && matches!(
                        stop.trigger,
                        StopTrigger::HotkeyRelease | StopTrigger::Toggle
                    )
            })
            && match trigger {
                StopTrigger::HotkeyPress => self.locked,
                StopTrigger::HotkeyRelease => !self.locked,
                StopTrigger::Limit | StopTrigger::Button | StopTrigger::Toggle => true,
            }
    }
    fn schedule_stop(&mut self, trigger: StopTrigger) -> u64 {
        self.stop_id = self.stop_id.wrapping_add(1);
        self.pending_stop = Some(PendingStop {
            id: self.stop_id,
            at: Instant::now(),
            trigger,
        });
        self.stop_id
    }

    fn resume_tail(&mut self, press: Action) -> bool {
        if self.state != State::Recording || self.recording.is_none() {
            return false;
        }
        if self.pending_stop.is_some_and(|s| {
            matches!(
                (s.trigger, press),
                (StopTrigger::HotkeyRelease, Action::Press) | (StopTrigger::Toggle, Action::Toggle)
            )
        }) {
            self.pending_stop = None;
            return true;
        }
        false
    }

    fn take_stop(&mut self, generation: u64, id: u64) -> Option<(Recording, Instant)> {
        let stop = self.pending_stop?;
        if self.generation != generation || stop.id != id {
            return None;
        }
        let recording = self.recording.take()?;
        self.pending_stop = None;
        Some((recording, stop.at))
    }

    fn admits_recording(&self) -> bool {
        !self.installing_update
            && !self.exiting
            && !matches!(self.state, State::Recording | State::Transcribing)
    }

    fn reserve_update(session: &Mutex<Self>) -> Result<UpdateReservation<'_>, &'static str> {
        let mut current = lock(session);
        if !current.admits_recording() {
            return Err("cancelled");
        }
        current.installing_update = true;
        Ok(UpdateReservation(session))
    }

    fn blocks_quit(&self, code: i32) -> bool {
        code == 0 && matches!(self.state, State::Recording | State::Transcribing)
    }

    fn begin_exit(&mut self, code: i32) -> Option<bool> {
        if self.installing_update && code != tauri::RESTART_EXIT_CODE {
            return None;
        }
        Some(std::mem::replace(&mut self.exiting, true))
    }
}

impl Drop for UpdateReservation<'_> {
    fn drop(&mut self) {
        lock(self.0).installing_update = false;
    }
}

struct Recording {
    target: Option<usize>,
    settings: Settings,
    variants: BTreeMap<String, Vec<String>>,
    live: Option<LiveTyping>,
    /// Dictation with translation: translate before pasting.
    translate: bool,
    /// Started by the Translate window's microphone: the text goes into that window, not pasted.
    to_quick: bool,
}

/// OpenRouter recognition model for the Translate window, the web translator's default.
pub const QUICK_CLOUD_MODEL: &str = "microsoft/mai-transcribe-2.5";

#[derive(Clone, Copy, Debug, Serialize)]
pub struct IpcError {
    pub(super) code: &'static str,
}

pub type IpcResult<T> = Result<T, IpcError>;

impl From<&'static str> for IpcError {
    fn from(code: &'static str) -> Self {
        Self {
            code: translated(code),
        }
    }
}

/// How long a dictation error stays on the pill.
const ERROR_MS: u64 = 1800;
/// Translation errors carry a sentence the user has to read.
const TRANSLATE_ERROR_MS: u64 = 3500;

fn translated(code: &'static str) -> &'static str {
    match code {
        "request_rejected"
        | "cloud_edit_failed"
        | "local_edit_failed"
        | "copied"
        | "invalid_setting"
        | "unknown_model"
        | "model_in_use"
        | "invalid_key"
        | "key_ok"
        | "key_missing"
        | "model_missing"
        | "download_failed"
        | "checksum_mismatch"
        | "no_microphone"
        | "network_error"
        | "cancelled"
        | "device_cpu"
        | "not_recording"
        | "audio_too_large"
        | "rate_limited"
        | "settings_recovered"
        | "history_io"
        | "catalog_partial"
        | "update_unavailable"
        | "update_busy"
        | "finish_dictation"
        | "paste_recovered"
        | "dictation_busy"
        | "recording_limit"
        | "mic_fallback"
        | "translate_too_long"
        | "translate_same_language"
        | "select_text_first"
        | "key_rejected"
        | "balance_empty"
        | "speak_too_long"
        | "focus_lost"
        | "clipboard_unavailable"
        | "release_keys"
        | "clipboard_unsupported_format" => code,
        _ => "state_error",
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn cancel_and_lock<'a>(
    session: &'a Mutex<Session>,
    token: &Mutex<Arc<AtomicBool>>,
) -> MutexGuard<'a, Session> {
    lock(token).store(true, Ordering::Release);
    let session = lock(session);
    // A concurrent start may have replaced the token before we acquired the session.
    lock(token).store(true, Ordering::Release);
    session
}

impl Core {
    pub fn open(app: AppHandle, root: PathBuf, old: PathBuf) -> io::Result<Arc<Self>> {
        let settings =
            SettingsStore::open(&root, Some(&old.join("settings.json")), secrets::import)?;
        let history = History::open(&root, &old).unwrap_or_else(|_| History::pending(&root, &old));
        let notifier = app.clone();
        let audio = Audio::spawn(move |code| {
            let _ = notifier.emit("notify", json!({"level": "error", "key": translated(code)}));
        });
        audio.configure(
            settings.get().microphone.clone(),
            settings.get().preroll_ms,
            &settings.get().gain,
        );
        let (actions, receiver) = mpsc::channel();
        let hook = Hook::spawn(settings.get().hotkey.clone(), actions)?;
        hook.configure_translate(&settings.get().translate)
            .map_err(io::Error::other)?;
        let engines = EngineBank::new(root.clone());
        #[cfg(windows)]
        let engines = {
            let mut engines = engines;
            engines.isolate_gpu(std::env::current_exe()?);
            engines
        };
        let core = Arc::new(Self {
            app,
            audio,
            hook,
            models: ModelStore::new(root.join("models")),
            history: Mutex::new(history),
            hardware: super::hardware::Hardware::detect(engines.adapter()),
            editor: Mutex::default(),
            engines,
            ducking: Mutex::new(None),
            estimates: Mutex::new(Estimates::open(&root)),
            settings: Mutex::new(settings),
            session: Mutex::new(Session::default()),
            paused: AtomicBool::new(false),
            loading: Mutex::default(),
            warmup: Mutex::default(),
            cancellation: Mutex::new(Arc::new(AtomicBool::new(false))),
            clipboard_owner: AtomicUsize::new(0),
            bubble: Mutex::new(None),
            log: Mutex::new(Log {
                directory: root.join("logs"),
            }),
        });
        let weak = Arc::downgrade(&core);
        thread::spawn(move || {
            for action in receiver {
                let Some(core) = weak.upgrade() else { break };
                if let Err(code) = core.action(action) {
                    core.notify("error", code);
                }
            }
        });
        core.verify_selected_model();
        core.prime_typing();
        let weak = Arc::downgrade(&core);
        thread::spawn(move || {
            let mut foreground = None;
            let mut last_reap = Instant::now();
            loop {
                // 34 ms keeps the maximum event rate below 30 Hz.
                thread::sleep(Duration::from_millis(34));
                let Some(core) = weak.upgrade() else { return };
                super::tray::observe(&mut foreground);
                core.check_live_focus();
                core.check_bubble_focus();
                if core.audio.at_limit() {
                    core.stop(StopTrigger::Limit);
                }
                if let Some((level, fallback)) = core.audio.level() {
                    let _ = core
                        .app
                        .emit("mic_level", json!({"level": level,"fallback":fallback}));
                }
                inject::restore_clipboard(false);
                if last_reap.elapsed() >= Duration::from_secs(5) {
                    let settings = core.settings();
                    core.engines.tick(&settings);
                    let ai = settings.ai_cleanup;
                    if let Ok(mut editor) = core.editor.try_lock() {
                        editor.reap(
                            ai.local_model.as_deref().filter(|_| ai.enabled),
                            settings.device,
                        );
                    }
                    last_reap = Instant::now();
                }
            }
        });
        core.log("started", None);
        Ok(core)
    }

    pub fn report_storage_state(&self) {
        if lock(&self.settings).recovered {
            self.notify("error", "settings_recovered");
        }
        if lock(&self.history).needs_reload() {
            self.notify("error", "history_io");
        }
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).get().clone()
    }

    pub fn pill_settings(mut settings: Settings) -> Settings {
        settings.dictionary.clear();
        settings.snippets.clear();
        settings.ai_cleanup.prompt = None;
        settings
    }

    // Warm only the selected local models when Typing becomes active. No mic or network.
    fn prime_typing(self: &Arc<Self>) {
        let s = self.settings();
        let token = Arc::new(AtomicBool::new(false));
        std::mem::replace(&mut *lock(&self.warmup), token.clone()).store(true, Ordering::Release);
        if s.output_mode != OutputMode::Type || self.state() != State::Idle {
            return;
        }
        if s.engine == Engine::Local {
            let core = Arc::clone(self);
            let settings = s.clone();
            let warm = token.clone();
            thread::spawn(move || {
                if core
                    .engines
                    .timing_context(&settings)
                    .is_some_and(|(_, cold)| cold)
                {
                    let _ = core
                        .engines
                        .finalize_cancellable(&[0.0; 4000], &settings, warm);
                }
            });
        }
        if s.ai_cleanup.enabled && s.ai_cleanup.local_model.is_some() {
            let core = Arc::clone(self);
            thread::spawn(move || {
                if let Some(id) = s.ai_cleanup.local_model.as_deref() {
                    if let Ok(mut editor) = core.editor.try_lock() {
                        let _ = editor.prepare(&core.models, id, &s, &token, |_| {});
                    }
                }
            });
        }
    }

    fn verify_selected_model(&self) {
        let model = self.settings().local_model;
        let models = self.models.clone();
        let app = self.app.clone();
        thread::spawn(move || {
            models.is_installed(&model);
            use tauri::Manager;
            if let Some(core) = app.try_state::<Arc<Core>>() {
                core.emit_status();
            }
        });
    }

    pub fn set_clipboard_owner(&self, hwnd: usize) {
        self.clipboard_owner.store(hwnd, Ordering::Release);
    }

    pub fn clipboard_owner(&self) -> Result<usize, &'static str> {
        let hwnd = self.clipboard_owner.load(Ordering::Acquire);
        (hwnd != 0).then_some(hwnd).ok_or("injection_failed")
    }

    pub fn update(&self, patch: Value) -> IpcResult<Settings> {
        let mut store = lock(&self.settings);
        let old = store.get().clone();
        let next = store.preview(patch)?;
        if !models::is_known(&next.local_model) {
            return Err("unknown_model".into());
        }
        let autostart = self.app.autolaunch();
        let autostart_changed = next.autostart != old.autostart;
        if autostart_changed {
            let changed = if next.autostart {
                autostart.enable()
            } else {
                autostart.disable()
            };
            changed.map_err(|_| IpcError::from("autostart_failed"))?;
        }
        let hotkey_changed = next.hotkey != old.hotkey;
        if hotkey_changed {
            if let Err(error) = self.hook.configure(next.hotkey.clone()) {
                if autostart_changed {
                    let _ = if old.autostart {
                        autostart.enable()
                    } else {
                        autostart.disable()
                    };
                }
                return Err(error.into());
            }
        }
        let next = match store.commit(next) {
            Ok(next) => next,
            Err(error) => {
                if autostart_changed {
                    let _ = if old.autostart {
                        autostart.enable()
                    } else {
                        autostart.disable()
                    };
                }
                if hotkey_changed {
                    let _ = self.hook.configure(old.hotkey);
                }
                return Err(error.into());
            }
        };
        if old.translate != next.translate {
            if self.hook.configure_translate(&next.translate).is_err() {
                self.notify("error", "hotkey_unavailable");
            }
        }
        if old.microphone != next.microphone
            || old.preroll_ms != next.preroll_ms
            || old.gain != next.gain
        {
            self.audio
                .configure(next.microphone.clone(), next.preroll_ms, &next.gain);
        }
        shell::private_event(
            &self.app,
            "main",
            "settings_changed",
            json!({"settings": &next}),
        );
        shell::private_event(
            &self.app,
            "pill",
            "settings_changed",
            json!({"settings": Self::pill_settings(next.clone())}),
        );
        // The popup and the quick window show favorites, target and UI language too.
        for window in ["bubble", "quick"] {
            shell::private_event(
                &self.app,
                window,
                "settings_changed",
                json!({"settings": Self::pill_settings(next.clone())}),
            );
        }
        drop(store);
        if old.local_model != next.local_model {
            self.verify_selected_model();
        }
        if old.output_mode != next.output_mode
            || old.device != next.device
            || old.engine != next.engine
            || old.local_model != next.local_model
            || old.ai_cleanup.local_model != next.ai_cleanup.local_model
            || old.ai_cleanup.enabled != next.ai_cleanup.enabled
        {
            use tauri::Manager;
            if let Some(core) = self.app.try_state::<Arc<Core>>() {
                core.inner().prime_typing();
            }
        }
        self.emit_status();
        shell::sync_pill(&self.app, self.state(), next.pill_mode);
        Ok(next)
    }

    pub(super) fn ready(&self, settings: &Settings) -> Result<(), &'static str> {
        match settings.engine {
            Engine::Local => self
                .models
                .is_verified(&settings.local_model)
                .then_some(())
                .ok_or("model_missing"),
            Engine::Openrouter => self.engines.cloud_ready(),
        }
    }

    pub fn state(&self) -> State {
        lock(&self.session).state
    }

    pub fn reserve_update(&self) -> Result<UpdateReservation<'_>, &'static str> {
        Session::reserve_update(&self.session)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn shutdown_editor(&self) {
        lock(&self.warmup).store(true, Ordering::Release);
        lock(&self.editor).reap(None, crate::settings::Device::Cpu);
    }

    pub fn prepare_exit(self: &Arc<Self>, code: i32) -> bool {
        let mut session = lock(&self.session);
        if session.blocks_quit(code) {
            drop(session);
            // Keep the target editor focused while live typing is active.
            self.notify("info", "finish_dictation");
            return false;
        }
        let Some(already_exiting) = session.begin_exit(code) else {
            return false;
        };
        drop(session);
        if !already_exiting {
            self.cancel();
            self.restore_audio();
        }
        if inject::restore_clipboard(false) {
            return true;
        }
        if !already_exiting {
            let core = Arc::clone(self);
            tauri::async_runtime::spawn(async move {
                if inject::wait_for_restore().await {
                    core.app.exit(code);
                } else {
                    lock(&core.session).exiting = false;
                    core.notify("error", "injection_failed");
                }
            });
        }
        false
    }

    pub fn status(&self) -> Status {
        let (state, locked) = {
            let session = lock(&self.session);
            (session.state, session.locked)
        };
        let settings = self.settings();
        let not_ready_key = self.ready(&settings).err().map(translated);
        Status {
            state,
            locked,
            engine: settings.engine,
            engine_ready: not_ready_key.is_none(),
            not_ready_key,
            hotkey_label: hotkey::label(&settings.hotkey),
            translate_label: translate::short_label(&settings.translate),
            hardware: self.hardware.clone(),
            gpu: self.engines.gpu(&settings),
            version: env!("CARGO_PKG_VERSION"),
        }
    }

    pub fn refresh_tray(&self) {
        super::tray::refresh(&self.app);
    }
    pub fn emit_status(&self) {
        self.refresh_tray();
        let _ = self
            .app
            .emit("status_changed", json!({"status": self.status()}));
    }

    pub(super) fn model_loading(&self, cancelled: &AtomicBool, stage: &str, on: bool) {
        let current = lock(&self.cancellation);
        if !std::ptr::eq(current.as_ref(), cancelled) || cancelled.load(Ordering::Acquire) {
            return;
        }
        let mut active = lock(&self.loading);
        let stage_of = |flags: [bool; 2]| match flags {
            [true, _] => Some("speech"),
            [false, true] => Some("editor"),
            _ => None,
        };
        let before = stage_of(*active);
        active[usize::from(stage == "editor")] = on;
        let after = stage_of(*active);
        if before != after {
            let _ = self.app.emit("model_loading", json!({"stage":after}));
        }
    }

    pub fn notify(&self, level: &'static str, code: &'static str) {
        self.log(code, None);
        let _ = self
            .app
            .emit("notify", json!({"level": level, "key": translated(code)}));
    }

    pub fn action(self: &Arc<Self>, action: Action) -> Result<(), &'static str> {
        // Translate bindings come only from the keyboard hook: a line per firing shows a binding
        // that went off without the user pressing it (a missed key-up keeps a modifier "held").
        let fired = match action {
            Action::TranslatePress | Action::TranslateToggle => Some("hotkey_translate_dictation"),
            Action::TranslateText => Some("hotkey_translate_text"),
            Action::ShowTranslation => Some("hotkey_show_translation"),
            Action::NextLanguage => Some("hotkey_next_language"),
            Action::QuickTranslate => Some("hotkey_quick_translate"),
            Action::Press | Action::Toggle => Some("hotkey_dictation"),
            Action::Release => Some("hotkey_dictation_release"),
            _ => None,
        };
        if let Some(code) = fired {
            self.log(code, None);
            // Hotkeys pressed while Aerra Voice itself is in front: logged to trace them there.
            if own_window_in_front() {
                self.log("hotkey_in_own_window", None);
            }
        }
        match action {
            Action::Start => self.start_with(Action::Start, false),
            Action::Press if self.stop(StopTrigger::HotkeyPress) => Ok(()),
            Action::Press => self.start_with(Action::Press, false),
            Action::Lock { held } => {
                let mut session = lock(&self.session);
                match session.toggle_lock(held) {
                    Some(true) => {
                        self.hook.set_lock_available(false, false);
                        let generation = session.generation;
                        let stop_id = session.schedule_stop(StopTrigger::Button);
                        drop(session);
                        let core = Arc::clone(self);
                        thread::spawn(move || core.finish(generation, stop_id, Duration::ZERO));
                    }
                    Some(false) => self.transition(&mut session, State::Recording, None, None),
                    None => {}
                }
                Ok(())
            }
            Action::Release => {
                self.stop(StopTrigger::HotkeyRelease);
                Ok(())
            }
            Action::Stop => {
                self.stop(StopTrigger::Button);
                Ok(())
            }
            Action::Cancel => {
                self.close_bubble();
                self.cancel();
                Ok(())
            }
            Action::Toggle if self.stop(StopTrigger::Toggle) => Ok(()),
            Action::Toggle => self.start_with(Action::Toggle, false),
            // Wired in the following tasks of the translate-mode plan.
            Action::TranslateText => self.translate_text(Mode::Translate),
            Action::ShowTranslation => self.translate_text(Mode::Show),
            Action::TranslatePress if self.stop(StopTrigger::HotkeyPress) => Ok(()),
            Action::TranslatePress => self.start_with(Action::Press, true),
            Action::TranslateToggle if self.stop(StopTrigger::Toggle) => Ok(()),
            Action::TranslateToggle => self.start_with(Action::Toggle, true),
            Action::NextLanguage => self.next_language(),
            Action::QuickTranslate => {
                shell::show_quick(&self.app);
                Ok(())
            }
        }
    }

    /// Translate the selection (or the whole field) in the focused app. Runs off the hook thread.
    fn translate_text(self: &Arc<Self>, mode: Mode) -> Result<(), &'static str> {
        let (generation, cancelled) = {
            let mut session = lock(&self.session);
            // Error too: a hint like "select text first" must not swallow the next press.
            if self.paused()
                || !matches!(session.state, State::Idle | State::Error)
                || session.exiting
            {
                return Ok(());
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            *lock(&self.cancellation) = Arc::clone(&cancelled);
            session.generation = session.generation.wrapping_add(1);
            session.translating = true;
            self.transition(&mut session, State::Transcribing, None, None);
            (session.generation, cancelled)
        };
        let core = Arc::clone(self);
        thread::spawn(move || {
            let result = core.run_translation(mode, &cancelled);
            let mut session = lock(&core.session);
            if session.generation != generation || cancelled.load(Ordering::Acquire) {
                return;
            }
            match result {
                Ok(()) => core.transition(&mut session, State::Idle, None, None),
                Err(code) => {
                    // The pill shows the reason as text, so it stays up long enough to read.
                    let level = if matches!(code, "select_text_first" | "translate_same_language") {
                        "info"
                    } else {
                        "error"
                    };
                    core.fail_for(&mut session, code, TRANSLATE_ERROR_MS);
                    drop(session);
                    core.notify(level, code);
                }
            }
        });
        Ok(())
    }

    fn run_translation(
        self: &Arc<Self>,
        mode: Mode,
        cancelled: &AtomicBool,
    ) -> Result<(), &'static str> {
        let settings = self.settings();
        let t = &settings.translate;
        let window = inject::foreground().ok_or("focus_lost")?;
        // A synthetic Ctrl+C while Ctrl+Alt are still down would be Ctrl+Alt+C (© in Word,
        // a letter on AltGr layouts): never send it then.
        if !inject::wait_for_modifiers_released(Duration::from_millis(1500)) {
            return Err("release_keys");
        }
        let kind = selection::focus_kind();
        let owner = self.clipboard_owner()?;
        let copied = inject::copy_selection(owner, false, cancelled)?;
        // Ctrl+A leaves the whole field selected; collapse it unless we replace it.
        let mut collapse = Collapse {
            armed: false,
            window,
        };
        let next = match selection::decide(&kind, mode, copied) {
            Next::SelectAllThenCopy => {
                collapse.armed = true;
                selection::after_select_all(inject::copy_selection(owner, true, cancelled)?)
            }
            next => next,
        };
        let Next::Use { text, from_field } = next else {
            return Err("select_text_first");
        };
        selection::check_length(&text)?;
        // The user's own text: the keyboard layout says what language they type in, so the
        // translation needs no detection (and "already in the target" needs no second call).
        // Received text and the popup-only key keep auto-detect: the layout says nothing there.
        let typed_in = (mode == Mode::Translate && from_field)
            .then(|| inject::keyboard_langid(window))
            .flatten()
            .and_then(|langid| translate::layout_language(langid, &text));
        let (target, result) = match typed_in {
            Some(source) => {
                let target = translate::target_for_source(source, t);
                let language = match &target {
                    Target::Same(l) | Target::Reverse(l) => l.clone(),
                    Target::NoOther => return Err("translate_same_language"),
                };
                let mut result =
                    translate::translate_from(&text, t, Some(source), &language, false, cancelled)?;
                result.detected.get_or_insert_with(|| source.to_owned());
                (target, result)
            }
            None => {
                let first = translate::translate(&text, t, &t.target, false, cancelled)?;
                let target = translate::reverse_target(first.detected.as_deref(), t);
                let result = match &target {
                    Target::Same(_) => first,
                    Target::Reverse(language) => {
                        translate::translate(&text, t, language, false, cancelled)?
                    }
                    Target::NoOther => return Err("translate_same_language"),
                };
                (target, result)
            }
        };
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let language = match &target {
            Target::Reverse(l) => l.clone(),
            _ => t.target.clone(),
        };
        let same_window = inject::foreground() == Some(window);
        let style = serde_json::to_value(translate::effective_style(t))
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let item = Item::translation(
            result.text.clone(),
            text.clone(),
            language.clone(),
            result.detected.clone(),
            style,
            Engine::Openrouter,
            if mode == Mode::Show { "show" } else { "translate" },
        );
        match selection::output_decision(mode, from_field, &target, same_window) {
            Output::Replace => {
                let pasted = inject::inject(
                    owner,
                    Some(window),
                    &result.text,
                    OutputMode::Paste,
                    settings.keep_in_clipboard,
                    cancelled,
                );
                match pasted {
                    Ok(()) => collapse.armed = false,
                    Err("cancelled") => return Err("cancelled"),
                    // Focus moved or the paste failed: the translation is not lost.
                    Err(_) => self.show_bubble(&item, &text, true, window),
                }
            }
            Output::Popup { can_replace } => {
                self.show_bubble(&item, &text, can_replace, window);
            }
        }
        self.publish_history(item);
        Ok(())
    }

    /// Quick-translate window: translate typed text into the target (or back, when it is already
    /// in the target), keep it in history, return what the window shows.
    /// `source` None = auto-detect; `target` None = the settings' target. With auto-detect, text
    /// already in the target goes into the first other favorite, like the hotkeys do.
    pub fn quick_translate(
        &self,
        text: &str,
        source: Option<&str>,
        target: Option<&str>,
    ) -> Result<Value, &'static str> {
        let settings = self.settings();
        let mut t = settings.translate.clone();
        if let Some(target) = target.filter(|s| !s.is_empty()) {
            t.target = target.to_owned();
        }
        let t = &t;
        selection::check_length(text)?;
        let never = AtomicBool::new(false);
        let source = source.filter(|s| !s.is_empty() && *s != "auto");
        let first = translate::translate_from(text, t, source, &t.target, false, &never)?;
        let detected = first.detected.clone().or(source.map(str::to_owned));
        let (language, result) = match (source, translate::reverse_target(detected.as_deref(), t)) {
            (None, Target::Reverse(l)) => {
                let again = translate::translate(text, t, &l, false, &never)?;
                (l, again)
            }
            (None, Target::NoOther) => return Err("translate_same_language"),
            _ => (t.target.clone(), first),
        };
        let style = serde_json::to_value(translate::effective_style(t))
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let item = Item::translation(
            result.text.clone(),
            text.to_owned(),
            language.clone(),
            result.detected.clone(),
            style,
            Engine::Openrouter,
            "quick",
        );
        self.publish_history(item);
        Ok(json!({"translation": result.text, "detected": result.detected.or(detected), "target": language}))
    }

    fn show_bubble(&self, item: &Item, source: &str, can_replace: bool, window: usize) {
        *lock(&self.bubble) = Some(Bubble {
            id: item.id.clone(),
            text: item.text.clone(),
            window,
            watch: inject::foreground(),
        });
        shell::show_bubble(
            &self.app,
            json!({
                "id": item.id,
                "source_text": source,
                "translation": item.text,
                "detected": item.detected,
                "target": item.target,
                "can_replace": can_replace,
            }),
        );
    }

    /// The popup's Replace button: paste the shown translation where it came from.
    pub fn replace_with_translation(&self, id: &str) -> Result<(), &'static str> {
        let (text, window) = {
            let bubble = lock(&self.bubble);
            let bubble = bubble.as_ref().filter(|b| b.id == id).ok_or("focus_lost")?;
            (bubble.text.clone(), bubble.window)
        };
        self.close_bubble();
        let owner = self.clipboard_owner()?;
        inject::inject(
            owner,
            Some(window),
            &text,
            OutputMode::Paste,
            self.settings().keep_in_clipboard,
            &AtomicBool::new(false),
        )
        .map_err(|_| "focus_lost")
    }

    pub fn lock_dictation(&self) -> Result<(), &'static str> {
        let mut session = lock(&self.session);
        let Some(recording) = &session.recording else {
            return Err("not_recording");
        };
        if session.state != State::Recording || session.pending_stop.is_some() {
            return Err("not_recording");
        }
        if recording.settings.hotkey.mode == HotkeyMode::Ptt && !session.locked {
            session.locked = true;
            self.transition(&mut session, State::Recording, None, None);
        }
        Ok(())
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn toggle_pause(&self) {
        if !self.paused.fetch_xor(true, Ordering::AcqRel) {
            self.cancel();
        }
    }

    fn start_with(self: &Arc<Self>, action: Action, translate: bool) -> Result<(), &'static str> {
        self.start_session(action, translate, None)
    }

    /// Dictation from the Translate window's microphone, with that window's recognition engine.
    pub fn start_quick(self: &Arc<Self>) -> Result<(), &'static str> {
        let engine = {
            let store = lock(&self.settings);
            let s = store.get();
            s.translate.quick_engine.unwrap_or(s.engine)
        };
        self.start_session(Action::Start, false, Some(engine))?;
        // Paused, or a hotkey dictation already runs: the window must not wait for this one.
        let started = lock(&self.session)
            .recording
            .as_ref()
            .is_some_and(|recording| recording.to_quick);
        if started { Ok(()) } else { Err("dictation_busy") }
    }

    fn start_session(
        self: &Arc<Self>,
        action: Action,
        translate: bool,
        quick: Option<Engine>,
    ) -> Result<(), &'static str> {
        let mut session = lock(&self.session);
        if self.paused() {
            self.log("dictation_paused", None);
            return Ok(());
        }
        if session.resume_tail(action) {
            if action == Action::Press && session.live_target.is_some() {
                self.hook.begin_typing();
            }
            self.transition(&mut session, State::Recording, None, None);
            return Ok(());
        }
        if !session.admits_recording() {
            self.log("dictation_not_admitted", None);
            if session.state == State::Transcribing
                || (session.state == State::Recording && session.recording.is_none())
            {
                return Err("dictation_busy");
            }
            return Ok(());
        }
        let target = inject::foreground();
        let (mut settings, variants) = {
            let store = lock(&self.settings);
            (store.get().clone(), store.dictionary_variants().clone())
        };
        if let Some(engine) = quick {
            // Text for the field, not typed into another app. AI cleanup follows the settings,
            // so the words the translator gets are as clean as a normal dictation.
            settings.engine = engine;
            if engine == Engine::Openrouter {
                settings.cloud_model = QUICK_CLOUD_MODEL.into();
            }
            settings.output_mode = OutputMode::Paste;
            settings.keep_in_clipboard = false;
        }
        self.ready(&settings)?;
        // Publish before the blocking device start so Esc can reach the new session.
        let cancelled = Arc::new(AtomicBool::new(false));
        *lock(&self.cancellation) = Arc::clone(&cancelled);
        self.audio.begin()?;
        if self.paused() || cancelled.load(Ordering::Acquire) {
            let _ = self.audio.stop();
            return Ok(());
        }
        if settings.duck_audio.enabled {
            let mut guard = lock(&self.ducking);
            if guard.is_none() {
                *guard = ducking::Guard::spawn().ok();
            }
            if let Some(guard) = guard.as_mut() {
                guard.duck(settings.duck_audio.level);
            }
        }
        session.generation = session.generation.wrapping_add(1);
        let plan = translate::dictation_plan(&settings, translate);
        let live = plan.live.then(|| {
            if action == Action::Press {
                self.hook.begin_typing();
            }
            LiveTyping::start(
                Arc::downgrade(self),
                session.generation,
                target,
                settings.clone(),
                variants.clone(),
                cancelled,
            )
        });
        session.live_target = live.as_ref().and(target);
        let sounds = settings.sounds;
        session.recording = Some(Recording {
            target,
            settings,
            variants,
            live,
            translate,
            to_quick: quick.is_some(),
        });
        session.pending_stop = None;
        self.log("recording_started", None);
        self.transition(&mut session, State::Recording, None, None);
        if sounds {
            shell::sound(true);
        }
        Ok(())
    }

    fn stop(self: &Arc<Self>, trigger: StopTrigger) -> bool {
        let (generation, stop_id) = {
            let mut session = lock(&self.session);
            // The poll may refer to a session that was cancelled and replaced.
            if trigger == StopTrigger::Limit && !self.audio.at_limit() {
                return false;
            }
            if !session.should_stop(trigger) {
                return false;
            }
            self.hook.set_lock_available(false, false);
            (session.generation, session.schedule_stop(trigger))
        };
        let core = Arc::clone(self);
        let tail = if matches!(
            trigger,
            StopTrigger::Limit | StopTrigger::Button | StopTrigger::HotkeyPress
        ) {
            Duration::ZERO
        } else {
            TAIL
        };
        thread::spawn(move || core.finish(generation, stop_id, tail));
        true
    }

    fn finish(self: Arc<Self>, generation: u64, stop_id: u64, tail: Duration) {
        thread::sleep(tail);
        let (mut recording, mut audio, stopped, cancelled) = {
            let mut session = lock(&self.session);
            let Some((recording, stopped)) = session.take_stop(generation, stop_id) else {
                return;
            };
            if recording.settings.sounds {
                shell::sound(false);
            }
            self.restore_audio();
            let audio = match self.audio.stop() {
                Ok(audio) => audio,
                Err(code) => {
                    lock(&self.cancellation).store(true, Ordering::Release);
                    session.pending_stop = None;
                    self.fail(&mut session, code);
                    return;
                }
            };
            (
                recording,
                audio,
                stopped,
                Arc::clone(&lock(&self.cancellation)),
            )
        };
        // However the Translate window's dictation ends (text, silence, error), give it the focus
        // back: the recording indicator took it, and the user continues typing there.
        let _refocus = recording.to_quick.then(|| RefocusQuick(self.app.clone()));
        if audio.len() >= audio::MAX_RECORDING_SAMPLES && !cancelled.load(Ordering::Acquire) {
            self.notify("info", "recording_limit");
        }
        let live = recording.live.take();
        let has_speech =
            live.is_some() || audio::has_speech(&audio, || cancelled.load(Ordering::Acquire));
        let (timing, audio_ms) = {
            let mut session = lock(&self.session);
            if session.generation != generation || cancelled.load(Ordering::Acquire) {
                return;
            }
            session.pending_stop = None;
            if !has_speech {
                self.transition(&mut session, State::Idle, None, None);
                return;
            }
            let audio_ms = audio.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
            let timing = if live.is_some() {
                None
            } else {
                self.engines.timing_context(&recording.settings)
            };
            let eta_ms = timing.and_then(|(gpu, needs_load)| {
                lock(&self.estimates).estimate(&recording.settings, gpu, audio_ms, needs_load)
            });
            self.transition(
                &mut session,
                State::Transcribing,
                None,
                Some((audio_ms, eta_ms)),
            );
            (timing, audio_ms)
        };
        let settings = &recording.settings;
        if let Some(live) = live {
            let mut result = live.finish(audio);
            // Edit the whole text once and swap it in: a local editor left the draft raw, and a
            // cloud editor saw each phrase only with the text before it, never the words after.
            if let Ok(output) = result.as_mut() {
                if settings.ai_cleanup.enabled
                    && !output.text.trim().is_empty()
                    && !cancelled.load(Ordering::Acquire)
                {
                    let (edited, _, failure) = self.edit_transcript(
                        output.text.clone(),
                        settings,
                        &recording.variants,
                        &cancelled,
                        false,
                        "",
                    );
                    if let Some(code) = failure {
                        self.notify("error", code);
                    } else if edited != output.text && !edited.trim().is_empty() {
                        let replaced = self.clipboard_owner().and_then(|owner| {
                            inject::replace_typed(owner, recording.target, &output.text, &edited, &cancelled)
                        });
                        // Swapped: history and clipboard get the edited text. Otherwise the draft
                        // on screen stays as it is, and history keeps what is on screen.
                        if replaced.is_ok() {
                            output.text = edited;
                        }
                    }
                }
            }
            let mut session = lock(&self.session);
            if cancelled.load(Ordering::Acquire) || session.generation != generation {
                return;
            }
            match result {
                Ok(output) => {
                    if output.cpu_fallback {
                        self.notify("info", "device_cpu");
                    }
                    if !output.text.is_empty() {
                        if settings.keep_in_clipboard {
                            let copied = self.clipboard_owner().and_then(|owner| {
                                inject::copy_if_active(owner, &output.text, &cancelled)
                            });
                            if let Err(code) = copied {
                                if code != "cancelled" {
                                    self.notify("error", code);
                                }
                            }
                        }
                        if !cancelled.load(Ordering::Acquire) {
                            self.finish_output(output.text, settings.engine, stopped, audio_ms);
                        }
                    }
                    self.transition(&mut session, State::Idle, None, None);
                    drop(session);
                    if output.cpu_fallback {
                        self.emit_status();
                    }
                }
                Err(code) => self.fail(&mut session, code),
            }
            return;
        }
        audio::gain(&mut audio, &settings.gain);
        let started = Instant::now();
        let recognized = self.engines.finalize_with_progress(
            &audio,
            settings,
            Arc::clone(&cancelled),
            &mut |on| self.model_loading(&cancelled, "speech", on),
        );
        let processing = started.elapsed();
        if cancelled.load(Ordering::Acquire) || lock(&self.session).generation != generation {
            return;
        }
        let recognized = match recognized {
            Ok(result) => result,
            Err(code) => {
                let mut session = lock(&self.session);
                if session.generation == generation {
                    self.fail(&mut session, code);
                }
                return;
            }
        };
        let mut translation = None;
        let (text, cleanup, failure) = if recording.translate {
            let source =
                postprocess::apply_dictionary(recognized.text, settings, &recording.variants);
            let started = Instant::now();
            let t = &settings.translate;
            let result = if source.trim().is_empty() {
                Err("empty")
            } else {
                translate::translate(&source, t, &t.target, true, &cancelled)
            };
            match result {
                Err("empty") => (String::new(), started.elapsed(), None),
                Ok(result) => {
                    let text = result.text.clone();
                    translation = Some((source, result));
                    (text, started.elapsed(), None)
                }
                Err(code) => {
                    // Keep what was said in history; paste nothing untranslated.
                    if code != "cancelled" && !source.trim().is_empty() {
                        let mut item = Item::new(source, settings.engine);
                        item.paste_failed = true;
                        item.action = Some("voice_translation".into());
                        self.publish_history(item);
                    }
                    (String::new(), started.elapsed(), Some(code))
                }
            }
        } else {
            self.edit_transcript(
                recognized.text,
                settings,
                &recording.variants,
                &cancelled,
                false,
                "",
            )
        };
        if let Some(code) = failure {
            self.notify("error", code);
        }
        let mut session = lock(&self.session);
        if cancelled.load(Ordering::Acquire) || session.generation != generation {
            return;
        }
        if recognized.cpu_fallback {
            self.notify("info", "device_cpu");
        }
        if !text.is_empty() && recording.to_quick {
            shell::private_event(&self.app, "quick", "quick_dictation", json!({ "text": text }));
            self.finish_output(text, settings.engine, stopped, audio_ms);
        } else if !text.is_empty() {
            // Type mode always finishes through LiveTyping above. Never paste its audio again.
            debug_assert!(settings.output_mode == OutputMode::Paste || recording.translate);
            let result = self.clipboard_owner().and_then(|owner| {
                inject::inject(
                    owner,
                    recording.target,
                    &text,
                    OutputMode::Paste,
                    settings.keep_in_clipboard,
                    &cancelled,
                )
            });
            if let Err(code) = result {
                if code == "cancelled" || cancelled.load(Ordering::Acquire) {
                    return;
                }
                let mut item = Item::new(text, settings.engine);
                item.paste_failed = true;
                self.publish_history(item);
                self.fail(&mut session, "paste_recovered");
                return;
            }
            match translation {
                Some((source, result)) => {
                    let style = serde_json::to_value(translate::effective_style(&settings.translate))
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    let mut item = Item::translation(
                        text,
                        source,
                        settings.translate.target.clone(),
                        result.detected,
                        style,
                        settings.engine,
                        "voice_translation",
                    );
                    item.audio_ms = (audio_ms > 0).then_some(audio_ms);
                    self.log("dictation_pasted", Some(millis(stopped.elapsed())));
                    self.publish_history(item);
                }
                None => self.finish_output(text, settings.engine, stopped, audio_ms),
            }
        }
        // A failed GPU attempt plus a CPU retry is not a normal CPU measurement.
        if let Some((initial_gpu, needs_load)) = timing.filter(|_| !recognized.cpu_fallback) {
            lock(&self.estimates).record(
                settings,
                initial_gpu,
                audio_ms,
                millis(processing),
                settings.ai_cleanup.enabled.then(|| millis(cleanup)),
                needs_load,
            );
        }
        self.transition(&mut session, State::Idle, None, None);
        drop(session);
        if recognized.cpu_fallback {
            self.emit_status();
        }
    }

    fn finish_output(&self, text: String, engine: Engine, stopped: Instant, audio_ms: u64) {
        let mut item = Item::new(text, engine);
        item.audio_ms = (audio_ms > 0).then_some(audio_ms);
        self.log("dictation_pasted", Some(millis(stopped.elapsed())));
        self.publish_history(item);
    }

    fn publish_history(&self, item: Item) {
        if lock(&self.history).append(item.clone()).is_err() {
            self.notify("error", "history_io");
        }
        self.refresh_tray();
        shell::private_event(&self.app, "main", "dictation_done", json!({"item": item}));
    }

    pub(super) fn edit_transcript(
        &self,
        raw: String,
        settings: &Settings,
        variants: &BTreeMap<String, Vec<String>>,
        cancelled: &AtomicBool,
        continuation: bool,
        before: &str,
    ) -> (String, Duration, Option<&'static str>) {
        let local = settings.ai_cleanup.local_model.as_deref();
        let (text, elapsed, failed) =
            postprocess::process(raw, settings, variants, cancelled, |input| match local {
                Some(id) => {
                    let mut editor = match self.editor.try_lock() {
                        Ok(editor) => editor,
                        Err(_) => {
                            self.model_loading(cancelled, "editor", true);
                            let editor = lock(&self.editor);
                            self.model_loading(cancelled, "editor", false);
                            editor
                        }
                    };
                    let result = editor.edit(
                        &self.models,
                        id,
                        input,
                        settings,
                        cancelled,
                        continuation,
                        |on| self.model_loading(cancelled, "editor", on),
                    );
                    // The exact reason goes to the log: a recovered first failure, a final one.
                    if let Some(code) = editor.take_failure() {
                        self.log(code, None);
                        self.log("local_edit_retried", None);
                    }
                    match result {
                        Ok(text) => Some(text),
                        Err(code) => {
                            if code != "cancelled" {
                                self.log(code, None);
                            }
                            None
                        }
                    }
                }
                None => {
                    postprocess::remote_cleanup(input, settings, cancelled, continuation, before)
                }
            });
        let error = (failed && !cancelled.load(Ordering::Acquire)).then_some(if local.is_some() {
            "local_edit_failed"
        } else {
            "cloud_edit_failed"
        });
        // A finished AI edit leaves a line too, so the log shows whether cleanup ran at all.
        if !failed && !elapsed.is_zero() {
            self.log(
                if local.is_some() { "local_edit" } else { "cloud_edit" },
                Some(elapsed.as_millis() as u64),
            );
        }
        (text, elapsed, error)
    }

    // Catch focus changes even while a model is busy. The injector checks every write too.
    fn check_live_focus(self: &Arc<Self>) {
        let Ok(mut session) = self.session.try_lock() else {
            return;
        };
        if session
            .live_target
            .is_none_or(|target| inject::foreground() == Some(target))
        {
            return;
        }
        lock(&self.cancellation).store(true, Ordering::Release);
        session.generation = session.generation.wrapping_add(1);
        if session.recording.take().is_some() {
            let _ = self.audio.stop();
            self.restore_audio();
        }
        session.pending_stop = None;
        self.fail(&mut session, "injection_focus_changed");
    }

    pub fn live_failed(self: &Arc<Self>, generation: u64, code: &'static str) {
        let mut session = lock(&self.session);
        if session.generation != generation
            || !matches!(session.state, State::Recording | State::Transcribing)
        {
            return;
        }
        lock(&self.cancellation).store(true, Ordering::Release);
        session.generation = session.generation.wrapping_add(1);
        session.pending_stop = None;
        if session.recording.take().is_some() {
            let _ = self.audio.stop();
            self.restore_audio();
        }
        self.fail(&mut session, code);
    }

    pub fn cancel(&self) {
        let mut session = cancel_and_lock(&self.session, &self.cancellation);
        if session.state != State::Idle || session.exiting {
            lock(&self.warmup).store(true, Ordering::Release);
        }
        if session.state == State::Idle {
            return;
        }
        session.generation = session.generation.wrapping_add(1);
        if session.recording.take().is_some() {
            let _ = self.audio.stop();
        }
        session.pending_stop = None;
        self.restore_audio();
        self.transition(&mut session, State::Idle, None, None);
        self.notify("info", "cancelled");
    }

    pub fn restore_audio(&self) {
        if let Some(guard) = lock(&self.ducking).as_mut() {
            guard.restore();
        }
    }

    fn transition(
        &self,
        session: &mut Session,
        state: State,
        error: Option<&'static str>,
        timing: Option<(u64, Option<u64>)>,
    ) {
        session.state = state;
        let translating = session.translating && state == State::Transcribing;
        if state != State::Transcribing {
            session.translating = false;
        }
        if matches!(state, State::Idle | State::Error) {
            session.live_target = None;
            let _current = lock(&self.cancellation);
            if std::mem::take(&mut *lock(&self.loading)) != [false, false] {
                let _ = self.app.emit("model_loading", json!({"stage":null}));
            }
        }
        if state != State::Recording {
            session.locked = false;
        }
        self.hook.set_lock_available(
            state == State::Recording
                && session
                    .recording
                    .as_ref()
                    .is_some_and(|r| r.settings.hotkey.mode == HotkeyMode::Ptt),
            session.locked,
        );
        let mut data = json!({"state": state, "locked": session.locked});
        if translating {
            data["activity"] = json!("translate");
            data["translate_label"] = json!(translate::short_label(&self.settings().translate));
        }
        if let Some(error) = error {
            data["error_key"] = json!(translated(error));
        }
        if state == State::Error {
            data["hold_ms"] = json!(session.error_hold_ms);
        }
        if let Some((audio_ms, eta_ms)) = timing {
            data["audio_ms"] = json!(audio_ms);
            data["eta_ms"] = json!(eta_ms);
        }
        shell::sync_pill(&self.app, state, self.settings().pill_mode);
        let _ = self.app.emit("state_changed", data);
    }

    fn fail(self: &Arc<Self>, session: &mut Session, code: &'static str) {
        self.fail_for(session, code, ERROR_MS);
    }

    /// Error state for `hold_ms`, then back to idle unless something else started meanwhile.
    fn fail_for(self: &Arc<Self>, session: &mut Session, code: &'static str, hold_ms: u64) {
        self.log(code, None);
        session.error_hold_ms = hold_ms;
        self.transition(session, State::Error, Some(code), None);
        let generation = session.generation;
        let weak = Arc::downgrade(self);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(hold_ms));
            if let Some(core) = weak.upgrade() {
                let mut session = lock(&core.session);
                if session.state == State::Error && session.generation == generation {
                    core.transition(&mut session, State::Idle, None, None);
                }
            }
        });
    }

    pub fn delete_model(&self, id: &str) -> IpcResult<()> {
        let session = lock(&self.session);
        let store = lock(&self.settings);
        let settings = store.get();
        let pending = session
            .recording
            .as_ref()
            .map(|recording| &recording.settings);
        if settings.ai_cleanup.local_model.as_deref() == Some(id)
            || pending.is_some_and(|s| s.ai_cleanup.local_model.as_deref() == Some(id))
            || (settings.engine == Engine::Local && settings.local_model == id)
            || pending.is_some_and(|settings| {
                settings.engine == Engine::Local && settings.local_model == id
            })
            || session.state == State::Transcribing
        {
            return Err("model_in_use".into());
        }
        if models::editor(id) {
            lock(&self.editor).reap(None, crate::settings::Device::Cpu);
        }
        self.models.delete(id)?;
        super::tray::rescan(&self.app);
        Ok(())
    }

    pub fn model_event(&self, event: ModelEvent) {
        match event {
            ModelEvent::Progress {
                id,
                downloaded_bytes,
                total_bytes,
            } => {
                let _ = self.app.emit("model_progress", json!({ "id": id, "downloaded_bytes": downloaded_bytes, "total_bytes": total_bytes }));
            }
            ModelEvent::Done { id } => {
                super::tray::rescan(&self.app);
                let _ = self.app.emit("model_done", json!({ "id": id }));
                self.emit_status();
            }
            ModelEvent::Failed { id, error_key } => {
                let _ = self.app.emit(
                    "model_failed",
                    json!({ "id": id, "error_key": translated(error_key) }),
                );
                self.emit_status();
            }
        }
    }

    fn log(&self, code: &'static str, duration: Option<u64>) {
        let _ = lock(&self.log).write(code, duration);
    }
}

struct RefocusQuick(AppHandle);

impl Drop for RefocusQuick {
    fn drop(&mut self) {
        // Only take the focus back from our own indicator, never from an app the user moved to.
        if own_window_in_front() {
            shell::refocus_quick(&self.0);
        }
    }
}

/// True when the foreground window belongs to this process (the main, quick or other window).
fn own_window_in_front() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        let Some(window) = inject::foreground() else { return false };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window as _, &mut pid) };
        pid == std::process::id()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}

struct Log {
    directory: PathBuf,
}

impl Log {
    fn write(&self, code: &'static str, duration: Option<u64>) -> io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        let path = self.directory.join("aerra-voice.log");
        if fs::metadata(&path).is_ok_and(|meta| meta.len() >= 1_048_576) {
            for index in (1..=4).rev() {
                let previous = if index == 1 {
                    path.clone()
                } else {
                    self.directory
                        .join(format!("aerra-voice.{}.log", index - 1))
                };
                let next = self.directory.join(format!("aerra-voice.{index}.log"));
                if previous.is_file() {
                    rotate(&previous, &next)?;
                }
            }
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let stamp = chrono::Utc::now().to_rfc3339();
        if let Some(ms) = duration {
            writeln!(file, "{stamp} {code} ms={ms}")
        } else {
            writeln!(file, "{stamp} {code}")
        }
    }
}

fn rotate(from: &Path, to: &Path) -> io::Result<()> {
    if to.is_file() {
        fs::remove_file(to)?;
    }
    fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::{lock, Session, State, StopTrigger::*};
    use super::{Action, Recording};
    use std::sync::Mutex;

    fn recording_session() -> Session {
        Session {
            state: State::Recording,
            recording: Some(Recording {
                target: None,
                settings: Default::default(),
                variants: Default::default(),
                live: None,
                translate: false,
                to_quick: false,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn cancellation_reaches_the_token_published_during_start() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let old = Arc::new(AtomicBool::new(false));
        let current = Arc::new(AtomicBool::new(false));
        let token = Mutex::new(old.clone());
        let session = Mutex::new(recording_session());
        std::thread::scope(|scope| {
            let guard = lock(&session);
            scope.spawn(|| drop(super::cancel_and_lock(&session, &token)));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !old.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            *lock(&token) = current.clone();
            drop(guard);
        });
        assert!(current.load(Ordering::Acquire));
    }

    #[test]
    fn re_press_invalidates_old_timer_and_only_last_stop_takes_audio() {
        for (release, press) in [(HotkeyRelease, Action::Press), (Toggle, Action::Toggle)] {
            let mut session = recording_session();
            let first = session.schedule_stop(release);
            assert!(session.resume_tail(press));
            assert!(session.take_stop(0, first).is_none());
            let second = session.schedule_stop(release);
            assert!(session.take_stop(0, first).is_none());
            assert!(session.take_stop(0, second).is_some());
            assert!(!session.resume_tail(press));
            assert!(session.take_stop(0, second).is_none());
        }
    }

    #[test]
    fn limit_cannot_schedule_two_finishes_or_resume() {
        let mut s = recording_session();
        s.locked = true;
        assert!(s.should_stop(Limit));
        let id = s.schedule_stop(Limit);
        assert!(!s.should_stop(Limit));
        assert!(!s.should_stop(Button));
        assert!(!s.resume_tail(Action::Press));
        assert!(s.take_stop(0, id).is_some());
        assert!(s.take_stop(0, id).is_none());
    }

    #[test]
    fn explicit_stop_overrides_release_and_cannot_resume() {
        let mut session = recording_session();
        let first = session.schedule_stop(HotkeyRelease);
        assert!(session.should_stop(Button));
        let button = session.schedule_stop(Button);
        assert!(!session.resume_tail(Action::Press));
        assert!(session.take_stop(0, first).is_none());
        assert!(session.take_stop(0, button).is_some());
    }

    #[test]
    fn unlock_resumes_ptt_or_commits_if_released() {
        let mut s = recording_session();
        assert_eq!(s.toggle_lock(false), None);
        assert_eq!(s.toggle_lock(true), Some(false));
        assert!(s.locked);
        assert_eq!(s.toggle_lock(true), Some(false));
        assert!(s.should_stop(HotkeyRelease));
        s.toggle_lock(true);
        assert_eq!(s.toggle_lock(false), Some(true));
        assert!(!s.locked);
        s.schedule_stop(Button);
        assert_eq!(s.toggle_lock(true), None);
    }

    #[test]
    fn locked_recording_ignores_release_and_stops_on_press_or_button() {
        let mut session = recording_session();
        assert!(session.should_stop(HotkeyRelease));
        assert!(!session.should_stop(HotkeyPress));
        session.locked = true;
        assert!(!session.should_stop(HotkeyRelease));
        assert!(session.should_stop(HotkeyPress));
        assert!(session.should_stop(Button));
        assert!(session.should_stop(Toggle));
        session.schedule_stop(Button);
        for trigger in [HotkeyPress, HotkeyRelease, Button, Toggle] {
            assert!(!session.should_stop(trigger));
        }
    }

    #[test]
    fn quit_preserves_unfinished_dictation() {
        for state in [State::Recording, State::Transcribing] {
            let session = Session {
                state,
                ..Default::default()
            };
            assert!(session.blocks_quit(0));
        }
        assert!(!Session::default().blocks_quit(0));
    }

    #[test]
    fn update_and_dictation_share_admission_and_release_it_on_failure() {
        let session = Mutex::new(Session::default());
        for state in [State::Recording, State::Transcribing] {
            lock(&session).state = state;
            assert!(matches!(
                Session::reserve_update(&session),
                Err("cancelled")
            ));
        }
        lock(&session).state = State::Idle;
        let reservation = Session::reserve_update(&session).expect("idle update reservation");
        assert!(!lock(&session).admits_recording());
        assert!(Session::reserve_update(&session).is_err());
        assert_eq!(lock(&session).begin_exit(0), None);
        drop(reservation);
        assert!(lock(&session).admits_recording());
        assert_eq!(lock(&session).begin_exit(0), Some(false));
        assert!(Session::reserve_update(&session).is_err());
    }
}
