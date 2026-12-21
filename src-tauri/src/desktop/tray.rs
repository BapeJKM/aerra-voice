use super::{
    core::{lock, Core, State},
    shell,
};
use crate::{
    audio, inject,
    settings::{Engine, OutputMode, UiLanguage},
};
use serde_json::json;
use std::{
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Duration,
};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem, Submenu},
    AppHandle, Manager, Wry,
};

const PRIORITY: [&str; 4] = ["auto", "ru", "uk", "en"];
type Choices = Vec<(String, String)>;

#[derive(Default)]
struct Sources {
    local: Choices,
    mics: Choices,
    languages: Vec<String>,
    cloud: Choices,
}

impl Sources {
    fn remember(&mut self, lang: &str) {
        if !PRIORITY.contains(&lang) {
            self.languages.retain(|v| v != lang);
            self.languages.insert(0, lang.into());
            self.languages.truncate(3);
        }
    }
}

enum Update {
    Refresh,
    Rescan,
    Local(Choices),
    Cloud(Option<Choices>),
    Devices(Choices),
}
struct Updates(mpsc::Sender<Update>);

pub(super) fn refresh(app: &AppHandle) {
    if let Some(tx) = app.try_state::<Updates>() {
        let _ = tx.0.send(Update::Refresh);
    }
}

pub(super) fn rescan(app: &AppHandle) {
    if let Some(tx) = app.try_state::<Updates>() {
        let _ = tx.0.send(Update::Rescan);
    }
}
pub(super) fn start(app: &AppHandle, core: &Arc<Core>) {
    let (tx, rx) = mpsc::channel();
    app.manage(Updates(tx.clone()));
    let app = app.clone();
    let weak = Arc::downgrade(core);
    let models = core.models.clone();
    let devices = tx.clone();
    thread::spawn(move || {
        let mut last = None;
        while weak.strong_count() > 0 {
            if let Ok(list) = audio::microphones() {
                let list: Choices = list.into_iter().map(|m| (m.id, m.name)).collect();
                if last.as_ref() != Some(&list) {
                    if devices.send(Update::Devices(list.clone())).is_err() {
                        break;
                    }
                    last = Some(list);
                }
            }
            thread::sleep(Duration::from_secs(12));
        }
    });
    let weak = Arc::downgrade(core);
    thread::spawn(move || {
        let mut sources = Sources::default();
        let mut previous: Option<(Vec<Entry>, (bool, bool))> = None;
        let mut cloud_requested = false;
        let mut next_retry = std::time::Instant::now();
        let mut local_pending = false;
        let mut dirty = true;
        while let Ok(update) = rx.recv() {
            let Some(core) = weak.upgrade() else { break };
            for change in std::iter::once(update).chain(rx.try_iter()) {
                match change {
                    Update::Refresh => (),
                    Update::Rescan => dirty = true,
                    Update::Local(list) => {
                        sources.local = list;
                        local_pending = false;
                    }
                    Update::Devices(list) => sources.mics = list,
                    Update::Cloud(list) => {
                        cloud_requested = false;
                        next_retry = std::time::Instant::now() + Duration::from_secs(60);
                        if let Some(list) = list {
                            sources.cloud = list;
                        }
                    }
                }
            }
            let s = core.settings();
            sources.remember(&s.language);
            if !local_pending && dirty {
                dirty = false;
                local_pending = true;
                let tx = tx.clone();
                let models = models.clone();
                thread::spawn(move || {
                    let list = models
                        .installed_speech()
                        .into_iter()
                        .map(|id| (id.into(), local_name(id).into()))
                        .collect();
                    let _ = tx.send(Update::Local(list));
                });
            }
            if s.engine == Engine::Openrouter {
                if let Some(list) = core.engines.cloud.cached_models(&s.cloud_model) {
                    sources.cloud = list.into_iter().map(|m| (m.id, m.name)).collect();
                } else if !cloud_requested && std::time::Instant::now() >= next_retry {
                    cloud_requested = true;
                    let cloud = core.engines.cloud.clone();
                    let saved = s.cloud_model.clone();
                    let tx = tx.clone();
                    thread::spawn(move || {
                        let result = cloud.list_cloud_models(&saved);
                        let retry = !matches!(&result, Ok((_, false)));
                        let _ =
                            tx.send(Update::Cloud(result.ok().map(|(list, _)| {
                                list.into_iter().map(|m| (m.id, m.name)).collect()
                            })));
                        if retry {
                            thread::sleep(Duration::from_secs(65));
                            let _ = tx.send(Update::Refresh);
                        }
                    });
                }
            }
            let state = core.state();
            let paused = core.paused();
            let items = lock(&core.history).recent(10);
            let entries = entries(&s, state, paused, core.ready(&s).is_ok(), &sources, &items);
            let icon = (state == State::Recording, paused);
            if previous
                .as_ref()
                .is_some_and(|(rows, old)| rows == &entries && *old == icon)
            {
                continue;
            }
            let icon_changed = previous.as_ref().is_none_or(|(_, old)| *old != icon);
            previous = Some((entries.clone(), icon));
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(tray) = handle.tray_by_id(shell::TRAY) {
                    if let Ok(menu) = build(&handle, &entries) {
                        let _ = tray.set_menu(Some(menu));
                    }
                    if icon_changed {
                        if let Some(original) = handle.default_window_icon() {
                            let _ = tray.set_icon(Some(badge(original, icon.0, icon.1)));
                        }
                    }
                }
            });
        }
    });
}

