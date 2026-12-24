use crate::{
    audio::{self, Audio, SAMPLE_RATE, TAIL},
    ducking,
    engines::{EngineBank, Gpu},
    eta::{ActionTimes, Estimates, Work},
    history::{History, Item},
    hotkey::{self, Action, Hook},
    inject,
    models::{self, ModelEvent, ModelStore},
    postprocess, secrets,
    selection::{self, Mode, Next, Output},
    settings::{Engine, HotkeyMode, OutputMode, Settings, SettingsStore, Translate},
    translate::{self, Arrived, Target},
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

use super::{live_typing::LiveTyping, quick_typing::QuickTyping, shell, startup};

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
    pub(super) app: AppHandle,
    settings: Mutex<SettingsStore>,
    pub history: Mutex<History>,
    #[cfg(windows)]
    pub(super) recent: Mutex<super::context::Recent>,
    #[cfg(windows)]
    corrections: Mutex<super::corrections::Store>,
    pub models: ModelStore,
    pub engines: EngineBank,
    #[cfg(windows)]
    pub(super) workers: crate::engines::WorkerSetup,
    #[cfg(windows)]
    pub(super) study: super::study::Store,
    #[cfg(windows)]
    pub(super) captions: Mutex<super::caption_window::Controller>,
    pub audio: Audio,
    pub hook: Hook,
    ducking: Mutex<Option<ducking::Guard>>,
    estimates: Mutex<Estimates>,
    action_times: Mutex<ActionTimes>,
    hardware: super::hardware::Hardware,
    editor: Mutex<super::editor::Editor>,
    pub(super) translator: Mutex<super::editor::Editor>,
    session: Mutex<Session>,
    paused: AtomicBool,
    loading: Mutex<[bool; 2]>,
    warmup: Mutex<Arc<AtomicBool>>,
    quick_records: AtomicBool,
    cancellation: Mutex<Arc<AtomicBool>>,
    // Local quick translations run one at a time; a newer request cancels the older one.
    /// The Translate window's requests on their way, by the id the window gave them.
    quick_requests: Mutex<Vec<(String, Arc<AtomicBool>)>>,
    quick_cancel: Mutex<Arc<AtomicBool>>,
    clipboard_owner: AtomicUsize,
    log: Mutex<Log>,
    bubble: Mutex<Option<Bubble>>,
}

/// Collapses a Ctrl+A selection when a translate run ends without replacing it.
struct Collapse<'a> {
    still_safe: &'a dyn Fn() -> bool,
    armed: bool,
    window: usize,
}

impl Drop for Collapse<'_> {
    fn drop(&mut self) {
        if self.armed && (self.still_safe)() && inject::foreground() == Some(self.window) {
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
            shell::flash_pill(&self.app, 1400);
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
    /// What the pill says is being done, when it is not plain recognition.
    activity: Option<Activity>,
    /// How long the current error stays on the pill.
    error_hold_ms: u64,
}

/// `name` picks the words of the pill, `label` is the user's own name of a text action.
#[derive(Clone)]
struct Activity {
    name: &'static str,
    label: Option<String>,
}

/// A timed step of an action with a text: what it is and which model does it.
struct Step {
    work: Work,
    local: bool,
    model: String,
    chars: usize,
    cold: bool,
    began: Instant,
}

/// Peak and average level of a recording.
fn loudness(audio: &[f32]) -> (f32, f32) {
    let peak = audio.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    (peak, (audio.iter().map(|sample| sample * sample).sum::<f32>() / audio.len().max(1) as f32).sqrt())
}

const CLEANUP: Activity = Activity { name: "cleanup", label: None };

/// What to tell the user about a recording without text. None for a tap on the key.
fn silence(held_ms: u64, peak: f32) -> Option<&'static str> {
    if held_ms < 700 {
        None
    } else if peak < 1e-4 {
        Some("microphone_silent")
    } else {
        Some("no_speech")
    }
}

