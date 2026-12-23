//! Translate mode: request body, language choice and labels. The HTTP call lives here too.
use crate::{
    engines::{transcription_client, wait_for_http},
    secrets,
    settings::{Formality, GlossaryEntry, Provider, Translate, TranslateStyle, GLOSSARY_PER_DIRECTION},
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
pub(crate) fn speech_language(code: &str) -> Option<&'static str> {
    CODES.iter().find(|(_, id)| *id == code).map(|(name, _)| *name)
}

fn language_code(name: &str) -> Option<&'static str> {
    CODES.iter().find(|(known, _)| *known == name).map(|(_, id)| *id)
}

pub(crate) const CODES: &[(&str, &str)] = &[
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
        // Only a custom model takes a reasoning pick; the pinned ones use the server's level.
        if !MODELS.iter().any(|m| m.id == id) {
            if let Some(level) = t.reasoning.get(id).filter(|l| *l != "default") {
                body["effort"] = json!(level);
            }
        }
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
    let glossary = glossary_for(text, if t.cloud_glossary && t.sharing.valid() { &t.glossary } else { &[] }, source, target);
    if !glossary.is_empty() {
        body["glossary"] = json!(glossary);
    }
    body
}

/// Scripts written without spaces: a term may sit anywhere inside a word there.
fn unsegmented(c: char) -> bool {
    matches!(u32::from(c),
        0x0E00..=0x0E7F           // Thai
        | 0x3005..=0x3007 | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9D // kana, Han marks
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x323AF) // Han
}

/// Combining marks continue the word they follow.
fn mark(c: char) -> bool {
    matches!(u32::from(c),
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A | 0x064B..=0x065F
        | 0x0900..=0x0903 | 0x093A..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963 | 0x0981..=0x0983
        | 0x09BC..=0x09D7 | 0x0B82..=0x0BD7 | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0xFE20..=0xFE2F)
}

/// A character that continues a word in a spaced script.
fn word(c: Option<&char>) -> bool {
    c.is_some_and(|&c| (c.is_alphanumeric() || c == '_' || mark(c)) && !unsegmented(c))
}

/// The term occurs in the text as a whole word (inside unsegmented scripts: anywhere).
pub(crate) fn term_in(text: &[char], term: &str) -> bool {
    let key: Vec<char> = term.to_lowercase().chars().collect();
    if key.is_empty() || key.len() > text.len() {
        return false;
    }
    (0..=text.len() - key.len()).any(|i| {
        text[i..i + key.len()] == key[..]
            && !(word(key.first()) && i > 0 && word(text.get(i - 1)))
            && !(word(key.last()) && word(text.get(i + key.len())))
    })
}

/// The glossary part of a request: matching entries of `target`, longest term first, at most the
/// server's limit. A known source sends pairs of that source, falling back to any-language entries;
/// auto-detect sends triples labelled with their source and the server picks by the detected language.
pub fn glossary_for(text: &str, entries: &[GlossaryEntry], source: Option<&str>, target: &str) -> Vec<Value> {
    let folded: Vec<char> = text.to_lowercase().chars().collect();
    let mut matches: Vec<&GlossaryEntry> = entries
        .iter()
        .filter(|e| e.target == target && term_in(&folded, &e.term))
        .collect();
    matches.sort_by_key(|e| std::cmp::Reverse(e.term.chars().count()));
    let Some(source) = source.filter(|s| *s != "auto") else {
        return matches
            .into_iter()
            .take(GLOSSARY_PER_DIRECTION)
            .map(|e| match &e.source {
                Some(from) => json!([e.term, e.preferred, from]),
                None => json!([e.term, e.preferred]),
            })
            .collect();
    };
    let exact: std::collections::HashSet<String> = matches
        .iter()
        .filter(|e| e.source.as_deref() == Some(source))
        .map(|e| e.term.to_lowercase())
        .collect();
    matches
        .into_iter()
        .filter(|e| match &e.source {
            // "English (UK)" entries also serve "English (US)" speech, unless that pair has its own.
            Some(from) => from == source
                || (language_code(from).is_some_and(|code| language_code(source) == Some(code))
                    && !exact.contains(&e.term.to_lowercase())),
            None => !exact.contains(&e.term.to_lowercase()),
        })
        .take(GLOSSARY_PER_DIRECTION)
        .map(|e| json!([e.term, e.preferred]))
        .collect()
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
    send_body(request_body_from(text, t, source, target, spoken), key, cancelled, || false)
}

#[cfg(any(test, all(windows, feature = "desktop")))]
fn caption_body(text: &str, t: &Translate, source: Option<&str>, target: &str, before: Option<&str>) -> Value {
    // "English to English" is no translation request: let the server detect the language then.
    let mut body = request_body_from(text, t, source.filter(|s| *s != target), target, true);
    if let Some(before) = before {
        body["context"] = json!({"before": {"source": before}});
    }
    body
}