fn local_name(id: &str) -> &str {
    match id {
        "parakeet-ultra" => "Ultra",
        "parakeet-psy2" => "TranscribePsy2",
        "nemotron-35" => "Nemotron 3.5 ASR",
        "ribbon-1" => "Ribbon 1",
        "gigaam-ml-2" => "GigaAM Multilingual",
        "parakeet-redux" => "Redux",
        "parakeet-v3" => "Parakeet V3",
        "large-v3-turbo" => "Turbo",
        "large-v3" => "Large V3",
        "medium" => "Medium",
        "small" => "Small",
        "base" => "Base",
        "tiny" => "Tiny",
        _ => id,
    }
}

fn badge(
    original: &tauri::image::Image<'_>,
    recording: bool,
    paused: bool,
) -> tauri::image::Image<'static> {
    let (w, h) = (original.width(), original.height());
    let mut bytes = original.rgba().to_vec();
    for (i, p) in bytes.chunks_exact_mut(4).enumerate() {
        if paused {
            let gray = ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
            p[..3].fill(gray);
            p[3] = p[3].saturating_sub(p[3] / 3);
        } else if recording {
            let x = (i as u32 % w) as f32 / w as f32 - 0.76;
            let y = (i as u32 / w) as f32 / h as f32 - 0.76;
            let d = x * x + y * y;
            if d < 0.05 {
                p.copy_from_slice(if d < 0.032 {
                    &[244, 50, 62, 255]
                } else {
                    &[255; 4]
                });
            }
        }
    }
    tauri::image::Image::new_owned(bytes, w, h)
}

#[derive(Clone, PartialEq, Debug)]
enum Entry {
    Action(String, String, bool),
    Group(String, Vec<Entry>, bool),
    Line,
}
fn tone_id(style: crate::settings::TranslateStyle) -> &'static str {
    use crate::settings::TranslateStyle::*;
    match style {
        Normal => "normal",
        Chat => "chat",
        Raw => "raw",
    }
}
fn tone_name(style: crate::settings::TranslateStyle) -> &'static str {
    use crate::settings::TranslateStyle::*;
    match style {
        Normal => "Normal",
        Chat => "Chat",
        Raw => "Raw",
    }
}
fn action(id: impl Into<String>, label: impl Into<String>, enabled: bool) -> Entry {
    Entry::Action(id.into(), label.into(), enabled)
}
fn mark(selected: bool, label: &str) -> String {
    if selected {
        format!("✓  {label}")
    } else {
        label.into()
    }
}
fn label(text: &str) -> String {
    menu_text(text, 44)
}
fn device_label(text: &str) -> String {
    menu_text(text, usize::MAX)
}
fn menu_text(text: &str, limit: usize) -> String {
    let mut chars = text
        .split_whitespace()
        .flat_map(|part| part.chars().chain([' ']))
        .filter(|c| {
            !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        });
    let result: String = chars.by_ref().take(limit).collect();
    let mut result = result.trim_end().replace('&', "&&");
    if chars.next().is_some() {
        result.push('…')
    }
    result
}
fn choices(key: &str, list: &Choices, selected: &str) -> Vec<Entry> {
    list.iter()
        .map(|(id, name)| {
            action(
                format!("{key}:{id}"),
                mark(
                    id == selected,
                    &if key == "microphone" {
                        device_label(name)
                    } else {
                        label(name)
                    },
                ),
                true,
            )
        })
        .collect()
}

