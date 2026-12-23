//! Shared local translation for desktop inputs. Never consult a network service here.
use super::{
    core::{lock, Core},
    editor::Editor,
};
use crate::{
    models::ModelStore,
    settings::Translate,
    translate::{self, Translation, CODES},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

type Result<T> = std::result::Result<T, &'static str>;
const UNKNOWN: &str = "local_language_unknown";

fn language(name: &str) -> Result<(&'static str, &'static str)> {
    CODES
        .iter()
        .copied()
        .find(|&(n, c)| n == name || c == name || (name == "English" && c == "en"))
        .ok_or(UNKNOWN)
}

fn detect(text: &str, favorites: &[String]) -> Result<&'static str> {
    let found = whatlang::detect(text);
    let name = found.as_ref().map(|i| match i.lang().eng_name() {
        "Mandarin" => "Chinese (Simplified)",
        "Norwegian Bokmål" => "Norwegian",
        name => name,
    });
    if !found.as_ref().is_some_and(|i| i.is_reliable()) {
        // Short phrases often lack enough trigrams. Use the user's language pair as a prior.
        let letters: String = text.chars().filter(|c| c.is_alphabetic()).collect();
        if letters.is_empty() {
            return Err(UNKNOWN);
        }
        if letters.contains(['ї', 'Ї', 'є', 'Є', 'ґ', 'Ґ', 'і', 'І'])
            && !letters.contains(['ў', 'Ў'])
        {
            return Ok("Ukrainian");
        }
        let possible = name.and_then(|n| language(n).ok()).map(|p| p.0);
        if let Some(n) = possible.filter(|n| favorites.iter().any(|f| f == n)) {
            return Ok(n);
        }
        if letters.is_ascii()
            && letters.len() <= 24
            && favorites.iter().any(|s| s.starts_with("English"))
        {
            return Ok("English (US)");
        }
        if letters
            .chars()
            .all(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
            && letters.len() <= 24
            && favorites.iter().any(|s| s == "Russian")
            && !matches!(name, Some("Bulgarian" | "Ukrainian" | "Belarusian"))
        {
            return Ok("Russian");
        }
    }
    language(name.ok_or(UNKNOWN)?).map(|p| p.0)
}

fn prompt(text: &str, source: (&str, &str), target: (&str, &str), context: Option<&str>) -> String {
    let label = |(n, c): (&str, &str)| match c {
        "en" => "English".to_owned(),
        "zh" => "Chinese".to_owned(),
        _ => n.to_owned(),
    };
    let (a, b) = (label(source), label(target));
    fn code<'a>((name, id): (&str, &'a str)) -> &'a str {
        match name {
            "Chinese (Traditional)" => "zh-Hant",
            "Chinese (Simplified)" => "zh-Hans",
            _ => id,
        }
    }
    let (s, t) = (code(source), code(target));
    let hint = context
        .map(|sentence| {
            format!("Sentence for context only (do not translate this sentence): {sentence}\n")
        })
        .unwrap_or_default();
    format!("<start_of_turn>user\nYou are a professional {a} ({s}) to {b} ({t}) translator. Your goal is to accurately convey the meaning and nuances of the original {a} text while adhering to {b} grammar, vocabulary, and cultural sensitivities.\n{hint}Produce only the {b} translation, without any additional explanations or commentary. Please translate the following {a} text into {b}:\n\n\n{text}<end_of_turn>\n<start_of_turn>model\n")
}

