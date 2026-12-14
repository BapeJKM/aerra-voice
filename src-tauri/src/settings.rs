use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

macro_rules! setting_enum {
    ($name:ident { $($variant:ident),+ }) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}

setting_enum!(Engine { Local, Openrouter });
setting_enum!(Provider { Openrouter });
setting_enum!(UiLanguage { System, Ru, En, Uk });
setting_enum!(Theme {
    System,
    Light,
    Dark
});
setting_enum!(Device { Auto, Gpu, Cpu });
setting_enum!(GainMode { Auto, Manual });
setting_enum!(HotkeyMode { Ptt, Toggle });
pub const DEFAULT_EDITOR: &str = "~openai/gpt-luna-latest";

fn cleanup_model<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let model = String::deserialize(d)?;
    Ok(match model.as_str() {
        "fast" => DEFAULT_EDITOR.into(),
        "smart" => "anthropic/claude-sonnet-4.5".into(),
        _ => model,
    })
}

pub(crate) fn valid_editor_id(id: &str) -> bool {
    if let Some(slug) = id.strip_prefix("@preset/") {
        return valid_model_id(slug);
    }
    id.strip_prefix('~')
        .unwrap_or(id)
        .split_once('/')
        .is_some_and(|(author, model)| {
            valid_model_id(author) && model.len() <= 150 && model.split(':').all(valid_model_id)
        })
}
setting_enum!(OutputMode { Paste, Type });
setting_enum!(DefaultVoice { Female, Male });
setting_enum!(SpeechFormat { Mp3, Wav });
impl Default for SpeechFormat {
    fn default() -> Self { Self::Mp3 }
}

// Mirrors CUSTOM_MODEL_ID in the translator, including :free variants.
pub(crate) fn translator_id(id: &str) -> bool {
    static ID: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"^[a-z0-9][a-z0-9._-]*/[A-Za-z0-9._:~-]{1,120}$").unwrap());
    ID.is_match(id)
}

pub(crate) fn speech_voice_id(id: &str) -> bool {
    (1..=80).contains(&id.len()) && !id.trim().is_empty()
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || b"_ .:-".contains(&c))
}

setting_enum!(TranslateStyle { Normal, Chat, Raw });
setting_enum!(Formality { Auto, Formal, Informal });
setting_enum!(PillMode { OnDemand, Always });

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Openrouter => "openrouter",
        }
    }

    pub fn env_var(self) -> &'static str {
        match self {
            Self::Openrouter => "OPENROUTER_API_KEY",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub setup_complete: bool,
    pub engine: Engine,
    pub ui_language: UiLanguage,
    pub theme: Theme,
    pub language: String,
    pub local_model: String,
    pub device: Device,
    pub cloud_model: String,
    pub microphone: Option<String>,
    pub preroll_ms: u32,
    pub gain: Gain,
    pub hotkey: Hotkey,
    pub basic_cleanup: bool,
    pub ai_cleanup: AiCleanup,
    pub output_mode: OutputMode,
    pub keep_in_clipboard: bool,
    pub sounds: bool,
    pub duck_audio: DuckAudio,
    pub autostart: bool,
    pub pill_mode: PillMode,
    pub dictionary: Vec<String>,
    pub snippets: Vec<Snippet>,
    #[serde(default)]
    pub translate: Translate,
    /// Minutes without dictation before the local model leaves memory; 0 = keep it loaded.
    #[serde(default = "default_model_idle_minutes")]
    pub model_idle_minutes: u32,
}

/// The local model's idle times the settings offer (0 = never unload).
pub const MODEL_IDLE_CHOICES: [u32; 4] = [30, 120, 480, 0];

fn default_model_idle_minutes() -> u32 {
    30
}

impl Settings {
    /// How long the local model may sit unused before it is unloaded.
    pub fn model_idle_timeout(&self) -> std::time::Duration {
        match self.model_idle_minutes {
            0 => std::time::Duration::MAX,
            m => std::time::Duration::from_secs(u64::from(m) * 60),
        }
    }
}

