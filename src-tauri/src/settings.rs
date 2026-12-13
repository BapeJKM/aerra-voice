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
    #[serde(default = "default_lock_key")]
    pub lock_key: String,
}

fn default_lock_key() -> String {
    "up".into()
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
                keys: vec![if cfg!(target_os = "macos") {
                    "alt_r"
                } else {
                    "ctrl_r"
                }
                .into()],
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
            dictionary: ["Aerra", "Tauri", "New York", "OpenRouter"]
                .map(str::to_owned)
                .into(),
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
                let raw = serde_json::from_slice::<Value>(&data).ok();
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
                            if let Some(next) = settings.apply(serde_json::json!({(name):value})) {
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
        if let Some(next) = settings.apply(Value::Object(Map::from_iter([(field, value)]))) {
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