#[cfg(all(windows, feature = "desktop"))]
pub(crate) fn caption(
    text: &str, t: &Translate, source: Option<&str>, target: &str, before: Option<&str>,
    cancelled: &AtomicBool, expired: impl Fn() -> bool,
) -> Result<Translation, &'static str> {
    active(cancelled)?;
    if expired() || text.encode_utf16().count() > crate::selection::MAX_CHARS {
        return Err("stale");
    }
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    send_body(caption_body(text, t, source, target, before), &key, cancelled, expired)
}

#[cfg(any(test, all(windows, feature = "desktop")))]
fn study_body(term: &str, before: &str, after: &str, t: &Translate, target: &str) -> Value {
    let mut body = request_body(term, t, target, false);
    if !before.trim().is_empty() {
        body["context"]["before"] = json!({"source": before});
    }
    if !after.trim().is_empty() {
        body["context"]["after"] = json!(after);
    }
    body
}

#[cfg(all(windows, feature = "desktop"))]
pub(crate) fn study(term: &str, before: &str, after: &str, t: &Translate, target: &str)
    -> Result<Translation, &'static str> {
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    send_body(study_body(term, before, after, t, target), &key, &AtomicBool::new(false), || false)
}

fn send_body(
    body: Value, key: &str, cancelled: &AtomicBool, expired: impl Fn() -> bool,
) -> Result<Translation, &'static str> {
    let request = transcription_client()?
        .post(format!("{TRANSLATE_API}/translate"))
        .bearer_auth(key)
        .timeout(TIMEOUT)
        .json(&body);
    let (status, body) = wait_for_http(
        async {
            let response = request.send().await.map_err(|_| "network_error")?;
            let status = response.status().as_u16();
            Ok((status, response.text().await.map_err(|_| "network_error")?))
        },
        || {
            active(cancelled)?;
            if expired() { Err("stale") } else { Ok(()) }
        },
    )?;
    parse_response(status, &body)
}

/// What a streamed answer brings before its end.
#[derive(Debug, PartialEq)]
pub enum Arrived<'a> {
    /// The language auto-detect found. Comes before any text.
    Detected(&'a str),
    Text(&'a str),
}
pub type Show<'a> = &'a mut dyn FnMut(Arrived) -> Result<(), &'static str>;

/// The answer line by line (NDJSON): `{model}`, `{detected}`, `{t}`..., then `{done}` or `{error}`.
struct Answer {
    held: Vec<u8>,
    done: bool,
    out: Translation,
}
impl Answer {
    fn new() -> Self {
        Self { held: Vec::new(), done: false, out: Translation { text: String::new(), detected: None, model: None } }
    }

    fn push(&mut self, bytes: &[u8], show: Show) -> Result<(), &'static str> {
        self.held.extend_from_slice(bytes);
        while let Some(end) = self.held.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.held.drain(..=end).collect();
            // A damaged line is skipped, the rest of the translation is kept.
            let Ok(event) = serde_json::from_slice::<Value>(&line) else { continue };
            if let Some(text) = event["t"].as_str() {
                self.out.text.push_str(text);
                show(Arrived::Text(text))?;
            } else if let Some(language) = event["detected"].as_str() {
                self.out.detected = Some(language.to_owned());
                show(Arrived::Detected(language))?;
            } else if let Some(model) = event["model"].as_str() {
                self.out.model = Some(model.to_owned());
            } else if let Some(error) = event["error"].as_str() {
                return Err(stream_error(error));
            } else if event.get("done").is_some() {
                self.done = true;
            }
        }
        Ok(())
    }

    /// An answer cut off before its end is an error, not a translation.
    fn finish(mut self) -> Result<Translation, &'static str> {
        self.out.text = self.out.text.trim().to_owned();
        if self.done && !self.out.text.is_empty() { Ok(self.out) } else { Err("network_error") }
    }
}

/// A stream answers 200 and names its failure in English (`src/translate.ts`, `src/keyProblems.ts`).
fn stream_error(message: &str) -> &'static str {
    if message.starts_with("OpenRouter rejected your key") {
        "key_rejected"
    } else if message.starts_with("OpenRouter balance is empty") {
        "balance_empty"
    } else if message.starts_with("The model is busy") {
        "rate_limited"
    } else {
        "network_error"
    }
}

/// How long a streamed answer may stay silent: a reasoning model thinks before its first word.
const SILENCE: Duration = Duration::from_secs(40);

/// Like `send_body`, but the text is shown as it is written.
fn send_streamed(mut body: Value, key: &str, cancelled: &AtomicBool, show: Show) -> Result<Translation, &'static str> {
    body["stream"] = json!(true);
    let request = transcription_client()?.post(format!("{TRANSLATE_API}/translate")).bearer_auth(key).json(&body);
    wait_for_http(
        async {
            let silent = |_| "network_error";
            let mut response = tokio::time::timeout(TIMEOUT, request.send()).await.map_err(silent)?.map_err(|_| "network_error")?;
            if response.status().as_u16() != 200 {
                return Err(parse_response(response.status().as_u16(), "").err().unwrap_or("network_error"));
            }
            let mut answer = Answer::new();
            while let Some(bytes) = tokio::time::timeout(SILENCE, response.chunk()).await.map_err(silent)?.map_err(|_| "network_error")? {
                answer.push(&bytes, &mut *show)?;
            }
            answer.finish()
        },
        || active(cancelled),
    )
}

