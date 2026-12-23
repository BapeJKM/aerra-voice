//! Windows captions. The main thread owns window changes. Audio never runs on it.
#[cfg(test)]
mod native_test;
#[cfg(test)]
mod native_hide_test;
pub(crate) mod ink;

use super::{
    caption_history,
    caption_memory::{self, Memory, Pending, Phrase},
    captions,
    core::{lock, Core, IpcResult},
    shell,
};
use crate::{
    app_audio::Front,
    engines::EngineBank,
    settings::{Device, Engine, Settings, UiLanguage},
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use windows_sys::Win32::{
    Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, RGN_OR},
    UI::WindowsAndMessaging::{
        GetWindowRect, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SW_HIDE,
        SW_SHOWNOACTIVATE,
    },
};

type AppCore<'a> = State<'a, Arc<Core>>;
type Rect = [i32; 4];

#[derive(Default)]
pub(super) struct Controller {
    folder: std::path::PathBuf,
    saving: bool,
    quit_after_save: Option<i32>,
    session: u64,
    current: Option<Source>,
    // A rapid resume cannot open another stream while the previous input is closing.
    input: Arc<Mutex<()>>,
}

// What the captions show: the phrase, its translation, or the phrase with the translation below.
use crate::settings::CaptionShow as Show;

impl Show {
    fn parse(value: Option<&str>) -> Option<Self> {
        match value.unwrap_or("original") {
            "original" => Some(Self::Original),
            "translation" => Some(Self::Translation),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Translation => "translation",
            Self::Both => "both",
        }
    }
}

struct Source {
    log: caption_history::Transcript,
    clock: Arc<std::sync::atomic::AtomicU64>,
    share_context: bool,
    read_aloud: bool,
    speech: std::collections::VecDeque<(u64, Instant, String)>,
    input: captions::Source,
    name: String,
    settings: Settings,
    show: Show,
    /// Translation language; set exactly when `show` is not Original.
    target: Option<String>,
    phase: &'static str,
    error: Option<&'static str>,
    /// Something the user should know while captions go on.
    notice: Option<&'static str>,
    last_layout: Instant,
    // The launch monitor's work area in physical pixels: left, top, width, height.
    area: [i32; 4],
    frame: Rect,
    rects: Vec<Rect>,
    ink_count: usize,
    worker: Option<Arc<AtomicBool>>,
    /// The loaded speech model. It outlives a pause, so that Continue starts at once.
    engines: Option<Arc<EngineBank>>,
    /// Set when the captions end for good. A pause lets the phrase in work finish: breaking it off
    /// would close the process that holds the model.
    closing: Arc<AtomicBool>,
}

impl Source {
    fn pause(&mut self) {
        self.speech.clear();
        self.notice = None;
        if let Some(token) = self.worker.take() {
            token.store(true, Ordering::Release);
        }
    }

    fn cancel(&mut self) {
        self.pause();
        self.closing.store(true, Ordering::Release);
        self.engines = None;
    }
}

impl Controller {
    pub(super) fn open(root: &std::path::Path) -> Self {
        Self { folder: root.join("caption-sessions"), ..Default::default() }
    }

    fn snapshot(&self) -> Value {
        let Some(s) = &self.current else {
            return json!({"session":self.session, "phase":"off", "kind":"microphone", "source":"",
                "language":"auto", "theme":"system", "ui_language":"system", "show":"original",
                "target":null, "read_aloud":false, "notice_key":null, "error_key":null});
        };
        json!({"session":self.session, "phase":s.phase, "kind":s.input.kind(), "source":s.name,
               "language":s.settings.language, "theme":s.settings.theme,
               "ui_language":s.settings.ui_language, "show":s.show.name(), "target":s.target,
               "read_aloud":s.read_aloud, "notice_key":s.notice, "error_key":s.error})
    }

    pub(super) fn uses(&self, id: &str) -> bool {
        self.current
            .as_ref()
            .is_some_and(|s| (s.settings.engine == Engine::Local && s.settings.local_model == id)
                || (s.show != Show::Original && s.settings.translate.local_model.as_deref() == Some(id)))
    }

    /// The local translator a running caption session translates with, if any.
    pub(super) fn translator(&self) -> Option<(String, Device)> {
        let s = self.current.as_ref().filter(|s| s.show != Show::Original)?;
        let t = &s.settings.translate;
        t.local_model.clone().map(|id| (id, t.offline_device))
    }

    pub(super) fn study_active(&self, session:u64) -> bool {
        self.session == session && self.current.is_some()
    }

    fn active(&mut self, session: u64) -> Result<&mut Source, &'static str> {
        if self.session != session {
            return Err("cancelled");
        }
        self.current.as_mut().ok_or("cancelled")
    }

    // Retain only eligible phrases. The overlay may request a segment once, never arbitrary text.
    fn remember(&mut self, session: u64, segment: u64, text: &str, translated: bool) {
        let Ok(s) = self.active(session) else { return };
        if s.read_aloud && s.phase == "listening" && translated == (s.show != Show::Original) {
            if s.speech.len() >= 3 {
                s.speech.pop_front();
            }
            s.speech.push_back((segment, Instant::now(), text.to_owned()));
        }
    }

    fn take_phrase(&mut self, session: u64, segment: u64) -> Result<(String, Option<String>), &'static str> {
        let s = self.active(session)?;
        if !s.read_aloud || s.phase != "listening" {
            return Err("cancelled");
        }
        let pos = s.speech.iter().position(|p| p.0 == segment).ok_or("cancelled")?;
        let (_, at, text) = s.speech.remove(pos).ok_or("cancelled")?;
        if at.elapsed() > TRANSLATION_WAIT {
            return Err("cancelled");
        }
        let language = s.target.clone().or_else(|| {
            crate::translate::speech_language(&s.settings.language).map(str::to_owned)
        });
        Ok((text, language))
    }

    fn start(
        &mut self,
        input: captions::Source,
        name: String,
        settings: Settings,
        show: Show,
        target: Option<String>,
    ) -> Result<(), &'static str> {
        if self.saving || self.current.is_some() {
            return Err("cancelled");
        }
        if input.id().is_empty() || name.trim().is_empty() {
            return Err(match input {
                captions::Source::Microphone(_) => "no_microphone",
                captions::Source::App(_) => "app_closed",
                captions::Source::System | captions::Source::Tab => "invalid_setting",
            });
        }
        let target_ok = |t: &str| !t.trim().is_empty() && t.chars().count() <= 64;
        if (show == Show::Original) != target.is_none() || target.as_deref().is_some_and(|t| !target_ok(t)) {
            return Err("invalid_setting");
        }
        let lang = &settings.language;
        // Models that detect the language themselves ignore it; the translation still uses it.
        if lang != "auto"
            && (!(2..=3).contains(&lang.len()) || !lang.bytes().all(|c| c.is_ascii_lowercase()))
        {
            return Err("invalid_setting");
        }
        self.session += 1;
        self.current = Some(Source {
            log: caption_history::Transcript::new(),
            clock: Arc::default(),
            share_context: false,
            read_aloud: false,
            speech: Default::default(),
            input,
            name,
            settings,
            show,
            target,
            phase: "starting",
            error: None,
            notice: None,
            last_layout: Instant::now(),
            area: [0; 4],
            frame: [0; 4],
            rects: vec![],
            ink_count: 0,
            worker: None,
            engines: None,
            closing: Arc::default(),
        });
        Ok(())
    }

    fn control(&mut self, session: u64, action: &str) -> Result<(), &'static str> {
        let source = self.active(session)?;
        match action {
            "pause" if matches!(source.phase, "starting" | "listening") => {
                source.pause();
                source.phase = "paused";
            }
            "resume" if source.phase == "paused" => source.phase = "starting",
            "stop" if !source.log.keep => {
                source.cancel();
                self.current = None;
            }
            _ => return Err("cancelled"),
        }
        self.session += 1;
        Ok(())
    }

    fn transition(
        &mut self,
        session: u64,
        error: Option<&'static str>,
    ) -> Result<Value, &'static str> {
        let source = self.active(session)?;
        if source.worker.is_none() {
            return Err("cancelled");
        }
        source.phase = if let Some(code) = error {
            source.cancel();
            source.error = Some(match code {
                "tab_wait_timeout" | "tab_no_audio" | "tab_disconnected" | "no_microphone" | "app_closed" | "app_capture_unavailable" | "caption_overrun"
                | "local_translation_failed" | "offline_model_missing"
                | "recognition_busy" | "model_missing" | "checksum_mismatch" | "key_missing"
                | "key_rejected" | "balance_empty" | "network_error" | "rate_limited" => code,
                _ => "recognition_failed",
            });
            "error"
        } else {
            "listening"
        };
        Ok(self.snapshot())
    }
}