fn local_error(code: &'static str) -> &'static str {
    match code {
        "cancelled" | "stale" | "checksum_mismatch" => code,
        "model_missing" | "unknown_model" => "offline_model_missing",
        _ => "local_translation_failed",
    }
}

pub(super) fn prepare(
    editor: &mut Editor,
    store: &ModelStore,
    t: &Translate,
    cancel: &AtomicBool,
) -> Result<()> {
    let id = t
        .local_model
        .as_deref()
        .filter(|id| crate::models::translator(id))
        .ok_or("offline_model_missing")?;
    editor
        .prepare_device(store, id, t.offline_device, cancel, |_| {})
        .map_err(local_error)
}

// Lock the shared runtime per request, not per text, so a long selection
// cannot hold live captions or lookups behind it for its whole length.
fn run(
    context: Option<&str>,
    editor: &Mutex<Editor>,
    store: &ModelStore,
    t: &Translate,
    text: &str,
    source: Option<&str>,
    target: &str,
    cancel: &AtomicBool,
    expired: impl Fn() -> bool,
) -> Result<Translation> {
    run_shown(context, editor, store, t, text, source, target, cancel, expired, &mut |_| {})
}

/// `show` gets every finished piece with the space or line break after it.
fn run_shown(
    context: Option<&str>,
    editor: &Mutex<Editor>,
    store: &ModelStore,
    t: &Translate,
    text: &str,
    source: Option<&str>,
    target: &str,
    cancel: &AtomicBool,
    expired: impl Fn() -> bool,
    show: &mut dyn FnMut(&str),
) -> Result<Translation> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("cancelled")
        } else if expired() {
            Err("stale")
        } else {
            Ok(())
        }
    };
    check()?;
    if text.trim().is_empty() {
        return Err("empty");
    }
    let src = language(match source.filter(|s| !s.is_empty() && *s != "auto") {
        Some(name) => name,
        None => detect(context.unwrap_or(text), &t.favorites)?,
    })?;
    let dst = language(target)?;
    let mut result = Translation {
        text: String::new(),
        detected: Some(src.0.into()),
        model: t.local_model.clone(),
    };
    if src.1 == dst.1 && (src.1 != "zh" || src.0 == dst.0) {
        let id = t.local_model.as_deref().ok_or("offline_model_missing")?;
        if !lock(editor).loaded(id, t.offline_device) && !store.is_installed(id) {
            return Err("offline_model_missing");
        }
        check()?;
        result.text = text.into();
        return Ok(result);
    }
    // Bound input even for byte-fallback tokens. Keep paragraph boundaries. A later failure
    // or a cancel is an error: only `show` has seen the pieces before it.
    let mut shown = 0;
    for line in text.split_inclusive('\n') {
        let mut rest = line.trim();
        while !rest.is_empty() {
            check()?;
            let end = if rest.len() <= 1200 {
                rest.len()
            } else {
                let p = &rest[..rest.floor_char_boundary(1200)];
                p.rfind(['.', '!', '?'])
                    .filter(|n| *n > 600)
                    .map(|n| n + 1)
                    .or_else(|| p.rfind(char::is_whitespace))
                    .unwrap_or(p.len())
            };
            let part = rest[..end].trim();
            if part.contains("<start_of_turn>")
                || part.contains("<end_of_turn>")
                || part.contains("<start_of_image>")
            {
                return Err("local_translation_failed");
            }
            let answer = {
                let mut editor = lock(editor);
                prepare(&mut editor, store, t, cancel)?;
                editor
                    .complete(&prompt(part, src, dst, context), check)
                    .map_err(local_error)?
            };
            result.text.push_str(answer.trim());
            rest = rest[end..].trim_start();
            if !rest.is_empty() {
                result.text.push(' ');
            }
            show(&result.text[shown..]);
            shown = result.text.len();
        }
        if line.ends_with('\n') {
            result.text.push('\n');
            show("\n");
            shown = result.text.len();
        }
    }
    check()?;
    Ok(result)
}

fn study_context(before: &str, term: &str, after: &str) -> Option<String> {
    if term.len() > 200 || (before.trim().is_empty() && after.trim().is_empty()) {
        return None;
    }
    let left = &before[before.ceil_char_boundary(before.len().saturating_sub(200))..];
    let right = &after[..after.floor_char_boundary(after.len().min(200))];
    Some(format!("{left} {term} {right}").replace(['<', '>', '\n', '\r'], " "))
}

impl Core {
    pub(super) fn local_study(
        &self,
        t: &Translate,
        term: &str,
        before: &str,
        after: &str,
        target: &str,
    ) -> Result<Translation> {
        let context = study_context(before, term, after);
        run(
            context.as_deref(),
            &self.translator,
            &self.models,
            t,
            term,
            None,
            target,
            &AtomicBool::new(false),
            || false,
        )
    }

    pub(super) fn local_translation(
        &self,
        text: &str,
        t: &Translate,
        source: Option<&str>,
        target: &str,
        cancel: &AtomicBool,
        expired: impl Fn() -> bool,
    ) -> Result<Translation> {
        run(
            None,
            &self.translator,
            &self.models,
            t,
            text,
            source,
            target,
            cancel,
            expired,
        )
    }

