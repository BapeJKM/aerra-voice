//! Translate mode: request body, language choice and labels. The HTTP call lives here too.
use crate::{
    engines::{transcription_client, wait_for_http},
    secrets,
    settings::{Formality, Provider, Translate, TranslateStyle},
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

/// Where a translation goes once the source language is known.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Target {
    /// Translate into the chosen target.
    Same(String),
    /// The text is already in the target language: translate it back into this favorite.
    Reverse(String),
    /// Already in the target and there is no other favorite.
    NoOther,
}

/// Two-letter codes, from translate.aerra.io `src/languages.ts` LANGUAGE_CODES.
const CODES: &[(&str, &str)] = &[
    ("Russian", "ru"), ("English (US)", "en"), ("English (UK)", "en"), ("Ukrainian", "uk"),
    ("Bulgarian", "bg"), ("Arabic", "ar"), ("Chinese (Simplified)", "zh"), ("Chinese (Traditional)", "zh"),
    ("Czech", "cs"), ("Danish", "da"), ("Dutch", "nl"), ("Estonian", "et"), ("Finnish", "fi"),
    ("French", "fr"), ("Georgian", "ka"), ("German", "de"), ("Greek", "el"), ("Hebrew", "he"),
    ("Hindi", "hi"), ("Hungarian", "hu"), ("Indonesian", "id"), ("Italian", "it"), ("Japanese", "ja"),
    ("Kazakh", "kk"), ("Korean", "ko"), ("Latvian", "lv"), ("Lithuanian", "lt"), ("Norwegian", "no"),
    ("Polish", "pl"), ("Portuguese", "pt"), ("Romanian", "ro"), ("Serbian", "sr"), ("Slovak", "sk"),
    ("Spanish", "es"), ("Swedish", "sv"), ("Turkish", "tr"), ("Vietnamese", "vi"), ("Albanian", "sq"),
    ("Armenian", "hy"), ("Azerbaijani", "az"), ("Belarusian", "be"), ("Bengali", "bn"), ("Bosnian", "bs"),
    ("Catalan", "ca"), ("Croatian", "hr"), ("Filipino", "tl"), ("Icelandic", "is"), ("Macedonian", "mk"),
    ("Malay", "ms"), ("Persian", "fa"), ("Slovenian", "sl"), ("Swahili", "sw"), ("Tamil", "ta"),
    ("Thai", "th"), ("Urdu", "ur"), ("Uzbek", "uz"),
];

fn style_name(style: TranslateStyle) -> &'static str {
    match style {
        TranslateStyle::Normal => "normal",
        TranslateStyle::Chat => "chat",
        TranslateStyle::Raw => "raw",
    }
}

/// A translation model translate.aerra.io offers (its `src/models.ts` MODELS).
pub struct Model {
    pub id: &'static str,
    /// False: the server refuses the Raw style for this model; Raw is sent as Chat.
    pub raw: bool,
}

pub const MODELS: &[Model] = &[
    Model { id: "@preset/gpt-sol-latest", raw: true },
    Model { id: "~openai/gpt-terra-latest", raw: true },
    Model { id: "@preset/gpt-luna", raw: false },
];

pub fn valid_model(id: &str) -> bool {
    MODELS.iter().any(|m| m.id == id) || crate::settings::translator_id(id)
}

pub fn supports_raw(t: &Translate) -> bool {
    !MODELS.iter().any(|m| Some(m.id) == t.model.as_deref() && !m.raw)
}

/// Keep the preferred tone for other models, but use the actual tone in history and labels.
pub fn effective_style(t: &Translate) -> TranslateStyle {
    if t.style == TranslateStyle::Raw && !supports_raw(t) {
        TranslateStyle::Chat
    } else {
        t.style
    }
}

/// The JSON body of POST /api/v1/translate. `spoken` marks dictated text.
pub fn request_body(text: &str, t: &Translate, target: &str, spoken: bool) -> Value {
    request_body_from(text, t, None, target, spoken)
}