// The input and recognition loops can observe the same stop in either order.
fn capture_error(result: Result<(), &'static str>, failure: Option<&'static str>) -> &'static str {
    match result {
        Err("cancelled") => failure.unwrap_or("recognition_failed"),
        Err("tab_disconnected") => failure.unwrap_or("tab_disconnected"),
        Err(code) => code,
        Ok(()) => "recognition_failed",
    }
}

// Pause, stop and a previous error revoke the worker. Only the current worker
// may report a failure, even when the pipe closes while recognition is busy.
fn report_failure(app: &AppHandle, core: &Core, session: u64, code: &'static str) {
    let snapshot = lock(&core.captions).transition(session, Some(code));
    if let Ok(snapshot) = snapshot {
        core.log("caption_failed", None);
        core.log(code, None);
        update(app, snapshot);
    }
}

fn update(app: &AppHandle, snapshot: Value) {
    for label in ["captions", "main"] {
        shell::private_event(app, label, "caption_state", snapshot.clone());
    }
}

#[tauri::command]
pub(super) fn caption_status(core: AppCore<'_>) -> Value {
    lock(&core.captions).snapshot()
}

#[tauri::command]
pub(super) async fn list_caption_apps() -> IpcResult<Vec<crate::app_audio::App>> {
    super::commands::blocking(|| crate::app_audio::list().map_err(Into::into)).await
}

fn configure(
    mut settings: Settings,
    engine: Option<Engine>,
    model: Option<String>,
    cloud_model: Option<String>,
    translate_model: Option<String>,
    effort: Option<String>,
) -> Result<Settings, &'static str> {
    settings.engine = engine.unwrap_or(Engine::Local);
    match settings.engine {
        Engine::Local if cloud_model.is_none() => {
            if let Some(id) = model {
                if !crate::models::is_known(&id) {
                    return Err("invalid_setting");
                }
                settings.local_model = id;
            }
        }
        Engine::Openrouter if model.is_none() => {
            settings.cloud_model = cloud_model
                .filter(|id| crate::settings::valid_editor_id(id))
                .ok_or("invalid_setting")?;
        }
        _ => return Err("invalid_setting"),
    }
    if let Some(id) = translate_model {
        if !crate::translate::valid_model(&id) {
            return Err("invalid_setting");
        }
        settings.translate.model = Some(id);
    }
    if let Some(level) = effort {
        let id = settings.translate.model.as_ref()
            .filter(|id| crate::settings::translator_id(id)).ok_or("invalid_setting")?;
        if level != "default" && !crate::settings::REASONING_LEVELS.contains(&level.as_str()) {
            return Err("invalid_setting");
        }
        settings.translate.reasoning.insert(id.clone(), level);
    }
    Ok(settings)
}

#[tauri::command(rename_all = "snake_case")]
pub(super) fn start_captions(
    app: AppHandle,
    core: AppCore<'_>,
    kind: String,
    device: String,
    source: String,
    language: String,
    model: Option<String>,
    show: Option<String>,
    target: Option<String>,
    translate_model: Option<String>,
    effort: Option<String>,
    engine: Option<Engine>,
    cloud_model: Option<String>,
    read_aloud: Option<bool>,
    share_context: Option<bool>,
) -> IpcResult<()> {
    let input = match kind.as_str() {
        "microphone" => captions::Source::Microphone(device),
        "app" => captions::Source::App(device),
        "tab" if device == "tab" => captions::Source::Tab,
        "system" if device == "system" => captions::Source::System,
        _ => return Err("invalid_setting".into()),
    };
    let show = Show::parse(show.as_deref()).ok_or("invalid_setting")?;
    if lock(&core.captions).current.is_some() {
        return Err("cancelled".into());
    }
    let mut settings = configure(core.settings(), engine, model, cloud_model, translate_model, effort)?;
    settings.language = language;
    let launch = Launch {
        input,
        name: source,
        settings,
        show,
        target: target.filter(|_| show != Show::Original),
        read_aloud: read_aloud.unwrap_or(false),
        share_context: share_context.unwrap_or(false),
    };
    launch.check(&core)?;
    open_session(&app, &core, launch, None, None)?;
    Ok(())
}

/// Everything a session starts with: from the Subtitles page or from its remembered choices.
struct Launch {
    input: captions::Source,
    name: String,
    settings: Settings,
    show: Show,
    target: Option<String>,
    read_aloud: bool,
    share_context: bool,
}

impl Launch {
    /// The remembered choices with the program in front as the source.
    fn remembered(saved: &Settings, front: Front) -> Self {
        let chosen = &saved.captions;
        let settings = saved.for_captions();
        let (input, name) = match front {
            Front::Program(app) => (captions::Source::App(app.id), app.name),
            Front::Computer => (captions::Source::System, computer_name(saved.ui_language).into()),
            // Not an id of any process. The session only shows that the program closed.
            Front::Gone => (captions::Source::App("closed".into()), "Aerra Voice".into()),
        };
        Self {
            input,
            name,
            show: chosen.show,
            target: (chosen.show != Show::Original).then(|| settings.translate.target.clone()),
            read_aloud: chosen.read_aloud,
            share_context: chosen.share_context,
            settings,
        }
    }

    fn needs_key(&self) -> bool {
        self.read_aloud
            || self.settings.engine == Engine::Openrouter
            || (self.show != Show::Original && self.settings.translate.local_model.is_none())
    }

    fn check(&self, core: &Core) -> Result<(), &'static str> {
        if self.settings.engine == Engine::Local {
            // This runs on the window thread. Only accept an already verified
            // model here. The capture worker rechecks the files before using them.
            core.models.readiness(&self.settings.local_model)?;
        }
        if self.needs_key()
            && !crate::secrets::get(crate::settings::Provider::Openrouter)?.is_some_and(|k| !k.trim().is_empty())
        {
            return Err("key_missing");
        }
        Ok(())
    }
}

fn computer_name(language: UiLanguage) -> &'static str {
    match if language == UiLanguage::System { shell::system_language() } else { language } {
        UiLanguage::Ru => "Весь звук компьютера",
        UiLanguage::Uk => "Весь звук комп'ютера",
        _ => "All computer sound",
    }
}