/// The Translate window's translation of a text that goes in one request.
pub fn translate_shown(
    text: &str, t: &Translate, source: Option<&str>, target: &str, cancelled: &AtomicBool, show: Show,
) -> Result<Translation, &'static str> {
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    send_streamed(request_body_from(text, t, source, target, false), &key, cancelled, show)
}

/// The text of a part as it is written. A part in the target language is asked for again in another one,
/// so nothing of it is shown. The language comes before the text.
fn part_text<'a>(
    source: Option<&'a str>, t: &'a Translate, show: &'a mut dyn FnMut(&str),
) -> impl FnMut(Arrived) -> Result<(), &'static str> + 'a {
    let mut turned = false;
    move |arrived| {
        match arrived {
            Arrived::Detected(d) => turned = source.is_none() && !matches!(reverse_target(Some(d), t), Target::Same(_)),
            Arrived::Text(text) if !turned => show(text),
            Arrived::Text(_) => {}
        }
        Ok(())
    }
}

/// One part of a long text in the Translate window, with its neighbours as context. `t.target` is `target`.
/// `fresh` asks again even when the answer is known. `show` gets the text as it is written, a known answer comes at once.
pub fn translate_part(
    text: &str, t: &Translate, source: Option<&str>, target: &str, context: Option<Value>,
    cancelled: &AtomicBool, session: u64, fresh: bool, show: &mut dyn FnMut(&str),
) -> Result<Translation, &'static str> {
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    // The context changes with the parts around. The part is the same one without it.
    let known = request_body_from(text, t, source, target, false);
    if t.cache_parts && !fresh {
        if let Some(hit) = parts().get(session, &known) { return Ok(hit); }
    }
    let context = context.filter(Value::is_object);
    // The page cuts at spaces and line breaks. Chinese or a text without them can leave a part over the limit.
    // Then only the first piece is shown early: the space between the pieces is not in the answers.
    let mut first = true;
    let result = join_parts(text, |piece| {
        let mut body = request_body_from(piece, t, source, target, false);
        if let Some(context) = &context { body["context"] = context.clone(); }
        if std::mem::take(&mut first) { send_streamed(body, &key, cancelled, &mut part_text(source, t, show)) }
        else { send_streamed(body, &key, cancelled, &mut |_| Ok(())) }
    })?;
    if t.cache_parts { parts().insert(session, known, result.clone()); }
    Ok(result)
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

// Exact retries only. A late response cannot repopulate a closed or cleared session.
struct PartCache {
    session: u64,
    entries: Vec<(Value, Translation, Instant)>,
}
impl PartCache {
    const fn new() -> Self { Self { session: 0, entries: Vec::new() } }
    fn clear(&mut self) {
        self.entries.clear();
        self.session = self.session.wrapping_add(1);
    }
    fn prune(&mut self) {
        self.entries.retain(|(_, _, at)| at.elapsed() < Duration::from_secs(600));
    }
    fn get(&mut self, session: u64, body: &Value) -> Option<Translation> {
        if self.session != session { return None; }
        self.prune();
        self.entries.iter().find(|(k, _, _)| k == body).map(|(_, hit, _)| hit.clone())
    }
    fn insert(&mut self, session: u64, body: Value, result: Translation) {
        if self.session != session { return; }
        self.prune();
        self.entries.retain(|(k, _, _)| *k != body);
        // 50,000 characters are up to about 80 parts, and an edited text leaves its old ones here too.
        if self.entries.len() >= 500 { self.entries.remove(0); }
        self.entries.push((body, result, Instant::now()));
    }
}
static PARTS: Mutex<PartCache> = Mutex::new(PartCache::new());
fn parts() -> std::sync::MutexGuard<'static, PartCache> {
    PARTS.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn clear_parts() { parts().clear(); }
pub fn part_session() -> u64 { parts().session }
pub fn part_count() -> usize {
    let mut cache = parts();
    cache.prune();
    cache.entries.len()
}

#[test]
fn retry_storage_obeys_expiry_reset_and_session_boundaries() {
    let mut cache = PartCache::new();
    let body = json!({"text":"first"});
    let answer = Translation { text:"test".into(), detected:None, model:None };
    cache.insert(0, body.clone(), answer.clone());
    assert!(cache.get(0, &body).is_some());
    assert!(cache.get(0, &json!({"text":"second"})).is_none());
    cache.entries[0].2 -= Duration::from_secs(601);
    assert!(cache.get(0, &body).is_none());
    cache.insert(0, body.clone(), answer.clone());
    cache.clear();
    cache.insert(0, body.clone(), answer.clone());
    assert!(cache.entries.is_empty());
    cache.insert(1, body.clone(), answer);
    assert!(cache.get(0, &body).is_none());
    assert!(cache.get(1, &body).is_some());
}