/// A pre-translation profile owns its dictation shortcut. Only conflicting
/// translation defaults start disabled, never replace a saved shortcut.
fn preserve_dictation(defaults: &Settings, saved: &mut Value) {
    // A file saved before the lock key existed keeps Up, the key of that time, so a saved
    // dictation combo with Space never clashes with the newer Space default.
    if let Some(hotkey) = saved.get_mut("hotkey").and_then(Value::as_object_mut) {
        hotkey.entry("lock_key").or_insert_with(|| Value::String(legacy_lock_key()));
    }
    if saved.get("translate").is_some() {
        return;
    }
    let Some(keys) = saved.pointer("/hotkey/keys").and_then(Value::as_array) else { return };
    let keys: Vec<_> = keys.iter().filter_map(Value::as_str).collect();
    if keys.is_empty() {
        return;
    }
    let t = &defaults.translate;
    let mut disabled = Map::new();
    for (field, binding) in [
        ("dictate_hotkey", t.dictate_hotkey.as_ref().map(|h| &h.keys)),
        ("text_keys", t.text_keys.as_ref()),
        ("show_keys", t.show_keys.as_ref()),
        ("next_keys", t.next_keys.as_ref()),
        ("quick_keys", t.quick_keys.as_ref()),
    ] {
        if let Some(combo) = binding {
            if keys.iter().all(|key| combo.iter().any(|k| k.as_str() == *key))
                || combo.iter().all(|k| keys.contains(&k.as_str()))
            {
                disabled.insert(field.into(), Value::Null);
            }
        }
    }
    if !disabled.is_empty() {
        saved["translate"] = Value::Object(disabled);
    }
}

/// A file saved before the quick-translate binding existed gets the default one, unless that
/// default clashes with the user's own bindings: then it starts off instead of failing the file.
fn without_conflicting_quick_keys(defaults: &Settings, saved: &mut Value) {
    let missing = saved
        .get("translate")
        .and_then(Value::as_object)
        .is_some_and(|t| !t.contains_key("quick_keys"));
    if missing && defaults.apply(saved.clone()).is_none() {
        saved["translate"]["quick_keys"] = Value::Null;
    }
}

/// No real cap on favorites (any language list fits); the bound only stops a corrupt file.
pub const MAX_FAVORITES: usize = 100;

/// Translate mode (docs/superpowers/specs/2026-12-13-translate-mode-design.md).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Translate {
    pub favorites: Vec<String>,
    pub target: String,
    pub style: TranslateStyle,
    pub formality: Formality,
    pub dictate_hotkey: Option<DictateHotkey>,
    pub text_keys: Option<Vec<String>>,
    pub show_keys: Option<Vec<String>>,
    pub next_keys: Option<Vec<String>>,
    /// Opens the quick-translate window: type or paste, Enter translates.
    #[serde(default = "default_quick_keys")]
    pub quick_keys: Option<Vec<String>>,
    /// Pinned or custom translation model; None lets the server pick (Terra).
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub speech_model: Option<String>,
    #[serde(default)]
    pub speech_voice: Option<String>,
    #[serde(default)]
    pub speech_format: SpeechFormat,
    #[serde(default)]
    pub default_voice: Option<DefaultVoice>,
    /// Speech recognition for the Translate window's microphone. None follows `engine`.
    #[serde(default)]
    pub quick_engine: Option<Engine>,
}

/// Windows translation shortcuts share Left Ctrl + Left Shift; macOS keeps Control + Option.
fn translate_keys(windows: &[&str], other: &[&str]) -> Option<Vec<String>> {
    let keys = if cfg!(windows) { windows } else { other };
    Some(keys.iter().map(|s| (*s).to_owned()).collect())
}