/// What the shortcut says about a launch that cannot work. None lets it start.
fn launch_problem(gone: bool, check: Result<(), &'static str>) -> Option<&'static str> {
    match check {
        _ if gone => Some("app_closed"),
        // Nobody verified this model since the app started. The capture worker does it before
        // recognition, and the overlay says that it is preparing.
        Ok(()) | Err("model_checking") => None,
        Err("key_missing") => Some("cc_key_missing"),
        Err(code) => Some(code),
    }
}

/// The same model as RECOMMENDED in `ui/js/pages/subtitles.js`.
const RECOMMENDED: &str = "parakeet-ultra";
const RECOMMENDED_LANGUAGES: &str = "auto bg hr cs da nl en et fi fr de el hu it lv lt mt pl pt ro ru sk sl es sv uk";
/// How long a launch that failed stays on the screen.
const PROBLEM_SHOWN: Duration = Duration::from_secs(6);
/// Inside a window of Aerra Voice the page and the keyboard hook can both report one press.
const SAME_PRESS: Duration = Duration::from_millis(300);

/// The shortcut: stop captions, or start them for the window in front. Nothing takes the focus.
pub(super) fn toggle(app: &AppHandle) {
    let (pressed, front) = (Instant::now(), crate::inject::foreground());
    let app = app.clone();
    thread::spawn(move || {
        // Presses wait for each other, so a quick second one stops what the first one started.
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let mut last = lock(&LAST);
        if last.is_some_and(|at| pressed.saturating_duration_since(at) < SAME_PRESS) {
            return;
        }
        *last = Some(pressed);
        let core = app.state::<Arc<Core>>().inner().clone();
        // Name the program before the window thread gets busy. It is not needed for a stop.
        let launch = lock(&core.captions).current.is_none().then(|| {
            let front_program = crate::app_audio::in_front(front);
            let near = matches!(front_program, Front::Program(_)).then_some(front).flatten().and_then(center);
            let gone = matches!(front_program, Front::Gone);
            let mut saved = core.settings();
            // Nobody chose a model for captions yet: the one the Subtitles page suggests.
            let language = saved.captions.language.as_ref().unwrap_or(&saved.language);
            if saved.captions.local_model.is_none() && RECOMMENDED_LANGUAGES.split(' ').any(|l| l == language)
                && core.models.is_installed(RECOMMENDED) {
                saved.captions.local_model = Some(RECOMMENDED.into());
            }
            let launch = Launch::remembered(&saved, front_program);
            let problem = launch_problem(gone, launch.check(&core));
            (launch, near, problem)
        });
        let (done, finished) = mpsc::channel();
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let session = {
                let state = lock(&core.captions);
                state.current.is_some().then_some(state.session)
            };
            let result = match (session, launch) {
                (Some(session), _) => change(&handle, &core, session, "stop", None).map(|_| ()),
                (None, Some((launch, near, problem))) => open_session(&handle, &core, launch, near, problem)
                    .map(|session| if problem.is_some() { dismiss_later(&handle, session) }),
                // They ended on their own between the press and this moment.
                (None, None) => Ok(()),
            };
            if let Err(error) = result {
                core.log(error.code, None);
            }
            let _ = done.send(());
        });
        let _ = finished.recv_timeout(Duration::from_secs(5));
    });
}

/// The page of Aerra Voice reports the shortcut itself: WebView2 keeps the keys from the hook.
#[tauri::command]
pub(super) fn toggle_captions(app: AppHandle, window: WebviewWindow) -> IpcResult<()> {
    if !matches!(window.label(), "main" | "quick") {
        return Err("invalid_setting".into());
    }
    toggle(&app);
    Ok(())
}

fn center(window: usize) -> Option<(f64, f64)> {
    let mut r = windows_sys::Win32::Foundation::RECT::default();
    (unsafe { GetWindowRect(window as _, &mut r) } != 0)
        .then(|| (f64::from(r.left + r.right) / 2.0, f64::from(r.top + r.bottom) / 2.0))
}

/// Any later action has another session number and keeps its captions.
fn dismiss_later(app: &AppHandle, session: u64) {
    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(PROBLEM_SHOWN);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let core = handle.state::<Arc<Core>>().inner().clone();
            let _ = change(&handle, &core, session, "stop", None);
        });
    });
}