fn split_part(text: &str) -> (&str, &str, &str) {
    let mut units = 0;
    let mut boundary = None;
    let mut sentence = None;
    for (i, c) in text.char_indices() {
        units += c.len_utf16();
        if units > crate::selection::MAX_CHARS {
            let end = sentence.or(boundary).unwrap_or(i);
            let tail = text[end..].trim_start();
            let part = text[..end].trim_end();
            return (part, &text[part.len()..text.len() - tail.len()], tail);
        }
        if units > crate::selection::MAX_CHARS / 2 && c.is_whitespace() {
            boundary = Some(i);
            if c == '\n' || text[..i].ends_with(['.', '?', '!', '。']) {
                sentence = Some(i);
            }
        }
    }
    (text, "", "")
}

fn join_parts(mut text: &str, mut run: impl FnMut(&str) -> Result<Translation, &'static str>)
    -> Result<Translation, &'static str> {
    let mut out = Translation { text: String::new(), detected: None, model: None };
    let mut mixed = false;
    text = text.trim();
    if text.is_empty() { return Err("select_text_first"); }
    while !text.is_empty() {
        let (part, space, rest) = split_part(text);
        let result = run(part)?;
        out.text.push_str(&result.text);
        out.text.push_str(space);
        if let (Some(a), Some(b)) = (&out.detected, &result.detected) {
            mixed |= !same_language(a, b);
        }
        out.detected = out.detected.or(result.detected);
        out.model = out.model.or(result.model);
        text = rest;
    }
    if mixed { out.detected = None; }
    Ok(out)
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
    translate_in_session(text, t, source, target, spoken, cancelled, None)
}

pub fn translate_in_session(
    text: &str, t: &Translate, source: Option<&str>, target: &str,
    spoken: bool, cancelled: &AtomicBool, session: Option<u64>,
) -> Result<Translation, &'static str> {
    let session = session.filter(|_| t.cache_parts);
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    if text.encode_utf16().take(crate::selection::MAX_CHARS + 1).count() <= crate::selection::MAX_CHARS {
        return send(text, t, source, target, spoken, &key, cancelled);
    }
    join_parts(text, |part| {
        active(cancelled)?;
        let Some(session) = session else {
            return send(part, t, source, target, spoken, &key, cancelled);
        };
        let body = request_body_from(part, t, source, target, spoken);
        if let Some(hit) = parts().get(session, &body) { return Ok(hit); }
        let result = send(part, t, source, target, spoken, &key, cancelled)?;
        parts().insert(session, body, result.clone());
        Ok(result)
    })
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

/// translate.aerra.io's dictionary limits (src/dictionary.ts): one line, 4 words, 60 characters.
const MAX_TERM_CHARS: usize = 60;
const MAX_TERM_WORDS: usize = 4;
/// translate.aerra.io's IPA limit (src/ipa.ts MAX_IPA_CHARS).
pub const MAX_IPA_CHARS: usize = 600;

/// The same check as the server, so a bad selection is refused before a paid request.
pub fn dictionary_term_ok(term: &str) -> bool {
    let t = term.trim();
    !t.is_empty()
        && t.encode_utf16().count() <= MAX_TERM_CHARS
        && !t.contains('\n')
        && t.split_whitespace().count() <= MAX_TERM_WORDS
}

pub fn ipa_variant_ok(variant: &str) -> bool {
    matches!(variant, "English (US)" | "English (UK)")
}

/// Shared mapping of key and quota answers; None for any other status.
fn key_status(status: u16) -> Option<&'static str> {
    match status {
        401 => Some("key_rejected"),
        402 => Some("balance_empty"),
        429 => Some("rate_limited"),
        _ => None,
    }
}

/// POST /api/v1/dictionary answers `{ entry }`; the entry is passed on as it is.
pub fn parse_dictionary(status: u16, body: &str) -> Result<Value, &'static str> {
    match status {
        200 => {}
        400 => return Err("dict_term_invalid"),
        502 => return Err("dict_unavailable"),
        s => return Err(key_status(s).unwrap_or("network_error")),
    }
    let v: Value = serde_json::from_str(body).map_err(|_| "network_error")?;
    let entry = v.get("entry").filter(|e| e["entries"].is_array()).ok_or("dict_unavailable")?;
    Ok(entry.clone())
}

/// POST /api/v1/ipa answers `{ ipa }`.
pub fn parse_ipa(status: u16, body: &str) -> Result<String, &'static str> {
    match status {
        200 => {}
        400 | 502 => return Err("ipa_unavailable"),
        s => return Err(key_status(s).unwrap_or("network_error")),
    }
    let v: Value = serde_json::from_str(body).map_err(|_| "network_error")?;
    v["ipa"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).ok_or("ipa_unavailable")
}

/// Dictionary entries take longer than a translation: the model writes a structured entry.
const DICTIONARY_TIMEOUT: Duration = Duration::from_secs(40);