/// Like `request_body`, with a known source language instead of auto-detect.
pub fn request_body_from(text: &str, t: &Translate, source: Option<&str>, target: &str, spoken: bool) -> Value {
    let style = effective_style(t);
    let mut body = json!({"text": text, "source": source.unwrap_or("auto"), "target": target, "style": style_name(style)});
    if let Some(id) = t.model.as_deref().filter(|id| valid_model(id)) {
        body["model"] = json!(id);
    }
    let formality = match t.formality {
        Formality::Formal => Some("formal"),
        Formality::Informal => Some("informal"),
        Formality::Auto => None,
    };
    // Raw is always informal on the server; it rejects nothing, but sending it would be noise.
    if let Some(f) = formality.filter(|_| style != TranslateStyle::Raw) {
        body["formality"] = json!(f);
    }
    if spoken {
        body["spoken"] = json!(true);
    }
    body
}

/// Alphabet of a layout language: the text must be mostly in it before the layout is trusted.
#[derive(Clone, Copy)]
enum Script {
    Cyrillic,
    Greek,
    Hebrew,
    Arabic,
    Georgian,
    Armenian,
    Thai,
    Japanese,
    Korean,
}

impl Script {
    fn contains(self, c: char) -> bool {
        let c = c as u32;
        match self {
            Script::Cyrillic => (0x400..=0x4FF).contains(&c),
            Script::Greek => (0x370..=0x3FF).contains(&c),
            Script::Hebrew => (0x590..=0x5FF).contains(&c),
            Script::Arabic => (0x600..=0x6FF).contains(&c),
            Script::Georgian => (0x10A0..=0x10FF).contains(&c),
            Script::Armenian => (0x530..=0x58F).contains(&c),
            Script::Thai => (0xE00..=0xE7F).contains(&c),
            Script::Japanese => (0x3040..=0x30FF).contains(&c) || (0x4E00..=0x9FFF).contains(&c),
            Script::Korean => (0xAC00..=0xD7AF).contains(&c),
        }
    }
}

/// The language the user types in, from the keyboard layout's LANGID, trusted only when the
/// layout has its own alphabet and the text is mostly written in it. Latin layouts (English,
/// German, Polish...) are often used for other languages, so those stay auto-detect.
/// Only names translate.aerra.io lists are returned.
pub fn layout_language(langid: u16, text: &str) -> Option<&'static str> {
    let (name, script) = match langid & 0x3FF {
        0x19 => ("Russian", Script::Cyrillic),
        0x22 => ("Ukrainian", Script::Cyrillic),
        0x02 => ("Bulgarian", Script::Cyrillic),
        0x23 => ("Belarusian", Script::Cyrillic),
        0x3F => ("Kazakh", Script::Cyrillic),
        0x08 => ("Greek", Script::Greek),
        0x0D => ("Hebrew", Script::Hebrew),
        0x01 => ("Arabic", Script::Arabic),
        0x29 => ("Persian", Script::Arabic),
        0x37 => ("Georgian", Script::Georgian),
        0x2B => ("Armenian", Script::Armenian),
        0x1E => ("Thai", Script::Thai),
        0x11 => ("Japanese", Script::Japanese),
        0x12 => ("Korean", Script::Korean),
        _ => return None,
    };
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    let own = letters.iter().filter(|c| script.contains(**c)).count();
    // At least 80% of the letters in the layout's alphabet: a mixed or foreign field stays auto.
    let mostly_own = !letters.is_empty() && own * 5 >= letters.len() * 4;
    // Letters this layout cannot type mean the text came from elsewhere (pasted, older text).
    let foreign = match name {
        "Russian" => "іїєґІЇЄҐ",
        "Ukrainian" => "ыэъёЫЭЪЁ",
        _ => "",
    };
    if text.chars().any(|c| foreign.contains(c)) {
        return None;
    }
    (mostly_own && CODES.iter().any(|(n, _)| *n == name)).then_some(name)
}

/// Target for text typed in `source` (known from the layout): the same language as the target
/// means "read it back", the first other favorite.
pub fn target_for_source(source: &str, t: &Translate) -> Target {
    reverse_target(Some(source), t)
}

/// "English" matches both English variants; other names match exactly.
fn same_language(a: &str, b: &str) -> bool {
    let base = |s: &str| s.split(" (").next().unwrap_or(s).to_owned();
    base(a) == base(b)
}

/// Already in the target language: read it in the first other favorite instead.
pub fn reverse_target(detected: Option<&str>, t: &Translate) -> Target {
    match detected {
        Some(d) if same_language(d, &t.target) => t
            .favorites
            .iter()
            .find(|f| !same_language(f, &t.target))
            .map_or(Target::NoOther, |f| Target::Reverse(f.clone())),
        _ => Target::Same(t.target.clone()),
    }
}