/// Opens the overlay on the monitor with the point `near`, or with the pointer. With a `problem`
/// it only shows that text.
fn open_session(
    app: &AppHandle,
    core: &Core,
    launch: Launch,
    near: Option<(f64, f64)>,
    problem: Option<&'static str>,
) -> IpcResult<u64> {
    if lock(&core.captions).current.is_some() {
        return Err("cancelled".into());
    }
    let overlay = app.get_webview_window("captions").ok_or("state_error")?;
    let monitor = near
        .or_else(|| app.cursor_position().ok().map(|p| (p.x, p.y)))
        .and_then(|(x, y)| app.monitor_from_point(x, y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
        .ok_or("state_error")?;
    let work = monitor.work_area();
    overlay
        .set_position(work.position)
        .map_err(|_| "state_error")?;
    overlay.set_size(work.size).map_err(|_| "state_error")?;
    let (session, snapshot) = {
        let mut state = lock(&core.captions);
        let show = launch.show;
        state.start(launch.input, launch.name, launch.settings, show, launch.target)?;
        if let Some(current) = state.current.as_mut() {
            current.read_aloud = launch.read_aloud;
            current.share_context = show != Show::Original && launch.share_context;
            if let Some(code) = problem {
                current.phase = "error";
                current.error = Some(code);
            }
            current.area = [
                work.position.x,
                work.position.y,
                work.size.width as i32,
                work.size.height as i32,
            ];
        }
        (state.session, state.snapshot())
    };
    if let Some(code) = problem {
        core.log("caption_failed", None);
        core.log(code, None);
    }
    update(app, snapshot);
    Ok(session)
}

#[tauri::command]
pub(super) fn caption_keep(
    core: AppCore<'_>,
    window: WebviewWindow,
    session: u64,
    keep: bool,
) -> IpcResult<()> {
    // Dispatch consent on the same thread as Pause and Stop.
    if window.label() != "main" {
        return Err("invalid_setting".into());
    }
    lock(&core.captions).active(session)?.log.keep = keep;
    Ok(())
}

#[tauri::command]
pub(super) async fn caption_log(
    core: AppCore<'_>,
    window: WebviewWindow,
    action: String,
    session: Option<u64>,
    id: Option<String>,
    before: Option<usize>,
    after: Option<usize>,
    format: Option<String>,
    mode: Option<String>,
) -> IpcResult<Value> {
    if window.label() != "main" {
        return Err("invalid_setting".into());
    }
    let core = core.inner().clone();
    super::commands::blocking(move || {
        let folder = lock(&core.captions).folder.clone();
        let log = match (action.as_str(), session, id.as_deref()) {
            ("list", None, None) => return Ok(caption_history::list(&folder)?),
            ("delete", None, Some(id)) => {
                caption_history::delete(&folder, id)?;
                return Ok(Value::Null);
            }
            ("read" | "export", None, Some(id)) => caption_history::read(&folder, id)?,
            ("read" | "export", Some(session), None) => {
                let mut state = lock(&core.captions);
                let log = &state.active(session)?.log;
                if action == "read" {
                    return Ok(log.page(before, after)?);
                }
                log.clone()
            }
            _ => return Err("invalid_setting".into()),
        };
        if action == "read" {
            return Ok(log.page(before, after)?);
        }
        Ok(Value::String(log.export(
            &format.ok_or("invalid_setting")?,
            &mode.ok_or("invalid_setting")?,
        )?))
    })
    .await
}

fn log_changed(app: &AppHandle, session: u64, index: usize) {
    shell::private_event(
        app,
        "main",
        "caption_log_changed",
        json!({"session":session,"index":index}),
    );
}

#[tauri::command]
pub(super) fn control_captions(
    app: AppHandle,
    core: AppCore<'_>,
    session: u64,
    action: String,
) -> IpcResult<()> {
    if action == "review" {
        lock(&core.captions).active(session)?;
        shell::open_main(&app, None)?;
        shell::private_event(&app, "main", "caption_review", json!({"session":session}));
        return Ok(());
    }
    if matches!(action.as_str(), "restore" | "center") {
        lock(&core.captions).active(session)?;
        shell::private_event(
            &app,
            "captions",
            "caption_controls",
            json!({"session":session,"action":action}),
        );
        return Ok(());
    }
    change(&app, &core, session, &action, None).map(|_| ())
}

impl Controller {
    // Detach consented text before disk I/O. No capture can publish after
    // this point and no new capture can race the archive completion.
    fn apply_control(
        &mut self,
        session: u64,
        action: &str,
        quit: Option<i32>,
    ) -> Result<Option<(std::path::PathBuf, Source)>, &'static str> {
        if action != "stop" || !self.active(session)?.log.keep {
            self.control(session, action)?;
            return Ok(None);
        }
        let mut source = self.current.take().ok_or("cancelled")?;
        source.cancel();
        self.session += 1;
        self.saving = true;
        self.quit_after_save = quit;
        Ok(Some((self.folder.clone(), source)))
    }

    fn finish_save(&mut self, mut source: Source, result: Result<(), &'static str>) -> (Value, Option<i32>) {
        self.saving = false;
        let quit = self.quit_after_save.take();
        if let Err(code) = result {
            source.phase = "error";
            source.error = Some(code);
            self.session += 1;
            self.current = Some(source);
            return (self.snapshot(), None);
        }
        (self.snapshot(), quit)
    }
}

fn change(
    app: &AppHandle,
    core: &Arc<Core>,
    session: u64,
    action: &str,
    quit: Option<i32>,
) -> IpcResult<bool> {
    let pending = lock(&core.captions).apply_control(session, action, quit)?;
    if action == "stop" {
        if let Some(window) = app.get_webview_window("captions") {
            hide(&window);
        }
    }
    if let Some((folder, source)) = pending {
        save_in_background(app, core, folder, source);
        return Ok(false);
    }
    let snapshot = lock(&core.captions).snapshot();
    update(app, snapshot);
    Ok(true)
}

fn save_in_background(app: &AppHandle, core: &Arc<Core>, folder: std::path::PathBuf, source: Source) {
    let app = app.clone();
    let core = core.clone();
    thread::spawn(move || {
        let result = source.log.save(&folder);
        let (snapshot, quit) = lock(&core.captions).finish_save(source, result);
        let session = snapshot["session"].clone();
        update(&app, snapshot);
        if let Err(code) = result {
            show_save_failure(&app, session);
            core.notify("error", code);
        } else if let Some(code) = quit {
            app.exit(code);
        }
    });
}

fn show_save_failure(app: &AppHandle, session: Value) {
    if shell::open_main(app, None).is_ok() {
        shell::private_event(app, "main", "caption_review", json!({"session":session}));
    }
}

// Defer exit until the normal Stop path has finished writing the archive.
// A failed write keeps the transcript available for export, retry or discard.
pub(super) fn close(app: &AppHandle, quit: Option<i32>) -> bool {
    let Some(core) = app.try_state::<Arc<Core>>() else {
        return true;
    };
    let session = {
        let mut state = lock(&core.captions);
        if state.saving {
            if quit.is_some() {
                state.quit_after_save = quit;
            }
            return false;
        }
        if state.current.is_none() {
            return true;
        }
        state.session
    };
    change(app, &core, session, "stop", quit).unwrap_or(false)
}

/// `clip` shows the window through Win32, so Tauri still records it as hidden and its own
/// `hide()` changes nothing: the invisible window would keep taking clicks. Hide it the same way.
fn hide(window: &WebviewWindow) {
    if window.label() == "captions" { ink::clear(window.app_handle()); }
    if let Ok(hwnd) = window.hwnd() {
        unsafe { ShowWindow(hwnd.0, SW_HIDE) };
    }
}

// Only drawn rectangles accept pointer input. Leave the entire desktop outside them usable.
fn clip(window: &WebviewWindow, rects: &[Rect]) -> Result<(), &'static str> {
    // An empty region keeps the listener alive without swallowing clicks during silence.
    if rects.len() > 5 || rects.iter().any(|[x, y, r, b]| x >= r || y >= b) {
        return Err("invalid_setting");
    }
    let hwnd = window.hwnd().map_err(|_| "state_error")?.0;
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_null() {
            return Err("state_error");
        }
        for &[x, y, r, b] in rects {
            let piece = CreateRectRgn(x, y, r, b);
            if piece.is_null() {
                DeleteObject(region);
                return Err("state_error");
            }
            let result = CombineRgn(region, region, piece, RGN_OR);
            DeleteObject(piece);
            if result == 0 {
                DeleteObject(region);
                return Err("state_error");
            }
        }
        // On success Windows owns the region.
        if SetWindowRgn(hwnd, region, 1) == 0 {
            DeleteObject(region);
            return Err("state_error");
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Ok(())
}

/// Moves and sizes the window to `frame` and clips it to `rects`, both in work-area pixels.
/// A window covering the whole screen makes browsers treat their video as hidden.
fn place(window: &WebviewWindow, area: [i32; 4], frame: Rect, rects: &[Rect]) -> Result<(), &'static str> {
    // Rounding between CSS and physical pixels can put an edge a pixel outside the work area.
    // Clamp instead of stopping the session, and refuse only what is empty after clamping.
    let cut = |[l, t, r, b]: Rect, [ol, ot, or, ob]: Rect| [l.max(ol), t.max(ot), r.min(or), b.min(ob)];
    let frame = cut(frame, [0, 0, area[2], area[3]]);
    let [left, top, right, bottom] = frame;
    let rects: Vec<Rect> = rects.iter().map(|&r| cut(r, frame)).collect();
    if left >= right || top >= bottom || rects.iter().any(|[l, t, r, b]| l >= r || t >= b) {
        return Err("invalid_setting");
    }
    let local: Vec<Rect> = rects
        .iter()
        .map(|[l, t, r, b]| [l - left, t - top, r - left, b - top])
        .collect();
    let hwnd = window.hwnd().map_err(|_| "state_error")?.0;
    let moved = unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            area[0] + left,
            area[1] + top,
            right - left,
            bottom - top,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        )
    };
    if moved == 0 {
        return Err("state_error");
    }
    clip(window, &local)
}