fn default_quick_keys() -> Option<Vec<String>> {
    translate_keys(&["ctrl_l", "shift_l", "t"], &["ctrl_l", "alt_l", "space"])
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DictateHotkey {
    pub mode: HotkeyMode,
    pub keys: Vec<String>,
}

impl Default for Translate {
    fn default() -> Self {
        Self {
            favorites: vec!["English (US)".into(), "Russian".into()],
            target: "English (US)".into(),
            style: TranslateStyle::Chat,
            formality: Formality::Auto,
            // macOS dictates with Right Option already; the user picks another key there.
            dictate_hotkey: (!cfg!(target_os = "macos")).then(|| DictateHotkey {
                mode: HotkeyMode::Ptt,
                keys: vec!["ctrl_l".into(), "shift_l".into(), "v".into()],
            }),
            // Reading the selection is Windows-only for now.
            text_keys: translate_keys(&["ctrl_l", "shift_l", "q"], &[]).filter(|_| cfg!(windows)),
            show_keys: translate_keys(&["ctrl_l", "shift_l", "w"], &[]).filter(|_| cfg!(windows)),
            next_keys: translate_keys(&["ctrl_l", "shift_l", "e"], &["ctrl_l", "alt_l", "l"]),
            quick_keys: default_quick_keys(),
            model: None,
            speech_model: None,
            speech_voice: None,
            speech_format: SpeechFormat::Mp3,
            default_voice: None,
            quick_engine: None,
        }
    }
}

impl Translate {
    /// Every combo valid, and no combo (including dictation's) equal to or inside another.
    fn is_valid(&self, dictation: &[String]) -> bool {
        let favorites_ok = (1..=MAX_FAVORITES).contains(&self.favorites.len())
            && self.favorites.iter().all(|f| !f.trim().is_empty() && f.len() <= 64)
            && self.favorites.iter().collect::<HashSet<_>>().len() == self.favorites.len()
            && self.favorites.contains(&self.target);
        let combos: Vec<&[String]> = [Some(dictation)]
            .into_iter()
            .chain([
                self.dictate_hotkey.as_ref().map(|h| h.keys.as_slice()),
                self.text_keys.as_deref(),
                self.show_keys.as_deref(),
                self.next_keys.as_deref(),
                self.quick_keys.as_deref(),
            ])
            .flatten()
            .collect();
        let combo_ok = |keys: &[String]| {
            (1..=3).contains(&keys.len())
                && keys.iter().all(|k| is_key_id(k))
                && keys.iter().collect::<HashSet<_>>().len() == keys.len()
        };
        let sets: Vec<HashSet<&String>> = combos.iter().map(|c| c.iter().collect()).collect();
        let disjoint = sets.iter().enumerate().all(|(i, a)| {
            sets.iter().enumerate().all(|(j, b)| i == j || !a.is_subset(b))
        });
        let model_ok = self
            .model
            .as_deref()
            .is_none_or(crate::translate::valid_model)
            && self.speech_model.as_deref().is_none_or(translator_id)
            && self.speech_voice.as_deref().is_none_or(|id| self.speech_model.is_some() && speech_voice_id(id));
        favorites_ok && combos.iter().all(|c| combo_ok(c)) && disjoint && model_ok
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gain {
    pub mode: GainMode,
    pub manual_db: f32,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hotkey {
    pub mode: HotkeyMode,
    pub keys: Vec<String>,
    /// Files saved before the lock key existed keep Up, the key of that time.
    #[serde(default = "legacy_lock_key")]
    pub lock_key: String,
}

fn legacy_lock_key() -> String {
    "up".into()
}

fn default_lock_key() -> String {
    if cfg!(windows) { "space" } else { "up" }.into()
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiCleanup {
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub local_model: Option<String>,
    pub enabled: bool,
    #[serde(deserialize_with = "cleanup_model")]
    pub model: String,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuckAudio {
    pub enabled: bool,
    pub level: f32,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    pub trigger: String,
    pub text: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            setup_complete: false,
            engine: Engine::Local,
            ui_language: UiLanguage::System,
            theme: Theme::System,
            language: "auto".into(),
            local_model: "large-v3-turbo".into(),
            device: Device::Auto,
            cloud_model: "openai/whisper-large-v3-turbo".into(),
            microphone: None,
            preroll_ms: 300,
            gain: Gain {
                mode: GainMode::Auto,
                manual_db: 20.0,
            },
            hotkey: Hotkey {
                mode: HotkeyMode::Ptt,
                keys: if cfg!(target_os = "macos") {
                    vec!["alt_r".into()]
                } else {
                    vec!["ctrl_l".into(), "win_l".into()]
                },
                lock_key: default_lock_key(),
            },
            basic_cleanup: true,
            ai_cleanup: AiCleanup {
                prompt: None,
                enabled: false,
                local_model: None,
                model: DEFAULT_EDITOR.into(),
            },
            output_mode: OutputMode::Paste,
            keep_in_clipboard: true,
            sounds: true,
            duck_audio: DuckAudio {
                enabled: !cfg!(target_os = "macos"),
                level: 0.1,
            },
            autostart: false,
            pill_mode: PillMode::OnDemand,
            model_idle_minutes: default_model_idle_minutes(),
            dictionary: ["Aerra", "Tauri", "New York", "OpenRouter"]
                .map(str::to_owned)
                .into(),
            translate: Translate::default(),
            snippets: vec![
                Snippet {
                    trigger: "мой имейл".into(),
                    text: "hello@example.com".into(),
                },
                Snippet {
                    trigger: "подпись".into(),
                    text: "С уважением,\nAlex".into(),
                },
            ],
        }
    }
}

impl Settings {
    fn apply(&self, patch: Value) -> Option<Self> {
        let mut merged = serde_json::to_value(self).ok()?;
        // A provider voice and audio format belong to one model only.
        if let Some(model) = patch.pointer("/translate/speech_model") {
            if model != &merged["translate"]["speech_model"] {
                merged["translate"]["speech_voice"] = Value::Null;
                merged["translate"]["speech_format"] = Value::from("mp3");
            }
        }
        merge(&mut merged, patch);
        let candidate: Self = serde_json::from_value(merged).ok()?;
        candidate.is_valid().then_some(candidate)
    }

    pub fn basic_cleanup_active(&self) -> bool {
        self.basic_cleanup && !self.ai_cleanup.enabled
    }

    fn is_valid(&self) -> bool {
        let keys = &self.hotkey.keys;
        (1..=3).contains(&keys.len())
            && MODEL_IDLE_CHOICES.contains(&self.model_idle_minutes)
            && keys.iter().all(|key| is_key_id(key))
            && is_key_id(&self.hotkey.lock_key)
            && !keys.contains(&self.hotkey.lock_key)
            && keys.iter().collect::<HashSet<_>>().len() == keys.len()
            && self.preroll_ms <= 1000
            && (0.0..=40.0).contains(&self.gain.manual_db)
            && (0.0..=1.0).contains(&self.duck_audio.level)
            && (self.language == "auto"
                || ((2..=3).contains(&self.language.len())
                    && self.language.bytes().all(|c| c.is_ascii_lowercase())))
            && valid_model_id(&self.local_model)
            && valid_editor_id(&self.ai_cleanup.model)
            && self
                .ai_cleanup
                .prompt
                .as_ref()
                .is_none_or(|p| p.len() <= 4096 && !p.trim().is_empty() && !p.contains('\0'))
            && self
                .ai_cleanup
                .local_model
                .as_deref()
                .is_none_or(crate::models::editor)
            && valid_editor_id(&self.cloud_model)
            && self.translate.is_valid(keys)
            && self
                .microphone
                .as_ref()
                .is_none_or(|id| !id.trim().is_empty())
    }
}

fn valid_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        && id.as_bytes()[0].is_ascii_alphanumeric()
}

fn is_key_id(key: &str) -> bool {
    matches!(
        key,
        "ctrl_l"
            | "ctrl_r"
            | "alt_l"
            | "alt_r"
            | "shift_l"
            | "shift_r"
            | "win_l"
            | "win_r"
            | "up"
            | "down"
            | "left"
            | "right"
            | "space"
            | "caps_lock"
            | "insert"
            | "pause"
    ) || matches!(key.as_bytes(), [b'a'..=b'z' | b'0'..=b'9'])
        || key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n) && key == format!("f{n}"))
}

fn merge(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(base), Value::Object(patch)) => {
            for (key, value) in patch {
                merge(base.entry(key).or_insert(Value::Null), value);
            }
        }
        (base, patch) => *base = patch,
    }
}

pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    atomic_write(path, |file| {
        serde_json::to_writer_pretty(&mut *file, value)?;
        file.write_all(b"\n")
    })
}

pub fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing data directory"))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    write(temporary.as_file_mut())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub struct SettingsStore {
    pub recovered: bool,
    path: PathBuf,
    settings: Settings,
    variants: BTreeMap<String, Vec<String>>,
}

impl SettingsStore {
    pub fn open(
        directory: &Path,
        legacy_path: Option<&Path>,
        store_key: impl Fn(Provider, &str) -> Result<(), &'static str>,
    ) -> io::Result<Self> {
        let path = directory.join("settings.json");
        let variants_path = directory.join("dictionary-variants.json");
        let mut settings = Settings::default();
        let mut recovered = false;
        match fs::read(&path) {
            Ok(data) => {
                let mut raw = serde_json::from_slice::<Value>(&data).ok();
                if let Some(v) = raw.as_mut() {
                    without_conflicting_quick_keys(&settings, v);
                    preserve_dictation(&settings, v);
                }
                if let Some(saved) = raw.as_ref().and_then(|v| settings.apply(v.clone())) {
                    settings = saved;
                    if raw
                        .as_ref()
                        .is_some_and(|v| v.get("setup_complete").is_none())
                    {
                        settings.setup_complete = true;
                    }
                } else {
                    // Preserve the exact input before allowing any settings writes.
                    let backup =
                        directory.join(format!("settings-recovery-{}.json", uuid::Uuid::new_v4()));
                    atomic_write(&backup, |file| file.write_all(&data))?;
                    if let Some(Value::Object(fields)) = raw {
                        for (name, value) in fields {
                            let mut patch = serde_json::json!({(name):value});
                            preserve_dictation(&settings, &mut patch);
                            if let Some(next) = settings.apply(patch) {
                                settings = next;
                            }
                        }
                    }
                    write_json(&path, &settings)?;
                    recovered = true;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let legacy = match legacy_path.map(fs::read).transpose() {
                    Ok(data) => data
                        .and_then(|data| serde_json::from_slice::<Map<String, Value>>(&data).ok()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                };
                let legacy = if let (Some(legacy_path), Some(mut raw)) = (legacy_path, legacy) {
                    if let Some(value) = raw.remove("openrouter_api_key") {
                        if let Some(key) =
                            value.as_str().map(str::trim).filter(|key| !key.is_empty())
                        {
                            store_key(Provider::Openrouter, key).map_err(io::Error::other)?;
                        }
                        write_json(legacy_path, &raw)?;
                    }
                    Some(raw)
                } else {
                    None
                };
                if let Some(raw) = legacy {
                    let (migrated, variants) = migrate(&raw);
                    settings = migrated;
                    if !variants.is_empty() {
                        write_json(&variants_path, &variants)?;
                    }
                }
                write_json(&path, &settings)?;
            }
            Err(error) => return Err(error),
        }
        let variants = fs::read(variants_path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Ok(Self {
            recovered,
            path,
            settings,
            variants,
        })
    }

    pub fn get(&self) -> &Settings {
        &self.settings
    }

    pub fn dictionary_variants(&self) -> &BTreeMap<String, Vec<String>> {
        &self.variants
    }

    pub fn update(&mut self, patch: Value) -> Result<Settings, &'static str> {
        let next = self.preview(patch)?;
        self.commit(next)
    }

    pub fn preview(&self, patch: Value) -> Result<Settings, &'static str> {
        if !patch.is_object() {
            return Err("invalid_setting");
        }
        self.settings.apply(patch).ok_or("invalid_setting")
    }

    pub fn commit(&mut self, next: Settings) -> Result<Settings, &'static str> {
        write_json(&self.path, &next).map_err(|_| "settings_io")?;
        self.settings = next.clone();
        Ok(next)
    }
}