pub const TRANSLATE_API: &str = "https://translate.aerra.io/api/v1";
const TIMEOUT: Duration = Duration::from_secs(15);
const LANGUAGES_TTL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq)]
pub struct Translation {
    pub text: String,
    pub detected: Option<String>,
    pub model: Option<String>,
}

/// The API's answer, or a notify key the UI translates.
pub fn parse_response(status: u16, body: &str) -> Result<Translation, &'static str> {
    match status {
        401 => return Err("key_rejected"),
        402 => return Err("balance_empty"),
        429 => return Err("rate_limited"),
        200 => {}
        _ => return Err("network_error"),
    }
    let v: Value = serde_json::from_str(body).map_err(|_| "network_error")?;
    let text = v["translation"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("network_error")?;
    let field = |k: &str| v[k].as_str().map(str::to_owned);
    Ok(Translation { text: text.to_owned(), detected: field("detected"), model: field("model") })
}

fn key_or_err(key: Option<String>) -> Result<String, &'static str> {
    key.filter(|k| !k.trim().is_empty()).ok_or("key_missing")
}

fn active(cancelled: &AtomicBool) -> Result<(), &'static str> {
    if cancelled.load(Ordering::Acquire) {
        Err("cancelled")
    } else {
        Ok(())
    }
}

/// One translation with an explicit key. The text is never logged.
fn send(
    text: &str,
    t: &Translate,
    source: Option<&str>,
    target: &str,
    spoken: bool,
    key: &str,
    cancelled: &AtomicBool,
) -> Result<Translation, &'static str> {
    let request = transcription_client()?
        .post(format!("{TRANSLATE_API}/translate"))
        .bearer_auth(key)
        .timeout(TIMEOUT)
        .json(&request_body_from(text, t, source, target, spoken));
    let (status, body) = wait_for_http(
        async {
            let response = request.send().await.map_err(|_| "network_error")?;
            let status = response.status().as_u16();
            Ok((status, response.text().await.map_err(|_| "network_error")?))
        },
        || active(cancelled),
    )?;
    parse_response(status, &body)
}

/// Translate with the OpenRouter key from the credential store.
pub fn translate(
    text: &str,
    t: &Translate,
    target: &str,
    spoken: bool,
    cancelled: &AtomicBool,
) -> Result<Translation, &'static str> {
    translate_from(text, t, None, target, spoken, cancelled)
}

/// Translate from a known source language (None: auto-detect).
pub fn translate_from(
    text: &str,
    t: &Translate,
    source: Option<&str>,
    target: &str,
    spoken: bool,
    cancelled: &AtomicBool,
) -> Result<Translation, &'static str> {
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    send(text, t, source, target, spoken, &key, cancelled)
}

/// Speech can take longer than a translation: the server generates the whole clip first.
const SPEAK_TIMEOUT: Duration = Duration::from_secs(40);
/// translate.aerra.io refuses longer text (MAX_SPEAK_CHARS).
pub const MAX_SPEAK_CHARS: usize = 3000;

/// Status of POST /api/v1/speak as a notify key.
pub fn speak_status(status: u16) -> Result<(), &'static str> {
    match status {
        200 => Ok(()),
        401 => Err("key_rejected"),
        402 => Err("balance_empty"),
        413 => Err("speak_too_long"),
        429 => Err("rate_limited"),
        _ => Err("network_error"),
    }
}

fn speech_body(text: &str, language: Option<&str>, voice: Option<&str>, t: &Translate) -> Value {
    let mut body = json!({ "text": text });
    if let Some(language) = language.filter(|l| !l.is_empty()) {
        body["language"] = json!(language);
    }
    if let Some(model) = &t.speech_model {
        body["model"] = json!(model);
        body["format"] = json!(t.speech_format);
        if let Some(name) = &t.speech_voice {
            body["modelVoice"] = json!(name);
        }
    } else if let Some(saved) = t.default_voice {
        body["voice"] = json!(saved);
    } else if let Some(voice) = voice.filter(|v| matches!(*v, "female" | "male")) {
        body["voice"] = json!(voice);
    }
    body
}