fn entries(
    s: &crate::settings::Settings,
    state: State,
    paused: bool,
    ready: bool,
    src: &Sources,
    items: &[crate::history::Item],
) -> Vec<Entry> {
    use Entry::{Group, Line};
    let locale = if s.ui_language == UiLanguage::System {
        shell::system_language()
    } else {
        s.ui_language
    };
    let t = |en: &'static str, ru: &'static str, uk: &'static str| match locale {
        UiLanguage::Ru => ru,
        UiLanguage::Uk => uk,
        _ => en,
    };
    let idle = !matches!(state, State::Recording | State::Transcribing);
    let status = match state {
        State::Recording => t("Recording", "Идёт запись", "Триває запис"),
        State::Transcribing => t("Transcribing", "Распознавание", "Розпізнавання"),
        _ if paused => t("Paused", "Пауза", "Пауза"),
        State::Error => t("Dictation error", "Ошибка диктовки", "Помилка диктування"),
        _ if !ready => t(
            "Check engine settings",
            "Проверьте настройки движка",
            "Перевірте налаштування рушія",
        ),
        _ => t("Ready to record", "Готов к записи", "Готовий до запису"),
    };
    let mut history: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(n, item)| {
            Group(
                format!("{}. {}", n + 1, label(&item.text)),
                vec![
                    action(
                        format!("copy:{}", item.id),
                        t("Copy", "Скопировать", "Скопіювати"),
                        idle,
                    ),
                    action(
                        format!("paste:{}", item.id),
                        t("Insert again", "Вставить снова", "Вставити знову"),
                        idle,
                    ),
                ],
                idle,
            )
        })
        .collect();
    if !history.is_empty() {
        history.push(Line);
    }
    history.push(action(
        "history",
        t("Open history", "Открыть историю", "Відкрити історію"),
        true,
    ));
    let local = t("Local", "Локальный", "Локальний");
    let is_local = s.engine == Engine::Local;
    let engine = if is_local { local } else { "OpenRouter" };
    let (model, key, list) = if is_local {
        (&s.local_model, "local_model", &src.local)
    } else {
        (&s.cloud_model, "cloud_model", &src.cloud)
    };
    let model_name = list
        .iter()
        .find(|(id, _)| id == model)
        .map(|(_, n)| n.as_str())
        .unwrap_or_else(|| local_name(model));
    let mut models = choices(key, list, model);
    models.push(action(
        "settings/engine",
        t(
            "Manage models…",
            "Управление моделями…",
            "Керування моделями…",
        ),
        true,
    ));
    let auto = t("Auto", "Авто", "Авто");
    let language = |code: &str| match code {
        "auto" => auto.into(),
        "ru" => "Русский".to_string(),
        "uk" => "Українська".into(),
        "en" => "English".into(),
        _ => code.to_uppercase(),
    };
    let langs = PRIORITY
        .into_iter()
        .chain(src.languages.iter().map(String::as_str))
        .map(|l| (l.into(), language(l)))
        .collect();
    let mut languages = choices("language", &langs, &s.language);
    languages.push(action(
        "settings/language",
        t("All languages…", "Все языки…", "Усі мови…"),
        true,
    ));
    let default = t("System default", "По умолчанию", "За замовчуванням");
    let mic = s.microphone.as_deref().unwrap_or("");
    let mic_name = src
        .mics
        .iter()
        .find(|(id, _)| id == mic)
        .map(|(_, name)| name.as_str())
        .unwrap_or(default);
    let mut mics = vec![action("microphone:", mark(mic.is_empty(), default), true)];
    mics.extend(choices("microphone", &src.mics, mic));
    mics.push(action(
        "settings/microphone",
        t("Audio settings…", "Настройки звука…", "Налаштування звуку…"),
        true,
    ));
    let paste = t("Paste", "Вставка", "Вставлення");
    let typing = t("Typing", "Печать", "Друкування");
    let inserts = s.output_mode == OutputMode::Paste;
    let group = |name: &str, value: &str, items| Group(format!("{name}: {value}"), items, idle);
    vec![
        action("status", format!("Aerra Voice  ·  {status}"), false),
        action(
            "open",
            t("Open app", "Открыть приложение", "Відкрити застосунок"),
            true,
        ),
        #[cfg(windows)]
        action("captions", t("Subtitles", "Субтитры", "Субтитри"), idle),
        Line,
        action(
            "last",
            t(
                "Copy last text",
                "Скопировать последний текст",
                "Скопіювати останній текст",
            ),
            idle && !items.is_empty(),
        ),
        Group(
            t(
                "Recent dictations",
                "Последние диктовки",
                "Останні диктування",
            )
            .into(),
            history,
            true,
        ),
        Line,
        group(
            t("Engine", "Движок", "Рушій"),
            engine,
            vec![
                action("engine:local", mark(is_local, local), true),
                action("engine:openrouter", mark(!is_local, "OpenRouter"), true),
            ],
        ),
        group(t("Model", "Модель", "Модель"), &label(model_name), models),
        if is_local
            && crate::engines::automatic_language(&model)
        {
            action(
                "automatic",
                format!(
                    "{}: {auto}",
                    t("Speech language", "Язык речи", "Мова мовлення")
                ),
                false,
            )
        } else {
            group(
                t("Speech language", "Язык речи", "Мова мовлення"),
                &language(&s.language),
                languages,
            )
        },
        group(
            t("Microphone", "Микрофон", "Мікрофон"),
            &device_label(mic_name),
            mics,
        ),
        group(
            t("Output", "Режим ввода", "Режим введення"),
            if inserts { paste } else { typing },
            vec![
                action("output_mode:paste", mark(inserts, paste), true),
                action("output_mode:type", mark(!inserts, typing), true),
            ],
        ),
        group(
            t("Translate into", "Переводить на", "Перекладати на"),
            &label(&s.translate.target),
            s.translate
                .favorites
                .iter()
                .map(|f| action(format!("translate_target:{f}"), mark(*f == s.translate.target, &label(f)), true))
                .collect(),
        ),
        group(
            t("Translation tone", "Тон перевода", "Тон перекладу"),
            tone_name(crate::translate::effective_style(&s.translate)),
            [
                crate::settings::TranslateStyle::Normal,
                crate::settings::TranslateStyle::Chat,
                crate::settings::TranslateStyle::Raw,
            ]
            .into_iter()
            .map(|style| {
                action(
                    format!("translate_style:{}", tone_id(style)),
                    mark(style == crate::translate::effective_style(&s.translate), tone_name(style)),
                    style != crate::settings::TranslateStyle::Raw || crate::translate::supports_raw(&s.translate),
                )
            })
            .collect(),
        ),
        Line,
        action(
            "cleanup",
            mark(
                s.basic_cleanup_active(),
                t("Text cleanup", "Очистка текста", "Очищення тексту"),
            ),
            idle && !s.ai_cleanup.enabled,
        ),
        action(
            "ai",
            mark(
                s.ai_cleanup.enabled,
                t("AI editing", "AI-редактирование", "AI-редагування"),
            ),
            idle,
        ),
        action(
            "pause",
            if paused {
                t(
                    "Resume dictation",
                    "Возобновить диктовку",
                    "Відновити диктування",
                )
            } else {
                t(
                    "Pause dictation",
                    "Приостановить диктовку",
                    "Призупинити диктування",
                )
            },
            idle,
        ),
        Line,
        action("settings", t("Settings", "Настройки", "Налаштування"), true),
        action(
            "quit",
            if idle {
                t("Quit", "Выйти", "Вийти")
            } else {
                t(
                    "Finish dictation first (Esc to cancel)",
                    "Завершите диктовку (Esc для отмены)",
                    "Завершіть диктування (Esc для скасування)",
                )
            },
            idle,
        ),
    ]
}