fn migrate(legacy: &Map<String, Value>) -> (Settings, BTreeMap<String, Vec<String>>) {
    let mut settings = Settings {
        dictionary: Vec::new(),
        snippets: Vec::new(),
        ..Settings::default()
    };
    let mut variants = BTreeMap::new();
    let fields = serde_json::to_value(&settings).expect("Settings serialize");
    for (field, mut value) in legacy.clone() {
        if fields.get(&field).is_none() {
            continue;
        }
        match field.as_str() {
            "engine" => {
                let cloud_model = match value.as_str() {
                    Some("groq")
                        if legacy
                            .get("groq_model")
                            .is_some_and(|model| model == "whisper-large-v3-turbo") =>
                    {
                        Some("openai/whisper-large-v3-turbo")
                    }
                    Some("groq") => Some("openai/whisper-large-v3"),
                    Some("deepgram") => Some("deepgram/nova-3"),
                    Some("assemblyai") => Some("assemblyai/universal-3-6-pro"),
                    _ => None,
                };
                if let Some(model) = cloud_model {
                    settings.cloud_model = model.to_owned();
                    value = Value::String("openrouter".into());
                }
            }
            "ai_cleanup" => {
                if let Some(config) = value.as_object_mut() {
                    config.remove("provider");
                }
            }
            "device" if value == "cuda" => value = Value::String("gpu".into()),
            "basic_cleanup" if value.is_object() => value = value["enabled"].clone(),
            "microphone" if value.is_number() => value = Value::Null,
            "gain" if value["mode"] == "off" => {
                value = serde_json::json!({"mode": "manual", "manual_db": 0.0});
            }
            "dictionary" => {
                let terms = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| {
                        let term = entry.as_str().or_else(|| entry["term"].as_str())?.trim();
                        if term.is_empty() {
                            return None;
                        }
                        if let Some(aliases) = entry["variants"].as_array() {
                            let valid = aliases
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|alias| !alias.is_empty())
                                .map(str::to_owned)
                                .collect();
                            variants.insert(term.to_owned(), valid);
                        }
                        Some(term.to_owned())
                    })
                    .collect::<Vec<_>>();
                value = serde_json::json!(terms);
            }
            "hotkey" => {
                if let Some(hotkey) = value.as_object_mut() {
                    let legacy_key = hotkey.remove("key");
                    if !hotkey.contains_key("keys") {
                        if let Some(key) = legacy_key {
                            hotkey.insert("keys".into(), serde_json::json!([key]));
                        }
                    }
                    if let Some(keys) = hotkey.get_mut("keys").and_then(Value::as_array_mut) {
                        for key in keys {
                            if let Some(mapped) = match key.as_str() {
                                Some("alt_gr") => Some("alt_r"),
                                Some("ctrl") => Some("ctrl_l"),
                                Some("alt") => Some("alt_l"),
                                Some("shift") => Some("shift_l"),
                                Some("cmd" | "cmd_l") => Some("win_l"),
                                Some("cmd_r") => Some("win_r"),
                                _ => None,
                            } {
                                *key = Value::String(mapped.into());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        let mut patch = Value::Object(Map::from_iter([(field, value)]));
        if patch.get("hotkey").is_some() {
            preserve_dictation(&settings, &mut patch);
        }
        if let Some(next) = settings.apply(patch) {
            settings = next;
        }
    }
    (settings, variants)
}

#[test]
fn editor_settings_preserve_legacy_quality_and_custom_ids() {
    let set = |id: &str| {
        Settings::default()
            .apply(serde_json::json!({"ai_cleanup":{"model":id}}))
            .map(|s| s.ai_cleanup.model)
    };
    assert_eq!(set("fast").as_deref(), Some(DEFAULT_EDITOR));
    assert_eq!(set("smart").as_deref(), Some("anthropic/claude-sonnet-4.5"));
    assert_eq!(set("test/id:free").as_deref(), Some("test/id:free"));
    assert!(set("bad").is_none());
    assert!(set("@preset/").is_none());
    assert!(Settings::default().apply(serde_json::json!({"cloud_model":"@preset/fast-asr","ai_cleanup":{"model":"@preset/fast-text"}})).is_some());
}

#[test]
fn editor_preferences_survive_old_settings_and_reset() {
    let defaults = Settings::default();
    let mut legacy = serde_json::to_value(&defaults).unwrap();
    legacy["ai_cleanup"]
        .as_object_mut()
        .unwrap()
        .remove("prompt");
    legacy["ai_cleanup"]["enabled"] = true.into();
    let s: Settings = serde_json::from_value(legacy).unwrap();
    assert!(!s.basic_cleanup_active());
    let custom = s
        .apply(serde_json::json!({"ai_cleanup":{"prompt":"Keep line breaks."}}))
        .unwrap();
    assert!(custom
        .apply(serde_json::json!({"ai_cleanup":{"prompt":"  "}}))
        .is_none());
    assert!(custom
        .apply(serde_json::json!({"ai_cleanup":{"prompt":"a".repeat(4097)}}))
        .is_none());
    let off = custom
        .apply(serde_json::json!({"ai_cleanup":{"enabled":false}}))
        .unwrap();
    assert!(off.basic_cleanup_active());
    assert_eq!(off.ai_cleanup.prompt.as_deref(), Some("Keep line breaks."));
    assert_eq!(
        off.apply(serde_json::json!({"ai_cleanup":{"prompt":null}}))
            .unwrap(),
        defaults
    );
}

#[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
#[test]
fn old_settings_file_gets_translate_defaults() {
    let mut old = serde_json::to_value(Settings::default()).unwrap();
    old.as_object_mut().unwrap().remove("translate");
    let s: Settings = serde_json::from_value(old).unwrap();
    assert_eq!(s.translate.favorites, ["English (US)", "Russian"]);
    assert_eq!(s.translate.target, "English (US)");
    assert_eq!(s.translate.style, TranslateStyle::Chat);
    assert_eq!(s.translate.formality, Formality::Auto);
    assert_eq!(s.translate.text_keys.as_deref(), Some(&["ctrl_l".to_owned(), "shift_l".into(), "q".into()][..]));
    assert_eq!(s.translate.show_keys.as_deref(), Some(&["ctrl_l".to_owned(), "shift_l".into(), "w".into()][..]));
    assert!(s.is_valid());
}

#[test]
fn target_must_be_a_favorite() {
    let s = Settings::default();
    assert!(s.apply(serde_json::json!({"translate":{"target":"German"}})).is_none());
    assert!(s.apply(serde_json::json!({"translate":{"target":"Russian"}})).is_some());
}

#[test]
fn old_dictation_wins_over_new_translation_defaults() {
    let defaults = Settings::default();
    // An old dictation key on this platform's Translate window default.
    let quick = defaults.translate.quick_keys.clone().unwrap();
    let mut saved = serde_json::json!({"hotkey":{"keys":quick}});
    preserve_dictation(&defaults, &mut saved);
    let next = defaults.apply(saved).unwrap();
    assert_eq!(next.hotkey.keys, quick);
    assert!(next.translate.quick_keys.is_none());
    assert_eq!(next.translate.next_keys, defaults.translate.next_keys);
}

#[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
#[test]
fn quick_keys_default_and_conflicts() {
    let s = Settings::default();
    assert_eq!(s.translate.quick_keys.as_deref(), Some(&["ctrl_l".to_owned(), "shift_l".to_owned(), "t".to_owned()][..]));
    // An old file without the field gets the default binding.
    let mut old = serde_json::to_value(&s).unwrap();
    old["translate"].as_object_mut().unwrap().remove("quick_keys");
    let back: Settings = serde_json::from_value(old).unwrap();
    assert!(back.translate.quick_keys.is_some());
    // An old file whose own binding clashes with the new default keeps its bindings, quick off.
    let mut clash = serde_json::to_value(&s).unwrap();
    clash["translate"].as_object_mut().unwrap().remove("quick_keys");
    clash["translate"]["next_keys"] = serde_json::json!(["ctrl_l", "shift_l", "t"]);
    without_conflicting_quick_keys(&s, &mut clash);
    let kept = s.apply(clash).unwrap();
    assert_eq!(kept.translate.next_keys.as_deref().map(|k| k.len()), Some(3));
    assert!(kept.translate.quick_keys.is_none());
    // The same combo as another binding is refused; turning it off is fine.
    assert!(s.apply(serde_json::json!({"translate":{"quick_keys":["ctrl_l","shift_l","q"]}})).is_none());
    assert!(s.apply(serde_json::json!({"translate":{"quick_keys":null}})).is_some());
}

#[test]
fn model_idle_minutes_takes_the_offered_choices_only() {
    let s = Settings::default();
    assert_eq!(s.model_idle_minutes, 30);
    assert!(s.apply(serde_json::json!({"model_idle_minutes": 0})).is_some_and(|s| s.model_idle_timeout() == std::time::Duration::MAX));
    assert!(s.apply(serde_json::json!({"model_idle_minutes": 120})).is_some());
    assert!(s.apply(serde_json::json!({"model_idle_minutes": 7})).is_none());
}

#[test]
fn favorites_at_least_one_and_unique() {
    let s = Settings::default();
    let set = |f: Value| s.apply(serde_json::json!({"translate":{"favorites":f,"target":"English (US)"}}));
    assert!(set(serde_json::json!([])).is_none());
    assert!(set(serde_json::json!(["English (US)"])).is_some());
    assert!(set(serde_json::json!(["English (US)","Russian","German","French","Polish"])).is_some());
    assert!(set(serde_json::json!(["English (US)","Russian","German","French","Polish","Czech"])).is_some());
    let too_many: Vec<String> = (0..=MAX_FAVORITES).map(|i| format!("L{i}")).collect();
    assert!(s.apply(serde_json::json!({"translate":{"favorites":too_many,"target":"L0"}})).is_none());
    assert!(set(serde_json::json!(["English (US)","English (US)"])).is_none());
    assert!(set(serde_json::json!(["English (US)","  "])).is_none());
}

#[cfg_attr(not(windows), ignore = "uses the Windows default translation keys")]
#[test]
fn bindings_distinct_and_not_subsets() {
    let s = Settings::default();
    // Same as the dictation hotkey.
    assert!(s.apply(serde_json::json!({"translate":{"text_keys":["ctrl_l","win_l"]}})).is_none());
    // A subset of another binding.
    assert!(s.apply(serde_json::json!({"translate":{"next_keys":["ctrl_l","shift_l"]}})).is_none());
    // Dictation with translation must not contain the dictation key.
    assert!(s.apply(serde_json::json!({"translate":{"dictate_hotkey":{"mode":"ptt","keys":["ctrl_l","win_l","v"]}}})).is_none());
    // Turning a binding off is valid.
    assert!(s.apply(serde_json::json!({"translate":{"show_keys":null,"dictate_hotkey":null}})).is_some());
    // Invalid key ids and too many keys.
    assert!(s.apply(serde_json::json!({"translate":{"text_keys":["ctrl_l","nope"]}})).is_none());
    assert!(s.apply(serde_json::json!({"translate":{"text_keys":["ctrl_l","alt_l","shift_l","t"]}})).is_none());
}

#[test]
fn next_language_updates_target_and_label() {
    let s = Settings::default();
    let next = s.apply(crate::translate::next_language_patch(&s.translate)).unwrap();
    assert_eq!(next.translate.target, "Russian");
    assert_eq!(crate::translate::short_label(&next.translate), "RU · Chat");
    let back = next.apply(crate::translate::next_language_patch(&next.translate)).unwrap();
    assert_eq!(back.translate.target, "English (US)");
}

#[test]
fn translation_and_speech_models_follow_the_web_contract() {
    use serde_json::json;
    let s = Settings::default();
    let sol = s.apply(json!({"translate": {"model": "@preset/gpt-sol-latest"}})).unwrap();
    assert_eq!(sol.translate.model.as_deref(), Some("@preset/gpt-sol-latest"));
    assert!(sol.apply(json!({"translate": {"model": null}})).unwrap().translate.model.is_none());
    for id in ["a/b", "author/model.V2:free", "a/m~1"] {
        assert!(s.apply(json!({"translate":{"model":id}})).is_some());
    }
    for id in ["bad", "a/b/c", "@preset/other", "x/ ", "x/", "X/m", &format!("a/{}", "m".repeat(121))] {
        assert!(s.apply(json!({"translate":{"model":id}})).is_none());
        assert!(s.apply(json!({"translate":{"speech_model":id}})).is_none());
    }
    let voice = s.apply(json!({"translate":{"speech_model":"a/b","speech_voice":"V.1","speech_format":"wav"}})).unwrap();
    let next = voice.apply(json!({"translate":{"speech_model":"a/c"}})).unwrap();
    assert!(next.translate.speech_voice.is_none());
    assert_eq!(next.translate.speech_format, SpeechFormat::Mp3);
    for patch in [json!({"speech_voice":"bad!"}), json!({"speech_format":"pcm"}), json!({"default_voice":"other"})] {
        assert!(voice.apply(json!({"translate":patch})).is_none());
    }
    let mut legacy = serde_json::to_value(&s).unwrap();
    for key in ["speech_voice","speech_model","speech_format","default_voice"] {
        legacy["translate"].as_object_mut().unwrap().remove(key);
    }
    assert_eq!(serde_json::from_value::<Settings>(legacy).unwrap().translate, s.translate);
}