    /// The Translate window's translation: the text is shown while it is being written.
    pub(super) fn translate_shown(
        &self,
        text: &str,
        t: &Translate,
        source: Option<&str>,
        target: &str,
        cancel: &AtomicBool,
        session: u64,
        show: translate::Show,
    ) -> Result<Translation> {
        if t.local_model.is_some() {
            let mut piece = |s: &str| {
                let _ = show(translate::Arrived::Text(s));
            };
            run_shown(None, &self.translator, &self.models, t, text, source, target, cancel, || false, &mut piece)
        } else if text.encode_utf16().count() > crate::selection::MAX_CHARS {
            translate::translate_in_session(text, t, source, target, false, cancel, Some(session))
        } else {
            translate::translate_shown(text, t, source, target, cancel, show)
        }
    }

    pub(super) fn translate_input(
        &self,
        text: &str,
        t: &Translate,
        source: Option<&str>,
        target: &str,
        spoken: bool,
        cancel: &AtomicBool,
        session: Option<u64>,
    ) -> Result<Translation> {
        if t.local_model.is_some() {
            self.local_translation(text, t, source, target, cancel, || false)
        } else {
            translate::translate_in_session(text, t, source, target, spoken, cancel, session)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_languages_and_template() {
        let f = vec!["Russian".into(), "English (US)".into()];
        for (text, code) in [
            ("Keep the blue door closed.", "en"),
            ("Не отправляй отчёт до пятницы.", "ru"),
            ("Перенеси зустріч на четвер о десятій.", "uk"),
            ("Не изпращайте доклада преди петък.", "bg"),
        ] {
            assert_eq!(language(detect(text, &f).unwrap()).unwrap().1, code);
        }
        assert_eq!(detect("123", &f), Err(UNKNOWN));
        assert!(prompt(
            "door",
            language("en").unwrap(),
            language("ru").unwrap(),
            None
        )
        .contains("English (en) to Russian (ru)"));
        assert!(language("unknown").is_err());
        let context = study_context(&"а".repeat(150), "bank", &"€".repeat(100)).unwrap();
        assert!(context.contains(" bank ") && context.len() <= 406);
        assert!(study_context("", "bank", "").is_none());
    }

    #[test]
    fn local_failures_are_terminal() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_owned());
        for size in [4, 12, 27] {
            let mut t = crate::settings::Settings::default().translate;
            t.local_model = Some(format!("translategemma-{size}b"));
            let execute = |cancel, expired| {
                run(
                    None,
                    &Mutex::default(),
                    &store,
                    &t,
                    "test",
                    Some("en"),
                    "ru",
                    &AtomicBool::new(cancel),
                    || expired,
                )
            };
            assert_eq!(execute(true, false), Err("cancelled"));
            assert_eq!(execute(false, true), Err("stale"));
            assert_eq!(execute(false, false), Err("offline_model_missing"));
        }
    }

    #[test]
    #[ignore = "Requires installed TranslateGemma and AERRA_TEST_EDITOR"]
    fn installed_translator() {
        let store = ModelStore::new(
            std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap())
                .join("AerraVoice/models"),
        );
        let editor = Mutex::default();
        let mut t = crate::settings::Settings::default().translate;
        t.local_model = Some("translategemma-4b".into());
        for (text, dst, code, needle) in [
            (
                "Please do not send the report until Friday.",
                "Russian",
                "en",
                "пятниц",
            ),
            (
                "Перенеси встречу на четверг.",
                "English (US)",
                "ru",
                "thursday",
            ),
            (
                "Move the meeting to Thursday.\nCheck port 3000.",
                "Ukrainian",
                "en",
                "3000",
            ),
        ] {
            let answer = run(
                None,
                &editor,
                &store,
                &t,
                text,
                None,
                dst,
                &AtomicBool::new(false),
                || false,
            )
            .unwrap();
            assert_eq!(
                language(answer.detected.as_deref().unwrap()).unwrap().1,
                code
            );
            assert!(answer.text.to_lowercase().contains(needle));
            assert_eq!(answer.text.lines().count(), text.lines().count());
        }
        for (context, expected) in [
            ("I walked along the bank of the river.", "берег"),
            ("She keeps her savings at the bank.", "банк"),
        ] {
            let reply = run(
                Some(context),
                &editor,
                &store,
                &t,
                "bank",
                None,
                "Russian",
                &AtomicBool::new(false),
                || false,
            )
            .unwrap();
            assert!(reply.text.to_lowercase().contains(expected));
        }
    }
}