/// One POST to the translator's API with the OpenRouter key; (status, body). Text is never logged.
fn post(path: &str, body: &Value, timeout: Duration) -> Result<(u16, String), &'static str> {
    let key = key_or_err(secrets::get(Provider::Openrouter)?)?;
    let request = transcription_client()?
        .post(format!("{TRANSLATE_API}/{path}"))
        .bearer_auth(key)
        .timeout(timeout)
        .json(body);
    wait_for_http(
        async {
            let response = request.send().await.map_err(|_| "network_error")?;
            let status = response.status().as_u16();
            Ok((status, response.text().await.map_err(|_| "network_error")?))
        },
        || Ok(()),
    )
}

/// Dictionary entry for a word or short phrase; source may be "auto".
pub fn dictionary(term: &str, source: &str, target: &str) -> Result<Value, &'static str> {
    if !dictionary_term_ok(term) {
        return Err("dict_term_invalid");
    }
    let body = json!({ "term": term.trim(), "source": source, "target": target });
    let (status, text) = post("dictionary", &body, DICTIONARY_TIMEOUT)?;
    parse_dictionary(status, &text)
}

/// IPA of English text in the given accent.
pub fn ipa(text: &str, variant: &str) -> Result<String, &'static str> {
    if text.trim().is_empty() || text.encode_utf16().count() > MAX_IPA_CHARS || !ipa_variant_ok(variant) {
        return Err("ipa_unavailable");
    }
    let (status, body) = post("ipa", &json!({ "text": text, "variant": variant }), TIMEOUT)?;
    parse_ipa(status, &body)
}

static ALTERNATIVES: AtomicBool = AtomicBool::new(false);

pub fn alternatives_available() -> bool {
    ALTERNATIVES.load(Ordering::Relaxed)
}

fn parse_options(status: u16, text: &str) -> Result<Vec<String>, &'static str> {
    if status != 200 { return Err(key_status(status).unwrap_or("network_error")); }
    let body: Value = serde_json::from_str(text).map_err(|_| "network_error")?;
    Ok(body["options"].as_array().ok_or("network_error")?.iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains(['\n', '\r']) && s.encode_utf16().count() <= 650)
        .take(5).map(str::to_owned).collect())
}

pub fn options(selection: &str, before: &str, after: &str, original: &str, target: &str) -> Result<Vec<String>, &'static str> {
    if !alternatives_available() || selection.trim().is_empty() || selection.contains(['\n', '\r'])
        || selection.encode_utf16().count() > 500 || before.encode_utf16().count() > 600
        || after.encode_utf16().count() > 600 || original.encode_utf16().count() > 1600 {
        return Err("network_error");
    }
    let body = json!({ "selection": selection, "before": before, "after": after, "original": original, "target": target });
    let (status, response) = post("alternatives", &body, TIMEOUT)?;
    parse_options(status, &response)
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
    ALTERNATIVES.store(config["alternatives"] == true, Ordering::Relaxed);
    *CACHE.lock().map_err(|_| "network_error")? = Some((Instant::now(), list.clone()));
    Ok(list)
}

/// Configure only the private snapshot for the voice-translation hotkey.
pub fn prepare_voice(s: &mut crate::settings::Settings) {
    if s.translate.local_model.is_some() {
        s.engine = crate::settings::Engine::Local;
        s.output_mode = crate::settings::OutputMode::Paste;
        s.translate_audio = false;
        s.ai_cleanup.enabled = false;
    } else if let Some(model) = &s.translate.offline_model {
        s.engine = crate::settings::Engine::Local;
        s.local_model = model.clone();
        s.device = s.translate.offline_device;
        s.language = "auto".into();
        s.ai_cleanup.enabled = false;
        s.output_mode = crate::settings::OutputMode::Paste;
        s.translate_audio = true;
    }
}

#[test]
fn translate_gemma_voice_keeps_recognition_separate() {
    let mut s = crate::settings::Settings::default();
    s.engine = crate::settings::Engine::Openrouter;
    s.local_model = "parakeet-ultra".into();
    s.translate.offline_model = Some("medium".into());
    s.translate.local_model = Some("translategemma-4b".into());
    s.ai_cleanup.enabled = true;
    prepare_voice(&mut s);
    assert_eq!(s.engine, crate::settings::Engine::Local);
    assert_eq!(s.local_model, "parakeet-ultra");
    assert!(!s.ai_cleanup.enabled && !s.translate_audio);
    assert_eq!(s.output_mode, crate::settings::OutputMode::Paste);
}