/// Return MP3 or WAV from the translator's read-aloud endpoint.
pub fn speak(text: &str, language: Option<&str>, voice: Option<&str>, t: &Translate) -> Result<Vec<u8>, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("select_text_first");
    }
    if text.encode_utf16().count() > MAX_SPEAK_CHARS {
        return Err("speak_too_long");
    }
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    let body = speech_body(text, language, voice, t);
    let request = transcription_client()?
        .post(format!("{TRANSLATE_API}/speak"))
        .bearer_auth(key)
        .timeout(SPEAK_TIMEOUT)
        .json(&body);
    wait_for_http(
        async {
            let response = request.send().await.map_err(|_| "network_error")?;
            speak_status(response.status().as_u16())?;
            let bytes = response.bytes().await.map_err(|_| "network_error")?;
            if bytes.is_empty() {
                return Err("network_error");
            }
            Ok(bytes.to_vec())
        },
        || Ok(()),
    )
}

/// Language names from GET /api/v1/config, cached for 24 hours. No key needed.
pub fn languages() -> Result<Vec<String>, &'static str> {
    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    if let Some((at, list)) = CACHE.lock().map_err(|_| "network_error")?.as_ref() {
        if at.elapsed() < LANGUAGES_TTL {
            return Ok(list.clone());
        }
    }
    let request = transcription_client()?.get(format!("{TRANSLATE_API}/config")).timeout(TIMEOUT);
    let config: Value = wait_for_http(
        async {
            request
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|_| "network_error")?
                .json()
                .await
                .map_err(|_| "network_error")
        },
        || Ok(()),
    )?;
    let list: Vec<String> = config["languages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_str().map(str::to_owned))
        .collect();
    if list.is_empty() {
        return Err("network_error");
    }
    *CACHE.lock().map_err(|_| "network_error")? = Some((Instant::now(), list.clone()));
    Ok(list)
}

/// How one dictation runs. Translation is pasted once at the end: never streamed untranslated
/// chunks, and no AI cleanup first (the translation prompt already tidies spoken text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DictationPlan {
    pub live: bool,
    pub cleanup: bool,
    pub translate: bool,
}

pub fn dictation_plan(settings: &crate::settings::Settings, translate: bool) -> DictationPlan {
    DictationPlan {
        live: !translate && settings.output_mode == crate::settings::OutputMode::Type,
        cleanup: !translate && settings.ai_cleanup.enabled,
        translate,
    }
}

/// The favorite after the current target, wrapping around.
pub fn next_favorite(t: &Translate) -> String {
    let i = t.favorites.iter().position(|f| *f == t.target).map_or(0, |i| i + 1);
    t.favorites[i % t.favorites.len()].clone()
}

/// Settings patch that moves the target to the next favorite.
pub fn next_language_patch(t: &Translate) -> Value {
    json!({"translate": {"target": next_favorite(t)}})
}