fn build(app: &AppHandle, entries: &[Entry]) -> tauri::Result<Menu<Wry>> {
    fn populate(
        app: &AppHandle,
        entries: &[Entry],
        append: &dyn Fn(&dyn tauri::menu::IsMenuItem<Wry>) -> tauri::Result<()>,
    ) -> tauri::Result<()> {
        for entry in entries {
            match entry {
                Entry::Line => append(&PredefinedMenuItem::separator(app)?)?,
                Entry::Action(id, name, enabled) => append(&MenuItem::with_id(
                    app,
                    id.as_str(),
                    name,
                    *enabled,
                    None::<&str>,
                )?)?,
                Entry::Group(name, children, enabled) => {
                    let sub = Submenu::new(app, name, *enabled)?;
                    populate(app, children, &|item| sub.append(item))?;
                    append(&sub)?;
                }
            }
        }
        Ok(())
    }
    let menu = Menu::new(app)?;
    populate(app, entries, &|item| menu.append(item))?;
    Ok(menu)
}

#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};

#[derive(Clone, Copy, PartialEq, Debug)]
struct Target {
    hwnd: usize,
    pid: u32,
}
static LAST: Mutex<Option<Target>> = Mutex::new(None);

// The notification overflow and native popup temporarily own the foreground.
#[cfg(target_os = "macos")]
fn target(hwnd: usize) -> Option<Target> {
    Some(Target {
        hwnd,
        pid: hwnd as u32,
    })
}
#[cfg(windows)]
fn target(hwnd: usize) -> Option<Target> {
    let mut pid = 0;
    let mut class = [0u16; 128];
    unsafe {
        GetWindowThreadProcessId(hwnd as _, &mut pid);
        let len = GetClassNameW(hwnd as _, class.as_mut_ptr(), 128);
        if len <= 0 || pid == 0 || IsWindowVisible(hwnd as _) == 0 || IsIconic(hwnd as _) != 0 {
            return None;
        }
        match String::from_utf16_lossy(&class[..len as usize]).as_str() {
            "tray_icon_app"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "#32768"
            | "XamlExplorerHostIslandWindow" => None,
            "Progman" | "WorkerW" => Some(Target { hwnd, pid: 0 }),
            _ => Some(Target { hwnd, pid }),
        }
    }
}