#[tauri::command]
pub(super) fn caption_layout(
    window: WebviewWindow,
    app: AppHandle,
    core: AppCore<'_>,
    session: u64,
    frame: Rect,
    rects: Vec<Rect>,
    ink: Option<Vec<ink::Ink>>,
    hidden: Option<bool>,
) -> IpcResult<()> {
    if window.label() != "captions" {
        return Err("invalid_setting".into());
    }
    let ink = ink.unwrap_or_default();
    let (changed, area) = {
        let mut state = lock(&core.captions);
        let source = state.active(session)?;
        if source.error == Some("cc_file_error") { return Ok(()); }
        (source.frame != frame || source.rects != rects || source.ink_count != ink.len(), source.area)
    };
    if let Err(code) = ink::render(&window, area, frame, &rects, &ink, hidden.unwrap_or(false), session, changed) {
        let _ = change(&app, &core, session, "stop", None);
        return Err(code.into());
    }
    let (source, settings, token, input, show, target, share_context, clock, local, closing) = {
        let mut state = lock(&core.captions);
        let source = state.active(session)?;
        source.last_layout = Instant::now();
        source.frame = frame;
        source.rects = rects;
        source.ink_count = ink.len();
        if source.phase != "starting" || source.worker.is_some() {
            return Ok(());
        }
        let token = Arc::new(AtomicBool::new(false));
        source.worker = Some(token.clone());
        source.log.resume();
        let clock = source.clock.clone();
        let (input, settings) = (source.input.clone(), source.settings.clone());
        let (show, target, consent) = (source.show, source.target.clone(), source.share_context);
        let local = (settings.engine == Engine::Local)
            .then(|| source.engines.get_or_insert_with(|| Arc::new(core.workers.open())).clone());
        let closing = source.closing.clone();
        (input, settings, token, state.input.clone(), show, target, consent, clock, local, closing)
    };
    let core = core.inner().clone();
    thread::spawn(move || {
        let _exclusive = lock(&input);
        if token.load(Ordering::Acquire) {
            return;
        }
        let mut segment = 0u64;
        let translator = target.map(|target| {
            Translator::spawn(
                app.clone(), core.clone(), session, show, target,
                settings.translate.clone(), settings.language.clone(), share_context, token.clone(),
            )
        });
        let failure = Arc::new(std::sync::OnceLock::new());
        let result = if settings.engine == Engine::Local && !core.models.is_installed(&settings.local_model) {
            Err(core.models.readiness(&settings.local_model).err().unwrap_or("model_missing"))
        } else {
            captions::run(
                &source,
                local.as_deref().unwrap_or(&core.engines),
                &settings,
                token.clone(),
                closing,
                failure.clone(),
                clock,
                || {
                    let snapshot = lock(&core.captions).transition(session, None)?;
                    update(&app, snapshot);
                    Ok(())
                },
                |group| {
                    shell::private_event(
                        &app,
                        "captions",
                        "caption_activity",
                        json!({"session":session,"group":group}),
                    );
                },
                |muted| {
                    let snapshot = {
                        let mut state = lock(&core.captions);
                        let Ok(source) = state.active(session) else { return };
                        source.notice = muted.then_some("cc_source_muted");
                        state.snapshot()
                    };
                    update(&app, snapshot);
                },
                |text, group, epoch, times| {
                    if token.load(Ordering::Acquire) {
                        return Err("cancelled");
                    }
                    segment += 1;
                    let index = lock(&core.captions).active(session)?.log.append(times, &text);
                    core.study.observe(session, index, &text);
                    log_changed(&app, session, index);
                    // Translation only: the cue waits for its translation in the translator.
                    if show != Show::Translation {
                        lock(&core.captions).remember(session, segment, &text, false);
                        cue(&app, session, segment, group, &text, false);
                    }
                    if let Some(translator) = &translator {
                        translator.send(Phrase { segment, group, epoch, text, at: Instant::now() }, |old| {
                            if show == Show::Translation && !token.load(Ordering::Acquire) {
                                cue(&app, session, old.segment, old.group, &old.text, true);
                            }
                        });
                    }
                    Ok(())
                },
            )
        };
        let code = capture_error(result, failure.get().copied());
        report_failure(&app, &core, session, code);
    });
    Ok(())
}

#[tauri::command]
pub(super) async fn speak_caption(
    core: AppCore<'_>,
    session: u64,
    segment: u64,
) -> IpcResult<tauri::ipc::Response> {
    let core = Arc::clone(core.inner());
    super::commands::blocking(move || {
        let (text, language) = lock(&core.captions).take_phrase(session, segment)?;
        super::commands::speech_response(&core, &text, language.as_deref(), None)
    })
    .await
}

fn cue(app: &AppHandle, session: u64, segment: u64, group: u64, text: &str, fallback: bool) {
    shell::private_event(
        app,
        "captions",
        "caption_cue",
        json!({"session":session, "segment":segment, "revision":1, "group":group, "text":text, "fallback":fallback}),
    );
}

/// The deadline includes queue time and the translation request.
const TRANSLATION_WAIT: Duration = Duration::from_secs(8);

fn fresh_translation<T>(result: Result<T, &'static str>, age: Duration, budget: Duration) -> Result<T, &'static str> {
    result.and_then(|value| {
        if age > budget { Err("stale") } else { Ok(value) }
    })
}

// Include queue time in each segment's budget.
const LIVE_WAIT: Duration = Duration::from_millis(1800);
// Translation-only display shows the untranslated phrase when its translation is late.
// A local model under load (larger sizes, long phrases) needs more room than a cloud call,
// or recognized text in another language surfaces where the user expects the translation.
const LOCAL_LIVE_WAIT: Duration = Duration::from_millis(4000);

struct Translator {
    pending: Arc<Mutex<Pending>>,
    wake: mpsc::SyncSender<()>,
}

impl Translator {
    fn spawn(
        app: AppHandle,
        core: Arc<Core>,
        session: u64,
        show: Show,
        target: String,
        settings: crate::settings::Translate,
        language: String,
        share_context: bool,
        token: Arc<AtomicBool>,
    ) -> Self {
        let (wake, ready) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(Pending::default()));
        let queue = pending.clone();
        let budget = if show == Show::Translation && settings.local_model.is_some() {
            LOCAL_LIVE_WAIT
        } else if show == Show::Translation {
            LIVE_WAIT
        } else {
            TRANSLATION_WAIT
        };
        thread::spawn(move || {
            if settings.local_model.is_some() {
                let ready = super::local_translation::prepare(&mut lock(&core.translator), &core.models, &settings, &token);
                if let Err(code) = ready {
                    if !token.load(Ordering::Acquire) { report_failure(&app, &core, session, code); }
                    return;
                }
            }
            let mut memory = Memory::default();
            let mut spoken = captions::language::Language::new(&language);
            while !token.load(Ordering::Acquire) {
                let next = lock(&queue).front().cloned();
                let Some(phrase) = next else {
                    match ready.recv_timeout(caption_memory::GAP) {
                        Ok(()) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            memory = Memory::default();
                            // Pauses must not unload the model; a reload would expire the next phrases.
                            if let (Some(id), Ok(mut translator)) =
                                (settings.local_model.as_deref(), core.translator.try_lock())
                            {
                                translator.keep(id, settings.offline_device);
                            }
                        }
                    }
                    continue;
                };
                let Phrase {
                    segment,
                    group,
                    ref text,
                    at,
                    ..
                } = phrase;
                let before = memory.advance(&phrase, &language, share_context);
                let expired = || at.elapsed() >= budget || !lock(&queue).owns(segment);
                let source = crate::translate::speech_language(&language);
                let result = if settings.local_model.is_some() {
                    // Guessing from one short phrase finds no language or a wrong one, and the
                    // phrase then stays untranslated. The session knows better.
                    let source = source.or_else(|| spoken.source(text));
                    spoken.follow(text, true, false);
                    core.local_translation(text, &settings, source, &target, &token, expired)
                } else {
                    crate::translate::caption(text, &settings, source, &target, before.as_deref(), &token, expired)
                };
                // Serialize publication with overflow fallback. Never hold the
                // queue lock across network or credential-store calls.
                let mut pending = lock(&queue);
                if token.load(Ordering::Acquire) {
                    return;
                }
                if !pending.finish(segment) {
                    memory = Memory::default();
                    continue;
                }
                let result = fresh_translation(result, at.elapsed(), budget).and_then(|done| {
                    if caption_memory::acceptable(before.as_deref(), text, &done.text) {
                        Ok(done)
                    } else {
                        Err("stale")
                    }
                });
                match result {
                    Ok(done) => {
                        let index = {
                            let mut state = lock(&core.captions);
                            let Ok(current) = state.active(session) else { return };
                            let Some(index) = current.log.translate(segment, &done.text) else { continue };
                            state.remember(session, segment, &done.text, true);
                            index
                        };
                        core.study.observe(session, index, &done.text);
                        log_changed(&app, session, index);
                        if show == Show::Both {
                            shell::private_event(
                                &app,
                                "captions",
                                "caption_translation",
                                json!({"session":session,"segment":segment,"group":group,"text":done.text}),
                            );
                        } else {
                            cue(&app, session, segment, group, &done.text, false);
                        }
                    }
                    Err("cancelled") => return,
                    Err(code @ ("key_missing" | "key_rejected" | "balance_empty" | "local_translation_failed" | "offline_model_missing" | "checksum_mismatch")) => {
                        drop(pending);
                        report_failure(&app, &core, session, code);
                        return;
                    }
                    Err(_) if show == Show::Translation => cue(&app, session, segment, group, text, true),
                    Err(_) => {}
                }
            }
        });
        Self { pending, wake }
    }

    fn send(&self, phrase: Phrase, fallback: impl FnOnce(Phrase)) {
        let mut pending = lock(&self.pending);
        if let Some(old) = pending.push(phrase) {
            fallback(old);
        }
        // A pending wakeup already covers every newly queued phrase.
        let _ = self.wake.try_send(());
    }
}