#[test]
fn offline_voice_is_explicit_and_never_uses_cloud_or_typing() {
    let mut s = crate::settings::Settings::default();
    s.engine = crate::settings::Engine::Openrouter;
    prepare_voice(&mut s);
    assert!(!s.translate_audio);
    s.device = crate::settings::Device::Cpu;
    s.translate.offline_model = Some("small".into());
    s.ai_cleanup.enabled = true;
    prepare_voice(&mut s);
    assert_eq!(s.engine, crate::settings::Engine::Local);
    assert_eq!(s.local_model, "small");
    assert_eq!(s.device, crate::settings::Device::Auto);
    assert!(s.translate_audio && !s.ai_cleanup.enabled);
    assert!(!dictation_plan(&s, true).live);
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
    if let Some(size) = t.local_model.as_deref().and_then(|id| id.strip_prefix("translategemma-")) {
        return format!("{code} · {}", size.to_uppercase());
    }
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
    fn glossary_accepts_the_same_language_from_another_region() {
        let entry = |source: &str, preferred: &str| GlossaryEntry {
            source: Some(source.into()), target: "Russian".into(), term: "lift".into(), preferred: preferred.into(),
        };
        let pick = |entries: &[GlossaryEntry]| glossary_for("Take the lift", entries, Some("English (US)"), "Russian");
        assert_eq!(pick(&[entry("English (UK)", "лифт")]), [json!(["lift", "лифт"])]);
        assert_eq!(pick(&[entry("English (UK)", "лифт"), entry("English (US)", "подвезти")]), [json!(["lift", "подвезти"])]);
        assert!(pick(&[entry("German", "лифт")]).is_empty());
    }

    #[test]
    #[cfg(all(windows, feature = "desktop"))]
    fn stopped_and_expired_caption_requests_never_read_a_key() {
        let t=Translate::default();
        for (stopped, code) in [(true,"cancelled"),(false,"stale")] {
            let result=caption("Hello",&t,None,"Russian",None,&AtomicBool::new(stopped),||true);
            assert_eq!(result.unwrap_err(),code);
        }
    }

    #[test]
    fn caption_context_is_separate_from_text_and_absent_by_default() {
        let t = Translate::default();
        let text = "It cost me two grand.";
        let prior = "I bought a new GPU yesterday.";
        let mut body = caption_body(text, &t, None, "Russian", Some(prior));
        assert_eq!(body["text"], text);
        assert_eq!(body.as_object_mut().unwrap().remove("context").unwrap(),
            json!({"before":{"source":prior}}));
        assert_eq!(body, caption_body(text, &t, None, "Russian", None));
        assert_eq!(caption_body(text, &t, Some("English (US)"), "Russian", None)["source"], "English (US)");
        assert_eq!(caption_body(text, &t, Some("Russian"), "Russian", None)["source"], "auto");
        assert_eq!(body, request_body(text, &t, "Russian", true));
        assert!(body.get("context").is_none());
    }

    #[test]
    fn alternatives_are_bounded_and_do_not_hide_provider_errors() {
        let options = parse_options(200, r#"{"options":["","a","b","a\nb","c","d","e","f"]}"#).unwrap();
        assert_eq!(options, ["a", "b", "c", "d", "e"]);
        assert_eq!(parse_options(429, ""), Err("rate_limited"));
        assert_eq!(parse_options(200, "{}"), Err("network_error"));
    }

    #[test]
    fn mixed_language_parts_do_not_reverse_the_whole_translation() {
        let text = format!("{}\n{}", "a".repeat(3000), "я".repeat(3000));
        let out = join_parts(&text, |s| Ok(Translation {
            text: s.into(), model: None,
            detected: Some(if s.is_ascii() { "English" } else { "Russian" }.into()),
        })).unwrap();
        assert_eq!(out.detected, None);
        assert_eq!(out.text, text);
    }

    #[test]
    fn a_streamed_answer_is_shown_as_it_comes_and_must_reach_its_end() {
        let lines = "{\"model\":\"Sol\"}\n{\"detected\":\"Russian\"}\n{\"t\":\"One 🙂.\\n\\n\"}\nnot json\n{\"t\":\"Two.\"}\n";
        let read = |tail: &str| {
            let (mut answer, mut seen) = (Answer::new(), Vec::new());
            // The network cuts anywhere, inside a character too.
            for byte in format!("{lines}{tail}").as_bytes().chunks(3) {
                answer.push(byte, &mut |a| { seen.push(match a { Arrived::Detected(d) => format!("[{d}]"), Arrived::Text(t) => t.into() }); Ok(()) })?;
            }
            answer.finish().map(|out| (seen, out))
        };
        let (seen, out) = read("{\"done\":true}\n").unwrap();
        assert_eq!(seen, ["[Russian]", "One 🙂.\n\n", "Two."]);
        assert_eq!((out.text.as_str(), out.detected.as_deref(), out.model.as_deref()), ("One 🙂.\n\nTwo.", Some("Russian"), Some("Sol")));
        assert_eq!(read("").unwrap_err(), "network_error");
        for (message, code) in [("OpenRouter balance is empty", "balance_empty"), ("The model is busy. Try again in a moment.", "rate_limited"),
            ("OpenRouter rejected your key. Check it in Settings.", "key_rejected"), ("Translation failed", "network_error")] {
            assert_eq!(read(&format!("{{\"error\":\"{message}\"}}\n")).unwrap_err(), code);
        }
        // The window may stop an answer: the text turned out to be in the target language already.
        assert_eq!(Answer::new().push(lines.as_bytes(), &mut |_| Err("reversed")), Err("reversed"));
    }

    #[test]
    fn a_part_is_shown_as_it_is_written_unless_its_language_turns_the_translation_around() {
        let t = Translate { target: "English (US)".into(), favorites: vec!["English (US)".into(), "Russian".into()], ..t() };
        let alone = Translate { favorites: vec!["English (US)".into()], ..t.clone() };
        for (source, t, detected, shown) in [
            (None, &t, "Russian", "One. Two."), (None, &t, "English", ""), (None, &alone, "English", ""),
            // A language chosen by hand is never turned around.
            (Some("English (UK)"), &t, "English", "One. Two."),
        ] {
            let mut seen = String::new();
            {
                let mut show = |text: &str| seen.push_str(text);
                let mut take = part_text(source, t, &mut show);
                for arrived in [Arrived::Detected(detected), Arrived::Text("One. "), Arrived::Text("Two.")] { take(arrived).unwrap(); }
            }
            assert_eq!(seen, shown, "{source:?} {detected}");
        }
    }

    #[test]
    fn study_preserves_both_sides_of_the_selected_occurrence() {
        let t = Translate::default();
        let body = study_body("bank", "A bank by the river ", " was flooded.", &t, "Russian");
        assert_eq!(body["text"], "bank");
        assert_eq!(body["context"], json!({"before":{"source":"A bank by the river "},"after":" was flooded."}));
        assert!(study_body("bank", "", "", &t, "Russian").get("context").is_none());
    }

    #[test]
    fn long_text_keeps_unicode_and_paragraphs_across_requests() {
        let text = format!("{}.\n\n{} {}", "x".repeat(3300), "🙂".repeat(5100), "word ".repeat(4100));
        let result = join_parts(&text, |s| {
            assert!(!s.is_empty() && s.encode_utf16().count() <= 5000);
            Ok(Translation { text: s.into(), detected: None, model: None })
        }).unwrap();
        assert_eq!(result.text, text.trim());
    }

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
    fn dictionary_terms_follow_the_server_limits() {
        assert!(dictionary_term_ok(" thorough "));
        assert!(dictionary_term_ok("take it for granted"));
        assert!(!dictionary_term_ok("one two three four five"));
        assert!(!dictionary_term_ok("two\nlines"));
        assert!(!dictionary_term_ok("   "));
        assert!(dictionary_term_ok(&"ё".repeat(60)));
        assert!(!dictionary_term_ok(&"ё".repeat(61)));
    }

    #[test]
    fn dictionary_answer_is_the_entry_or_a_notify_key() {
        let body = r#"{"entry":{"lang":"English","headword":"thorough","entries":[{"pos":"adj","senses":[{"translations":["тщательный"]}]}]}}"#;
        let entry = parse_dictionary(200, body).unwrap();
        assert_eq!(entry["headword"], "thorough");
        assert_eq!(parse_dictionary(200, r#"{"entry":{"entries":"x"}}"#), Err("dict_unavailable"));
        assert_eq!(parse_dictionary(400, "{}"), Err("dict_term_invalid"));
        assert_eq!(parse_dictionary(502, "{}"), Err("dict_unavailable"));
        assert_eq!(parse_dictionary(401, "{}"), Err("key_rejected"));
        assert_eq!(parse_dictionary(402, "{}"), Err("balance_empty"));
        assert_eq!(parse_dictionary(429, "{}"), Err("rate_limited"));
        assert_eq!(parse_dictionary(500, "{}"), Err("network_error"));
    }

    #[test]
    fn ipa_answer_is_trimmed_text_or_unavailable() {
        assert_eq!(parse_ipa(200, r#"{"ipa":" ˈhɛloʊ "}"#), Ok("ˈhɛloʊ".to_owned()));
        assert_eq!(parse_ipa(200, r#"{"ipa":""}"#), Err("ipa_unavailable"));
        assert_eq!(parse_ipa(400, "{}"), Err("ipa_unavailable"));
        assert_eq!(parse_ipa(502, "{}"), Err("ipa_unavailable"));
        assert_eq!(parse_ipa(402, "{}"), Err("balance_empty"));
        assert!(ipa_variant_ok("English (UK)") && !ipa_variant_ok("German"));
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
    fn body_sends_the_reasoning_mode_picked_for_a_custom_model_only() {
        let mut tr = t();
        tr.reasoning.insert("google/gemini-x".into(), "high".into());
        tr.reasoning.insert("@preset/gpt-luna".into(), "high".into());
        tr.model = Some("google/gemini-x".into());
        assert_eq!(request_body("x", &tr, "Russian", false)["effort"], "high");
        tr.model = Some("acme/other".into());
        assert!(request_body("x", &tr, "Russian", false).get("effort").is_none());
        tr.reasoning.insert("acme/other".into(), "default".into());
        assert!(request_body("x", &tr, "Russian", false).get("effort").is_none());
        tr.model = Some("@preset/gpt-luna".into());
        assert!(request_body("x", &tr, "Russian", false).get("effort").is_none());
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

    fn entry(source: Option<&str>, target: &str, term: &str, preferred: &str) -> GlossaryEntry {
        GlossaryEntry {
            source: source.map(Into::into),
            target: target.into(),
            term: term.into(),
            preferred: preferred.into(),
        }
    }

    fn gift() -> Vec<GlossaryEntry> {
        vec![
            entry(Some("German"), "Russian", "Gift", "токсин"),
            entry(Some("English (US)"), "Russian", "Gift", "сувенир"),
            entry(None, "Russian", "Gift", "резерв"),
        ]
    }

    #[test]
    fn glossary_known_source_takes_its_pair_before_the_fallback() {
        let g = gift();
        for (source, preferred) in [("German", "токсин"), ("English (US)", "сувенир"), ("French", "резерв")] {
            assert_eq!(glossary_for("a gift", &g, Some(source), "Russian"), vec![json!(["Gift", preferred])]);
        }
        // Never reversed: Russian into German has no entries.
        assert!(glossary_for("Gift", &g, Some("Russian"), "German").is_empty());
        // No fallback and no matching source: nothing.
        assert!(glossary_for("Gift", &g[..2], Some("French"), "Russian").is_empty());
    }

    #[test]
    fn glossary_auto_detect_sends_labelled_triples() {
        let mut g = gift();
        g.push(entry(Some("English (US)"), "Russian", "other", "другое"));
        assert_eq!(
            glossary_for("Gift", &g, None, "Russian"),
            vec![json!(["Gift", "токсин", "German"]), json!(["Gift", "сувенир", "English (US)"]), json!(["Gift", "резерв"])]
        );
    }

    #[test]
    fn glossary_matches_whole_words_and_inside_unsegmented_scripts() {
        let g = vec![
            entry(None, "Russian", "work space", "рабочая область"),
            entry(None, "Russian", "work", "работа"),
            entry(None, "Russian", "東京", "Токио"),
            entry(None, "Russian", "C++", "Си плюс плюс"),
        ];
        let terms = |text: &str| -> Vec<String> {
            glossary_for(text, &g, Some("English (US)"), "Russian").iter().map(|v| v[0].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(terms("My WORK space, work."), ["work space", "work"]);
        assert!(terms("homework and workers").is_empty());
        assert_eq!(terms("私は東京に行く"), ["東京"]);
        assert_eq!(terms("I write C++code"), ["C++"]);
        assert!(terms("Ok").is_empty());
    }

    #[test]
    fn glossary_request_is_capped_and_omitted_when_nothing_matches() {
        let mut s = t();
        s.glossary = (0..150).map(|i| entry(None, "Russian", &format!("t{i}"), "x")).collect();
        let text: Vec<String> = (0..150).map(|i| format!("t{i}")).collect();
        assert!(request_body(&text.join(" "), &s, "Russian", false).get("glossary").is_none());
        s.cloud_glossary = true;
        let body = request_body(&text.join(" "), &s, "Russian", false);
        assert_eq!(body["glossary"].as_array().unwrap().len(), GLOSSARY_PER_DIRECTION);
        assert!(request_body("nothing here", &s, "Russian", false).get("glossary").is_none());
        assert!(request_body("t1", &s, "German", false).get("glossary").is_none());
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

    /// Set AERRA_PARTS to a JSON file with the parts of a text (`splitChunks`). Costs a few requests with the stored key.
    #[test]
    #[ignore]
    fn live_parts_come_before_the_whole_text() {
        let texts: Vec<String> = serde_json::from_slice(&std::fs::read(std::env::var("AERRA_PARTS").unwrap()).unwrap()).unwrap();
        let (t, never, next) = (Translate { cache_parts: false, ..t() }, AtomicBool::new(false), std::sync::atomic::AtomicUsize::new(0));
        let began = Instant::now();
        let mut times: Vec<(usize, u128, usize)> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4).map(|_| scope.spawn(|| {
                let mut mine = Vec::new();
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(text) = texts.get(i) else { return mine };
                    let context = (i > 0).then(|| json!({"before": {"source": texts[i - 1]}}));
                    let out = translate_part(text, &t, None, "Russian", context, &never, 0, false, &mut |_| {}).unwrap();
                    mine.push((i, began.elapsed().as_millis(), out.text.chars().count()));
                }
            })).collect();
            workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
        });
        times.sort();
        println!("part, ms, characters: {times:?}; all {} ms", began.elapsed().as_millis());
        let (began, mut first) = (Instant::now(), 0);
        let whole = translate_shown(&texts.join("\n\n"), &t, None, "Russian", &never, &mut |a| {
            if matches!(a, Arrived::Text(_)) && first == 0 { first = began.elapsed().as_millis(); }
            Ok(())
        }).unwrap();
        println!("one request: first words {first} ms, all {} ms, {} characters", began.elapsed().as_millis(), whole.text.chars().count());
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