pub(super) fn observe(previous: &mut Option<usize>) {
    let current = inject::foreground();
    if current == *previous {
        return;
    }
    *previous = current;
    if let Some(window) = current.and_then(target) {
        *lock(&LAST) = (window.pid != 0 && window.pid != std::process::id()).then_some(window);
    }
}

static MENU_TARGET: Mutex<Option<Target>> = Mutex::new(None);

pub(super) fn capture_target() {
    *lock(&MENU_TARGET) = *lock(&LAST);
}

#[cfg(target_os = "macos")]
fn paste_target(saved: Option<Target>) -> Option<usize> {
    let active = inject::foreground()?;
    (active == saved?.hwnd).then_some(active)
}
#[cfg(windows)]
fn paste_target(saved: Option<Target>) -> Option<usize> {
    let saved = saved?;
    if target(saved.hwnd) != Some(saved) {
        return None;
    }
    let current = inject::foreground()?;
    if current != saved.hwnd {
        // Only transfer focus from our own hidden tray window, never from another app.
        let mut pid = 0;
        let mut class = [0u16; 64];
        unsafe {
            GetWindowThreadProcessId(current as _, &mut pid);
            let len = GetClassNameW(current as _, class.as_mut_ptr(), 64);
            if pid != std::process::id()
                || len <= 0
                || String::from_utf16_lossy(&class[..len as usize]) != "tray_icon_app"
                || inject::foreground() != Some(current)
            {
                return None;
            }
            windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(saved.hwnd as _);
        }
        thread::sleep(Duration::from_millis(50));
    }
    (inject::foreground() == Some(saved.hwnd) && target(saved.hwnd) == Some(saved))
        .then_some(saved.hwnd)
}

pub(super) fn clicked(app: &AppHandle, id: &str) {
    match id {
        "open" => {
            let _ = shell::open_main(app, None);
        }
        #[cfg(windows)]
        "captions" => {
            if shell::open_main(app, None).is_ok() {
                if let Some(main) = app.get_webview_window("main") {
                    let _ = main.eval("document.getElementById('open-captions')?.click()");
                }
            }
        }
        "history"
        | "settings"
        | "settings/language"
        | "settings/engine"
        | "settings/microphone" => {
            let _ = shell::open_main(app, Some(id));
        }
        "quit" => app.exit(0),
        _ => {
            let saved = lock(&MENU_TARGET).take();
            #[cfg(target_os = "macos")]
            let saved = saved.or_else(|| *lock(&LAST));
            let core = app.state::<Arc<Core>>().inner().clone();
            let id = id.to_owned();
            let app = app.clone();
            thread::spawn(move || {
                if let Err(code) = perform(&app, &core, &id, saved) {
                    core.notify("error", code);
                }
                refresh(&app);
            });
        }
    }
}