pub(super) fn maintenance(app: &AppHandle, core: &Arc<Core>, settings: &Settings) {
    // Paused captions keep their model as long as dictation keeps its own (Settings, Models).
    let waiting = lock(&core.captions).current.as_ref()
        .filter(|s| s.phase == "paused").and_then(|s| s.engines.clone());
    if let Some(engines) = waiting {
        engines.tick(settings);
    }
    // Cancel directly on this thread. A stalled event loop must not keep recording.
    let expired = {
        let mut state = lock(&core.captions);
        let id = state.session;
        match state.current.as_ref() {
            Some(s) if s.error != Some("cc_file_error") && s.last_layout.elapsed() > Duration::from_secs(12) => {
                let Ok(pending) = state.apply_control(id, "stop", None) else {return};
                Some((state.session, state.snapshot(), pending))
            }
            Some(s) if matches!(s.phase, "starting" | "listening") => return,
            _ => None,
        }
    };
    if let Some((id, snapshot, pending)) = expired {
        let handle = app.clone();
        let owner = core.clone();
        let saving = pending.is_some();
        let _ = app.run_on_main_thread(move || {
            let current = {
                let state = lock(&owner.captions);
                state.session == id || (state.session == id + 1 &&
                    state.current.as_ref().is_some_and(|s| s.error == Some("cc_file_error")))
            };
            if current {
                if let Some(window) = handle.get_webview_window("captions") {
                    hide(&window);
                }
                if !saving {
                    update(&handle, snapshot);
                }
                owner.log("caption_failed", None);
                owner.log("caption_layout_timeout", None);
                if lock(&owner.captions).session == id {
                    owner.notify("error", "recognition_failed");
                }
            }
        });
        if let Some((folder, source)) = pending {
            save_in_background(app, core, folder, source);
        }
    }
    core.engines.tick(settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_audio_requires_explicit_engine_and_model_and_keeps_effort_local_to_session() {
        let saved = Settings { engine: Engine::Openrouter, ..Default::default() };
        let local = configure(saved.clone(), None, None, None, None, None).unwrap();
        assert_eq!(local.engine, Engine::Local);
        let cloud = |id: &str, level: &str| configure(saved.clone(), Some(Engine::Openrouter),
            None, Some(id.into()), Some("vendor/model".into()), Some(level.into()));
        assert!(cloud("bad", "low").is_err());
        assert!(cloud("vendor/asr", "bogus").is_err());
        let chosen = cloud("vendor/asr", "high").unwrap();
        assert_eq!(chosen.translate.reasoning["vendor/model"], "high");
        assert!(saved.translate.reasoning.is_empty());
        assert_eq!(chosen.cloud_model, "vendor/asr");
        assert!(configure(saved, None, None, Some("vendor/asr".into()), None, None).is_err());
    }

    fn app_in_front(id: &str) -> Front {
        Front::Program(crate::app_audio::App { id: id.into(), exe: "chrome.exe".into(), name: "Google Chrome".into(),
            browser: true, audible: false, icon: None })
    }

    #[test]
    fn the_shortcut_uses_the_window_in_front_and_the_remembered_choices() {
        let mut saved = Settings { ui_language: UiLanguage::En, engine: Engine::Openrouter, ..Default::default() };
        saved.captions.source = crate::settings::CaptionSource::Microphone;
        saved.captions.program = Some(crate::settings::CaptionProgram { exe: "vlc.exe".into(), name: "VLC".into() });
        saved.captions.local_model = Some("ribbon-1".into());
        let launch = Launch::remembered(&saved, app_in_front("7:1"));
        assert_eq!((launch.input.kind(), launch.input.id(), launch.name.as_str()), ("app", "7:1", "Google Chrome"));
        assert_eq!((launch.settings.engine, launch.settings.local_model.as_str()), (Engine::Local, "ribbon-1"));
        assert_eq!((launch.show, launch.target.clone(), launch.needs_key()), (Show::Original, None, false));
        saved.captions.show = Show::Both;
        saved.captions.target = Some("German".into());
        let launch = Launch::remembered(&saved, Front::Computer);
        assert_eq!((launch.input.kind(), launch.name.as_str()), ("system", "All computer sound"));
        assert_eq!((launch.target.as_deref(), launch.needs_key()), (Some("German"), true));
        // A local translator needs no key, reading aloud does.
        saved.translate.local_model = Some("translategemma-4b".into());
        assert!(!Launch::remembered(&saved, Front::Computer).needs_key());
        saved.captions.read_aloud = true;
        assert!(Launch::remembered(&saved, Front::Computer).needs_key());
        // Every launch passes the checks of a session, the one that failed too.
        for front in [app_in_front("7:1"), Front::Computer, Front::Gone] {
            let l = Launch::remembered(&saved, front);
            Controller::default().start(l.input, l.name, l.settings, l.show, l.target).unwrap();
        }
    }

    #[test]
    fn a_failed_launch_has_a_text_and_a_model_nobody_checked_yet_starts() {
        assert_eq!(launch_problem(false, Ok(())), None);
        assert_eq!(launch_problem(false, Err("model_checking")), None);
        assert_eq!(launch_problem(false, Err("model_missing")), Some("model_missing"));
        assert_eq!(launch_problem(false, Err("key_missing")), Some("cc_key_missing"));
        assert_eq!(launch_problem(true, Ok(())), Some("app_closed"));
        let texts = include_str!("../../../ui/js/i18n.js");
        for key in ["model_missing", "checksum_mismatch", "cc_key_missing", "app_closed", "cc_source_muted"] {
            assert_eq!(texts.matches(&format!("\n  {key}: ")).count(), 3, "{key}");
        }
    }

    #[test]
    fn the_page_and_the_shortcut_suggest_the_same_model() {
        let page = include_str!("../../../ui/js/pages/subtitles.js");
        assert!(page.contains(&format!("const RECOMMENDED = \"{RECOMMENDED}\"")));
        assert!(page.contains(RECOMMENDED_LANGUAGES));
    }

    #[test]
    fn the_windows_that_report_the_shortcut_may_call_it() {
        assert!(include_str!("../../build.rs").contains("\"toggle_captions\""));
        for allowed in [include_str!("../../capabilities/main.json"), include_str!("../../capabilities/quick.json")] {
            assert!(allowed.contains("\"allow-toggle-captions\""));
        }
    }

    #[test]
    fn a_muted_program_is_a_notice_that_ends_with_the_capture() {
        let (mut c, _) = starting();
        c.transition(1, None).unwrap();
        assert_eq!(c.snapshot()["notice_key"], Value::Null);
        c.active(1).unwrap().notice = Some("cc_source_muted");
        assert_eq!((c.snapshot()["phase"].clone(), c.snapshot()["notice_key"].clone()), (json!("listening"), json!("cc_source_muted")));
        c.control(1, "pause").unwrap();
        assert_eq!(c.snapshot()["notice_key"], Value::Null);
    }

    fn mic(id: &str) -> captions::Source {
        captions::Source::Microphone(id.into())
    }

    #[test]
    fn translation_needs_a_target_and_shows_in_the_snapshot() {
        let start = |show, target: Option<&str>| {
            Controller::default().start(mic("1"), "Mic".into(), Settings::default(), show, target.map(Into::into))
        };
        assert_eq!(start(Show::Translation, None), Err("invalid_setting"));
        assert_eq!(start(Show::Both, Some(" ")), Err("invalid_setting"));
        assert_eq!(start(Show::Original, Some("Russian")), Err("invalid_setting"));
        let mut c = Controller::default();
        c.start(mic("1"), "Mic".into(), Settings::default(), Show::Both, Some("Russian".into())).unwrap();
        let snapshot = c.snapshot();
        assert_eq!(snapshot["show"], "both");
        assert_eq!(snapshot["target"], "Russian");
        assert_eq!(Controller::default().snapshot()["show"], "original");
        assert_eq!(Show::parse(None), Some(Show::Original));
        assert_eq!(Show::parse(Some("subtitles")), None);
    }

    #[test]
    fn system_sound_is_its_own_kind_and_needs_a_name() {
        let mut c = Controller::default();
        assert_eq!(
            c.start(captions::Source::System, " ".into(), Settings::default(), Show::Original, None),
            Err("invalid_setting")
        );
        c.start(captions::Source::System, "Computer sound".into(), Settings::default(), Show::Original, None)
            .unwrap();
        assert_eq!(c.snapshot()["kind"], "system");
    }

    #[test]
    fn translation_key_errors_end_capture_with_their_key() {
        for code in ["key_missing", "key_rejected", "balance_empty"] {
            let (mut c, _) = starting();
            assert_eq!(c.transition(1, Some(code)).unwrap()["error_key"], code);
        }
    }

    fn starting() -> (Controller, Arc<AtomicBool>) {
        let mut c = Controller::default();
        c.start(mic("input-1"), "Headset".into(), Settings::default(), Show::Original, None)
            .unwrap();
        let token = Arc::new(AtomicBool::new(false));
        c.active(1).unwrap().worker = Some(token.clone());
        (c, token)
    }

    #[test]
    fn speech_requires_consent_and_only_reads_a_real_segment_once() {
        let (mut c, _) = starting();
        c.transition(1, None).unwrap();
        assert_eq!(c.snapshot()["read_aloud"], false);
        c.remember(1, 1, "private", false);
        let s = c.active(1).unwrap();
        s.read_aloud = true;
        s.settings.language = "ru".into();
        assert!(c.take_phrase(1, 1).is_err());
        c.remember(1, 2, "phrase", false);
        assert!(c.take_phrase(2, 2).is_err());
        assert_eq!(c.take_phrase(1, 2).unwrap(), ("phrase".into(), Some("Russian".into())));
        assert!(c.take_phrase(1, 2).is_err());
        assert_eq!(crate::translate::speech_language("auto"), None);
    }

    #[test]
    fn speech_skips_originals_in_translation_modes_and_revokes_old_segments() {
        for show in [Show::Both, Show::Translation] {
            let (mut c, _) = starting();
            let s = c.active(1).unwrap();
            s.read_aloud = true;
            s.show = show;
            s.target = Some("German".into());
            c.transition(1, None).unwrap();
            c.remember(1, 1, "fallback", false);
            assert!(c.take_phrase(1, 1).is_err());
            for n in 2..=5 {
                c.remember(1, n, "Hallo", true);
            }
            assert!(c.take_phrase(1, 2).is_err());
            c.active(1).unwrap().speech[0].1 -= Duration::from_secs(10);
            assert!(c.take_phrase(1, 3).is_err());
            assert_eq!(c.take_phrase(1, 4).unwrap(), ("Hallo".into(), Some("German".into())));
            c.control(1, "pause").unwrap();
            assert!(c.take_phrase(1, 5).is_err());
            assert!(c.active(2).unwrap().speech.is_empty());
        }
    }

    #[test]
    fn pause_revokes_worker_and_resume_fences_late_events() {
        let (mut c, token) = starting();
        c.transition(1, None).unwrap();
        let model = c.active(1).unwrap().settings.local_model.clone();
        assert!(c.uses(&model));
        c.control(1, "pause").unwrap();
        assert!(token.load(Ordering::Acquire));
        assert_eq!(c.snapshot()["phase"], "paused");
        assert_eq!(c.control(1, "resume"), Err("cancelled"));
        // The model waits through the pause and closes with the captions.
        let bank = Arc::new(EngineBank::new(std::path::PathBuf::new()));
        let closing = {
            let source = c.active(2).unwrap();
            source.engines = Some(bank.clone());
            source.closing.clone()
        };
        c.control(2, "resume").unwrap();
        assert_eq!(Arc::strong_count(&bank), 2);
        assert!(!closing.load(Ordering::Acquire));
        assert_eq!(c.active(3).unwrap().input, mic("input-1"));
        assert!(c.active(3).unwrap().worker.is_none());
        assert_eq!(c.transition(1, Some("no_microphone")), Err("cancelled"));
        assert_eq!(c.control(1, "stop"), Err("cancelled"));
        assert_eq!(c.snapshot()["phase"], "starting");
        c.control(3, "stop").unwrap();
        assert_eq!(Arc::strong_count(&bank), 1);
        assert!(closing.load(Ordering::Acquire));
        assert!(!c.uses(&model));
        assert_eq!(c.snapshot()["phase"], "off");
        assert!(c.active(3).is_err());
    }

    #[test]
    fn stop_defers_exit_and_failed_background_save_can_be_retried() {
        let root = tempfile::tempdir().unwrap();
        let mut c = Controller::open(root.path());
        c.start(mic("x"), "Test".into(), Settings::default(), Show::Original, None)
            .unwrap();
        let source = c.active(1).unwrap();
        source.log.keep = true;
        source.log.append([0, 300], "First");
        let (_, source) = c.apply_control(1, "stop", Some(0)).unwrap().unwrap();
        assert!(c.saving && c.current.is_none());
        assert!(c
            .start(mic("x"), "Test".into(), Settings::default(), Show::Original, None)
            .is_err());
        let (error, quit) = c.finish_save(source, Err("cc_file_error"));
        assert_eq!(error["error_key"], "cc_file_error");
        assert_eq!(quit, None);
        let (folder, source) = c.apply_control(c.session, "stop", Some(0)).unwrap().unwrap();
        let result = source.log.save(&folder);
        let (off, quit) = c.finish_save(source, result);
        assert_eq!(quit, Some(0));
        assert_eq!(off["phase"], "off");
        assert_eq!(
            caption_history::list(&folder).unwrap().as_array().unwrap().len(),
            1
        );
    }

    #[test]
    fn failed_save_keeps_text_for_retry_or_explicit_discard() {
        let root = tempfile::tempdir().unwrap();
        let mut c = Controller::open(root.path());
        std::fs::write(&c.folder, b"blocked").unwrap();
        c.start(mic("x"), "Test".into(), Settings::default(), Show::Original, None)
            .unwrap();
        let source = c.active(1).unwrap();
        source.log.keep = true;
        source.log.append([0, 300], "First");
        let (folder, source) = c.apply_control(1, "stop", None).unwrap().unwrap();
        let result = source.log.save(&folder);
        assert_eq!(result, Err("cc_file_error"));
        c.finish_save(source, result);
        assert!(c.active(1).is_err());
        let source = c.active(c.session).unwrap();
        assert_eq!(source.log.page(None, None).unwrap()["total"], 1);
        assert!(source.worker.is_none());
        source.log.keep = false;
        c.control(c.session, "stop").unwrap();
        assert!(c.current.is_none());
    }

    #[test]
    fn stop_forgets_by_default_and_resume_keeps_one_archive() {
        let root = tempfile::tempdir().unwrap();
        let mut c = Controller::open(root.path());
        for keep in [false, true] {
            c.start(
                mic("x"),
                "Private device".into(),
                Settings::default(),
                Show::Original,
                None,
            )
            .unwrap();
            let id = c.session;
            let s = c.active(id).unwrap();
            assert!(!s.log.keep);
            s.log.keep = keep;
            s.log.append([0, 300], "First");
            c.control(id, "pause").unwrap();
            c.control(id + 1, "resume").unwrap();
            assert!(c.active(id).is_err());
            c.active(id + 2).unwrap().log.append([500, 800], "Second");
            if let Some((folder, source)) = c.apply_control(id + 2, "stop", None).unwrap() {
                let result = source.log.save(&folder);
                c.finish_save(source, result);
            }
            assert!(c.current.is_none());
            let saved = caption_history::list(&c.folder).unwrap();
            assert_eq!(saved.as_array().unwrap().len(), usize::from(keep));
            if keep {
                let log = caption_history::read(&c.folder, saved[0]["id"].as_str().unwrap()).unwrap();
                assert_eq!(log.export("txt", "original").unwrap(), "First\r\nSecond\r\n");
            }
        }
    }

    #[test]
    fn slow_translations_expire_before_display_or_speech() {
        assert_eq!(fresh_translation(Ok("late"), LIVE_WAIT + Duration::from_millis(1), LIVE_WAIT), Err("stale"));
        let late = TRANSLATION_WAIT + Duration::from_millis(1);
        assert_eq!(fresh_translation(Ok("text"), TRANSLATION_WAIT, TRANSLATION_WAIT), Ok("text"));
        assert_eq!(fresh_translation(Ok("text"), late, TRANSLATION_WAIT), Err("stale"));
        assert_eq!(fresh_translation::<()>(Err("key_rejected"), late, TRANSLATION_WAIT), Err("key_rejected"));
    }

    #[test]
    fn tab_input_and_recognizer_preserve_the_same_failure() {
        for code in ["cancelled", "tab_disconnected"] {
            assert_eq!(capture_error(Err(code), Some("caption_overrun")), "caption_overrun");
        }
        assert_eq!(capture_error(Err("model_missing"), Some("tab_disconnected")), "model_missing");
    }

    #[test]
    fn tab_stop_and_pause_ignore_late_errors_but_active_failures_are_reported_once() {
        for ready in [false, true] {
            for action in ["pause", "stop"] {
                let (mut c, _) = starting();
                c.active(1).unwrap().input = captions::Source::Tab;
                if ready { c.transition(1, None).unwrap(); }
                c.control(1, action).unwrap();
                assert_eq!(c.transition(1, Some("tab_disconnected")), Err("cancelled"));
            }
        }
        for code in ["tab_wait_timeout", "tab_no_audio", "tab_disconnected", "caption_overrun"] {
            let (mut c, _) = starting();
            c.active(1).unwrap().input = captions::Source::Tab;
            assert_eq!(c.transition(1, Some(code)).unwrap()["error_key"], code);
            assert_eq!(c.transition(1, Some("tab_disconnected")), Err("cancelled"));
        }
    }

    #[test]
    fn stop_during_startup_blocks_input_and_rejects_late_ready() {
        let (mut c, token) = starting();
        assert!(c
            .start(mic("other"), "Other".into(), Settings::default(), Show::Original, None)
            .is_err());
        c.control(1, "stop").unwrap();
        assert!(token.load(Ordering::Acquire));
        assert_eq!(c.transition(1, None), Err("cancelled"));
        assert_eq!(c.snapshot()["source"], "");
        assert!(c
            .start(mic(""), "Default".into(), Settings::default(), Show::Original, None)
            .is_err());
    }

    #[test]
    fn terminal_errors_cancel_capture_and_never_switch_sources() {
        for code in [
            "no_microphone",
            "app_closed",
            "app_capture_unavailable",
            "caption_overrun",
            "recognition_busy",
            "model_missing",
        ] {
            let (mut c, token) = starting();
            let state = c.transition(1, Some(code)).unwrap();
            assert!(token.load(Ordering::Acquire));
            assert_eq!(state["phase"], "error");
            assert_eq!(state["error_key"], code);
            assert_eq!(c.control(1, "resume"), Err("cancelled"));
            assert_eq!(c.transition(1, None), Err("cancelled"));
            assert_eq!(c.active(1).unwrap().input, mic("input-1"));
            c.control(1, "stop").unwrap();
        }
    }

    #[test]
    fn caption_language_works_with_every_local_model_and_status_excludes_settings() {
        for model in ["ribbon-1", "nemotron-35", "parakeet-ultra", "gigaam-ml-2"] {
            let mut c = Controller::default();
            let s = |language: &str| Settings {
                local_model: model.into(),
                language: language.into(),
                ..Default::default()
            };
            assert_eq!(c.start(mic("1"), "Mic".into(), s("Russian"), Show::Original, None), Err("invalid_setting"));
            c.start(mic("1"), "Mic".into(), s("ru"), Show::Original, None).unwrap();
            assert_eq!(c.snapshot()["language"], "ru");
            assert_eq!(c.active(1).unwrap().settings.local_model, model);
        }
        let mut c = Controller::default();
        let s = Settings {
            local_model: "large-v3-turbo".into(),
            language: "uk".into(),
            dictionary: vec!["private".into()],
            ..Default::default()
        };
        c.start(mic("1"), "Mic".into(), s, Show::Original, None).unwrap();
        assert_eq!(c.snapshot()["language"], "uk");
        assert_eq!(c.snapshot()["kind"], "microphone");
        assert!(!c.snapshot().to_string().contains("private"));
    }

    #[test]
    fn app_sessions_keep_their_program_and_report_its_exit() {
        let mut c = Controller::default();
        let app = captions::Source::App("42:7".into());
        assert_eq!(
            c.start(captions::Source::App("".into()), "Player".into(), Settings::default(), Show::Original, None),
            Err("app_closed")
        );
        c.start(app.clone(), "Player".into(), Settings::default(), Show::Original, None).unwrap();
        assert_eq!(c.snapshot()["kind"], "app");
        let token = Arc::new(AtomicBool::new(false));
        c.active(1).unwrap().worker = Some(token.clone());
        let state = c.transition(1, Some("app_closed")).unwrap();
        assert!(token.load(Ordering::Acquire));
        assert_eq!(state["error_key"], "app_closed");
        assert_eq!(c.active(1).unwrap().input, app);
        assert_eq!(c.control(1, "resume"), Err("cancelled"));
        c.control(1, "stop").unwrap();
        assert_eq!(c.snapshot()["kind"], "microphone");
    }

    #[test]
    fn caption_recognizer_lock_is_bounded_and_cancellable() {
        let bank = crate::engines::EngineBank::new(std::path::PathBuf::new());
        let cancel = AtomicBool::new(false);
        let _held = bank.caption_engine(&cancel).unwrap();
        assert!(matches!(
            bank.caption_engine(&cancel),
            Err("recognition_busy")
        ));
        cancel.store(true, Ordering::Release);
        assert!(matches!(bank.caption_engine(&cancel), Err("cancelled")));
    }
}