/// Target and tone for the pill and tray, e.g. "EN · Chat".
pub fn short_label(t: &Translate) -> String {
    let code = CODES
        .iter()
        .find(|(name, _)| *name == t.target)
        .map_or_else(|| t.target.chars().take(2).collect::<String>(), |(_, c)| (*c).to_owned())
        .to_uppercase();
    let tone = match effective_style(t) {
        TranslateStyle::Normal => "Normal",
        TranslateStyle::Chat => "Chat",
        TranslateStyle::Raw => "Raw",
    };
    format!("{code} · {tone}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_language_needs_an_own_alphabet_and_matching_text() {
        assert_eq!(layout_language(0x0419, "Привет, как дела?"), Some("Russian"));
        assert_eq!(layout_language(0x0422, "Привіт, як справи?"), Some("Ukrainian"));
        assert_eq!(layout_language(0x0402, "Здравей"), Some("Bulgarian"));
        assert_eq!(layout_language(0x0419, "Hello there"), None, "English text on a Russian layout");
        assert_eq!(layout_language(0x0419, "Привет hello world again"), None, "mostly Latin");
        assert_eq!(layout_language(0x0407, "Guten Tag"), None, "Latin layouts stay auto-detect");
        assert_eq!(layout_language(0x0409, "Hello"), None);
        assert_eq!(layout_language(0x0419, "123"), None);
        assert_eq!(layout_language(0x0419, "Привіт, як справи?"), None, "Ukrainian text on a Russian layout");
        assert_eq!(layout_language(0x0422, "Это ещё"), None, "Russian text on a Ukrainian layout");
    }

    #[test]
    fn source_equal_to_target_reads_back_into_the_other_favorite() {
        let mut s = t();
        s.favorites = vec!["Russian".into(), "English (US)".into()];
        s.target = "Russian".into();
        assert_eq!(target_for_source("Russian", &s), Target::Reverse("English (US)".into()));
        assert_eq!(target_for_source("Ukrainian", &s), Target::Same("Russian".into()));
    }

    #[test]
    fn speech_request_uses_the_selected_voice_and_format() {
        let mut t = Translate::default();
        assert_eq!(speech_body("x", None, None, &t), json!({"text":"x"}));
        t.default_voice = Some(crate::settings::DefaultVoice::Male);
        assert_eq!(speech_body("x", None, None, &t)["voice"], "male");
        t.speech_model = Some("a/b".into());
        t.speech_voice = Some("V.1".into());
        t.speech_format = crate::settings::SpeechFormat::Wav;
        assert_eq!(speech_body("x", Some("Russian"), Some("female"), &t),
            json!({"text":"x","language":"Russian","model":"a/b","modelVoice":"V.1","format":"wav"}));
    }

    #[test]
    fn speak_status_maps_to_notify_keys() {
        assert_eq!(speak_status(200), Ok(()));
        assert_eq!(speak_status(401), Err("key_rejected"));
        assert_eq!(speak_status(402), Err("balance_empty"));
        assert_eq!(speak_status(413), Err("speak_too_long"));
        assert_eq!(speak_status(429), Err("rate_limited"));
        assert_eq!(speak_status(500), Err("network_error"));
    }

    #[test]
    fn speak_refuses_empty_and_long_text_before_any_request() {
        assert_eq!(speak("  ", None, None, &t()), Err("select_text_first"));
        assert_eq!(speak(&"a".repeat(MAX_SPEAK_CHARS + 1), None, None, &t()), Err("speak_too_long"));
    }
    use crate::settings::Settings;

    fn t() -> Translate {
        Settings::default().translate
    }

    #[test]
    fn body_carries_the_chosen_model_and_luna_never_gets_raw() {
        let mut tr = t();
        assert!(request_body("x", &tr, "Russian", false).get("model").is_none());
        tr.model = Some("@preset/gpt-sol-latest".into());
        tr.style = TranslateStyle::Raw;
        let b = request_body("x", &tr, "Russian", false);
        assert_eq!((b["model"].as_str(), b["style"].as_str()), (Some("@preset/gpt-sol-latest"), Some("raw")));
        tr.model = Some("@preset/gpt-luna".into());
        assert!(short_label(&tr).ends_with("Chat"));
        let b = request_body("x", &tr, "Russian", false);
        assert_eq!((b["model"].as_str(), b["style"].as_str()), (Some("@preset/gpt-luna"), Some("chat")));
        tr.model = Some("author/custom:free".into());
        let b = request_body("x", &tr, "Russian", true);
        assert_eq!(b["model"], "author/custom:free");
        assert_eq!(b["style"], "raw");
        assert_eq!(b["spoken"], true);
        tr.model = Some("invalid".into());
        assert!(request_body("x", &tr, "Russian", false).get("model").is_none());
    }

    #[test]
    fn body_source_is_auto() {
        let b = request_body("привет", &t(), "English (US)", false);
        assert_eq!(b["source"], "auto");
        assert_eq!(b["target"], "English (US)");
        assert_eq!(b["text"], "привет");
        assert_eq!(b["style"], "chat");
    }

    #[test]
    fn body_omits_formality_on_auto_and_raw() {
        let mut tr = t();
        assert!(request_body("x", &tr, "German", false).get("formality").is_none());
        tr.formality = Formality::Formal;
        assert_eq!(request_body("x", &tr, "German", false)["formality"], "formal");
        tr.style = TranslateStyle::Raw;
        assert!(request_body("x", &tr, "German", false).get("formality").is_none());
    }

    #[test]
    fn body_sets_spoken_only_for_dictation() {
        assert!(request_body("x", &t(), "German", false).get("spoken").is_none());
        assert_eq!(request_body("x", &t(), "German", true)["spoken"], true);
    }

    #[test]
    fn reverse_target_same_language_goes_to_first_other_favorite() {
        assert_eq!(reverse_target(Some("English"), &t()), Target::Reverse("Russian".into()));
        assert_eq!(reverse_target(Some("English (US)"), &t()), Target::Reverse("Russian".into()));
    }

    #[test]
    fn reverse_target_other_language_keeps_target() {
        assert_eq!(reverse_target(Some("Russian"), &t()), Target::Same("English (US)".into()));
        assert_eq!(reverse_target(None, &t()), Target::Same("English (US)".into()));
    }

    #[test]
    fn reverse_target_single_favorite() {
        let mut tr = t();
        tr.favorites = vec!["English (US)".into()];
        assert_eq!(reverse_target(Some("English"), &tr), Target::NoOther);
    }

    #[test]
    fn reverse_target_english_variant_targets() {
        let mut tr = t();
        tr.favorites = vec!["English (UK)".into(), "Russian".into()];
        tr.target = "English (UK)".into();
        assert_eq!(reverse_target(Some("English"), &tr), Target::Reverse("Russian".into()));
    }

    #[test]
    fn next_favorite_cycles() {
        let mut tr = t();
        tr.favorites = vec!["English (US)".into(), "Russian".into(), "German".into()];
        tr.target = "German".into();
        assert_eq!(next_favorite(&tr), "English (US)");
        tr.target = "English (US)".into();
        assert_eq!(next_favorite(&tr), "Russian");
    }

    #[test]
    fn parse_ok() {
        let t = parse_response(200, r#"{"translation":"Hi","detected":"Russian","model":"x"}"#).unwrap();
        assert_eq!(t.text, "Hi");
        assert_eq!(t.detected.as_deref(), Some("Russian"));
        assert_eq!(t.model.as_deref(), Some("x"));
    }

    #[test]
    fn parse_empty_translation_is_an_error() {
        assert_eq!(parse_response(200, r#"{"translation":"  "}"#).unwrap_err(), "network_error");
    }

    #[test]
    fn parse_maps_statuses() {
        assert_eq!(parse_response(401, r#"{"code":"key_rejected"}"#).unwrap_err(), "key_rejected");
        assert_eq!(parse_response(401, "").unwrap_err(), "key_rejected");
        assert_eq!(parse_response(402, "{}").unwrap_err(), "balance_empty");
        assert_eq!(parse_response(429, "{}").unwrap_err(), "rate_limited");
        assert_eq!(parse_response(500, "{}").unwrap_err(), "network_error");
        assert_eq!(parse_response(200, "not json").unwrap_err(), "network_error");
    }

    #[test]
    fn missing_key_never_sends() {
        assert_eq!(key_or_err(None).unwrap_err(), "key_missing");
        assert_eq!(key_or_err(Some("  ".into())).unwrap_err(), "key_missing");
        assert_eq!(key_or_err(Some("sk-or-1".into())).unwrap(), "sk-or-1");
    }

    #[test]
    #[ignore = "live: needs OPENROUTER_API_KEY and network"]
    fn live_translate_round_trip() {
        let key = std::env::var("OPENROUTER_API_KEY").unwrap();
        let out = send("Привет, как дела?", &t(), None, "English (US)", false, &key, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(!out.text.is_empty());
        assert!(!out.text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)), "{}", out.text);
    }

    #[test]
    fn dictation_plan_plain_keeps_today() {
        let mut s = Settings::default();
        s.output_mode = crate::settings::OutputMode::Type;
        s.ai_cleanup.enabled = true;
        assert_eq!(dictation_plan(&s, false), DictationPlan { live: true, cleanup: true, translate: false });
        s.output_mode = crate::settings::OutputMode::Paste;
        s.ai_cleanup.enabled = false;
        assert_eq!(dictation_plan(&s, false), DictationPlan { live: false, cleanup: false, translate: false });
    }

    #[test]
    fn dictation_plan_translate_disables_live_and_cleanup() {
        let mut s = Settings::default();
        s.output_mode = crate::settings::OutputMode::Type;
        s.ai_cleanup.enabled = true;
        assert_eq!(dictation_plan(&s, true), DictationPlan { live: false, cleanup: false, translate: true });
    }

    #[test]
    fn dictation_plan_translate_in_paste_mode() {
        let s = Settings::default();
        assert_eq!(dictation_plan(&s, true), DictationPlan { live: false, cleanup: false, translate: true });
    }

    #[test]
    fn short_label_uses_codes() {
        let mut tr = t();
        assert_eq!(short_label(&tr), "EN · Chat");
        tr.target = "Russian".into();
        tr.style = TranslateStyle::Raw;
        assert_eq!(short_label(&tr), "RU · Raw");
        tr.target = "German".into();
        tr.style = TranslateStyle::Normal;
        assert_eq!(short_label(&tr), "DE · Normal");
        tr.target = "Klingon".into();
        assert_eq!(short_label(&tr), "KL · Normal");
    }
}