fn perform(
    app: &AppHandle,
    core: &Core,
    id: &str,
    saved: Option<Target>,
) -> Result<(), &'static str> {
    let _reservation = core.reserve_update().map_err(|_| "dictation_busy")?;
    let (key, value) = id.split_once(':').unwrap_or((id, ""));
    let s = core.settings();
    let patch = match key {
        "last" | "copy" | "paste" => {
            let item = lock(&core.history)
                .recent(10)
                .into_iter()
                .find(|item| key == "last" || item.id == value)
                .ok_or("history_io")?;
            let owner = core.clipboard_owner()?;
            if key == "paste" {
                let hwnd = paste_target(saved).ok_or("paste_recovered")?;
                return inject::paste_current(owner, hwnd, &item.text)
                    .map_err(|_| "paste_recovered");
            }
            inject::copy(owner, &item.text)?;
            core.notify("success", "copied");
            return Ok(());
        }
        "pause" => {
            core.toggle_pause();
            return Ok(());
        }
        "cleanup" if s.ai_cleanup.enabled => return Ok(()),
        "cleanup" => json!({"basic_cleanup":!s.basic_cleanup}),
        "ai" => json!({"ai_cleanup":{"enabled":!s.ai_cleanup.enabled}}),
        "microphone" if value.is_empty() => json!({"microphone":null}),
        "local_model" if s.engine != Engine::Local => return Err("invalid_setting"),
        "local_model" => {
            core.models.readiness(value)?;
            json!({"local_model":value})
        }
        "cloud_model" if s.engine != Engine::Openrouter => return Err("invalid_setting"),
        "translate_target" => json!({"translate": {"target": value}}),
        "translate_style" => json!({"translate": {"style": value}}),
        "engine" | "microphone" | "language" | "output_mode" | "cloud_model" => {
            json!({(key):value})
        }
        _ => return Ok(()),
    };
    let next = core.update(patch).map_err(|e| e.code)?;
    if (key == "ai" && next.ai_cleanup.enabled && next.ai_cleanup.local_model.is_none()
        || key == "engine" && next.engine == Engine::Openrouter)
        && core.engines.cloud_ready().is_err()
    {
        shell::open_main(
            app,
            Some(if next.engine == Engine::Openrouter {
                "settings/engine"
            } else {
                "settings/text"
            }),
        )?;
        return Err("key_missing");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn previews_are_plain_short_and_unicode_safe() {
        assert_eq!(label("Привіт \n  A&B\t\0"), "Привіт A&&B");
        assert_eq!(label(&"я".repeat(60)), format!("{}…", "я".repeat(44)));
    }
    #[test]
    fn microphone_choices_preserve_long_names_and_ids() {
        let name = "Headset Microphone (Oculus Virtual Audio Device)";
        let rows = choices("microphone", &vec![("usb:1".into(), name.into())], "");
        assert_eq!(rows, vec![action("microphone:usb:1", name, true)]);
    }
    #[test]
    fn recent_languages_do_not_duplicate_pinned_languages() {
        let mut src = Sources::default();
        for l in ["de", "it", "fr", "es", "it", "ru"] {
            src.remember(l);
        }
        assert_eq!(src.languages, ["it", "es", "fr"]);
    }
    #[test]
    fn recording_disables_changes_and_exit() {
        let s = crate::settings::Settings::default();
        let item = crate::history::Item::new("Private phrase".into(), Engine::Local);
        let rows = entries(
            &s,
            State::Recording,
            false,
            true,
            &Sources::default(),
            &[item],
        );
        fn check(rows: Vec<Entry>) {
            for row in rows {
                match row {
                    Entry::Action(id, _, true) => {
                        assert!(matches!(id.as_str(), "open" | "settings" | "history"))
                    }
                    Entry::Group(_, children, true) => check(children),
                    _ => (),
                }
            }
        }
        check(rows);
    }
    #[test]
    fn auto_only_models_do_not_offer_language_overrides() {
        let s = crate::settings::Settings {
            local_model: "parakeet-ultra".into(),
            engine: Engine::Local,
            ..Default::default()
        };
        let rows = entries(&s, State::Idle, false, true, &Sources::default(), &[]);
        assert!(rows
            .iter()
            .any(|e| matches!(e,Entry::Action(id,_,false) if id=="automatic")));
    }
}