/// How long "Done" stays on the pill.
const DONE_MS: u64 = 1100;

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

    fn resume_tail(&mut self, press: Action, translate: bool, quick: bool) -> bool {
        if self.recording.as_ref().is_some_and(|r| r.translate != translate || r.to_quick != quick) {
            return false;
        }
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
    destination: super::destination::Destination,
    settings: Settings,
    variants: BTreeMap<String, Vec<String>>,
    live: Option<LiveTyping>,
    /// The Translate window's dictation, phrase by phrase.
    typing: Option<QuickTyping>,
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

/// Low memory explains a failed recognition. A changed window stays the cause it is, with the
/// memory as the likely reason it took long enough to happen.
fn explain(code: &'static str, low_memory: bool) -> &'static str {
    match code {
        "recognition_failed" if low_memory => "low_memory",
        "injection_focus_changed" if low_memory => "focus_changed_low_memory",
        _ => code,
    }
}

/// A cleanup model that was never downloaded is something the user can fix, so it gets its own
/// message instead of a general editing failure.
fn edit_failure(local: bool, missing: bool) -> &'static str {
    match (local, missing) {
        (true, true) => "editor_missing",
        (true, false) => "local_edit_failed",
        (false, _) => "cloud_edit_failed",
    }
}

#[test]
fn a_missing_cleanup_model_is_named() {
    assert_eq!(edit_failure(true, true), "editor_missing");
    assert_eq!(edit_failure(true, false), "local_edit_failed");
    assert_eq!(edit_failure(false, false), "cloud_edit_failed");
    assert_eq!(translated("editor_missing"), "editor_missing");
}

#[test]
fn low_memory_is_named_only_where_it_can_be_the_reason() {
    assert_eq!(explain("recognition_failed", true), "low_memory");
    assert_eq!(explain("recognition_failed", false), "recognition_failed");
    assert_eq!(explain("injection_focus_changed", true), "focus_changed_low_memory");
    assert_eq!(explain("no_microphone", true), "no_microphone");
    for code in ["low_memory", "focus_changed_low_memory", "injection_focus_changed"] {
        assert_eq!(translated(code), code);
    }
}

fn translated(code: &'static str) -> &'static str {
    match code {
        "request_rejected"
        | "cloud_edit_failed"
        | "local_edit_failed"
        | "editor_missing"
        | "copied"
        | "invalid_setting"
        | "unknown_model"
        | "model_in_use"
        | "invalid_key"
        | "key_ok"
        | "key_missing"
        | "model_checking"
        | "model_missing"
        | "offline_model_missing"
        | "local_translation_failed"
        | "local_language_unknown"
        | "download_failed"
        | "checksum_mismatch"
        | "no_microphone"
        | "no_speech"
        | "microphone_silent"
        | "recognition_failed"
        | "network_error"
        | "cancelled"
        | "device_cpu"
        | "not_recording"
        | "audio_too_large"
        | "rate_limited"
        | "settings_recovered"
        | "correction_invalid"
        | "correction_unavailable"
        | "correction_conflict"
        | "correction_io"
        | "history_io"
        | "catalog_partial"
        | "update_unavailable"
        | "update_store"
        | "autostart_failed"
        | "autostart_blocked"
        | "autostart_policy"
        | "update_busy"
        | "finish_dictation"
        | "paste_unsaved"
        | "paste_recovered"
        | "dictation_busy"
        | "recording_limit"
        | "mic_fallback"
        | "translate_too_long"
        | "text_too_long"
        | "prompt_needs_model"
        | "action_in_clipboard"
        | "translate_same_language"
        | "select_text_first"
        | "key_rejected"
        | "balance_empty"
        | "speak_too_long"
        | "focus_lost"
        | "injection_focus_changed"
        | "focus_changed_low_memory"
        | "low_memory"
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
        // The isolated GPU probe has its own timeout and needs neither settings
        // nor the audio stream. Run it alongside the rest of startup.
        #[cfg(windows)]
        let probe = {
            let root = root.clone();
            let exe = std::env::current_exe()?;
            thread::Builder::new()
                .name("gpu-probe".into())
                .spawn(move || crate::engines::WorkerSetup::new(root, exe))?
        };
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut settings =
            SettingsStore::open(&root, Some(&old.join("settings.json")), secrets::import)?;
        #[cfg(windows)]
        if let Some(autostart) = startup::sync(settings.get().autostart) {
            let _ = settings.update(json!({ "autostart": autostart }));
        }
        // Verify the selected speech files concurrently with device discovery, before
        // the tray enumerates the rest. The model store shares work across callers.
        let models = ModelStore::new(root.join("models"));
        Self::verify_selected_model(&app, &models, &settings.get().local_model);
        let mut history = History::open(&root, &old).unwrap_or_else(|_| History::pending(&root, &old));
        let _ = history.expire(settings.get().translation_retention);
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
        #[cfg(windows)]
        let workers = probe.join().map_err(|_| io::Error::other("GPU probe thread failed"))?;
        #[cfg(windows)]
        let engines = workers.open();
        #[cfg(not(windows))]
        let engines = EngineBank::new(root.clone());
        #[cfg(windows)]
        let study = super::study::Store::open(root.join("caption-vocabulary.json"), app.clone())?;
        let core = Arc::new(Self {
            app,
            audio,
            hook,
            models,
            history: Mutex::new(history),
            #[cfg(windows)]
            recent: Mutex::default(),
            #[cfg(windows)]
            corrections: Mutex::new(super::corrections::Store::open(&root)),
            hardware: super::hardware::Hardware::detect(engines.adapter()),
            editor: Mutex::default(),
            translator: Mutex::default(),
            engines,
            #[cfg(windows)]
            workers,
            #[cfg(windows)]
            study,
            #[cfg(windows)]
            captions: Mutex::new(super::caption_window::Controller::open(&root)),
            ducking: Mutex::new(None),
            estimates: Mutex::new(Estimates::open(&root)),
            action_times: Mutex::new(ActionTimes::open(&root)),
            settings: Mutex::new(settings),
            session: Mutex::new(Session::default()),
            paused: AtomicBool::new(false),
            loading: Mutex::default(),
            warmup: Mutex::default(),
            quick_records: AtomicBool::new(false),
            cancellation: Mutex::new(Arc::new(AtomicBool::new(false))),
            quick_requests: Mutex::default(),
            quick_cancel: Mutex::default(),
            clipboard_owner: AtomicUsize::new(0),
            bubble: Mutex::new(None),
            log: Mutex::new(Log {
                directory: root.join("logs"),
            }),
        });
        #[cfg(windows)]
        super::layout::init(&core);
        let weak = Arc::downgrade(&core);
        thread::spawn(move || {
            for action in receiver {
                let Some(core) = weak.upgrade() else { break };
                if let Err(code) = core.action(action) {
                    core.notify("error", code);
                }
            }
        });
        core.prime_typing();
        let weak = Arc::downgrade(&core);
        thread::spawn(move || {
            let mut foreground = None;
            let mut last_reap = Instant::now();
            let mut last_expiry = Instant::now();
            #[cfg(windows)]
            let mut watch = hotkey::Watch::default();
            loop {
                // 34 ms keeps the maximum event rate below 30 Hz.
                thread::sleep(Duration::from_millis(34));
                let Some(core) = weak.upgrade() else { return };
                #[cfg(windows)]
                // Aerra Voice's own windows take the keys past the hook, so a miss there is no news.
                if core.hook.revive(&mut watch) && !own_window_in_front() {
                    core.log("hotkey_hook_restored", None);
                }
                super::tray::observe(&mut foreground);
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
                    let mut settings = core.settings();
                    // With little memory left the models leave early: cleanup after two minutes,
                    // recognition after the shortest time the settings offer. "Always" stays.
                    let low_memory = super::hardware::low_memory().is_some();
                    if low_memory && settings.model_idle_minutes > 5 {
                        settings.model_idle_minutes = 5;
                    }
                    let cleanup_idle = if low_memory { super::editor::IDLE } else { settings.model_idle_timeout() };
                    #[cfg(windows)]
                    lock(&core.recent).expire();
                    translate::part_count(); // Drop expired blocks even when the window is idle.
                    #[cfg(windows)]
                    super::caption_window::maintenance(&core.app, &core, &settings);
                    #[cfg(not(windows))]
                    core.engines.tick(&settings);
                    if last_expiry.elapsed() >= Duration::from_secs(60) {
                        last_expiry = Instant::now();
                        let mut history = lock(&core.history);
                        let before = history.len();
                        let saved = history.refresh();
                        let expired = history.len() < before;
                        drop(history);
                        if saved.is_err() { core.notify("error", "history_io"); }
                        if expired {
                            core.invalidate_quick_history();
                            core.refresh_tray();
                            shell::private_event(&core.app, "main", "history_expired", json!(null));
                        }
                    }
                    // A caption session keeps the model it started with, even after a settings change.
                    // Skip the tick when the caption state is busy rather than guess.
                    #[cfg(windows)]
                    let session = core.captions.try_lock().ok().map(|captions| captions.translator());
                    // Captions exist only on Windows.
                    #[cfg(not(windows))]
                    let session = Some(None::<(String, crate::settings::Device)>);
                    if let Some(session) = session {
                        if let Ok(mut translator) = core.translator.try_lock() {
                            match &session {
                                Some((id, device)) => translator.reap(Some(id), *device),
                                None => translator.reap(
                                    settings.translate.local_model.as_deref(),
                                    settings.translate.offline_device,
                                ),
                            }
                        }
                    }
                    let ai = settings.ai_cleanup;
                    if let Ok(mut editor) = core.editor.try_lock() {
                        editor.keep_for(cleanup_idle);
                        editor.reap(
                            ai.local_model.as_deref().filter(|_| ai.enabled),
                            settings.editor_device,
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
        settings.captions = Default::default();
        settings.ai_cleanup.prompt = None;
        for prompt in &mut settings.translate.prompts {
            prompt.instruction.clear();
        }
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
        if s.ai_cleanup.enabled {
            self.prepare_editor(&s, &token);
        }
    }

    fn prepare_editor(self: &Arc<Self>, s: &Settings, token: &Arc<AtomicBool>) {
        let Some(id) = s.ai_cleanup.local_model.as_deref() else { return };
        let Ok(editor) = self.editor.try_lock() else { return };
        if editor.loaded(id, s.editor_device) {
            return;
        }
        drop(editor);
        let core = Arc::clone(self);
        let settings = s.clone();
        let cancel = Arc::clone(token);
        thread::spawn(move || {
            if let Some(id) = settings.ai_cleanup.local_model.as_deref() {
                if let Ok(mut editor) = core.editor.try_lock() {
                    let _ = editor.prepare(&core.models, id, &settings, &cancel, |_| {});
                }
            }
        });
    }

    // Load in parallel with capture. Never submit audio, create a cloud client or
    // hold the session lock while waiting for either model. Normal finalization
    // remains responsible for retry, fallback and reporting any load failure.
    fn prepare_recording(self: &Arc<Self>, s: &Settings, cleanup: bool, token: &Arc<AtomicBool>) {
        if s.engine == Engine::Local && self.engines.timing_context(s).is_some_and(|(_, cold)| cold) {
            let core = Arc::clone(self);
            let settings = s.clone();
            let cancel = Arc::clone(token);
            thread::spawn(move || core.engines.prepare_local(&settings, cancel));
        }
        if cleanup {
            self.prepare_editor(s, token);
        }
    }

    fn verify_selected_model(app: &AppHandle, models: &ModelStore, model: &str) {
        let model = model.to_owned();
        let models = models.clone();
        let app = app.clone();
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
        let autostart_changed = next.autostart != old.autostart;
        if autostart_changed {
            startup::set(&self.app, next.autostart).map_err(IpcError::from)?;
        }
        let hotkey_changed = next.hotkey != old.hotkey;
        if hotkey_changed {
            if let Err(error) = self.hook.configure(next.hotkey.clone()) {
                if autostart_changed {
                    let _ = startup::set(&self.app, old.autostart);
                }
                return Err(error.into());
            }
        }
        let next = match store.commit(next) {
            Ok(next) => next,
            Err(error) => {
                if autostart_changed {
                    let _ = startup::set(&self.app, old.autostart);
                }
                if hotkey_changed {
                    let _ = self.hook.configure(old.hotkey);
                }
                return Err(error.into());
            }
        };
        #[cfg(windows)]
        if !super::context::allowed(&old, &next) {
            lock(&self.recent).clear();
        }
        if old.translate.cache_parts != next.translate.cache_parts
            || old.translate.cloud_glossary != next.translate.cloud_glossary
            || old.translate.glossary != next.translate.glossary {
            translate::clear_parts();
        }
        if old.translation_retention != next.translation_retention {
            if lock(&self.history).expire(next.translation_retention).is_err() {
                self.notify("error", "history_io");
            }
            self.invalidate_quick_history();
        }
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
            Self::verify_selected_model(&self.app, &self.models, &next.local_model);
        }
        if old.output_mode != next.output_mode
            || old.device != next.device
            || old.editor_device != next.editor_device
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
            Engine::Local => self.models.readiness(&settings.local_model),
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
        lock(&self.translator).reap(None, crate::settings::Device::Cpu);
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
            #[cfg(windows)]
            if !super::caption_window::close(&self.app, Some(code)) {
                lock(&self.session).exiting = false;
                return false;
            }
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
            Action::Captions => Some("hotkey_captions"),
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
            Action::Prompt(i) => self.translate_text(Mode::Prompt(i)),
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
            Action::Captions => {
                #[cfg(windows)]
                super::caption_window::toggle(&self.app);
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
            session.activity = Some(match mode {
                Mode::Prompt(index) => Activity {
                    name: "action",
                    label: self.settings().translate.prompts.get(index).map(|p| p.name.clone()),
                },
                _ => Activity { name: "translate", label: None },
            });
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
                Ok(None) => core.transition(&mut session, State::Idle, None, None),
                Ok(Some(done)) => core.finished(&mut session, done),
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

    /// Announces a step with its expected time. `cold` belongs to a local model that is not in memory.
    fn step(&self, work: Work, local: bool, model: &str, text: &str, cancelled: &AtomicBool, activity: Option<Activity>) -> Step {
        let chars = text.chars().count();
        let cold = local && {
            let settings = self.settings();
            let editor = if work == Work::Translate { &self.translator } else { &self.editor };
            let device = if work == Work::Translate { settings.translate.offline_device } else { settings.editor_device };
            // A busy one is being loaded by the warm-up right now.
            editor.try_lock().map_or(true, |editor| !editor.loaded(model, device))
        };
        let eta = lock(&self.action_times).estimate(work, local, model, chars, cold);
        let mut session = lock(&self.session);
        if session.state == State::Transcribing && !cancelled.load(Ordering::Acquire) {
            session.activity = activity.or_else(|| session.activity.take());
            self.transition(&mut session, State::Transcribing, None, Some((0, eta)));
        }
        drop(session);
        Step { work, local, model: model.to_owned(), chars, cold, began: Instant::now() }
    }

    /// Only a finished step teaches: a failed or cancelled one says nothing about the time.
    fn step_done(&self, step: Step) {
        lock(&self.action_times).record(step.work, step.local, &step.model, step.chars, millis(step.began.elapsed()), step.cold);
    }

    fn edit_step(&self, work: Work, text: &str, settings: &Settings, cancelled: &AtomicBool, activity: Option<Activity>) -> Step {
        let ai = &settings.ai_cleanup;
        self.step(work, ai.local_model.is_some(), ai.local_model.as_deref().unwrap_or(&ai.model), text, cancelled, activity)
    }

    fn translate_step(&self, text: &str, t: &Translate, cancelled: &AtomicBool, activity: Option<Activity>) -> Step {
        let model = t.local_model.as_deref().or(t.model.as_deref()).unwrap_or("default");
        self.step(Work::Translate, t.local_model.is_some(), model, text, cancelled, activity)
    }

    /// Idle, but the pill first says how it ended: the text changes in another window and is easy to miss.
    fn finished(self: &Arc<Self>, session: &mut Session, done: &'static str) {
        self.transition(session, State::Idle, None, None);
        let _ = self.app.emit("pill_done", json!({"key": done, "hold_ms": DONE_MS}));
        shell::flash_pill(&self.app, DONE_MS);
    }

    /// `Some(code)`: what the pill says at the end. None when the result opens a window of its own.
    fn run_translation(
        self: &Arc<Self>,
        mode: Mode,
        cancelled: &AtomicBool,
    ) -> Result<Option<&'static str>, &'static str> {
        let settings = self.settings();
        let t = &settings.translate;
        let window = inject::foreground().ok_or("focus_lost")?;
        // A synthetic Ctrl+C while Ctrl+Alt are still down would be Ctrl+Alt+C (© in Word,
        // a letter on AltGr layouts): never send it then.
        if !inject::wait_for_modifiers_released(Duration::from_millis(1500)) {
            return Err("release_keys");
        }
        if let Mode::Prompt(index) = mode {
            #[cfg(not(windows))]
            {
                let _ = index;
                return Err("select_text_first");
            }
            #[cfg(windows)]
            {
                if inject::foreground() != Some(window) || own_window_in_front() {
                    return Err("focus_lost");
                }
                let mut field = super::prompt_field::Field::read().ok_or("select_text_first")?;
                if inject::foreground() != Some(window) { return Err("focus_lost"); }
                let prompt = t.prompts.get(index).filter(|p| p.keys.is_some()).ok_or("invalid_setting")?;
                let editor = prompt.editor(&settings);
                selection::check_action(&field.text, editor.ai_cleanup.local_model.is_some())?;
                // These models only repeat the text without its noise: nothing like a prompt comes out.
                if prompt.instruction == crate::prompt_action::INSTRUCTION
                    && editor.ai_cleanup.local_model.as_deref().is_some_and(|id| id.starts_with("edit-ow-")) {
                    return Err("prompt_needs_model");
                }
                let work = if prompt.instruction == crate::prompt_action::INSTRUCTION { Work::Prompt } else { Work::Edit };
                let step = self.edit_step(work, &field.text, &editor, cancelled, None);
                let (edited, _, error) = self.edit_transcript(field.text.clone(), &editor, &BTreeMap::new(), cancelled, false);
                if cancelled.load(Ordering::Acquire) { return Err("cancelled"); }
                if let Some(code) = error { return Err(code); }
                self.step_done(step);
                if edited.is_empty() || edited == field.text { return Ok(Some("unchanged")); }
                // Select first: a slow program must not use up the time the answer spends in the clipboard.
                let selected = if inject::foreground() == Some(window) { field.select() } else { Err("window_changed") };
                let result = if selected.is_err() { Err("focus_lost") } else { inject::paste_prompt(self.clipboard_owner()?, window, &edited, settings.keep_in_clipboard, cancelled, || {
                    inject::wait_for_modifiers_released(Duration::from_millis(100))
                        && inject::foreground() == Some(window) && field.ready()
                }) };
                let Err(code) = result else { return Ok(Some("done")) };
                field.restore();
                if !matches!(code, "focus_lost" | "injection_focus_changed") { return Err(code); }
                // The window, the field or its text changed; the log says which. The answer took time
                // and may have cost money, so it goes to the clipboard instead of getting lost.
                self.log(selected.err().unwrap_or("field_changed_at_paste"), None);
                if let Some(name) = super::layout::window_program(window) {
                    let _ = lock(&self.log).program("text_action_window", &name);
                }
                let kept = self.clipboard_owner().and_then(|owner| inject::copy_if_active(owner, &edited, cancelled));
                return Err(if kept.is_ok() { "action_in_clipboard" } else { "focus_lost" });
            }
        }
        let (kind, still_safe) = selection::focus_kind();
        if kind == selection::FocusKind::Protected {
            return Err("select_text_first");
        }
        let owner = self.clipboard_owner()?;
        if mode == Mode::Show && (inject::foreground() != Some(window) || own_window_in_front()) {
            return Err("focus_lost");
        }
        let copied = inject::copy_selection_checked(owner, Some(window), None, cancelled, &still_safe)?;
        // Ctrl+A leaves the whole field selected; collapse it unless we replace it.
        let mut collapse = Collapse {
            still_safe: &still_safe,
            armed: false,
            window,
        };
        let next = match selection::decide(&kind, mode, copied) {
            Next::SelectAllThenCopy => {
                selection::after_select_all(inject::copy_selection_checked(
                    owner, Some(window), Some(&mut collapse.armed), cancelled, &still_safe,
                )?)
            }
            next => next,
        };
        let Next::Use { text, from_field } = next else {
            return Err("select_text_first");
        };
        selection::check_translation(&text)?;
        // The user's own text: the keyboard layout says what language they type in, so the
        // translation needs no detection (and "already in the target" needs no second call).
        // Received text and the show key keep auto-detect: the layout says nothing there.
        let typed_in = (mode == Mode::Translate && from_field)
            .then(|| inject::keyboard_langid(window))
            .flatten()
            .and_then(|langid| translate::layout_language(langid, &text));
        let step = self.translate_step(&text, t, cancelled, None);
        let (target, result) = match typed_in {
            Some(source) => {
                let target = translate::target_for_source(source, t);
                let language = match &target {
                    Target::Same(l) | Target::Reverse(l) => l.clone(),
                    Target::NoOther => return Err("translate_same_language"),
                };
                let mut result =
                    self.translate_input(&text, t, Some(source), &language, false, cancelled, None)?;
                result.detected.get_or_insert_with(|| source.to_owned());
                (target, result)
            }
            None => {
                let first = self.translate_input(&text, t, None, &t.target, false, cancelled, None)?;
                let target = translate::reverse_target(first.detected.as_deref(), t);
                let result = match &target {
                    Target::Same(_) => first,
                    Target::Reverse(language) => {
                        let mut reversed = self.translate_input(&text, t, None, language, false, cancelled, None)?;
                        reversed.detected = reversed.detected.or(first.detected);
                        reversed
                    }
                    Target::NoOther => return Err("translate_same_language"),
                };
                (target, result)
            }
        };
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        self.step_done(step);
        let mut done = None;
        let language = match &target {
            Target::Reverse(l) => l.clone(),
            _ => t.target.clone(),
        };
        let same_window = inject::foreground() == Some(window) && still_safe();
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
            if t.local_model.is_some() { Engine::Local } else { Engine::Openrouter },
            if mode == Mode::Show { "show" } else { "translate" },
        );
        match selection::output_decision(mode, from_field, &target, same_window) {
            Output::Quick => {
                self.publish_history(item.clone(), &settings);
                if same_window {
                    shell::open_selection(&self.app, item, window);
                }
                return Ok(None);
            }
            Output::Replace => {
                #[cfg(windows)]
                let pasted = inject::paste_prompt(owner, window, &result.text, settings.keep_in_clipboard, cancelled, &still_safe);
                #[cfg(not(windows))]
                let pasted = inject::inject(
                    owner,
                    Some(window),
                    &result.text,
                    OutputMode::Paste,
                    settings.keep_in_clipboard,
                    cancelled,
                );
                match pasted {
                    Ok(()) => {
                        collapse.armed = false;
                        done = Some("done");
                    }
                    Err("cancelled") => return Err("cancelled"),
                    // Focus moved or the paste failed: the translation is not lost.
                    Err(_) => self.show_bubble(&item, &text, still_safe(), window),
                }
            }
            Output::Popup { can_replace } => {
                self.show_bubble(&item, &text, can_replace && same_window, window);
            }
        }
        self.publish_history(item, &settings);
        Ok(done)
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
        group: Option<String>,
        cache_session: u64,
        settings: Settings,
        cancel: Arc<AtomicBool>,
        mut show: impl FnMut(&str),
    ) -> Result<Value, &'static str> {
        selection::check_translation(text)?;
        let began = Instant::now();
        let model = self.quick_model(&settings.translate);
        let mut seen = false;
        let mut show = |shown: &str| {
            if !std::mem::replace(&mut seen, true) {
                self.quick_shown(&model, text, began);
            }
            show(shown);
        };
        // History orders live drafts by when the request started, not when its answer came.
        let started = Item::new(String::new(), Engine::Openrouter).ts;
        let mut t = settings.translate.clone();
        if let Some(target) = target.filter(|s| !s.is_empty()) {
            t.target = target.to_owned();
        }
        let t = &t;
        if t.local_model.is_some() {
            std::mem::replace(&mut *lock(&self.quick_cancel), Arc::clone(&cancel))
                .store(true, Ordering::Release);
        }
        let cancel = &*cancel;
        let source = source.filter(|s| !s.is_empty() && *s != "auto");
        // The language comes before the text: an answer in the wrong direction is dropped before it is shown.
        let mut turned = None;
        let first = self.translate_shown(text, t, source, &t.target, cancel, cache_session, &mut |arrived| {
            match arrived {
                Arrived::Text(s) => show(s),
                Arrived::Detected(d) if source.is_none() => {
                    let to = translate::reverse_target(Some(d), t);
                    if !matches!(to, Target::Same(_)) {
                        turned = Some((d.to_owned(), to));
                        return Err("turned");
                    }
                }
                Arrived::Detected(_) => {}
            }
            Ok(())
        });
        let (detected, to, first) = match turned {
            Some((detected, to)) => (Some(detected), to, None),
            None => {
                let first = first?;
                let detected = first.detected.clone().or(source.map(str::to_owned));
                let to = translate::reverse_target(detected.as_deref(), t);
                (detected, to, Some(first))
            }
        };
        let (language, result) = match (source, to, first) {
            (None, Target::NoOther, _) => return Err("translate_same_language"),
            (None, Target::Reverse(l), _) => {
                let again = self.translate_shown(text, t, None, &l, cancel, cache_session, &mut |arrived| {
                    if let Arrived::Text(s) = arrived { show(s); }
                    Ok(())
                })?;
                (l, again)
            }
            (_, _, Some(first)) => (t.target.clone(), first),
            (_, _, None) => return Err("state_error"),
        };
        if !seen {
            self.quick_shown(&model, text, began);
        }
        let detected = result.detected.or(detected);
        let id = self.keep_quick(result.text.clone(), text.to_owned(), language.clone(), detected.clone(), group, Some(started), &settings);
        Ok(json!({"id": id, "translation": result.text, "detected": detected, "target": language}))
    }

    /// The model of the Translate window, whether it is a local one, and whether it has to be loaded first.
    fn quick_model(&self, t: &Translate) -> (String, bool, bool) {
        let local = t.local_model.is_some();
        let id = t.local_model.as_deref().or(t.model.as_deref()).unwrap_or("default").to_owned();
        let cold = local && self.translator.try_lock().map_or(true, |editor| !editor.loaded(&id, t.offline_device));
        (id, local, cold)
    }

    fn quick_shown(&self, (id, local, cold): &(String, bool, bool), text: &str, began: Instant) {
        // An answer from the cache is there at once and says nothing about the network.
        if began.elapsed() >= Duration::from_millis(150) {
            lock(&self.action_times).record(Work::Shown, *local, id, text.chars().count(), millis(began.elapsed()), *cold);
        }
    }

    /// How long the Translate window will wait for the first words of a text of this length.
    pub fn quick_estimate(&self, chars: usize) -> Option<u64> {
        let (id, local, cold) = self.quick_model(&self.settings().translate);
        lock(&self.action_times).estimate(Work::Shown, local, &id, chars, cold)
    }

    /// A request of the Translate window that `stop_quick` can end. `None` gives one nobody ends.
    pub fn quick_request(&self, id: Option<String>) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Some(id) = id.filter(|id| id.len() <= 64) {
            let mut requests = lock(&self.quick_requests);
            // A finished request holds no flag any more.
            requests.retain(|(_, flag)| Arc::strong_count(flag) > 1);
            requests.push((id, Arc::clone(&flag)));
        }
        flag
    }

    pub fn stop_quick(&self, id: &str) {
        for (_, flag) in lock(&self.quick_requests).iter().filter(|(known, _)| known == id) {
            flag.store(true, Ordering::Release);
        }
    }

    /// One part of a long text. `target` is where the text belongs once its language is known: another
    /// favorite when it is in the asked one already, null when there is no other favorite.
    pub fn quick_part(
        &self, text: &str, source: Option<&str>, target: &str, context: Option<Value>,
        fresh: bool, cache_session: u64, cancel: &AtomicBool, mut show: impl FnMut(&str),
    ) -> Result<Value, &'static str> {
        selection::check_translation(text)?;
        let t = Translate { target: target.to_owned(), ..self.settings().translate };
        if t.local_model.is_some() { return Err("invalid_setting"); }
        let source = source.filter(|s| !s.is_empty() && *s != "auto");
        let began = Instant::now();
        let model = self.quick_model(&t);
        let mut seen = false;
        let result = translate::translate_part(text, &t, source, target, context, cancel, cache_session, fresh, &mut |shown| {
            if !std::mem::replace(&mut seen, true) { self.quick_shown(&model, text, began); }
            show(shown);
        })?;
        if !seen { self.quick_shown(&model, text, began); }
        let target = match (source, translate::reverse_target(result.detected.as_deref(), &t)) {
            (None, Target::NoOther) => None,
            (None, Target::Reverse(other)) => Some(other),
            _ => Some(t.target),
        };
        Ok(json!({"text": result.text, "detected": result.detected, "target": target}))
    }

    /// Keeps a translation of the Translate window in history and returns its id.
    pub fn keep_quick(
        &self, translation: String, text: String, target: String, detected: Option<String>,
        group: Option<String>, started: Option<f64>, settings: &Settings,
    ) -> String {
        let t = &settings.translate;
        let style = serde_json::to_value(translate::effective_style(t))
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let item = Item::translation(
            translation,
            text,
            target,
            detected,
            style,
            if t.local_model.is_some() { Engine::Local } else { Engine::Openrouter },
            "quick",
        );
        // A live draft's id: up to 64 characters, so a page cannot grow history lines without bound.
        let item = Item { group: group.filter(|g| !g.is_empty() && g.len() <= 64), ts: started.unwrap_or(item.ts), ..item };
        let id = item.id.clone();
        self.publish_history(item, settings);
        id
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
                "engine": item.engine,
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

    /// The dictation in work, or its error, belongs to the Translate window.
    pub(super) fn quick_records(&self) -> bool {
        self.quick_records.load(Ordering::Acquire)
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
        if session.resume_tail(action, translate, quick.is_some()) {
            if action == Action::Press && session.live_target.is_some() {
                self.hook.begin_typing();
            }
            self.transition(&mut session, State::Recording, None, None);
            return Ok(());
        }
        if !session.admits_recording() {
            self.log("dictation_not_admitted", None);
            if session.state == State::Transcribing
                || (session.state == State::Recording && (session.recording.is_none() || session.pending_stop.is_some()))
            {
                return Err("dictation_busy");
            }
            return Ok(());
        }
        let target = inject::foreground();
        let destination = super::destination::Destination::capture(target.filter(|_| quick.is_none()));
        let (mut settings, variants) = {
            let store = lock(&self.settings);
            (store.get().clone(), store.dictionary_variants().clone())
        };
        #[cfg(windows)]
        let destination = {
            let mut destination = destination;
            if quick.is_none() && !translate {
                destination.bind(&lock(&self.corrections), &settings);
            }
            destination
        };
        if quick.is_some() || translate {
            // Voice translation and Quick's automatic translation must never expand
            // private shortcuts into text that is subsequently sent as input.
            settings.prepare_translation_input();
        }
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
        if translate || (quick.is_some() && settings.translate.local_model.is_some()) {
            translate::prepare_voice(&mut settings);
        }
        self.ready(&settings).map_err(|code| {
            if settings.translate_audio && code == "model_missing" { "offline_model_missing" } else { code }
        })?;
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
        // The models load while the user speaks, with live typing too: the first dictation after a break is the slow one.
        self.prepare_recording(&settings, plan.cleanup, &cancelled);
        self.quick_records.store(quick.is_some(), Ordering::Release);
        let typing = quick.is_some().then(|| {
            QuickTyping::start(Arc::downgrade(self), settings.clone(), variants.clone(), Arc::clone(&cancelled))
        });
        let live = plan.live.then(|| {
            if action == Action::Press {
                self.hook.begin_typing();
            }
            LiveTyping::start(
                Arc::downgrade(self),
                session.generation,
                target,
                destination.clone(),
                settings.clone(),
                variants.clone(),
                cancelled,
            )
        });
        session.live_target = live.as_ref().and(target);
        let sounds = settings.sounds;
        session.recording = Some(Recording {
            destination,
            settings,
            variants,
            live,
            typing,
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
                self.nothing_heard(&mut session, audio.len() as u64 * 1000 / u64::from(SAMPLE_RATE), loudness(&audio), recording.settings.preroll_ms);
                return;
            }
            let audio_ms = audio.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
            // Most of a dictation into the Translate window is done already: no estimate fits what is left.
            let timing = if live.is_some() || recording.typing.is_some() {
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
        let mut notice = None;
        if let Some(typing) = recording.typing.take() {
            let result = typing.finish(audio.clone());
            let mut session = lock(&self.session);
            if cancelled.load(Ordering::Acquire) || session.generation != generation {
                return;
            }
            let output = match result {
                Ok(output) => output,
                Err(code) => return self.fail(&mut session, code),
            };
            if !output.text.is_empty() {
                if output.cpu_fallback {
                    self.notify("info", "device_cpu");
                }
                let raw = output.raw.filter(|_| recording.settings.ai_cleanup.enabled);
                self.finish_output(output.text, raw, &recording.settings, stopped, audio_ms, None);
            }
            let Some(left) = output.left else {
                return self.settle(&mut session, output.notice);
            };
            // What the phrases did not get is recognised below, as a dictation of its own.
            self.log("quick_typing_rest", Some(left.len() as u64 * 1000 / u64::from(SAMPLE_RATE)));
            audio = left;
            notice = output.notice;
        }
        let settings = &recording.settings;
        let mut live_result = None;
        if let Some(live) = live {
            let result = live.finish(audio.clone());
            let silent = result.as_ref().is_ok_and(|o| o.notice.is_none() && o.whole().trim().is_empty())
                && !cancelled.load(Ordering::Acquire);
            // Live typing hears short pieces. When they gave nothing, the whole recording goes once more below.
            if !silent {
                live_result = Some(result);
            } else if audio::has_speech(&audio, || cancelled.load(Ordering::Acquire)) {
                self.log("live_empty_retry", Some(audio_ms));
            } else {
                let mut session = lock(&self.session);
                if session.generation == generation && !cancelled.load(Ordering::Acquire) {
                    self.nothing_heard(&mut session, audio_ms, loudness(&audio), settings.preroll_ms);
                }
                return;
            }
        }
        if let Some(mut result) = live_result {
            let mut live_raw = None;
            if let Some((output, code)) = result.as_ref().ok().and_then(|o| Some((o, o.undelivered.as_ref()?.0))) {
                // The pill has room for one message, and it says where the text is.
                if output.notice == Some("request_rejected") {
                    self.notify("error", "request_rejected");
                }
                self.save_undelivered(code, output.whole(), &recording, generation, &cancelled);
                return;
            }
            // Only a local editor may see the assembled draft, including expanded snippets.
            if let Ok(output) = result.as_mut() {
                if settings.ai_cleanup.enabled && settings.ai_cleanup.local_model.is_some()
                    && !output.text.trim().is_empty()
                    && !cancelled.load(Ordering::Acquire)
                {
                    let step = self.edit_step(Work::Cleanup, &output.text, settings, &cancelled, Some(CLEANUP));
                    let (edited, _, failure) = self.edit_transcript(
                        output.text.clone(),
                        settings,
                        &recording.variants,
                        &cancelled,
                        false,
                    );
                    if failure.is_none() && !cancelled.load(Ordering::Acquire) {
                        self.step_done(step);
                    }
                    if failure.is_some() {
                        // Missing words matter more than missing cleanup.
                        output.notice = output.notice.or(failure);
                    } else {
                        let profile = recording.destination.profile(&settings.translate.layout_exclusions);
                        let edited = profile.correct(&edited, settings).unwrap_or(edited);
                        #[cfg(windows)]
                        let learned = self.spelling_hint(&recording.destination, settings, &edited, false);
                        #[cfg(windows)]
                        let edited = learned.as_ref().map(|h| h.text.clone()).unwrap_or(edited);
                        if edited != output.text && !edited.trim().is_empty() {
                            let replaced = self.clipboard_owner().and_then(|owner| {
                                recording.destination.replace(owner, &output.text, &edited, &cancelled,
                                    #[cfg(windows)]
                                    || learned.as_ref().is_none_or(|h| self.hint_valid(&recording.destination, settings, h)))
                            });
                            // Swapped: history and clipboard get the edited text. Otherwise the draft
                            // on screen stays as it is, and history keeps what is on screen.
                            // The log shows which, so a draft left unedited is never silent.
                            match replaced {
                                Ok(()) => {
                                    #[cfg(windows)]
                                    if learned.is_some() {
                                        recording.destination.corrected.store(true, Ordering::Release);
                                    }
                                    self.log("live_edit_swapped", None);
                                    live_raw = Some(std::mem::replace(&mut output.text, edited));
                                }
                                Err(code) => {
                                    self.log("live_edit_kept_draft", None);
                                    self.log(code, None);
                                }
                            }
                        } else {
                            self.log("live_edit_unchanged", None);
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
                    let notice = output.notice;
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
                            self.finish_output(output.text, live_raw.or(output.before_profile), settings, stopped, audio_ms, Some(&recording.destination));
                        }
                    }
                    self.settle(&mut session, notice);
                    drop(session);
                    if output.cpu_fallback {
                        self.emit_status();
                    }
                }
                Err(code) => self.fail(&mut session, code),
            }
            return;
        }
        let loudness = loudness(&audio); // the microphone's own, before the gain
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
        let mut raw = None;
        let (text, cleanup, failure) = if settings.translate_audio {
            // Whisper already returned English. No second pass, dictionary, style or cloud fallback.
            (recognized.text, Duration::ZERO, None)
        } else if recording.translate {
            let source =
                if settings.cloud_dictionary {
                    postprocess::apply_dictionary(recognized.text, settings, &recording.variants)
                } else { recognized.text };
            let started = Instant::now();
            let t = &settings.translate;
            let result = if source.trim().is_empty() {
                Err("empty")
            } else {
                let language = if t.local_model.is_some() && !crate::engines::automatic_language(&settings.local_model) {
                    translate::speech_language(&settings.language)
                } else { None };
                let step = self.translate_step(&source, t, &cancelled, Some(Activity { name: "translate", label: None }));
                self.translate_input(&source, t, language, &t.target, true, &cancelled, None).inspect(|_| self.step_done(step))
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
                        self.publish_history(item, settings);
                    }
                    (String::new(), started.elapsed(), Some(code))
                }
            }
        } else {
            raw = settings.ai_cleanup.enabled.then(|| recognized.text.clone());
            let step = (settings.ai_cleanup.enabled && !recognized.text.trim().is_empty())
                .then(|| self.edit_step(Work::Cleanup, &recognized.text, settings, &cancelled, Some(CLEANUP)));
            let edited = self.edit_transcript(
                recognized.text,
                settings,
                &recording.variants,
                &cancelled,
                false,
            );
            if let Some(step) = step.filter(|_| edited.2.is_none() && !cancelled.load(Ordering::Acquire)) {
                self.step_done(step);
            }
            edited
        };
        let mut session = lock(&self.session);
        if cancelled.load(Ordering::Acquire) || session.generation != generation {
            return;
        }
        if recognized.cpu_fallback {
            self.notify("info", "device_cpu");
        }
        let text_empty = text.trim().is_empty();
        if !text.is_empty() && recording.to_quick {
            shell::private_event(&self.app, "quick", "quick_dictation", json!({ "text": text }));
            self.finish_output(text, raw, settings, stopped, audio_ms, None);
        } else if !text.is_empty() {
            // Type mode finishes through LiveTyping above. It gets here only when nothing at all was typed.
            let text = if recording.translate || settings.translate_audio {
                text
            } else if let Some(edited) = recording.destination
                .profile(&settings.translate.layout_exclusions).correct(&text, settings) {
                raw.get_or_insert(text);
                edited
            } else { text };
            #[cfg(windows)]
            let hint = if recording.translate || settings.translate_audio { None } else {
                self.spelling_hint(&recording.destination, settings, &text, true)
            };
            let result = self.clipboard_owner().and_then(|owner| {
                recording.destination.paste(
                    owner,
                    &text,
                    settings.keep_in_clipboard,
                    &cancelled,
                    #[cfg(windows)]
                    hint.as_ref().map(|h| h.text.as_str()),
                    #[cfg(windows)]
                    || hint.as_ref().is_none_or(|h| self.hint_valid(&recording.destination, settings, h)),
                )
            });
            if let Err(code) = result {
                if code == "cancelled" || cancelled.load(Ordering::Acquire) {
                    return;
                }
                self.log_undelivered(code);
                #[cfg(windows)]
                if let Some(reason) = recording.destination.refusal() {
                    self.log(reason, None);
                }
                let mut item = Item::new(text, settings.engine);
                item.raw_text = raw.filter(|raw| raw.trim() != item.text.trim());
                item.paste_failed = true;
                let saved = self.publish_history(item, settings);
                self.fail(&mut session, if saved { "paste_recovered" } else { "paste_unsaved" });
                return;
            }
            #[cfg(windows)]
            let text = if let Some(change) = hint.filter(|_| result == Ok(true)) {
                if change.draft.is_none() {
                    recording.destination.corrected.store(true, Ordering::Release);
                }
                raw.get_or_insert(text);
                change.text
            } else { text };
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
                    self.publish_history(item, settings);
                }
                None => self.finish_output(text, raw, settings, stopped, audio_ms, (!settings.translate_audio).then_some(&recording.destination)),
            }
        }
        if text_empty && failure.is_none() {
            self.nothing_heard(&mut session, audio_ms, loudness, settings.preroll_ms);
            return;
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
        self.settle(&mut session, failure.or(notice));
        drop(session);
        if recognized.cpu_fallback {
            self.emit_status();
        }
    }

    fn finish_output(
        &self,
        text: String,
        raw: Option<String>,
        settings: &Settings,
        stopped: Instant,
        audio_ms: u64,
        _destination: Option<&super::destination::Destination>,
    ) {
        let mut item = Item::new(text, settings.engine);
        item.raw_text = raw.filter(|raw| raw.trim() != item.text.trim());
        item.audio_ms = (audio_ms > 0).then_some(audio_ms);
        self.log("dictation_pasted", Some(millis(stopped.elapsed())));
        #[cfg(windows)]
        let id = item.id.clone();
        #[cfg(windows)]
        if let Some(dest) = _destination.filter(|d| !d.corrected.load(Ordering::Acquire)) {
            if let Some(ticket) = &dest.ticket {
                if self.learning_allowed(settings) {
                    item.correction_scope = lock(&self.corrections).source(ticket, &item.text, settings);
                }
            }
        }
        if !self.publish_history(item, settings) { return; }
        #[cfg(windows)]
        if let Some(destination) = _destination {
            let Some(window) = destination.scope(&settings.translate.layout_exclusions) else { return };
            if destination.corrected.load(Ordering::Acquire) {
                lock(&self.recent).forget_window(window);
                return;
            }
            let store = lock(&self.settings);
            if super::context::allowed(settings, store.get()) {
                let history = lock(&self.history);
                if history.delivered(&id).is_some_and(|s| super::context::useful(s, settings)) {
                    lock(&self.recent).record(window, destination, id, settings.history_epoch);
                } else {
                    lock(&self.recent).forget_window(window);
                }
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn change_corrections(&self, action: super::corrections::Action)
        -> IpcResult<super::corrections::State> {
        let settings = lock(&self.settings);
        let history = lock(&self.history);
        let item = match &action {
            super::corrections::Action::Remember { id, .. } => history.correction_source(id),
            _ => None,
        };
        lock(&self.corrections).change(action, item, settings.get()).map_err(Into::into)
    }

    #[cfg(windows)]
    fn learning_allowed(&self, settings: &Settings) -> bool {
        let store = lock(&self.settings);
        let current = store.get();
        // The shared lease in allowed() is revoked by dictionary or snippet changes,
        // even when a subsequent update immediately restores the old values.
        super::context::allowed(settings, current) && settings.language == current.language
            && settings.basic_cleanup == current.basic_cleanup && settings.ai_cleanup == current.ai_cleanup
    }

    #[cfg(windows)]
    pub(super) fn spelling_hint(&self, destination: &super::destination::Destination,
        settings: &Settings, text: &str, first: bool) -> Option<super::context::Correction> {
        use super::context::*;
        if let Some(ticket) = &destination.ticket {
            if self.learning_allowed(settings) {
                if let Some(text) = lock(&self.corrections).apply(ticket, text, settings) {
                    return Some(Correction { text, draft: None });
                }
            }
        }
        if !first || text.is_ascii() || !plain(text, settings) || !allowed(settings, lock(&self.settings).get()) {
            return None;
        }
        let window = destination.scope(&settings.translate.layout_exclusions)?;
        let source = lock(&self.recent).get(window, settings.history_epoch)?;
        if !source.destination.same_draft_target(destination) { return None; }
        let prior = {
            let history = lock(&self.history);
            let old = history.delivered(&source.id)?;
            if !plain(old, settings) { return None; }
            old.to_owned()
        };
        let text = spelling(&prior, text)?;
        Some(Correction { text, draft: Some((source, prior)) })
    }

    #[cfg(windows)]
    pub(super) fn hint_valid(&self, destination: &super::destination::Destination,
        settings: &Settings, hint: &super::context::Correction) -> bool {
        let Some(window) = destination.scope(&settings.translate.layout_exclusions) else { return false };
        let Some((source, prior)) = &hint.draft else {
            return self.learning_allowed(settings) && destination.ticket.as_ref()
                .is_some_and(|ticket| lock(&self.corrections).valid(ticket));
        };
        let permitted = || {
            let store = lock(&self.settings);
            super::context::allowed(settings, store.get())
                && lock(&self.recent).get(window, settings.history_epoch).is_some_and(|e| e.id == source.id)
        };
        permitted() && source.destination.continues(destination, prior) && permitted()
    }

    pub(super) fn clear_history(&self) -> IpcResult<()> {
        // Serialize the reset against publish_history in the same lock order.
        let mut store = lock(&self.settings);
        lock(&self.history).clear().map_err(|_| "history_io")?;
        store.invalidate_pending_history();
        #[cfg(windows)]
        lock(&self.recent).clear();
        translate::clear_parts();
        drop(store);
        self.invalidate_quick_history();
        self.refresh_tray();
        Ok(())
    }

    pub(super) fn invalidate_quick_history(&self) {
        shell::private_event(&self.app, "quick", "history_expired", json!(null));
    }

    fn publish_history(&self, item: Item, started: &Settings) -> bool {
        let store = lock(&self.settings);
        if !started.can_save_to(store.get()) { return false; }
        let result = lock(&self.history).append(item.clone());
        drop(store);
        if result.is_err() {
            self.notify("error", "history_io");
            return false;
        }
        self.refresh_tray();
        shell::private_event(&self.app, "main", "dictation_done", json!({"item": item}));
        true
    }

    pub(super) fn edit_transcript(
        &self,
        raw: String,
        settings: &Settings,
        variants: &BTreeMap<String, Vec<String>>,
        cancelled: &AtomicBool,
        continuation: bool,
    ) -> (String, Duration, Option<&'static str>) {
        let local = settings.ai_cleanup.local_model.as_deref();
        let missing = std::cell::Cell::new(false);
        let (text, elapsed, failed) =
            postprocess::process(raw.clone(), settings, variants, cancelled, |input| match local {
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
                            // A file another program holds open reports the same code.
                            missing.set(code == "model_missing"
                                && self.models.editor_path(id).is_none_or(|p| !p.exists()));
                            if code != "cancelled" {
                                self.log(code, None);
                            }
                            None
                        }
                    }
                }
                None => {
                    postprocess::remote_cleanup(input, settings, cancelled, continuation)
                }
            });
        let error = (failed && !cancelled.load(Ordering::Acquire))
            .then_some(edit_failure(local.is_some(), missing.get()));
        // A finished AI edit leaves a line too, so the log shows whether cleanup ran at all.
        if !failed && !elapsed.is_zero() {
            self.log(
                if local.is_some() { "local_edit" } else { "cloud_edit" },
                Some(elapsed.as_millis() as u64),
            );
            if text == raw.trim() {
                self.log("edit_unchanged", None);
            }
        }
        (text, elapsed, error)
    }

    /// Live typing could not write a phrase. The log gets the reason, the program that is in
    /// front now (never its title or text) and the free memory when it is low.
    pub(super) fn log_undelivered(&self, code: &'static str) {
        self.log(code, None);
        #[cfg(windows)]
        if let Some(name) = inject::foreground().and_then(super::layout::window_program) {
            let _ = lock(&self.log).program("front_window", &name);
        }
        if let Some(free) = super::hardware::low_memory() {
            self.log("free_memory_mb", Some(free));
        }
    }

    /// The window changed while the user was speaking: what was said goes to History, and to
    /// the clipboard when dictations are kept there.
    fn save_undelivered(
        self: &Arc<Self>,
        code: &'static str,
        said: String,
        recording: &Recording,
        generation: u64,
        cancelled: &AtomicBool,
    ) {
        let settings = &recording.settings;
        let mut raw = None;
        let mut text = said;
        if settings.ai_cleanup.enabled && settings.ai_cleanup.local_model.is_some() {
            let (edited, _, failure) =
                self.edit_transcript(text.clone(), settings, &recording.variants, cancelled, false);
            if failure.is_none() && !edited.trim().is_empty() {
                raw = Some(std::mem::replace(&mut text, edited));
            }
        }
        let mut session = lock(&self.session);
        if cancelled.load(Ordering::Acquire) || session.generation != generation {
            return;
        }
        if text.trim().is_empty() {
            self.transition(&mut session, State::Idle, None, None);
            return;
        }
        if settings.keep_in_clipboard {
            let _ = self
                .clipboard_owner()
                .and_then(|owner| inject::copy_if_active(owner, &text, cancelled));
        }
        let mut item = Item::new(text, settings.engine);
        item.raw_text = raw.filter(|raw| raw.trim() != item.text.trim());
        item.paste_failed = true;
        let saved = self.publish_history(item, settings);
        self.fail(&mut session, match code {
            _ if !saved => "paste_unsaved",
            // Says that the window changed and where the text is, and names low memory.
            "injection_focus_changed" => code,
            _ => "paste_recovered",
        });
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
        if state == State::Idle {
            self.quick_records.store(false, Ordering::Release);
        }
        if state != State::Transcribing {
            session.activity = None;
        }
        if matches!(state, State::Idle | State::Error) {
            session.live_target = None;
            // A silent clip, empty transcript or failed recognition can finish
            // while its speculative editor load is still running.
            let current = lock(&self.cancellation);
            current.store(true, Ordering::Release);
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
        if let Some(activity) = &session.activity {
            data["activity"] = json!(activity.name);
            if activity.name == "translate" {
                data["translate_label"] = json!(translate::short_label(&self.settings().translate));
            }
            if let Some(label) = &activity.label {
                data["action_label"] = json!(label);
            }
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
        // A full memory makes models load for seconds and windows hang, so say so. The log keeps
        // both the original code and the free megabytes.
        let low = super::hardware::low_memory();
        let shown = explain(code, low.is_some());
        if shown != code {
            self.log(code, None);
            self.log("free_memory_mb", low);
        }
        let hold = if matches!(shown, "low_memory" | "focus_changed_low_memory" | "injection_focus_changed") {
            TRANSLATE_ERROR_MS
        } else {
            ERROR_MS
        };
        self.fail_for(session, shown, hold);
    }

    /// A recording that gave no text never ends without a word: the pill says why, and the log keeps the length and
    /// the loudness, never the sound. Only a tap on the key stays silent.
    fn nothing_heard(self: &Arc<Self>, session: &mut Session, ms: u64, (peak, rms): (f32, f32), preroll_ms: u32) {
        let db = |level: f32| (20.0 * level.max(1e-6).log10()).round() as i32;
        let _ = lock(&self.log).line("nothing_heard", Some(format!("ms={ms} peak_db={} rms_db={}", db(peak), db(rms))));
        match silence(ms.saturating_sub(u64::from(preroll_ms)), peak) {
            Some(code) => self.fail_for(session, code, TRANSLATE_ERROR_MS),
            None => self.transition(session, State::Idle, None, None),
        }
    }

    /// The end of a dictation. A problem on the way (no AI cleanup, no translation) goes to the
    /// pill: a toast alone is invisible with the main window closed. The next dictation can start
    /// at once, as from any Error state.
    fn settle(self: &Arc<Self>, session: &mut Session, notice: Option<&'static str>) {
        match notice {
            Some(code) => self.fail_for(session, code, TRANSLATE_ERROR_MS),
            None => self.transition(session, State::Idle, None, None),
        }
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
        #[cfg(windows)]
        if lock(&self.captions).uses(id) {
            return Err("model_in_use".into());
        }
        if settings.translate.local_model.as_deref() == Some(id)
            || pending.is_some_and(|s| s.translate.local_model.as_deref() == Some(id))
            || settings.translate.offline_model.as_deref() == Some(id)
            || settings.ai_cleanup.local_model.as_deref() == Some(id)
            || pending.is_some_and(|s| s.ai_cleanup.local_model.as_deref() == Some(id))
            || (settings.engine == Engine::Local && settings.local_model == id)
            || pending.is_some_and(|settings| {
                settings.engine == Engine::Local && settings.local_model == id
            })
            || session.state == State::Transcribing
        {
            return Err("model_in_use".into());
        }
        if models::translator(id) {
            self.translator.try_lock().map_err(|_| "model_in_use")?
                .reap(None, crate::settings::Device::Cpu);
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

    pub(super) fn log(&self, code: &'static str, duration: Option<u64>) {
        let refused = (code == "request_rejected").then(|| self.engines.cloud.take_rejection()).flatten();
        let _ = match refused {
            Some(detail) => lock(&self.log).line(code, Some(detail)),
            None => lock(&self.log).write(code, duration),
        };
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
        self.line(code, duration.map(|ms| format!("ms={ms}")))
    }

    /// `name` is the file name of a program, never a window title.
    #[cfg(windows)]
    fn program(&self, code: &'static str, name: &str) -> io::Result<()> {
        self.line(code, Some(format!("program={name}")))
    }

    fn line(&self, code: &'static str, detail: Option<String>) -> io::Result<()> {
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
        if let Some(detail) = detail {
            writeln!(file, "{stamp} {code} {detail}")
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

    #[test]
    fn only_a_tap_on_the_key_ends_without_a_word() {
        use super::silence;
        assert_eq!(silence(300, 0.2), None);
        assert_eq!(silence(2000, 0.2), Some("no_speech"));
        assert_eq!(silence(2000, 0.0), Some("microphone_silent"));
    }

    fn recording_session() -> Session {
        Session {
            state: State::Recording,
            recording: Some(Recording {
                destination: Default::default(),
                settings: Default::default(),
                variants: Default::default(),
                live: None,
                translate: false,
                typing: None,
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
            assert!(!session.resume_tail(press, true, false));
            assert!(!session.resume_tail(press, false, true));
            assert!(session.resume_tail(press, false, false));
            assert!(session.take_stop(0, first).is_none());
            let second = session.schedule_stop(release);
            assert!(session.take_stop(0, first).is_none());
            assert!(session.take_stop(0, second).is_some());
            assert!(!session.resume_tail(press, false, false));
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
        assert!(!s.resume_tail(Action::Press, false, false));
        assert!(s.take_stop(0, id).is_some());
        assert!(s.take_stop(0, id).is_none());
    }

    #[test]
    fn explicit_stop_overrides_release_and_cannot_resume() {
        let mut session = recording_session();
        let first = session.schedule_stop(HotkeyRelease);
        assert!(session.should_stop(Button));
        let button = session.schedule_stop(Button);
        assert!(!session.resume_tail(Action::Press, false, false));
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
