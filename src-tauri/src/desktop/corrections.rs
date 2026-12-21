//! Explicit, local confirmations. No field reads, editor prompts or inferred approval.
use super::{context, profile::Profile};
use crate::{
    history::Item,
    settings::{write_json, Settings},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "correction_invalid";
const UNAVAILABLE: &str = "correction_unavailable";
const CONFLICT: &str = "correction_conflict";
const IO: &str = "correction_io";
const LIMIT: usize = 200;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Get,
    Enable { enabled: bool },
    Remember { id: String, text: String },
    Edit { id: String, to: String },
    Undo { id: String },
    Forget { id: String },
    Clear,
}

#[derive(Clone, Serialize, Deserialize)]
struct Rule {
    id: String,
    scope: [String; 2],
    from: String,
    to: String,
    cue: String,
    before: bool,
    confirmations: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct State {
    enabled: bool,
    rules: Vec<Rule>,
}

// On by default for a new installation (since 2026-12-20). A saved
// corrections.json keeps whatever the user chose.
impl Default for State {
    fn default() -> Self {
        Self { enabled: true, rules: Vec::new() }
    }
}

pub(super) struct Store {
    path: PathBuf,
    state: Option<State>,
    version: u64,
}

#[derive(Clone)]
pub(super) struct Ticket {
    app: String,
    version: u64,
}

fn eligible(s: &Settings) -> bool {
    s.use_dictionary
        && s.save_history
        && s.translate.sharing.valid()
        && !s.translate_audio
        && !s.caption_session
        && (s.basic_cleanup_active() || s.ai_cleanup.enabled && s.ai_cleanup.prompt.is_none())
}

fn scope(app: &str, text: &str, s: &Settings) -> Option<[String; 2]> {
    if !eligible(s)
        || !context::plain(text, s)
        || !plain(text)
        || s.translate
            .layout_exclusions
            .iter()
            .any(|e| e.eq_ignore_ascii_case(app))
    {
        return None;
    }
    let lang = if s.language == "auto" {
        let lower = text.to_lowercase();
        if lower.contains(['і', 'ї', 'є', 'ґ']) {
            "auto-uk"
        } else if lower.contains(['ы', 'э', 'ё', 'ъ']) {
            "auto-ru"
        } else if lower.contains(|c| ('а'..='я').contains(&c)) {
            "auto-cyr"
        } else if text.is_ascii() {
            "auto-lat"
        } else {
            return None;
        }
    } else {
        &s.language
    };
    Some([app.to_owned(), lang.to_owned()])
}

fn plain(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && text
            .chars()
            .all(|c| c.is_alphabetic() || " .,!?".contains(c))
        && !text.split_whitespace().any(|token| {
            token
                .trim_end_matches(['.', ',', '!', '?'])
                .contains(['.', ',', '!', '?'])
        })
}

fn valid_word(word: &str) -> bool {
    (4..=32).contains(&word.chars().count())
        && (word.bytes().all(|b| b.is_ascii_alphabetic())
            || word.chars().all(|c| {
                matches!(
                    c,
                    'А'..='я' | 'і' | 'І' | 'ґ' | 'Ґ' | 'є' | 'Є' | 'ё' | 'Ё' | 'ї' | 'Ї'
                )
            }))
}

// Compare spellings, not arbitrary substitutions. A single vowel difference in
// a transliteration is allowed only for a capitalized Latin name.
fn spelling(from: &str, to: &str) -> bool {
    if !valid_word(from)
        || !valid_word(to)
        || from.to_lowercase() == to.to_lowercase()
        || from.chars().any(char::is_uppercase)
        || to.chars().all(char::is_uppercase)
    {
        return false;
    }
    let (Some(a), Some(b)) = (context::sounds(from), context::sounds(to)) else {
        return false;
    };
    if a.len() < 3 || b.len() < 3 {
        return false;
    }
    if a == b {
        return true;
    }
    if !from.is_ascii() && to.is_ascii() && to.as_bytes()[0].is_ascii_uppercase() {
        let vowels = b"aeiouy";
        return a.len() == b.len()
            && a.bytes().zip(b.bytes()).filter(|(x, y)| x != y).count() == 1
            && a.bytes()
                .zip(b.bytes())
                .all(|(x, y)| x == y || vowels.contains(&x) && vowels.contains(&y));
    }
    // A transposition within a word is a plausible typo.
    if from.is_ascii() != to.is_ascii() || a.len() != b.len() || a.len() < 5 {
        return false;
    }
    let mut bytes = a.into_bytes();
    if let Some(i) = bytes.iter().zip(b.as_bytes()).position(|(x, y)| x != y) {
        if i + 1 < bytes.len() {
            bytes.swap(i, i + 1);
        }
    }
    bytes == b.as_bytes()
}

fn words(text: &str) -> Vec<regex::Match<'_>> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\p{L}+").unwrap());
    RE.find_iter(text).collect()
}

fn neighbour(text: &str, tokens: &[regex::Match<'_>], i: usize, before: bool) -> Option<String> {
    let (left, right) = if before {
        (i.checked_sub(1)?, i)
    } else {
        (i, i + 1)
    };
    if &text[tokens[left].end()..tokens.get(right)?.start()] != " " {
        return None;
    }
    let cue = tokens[if before { left } else { right }]
        .as_str()
        .to_lowercase();
    (valid_word(&cue)
        && !matches!(
            cue.as_str(),
            "этот"
                | "этого"
                | "только"
                | "через"
                | "будет"
                | "было"
                | "когда"
                | "чтобы"
                | "тоже"
                | "этой"
                | "нужно"
                | "this"
                | "that"
                | "with"
                | "from"
                | "have"
                | "will"
                | "just"
                | "about"
                | "буде"
                | "щоб"
        ))
    .then_some(cue)
}

impl Rule {
    fn reserved(&self, s: &Settings) -> bool {
        s.spelling(false).iter().any(|entry| {
            entry.split(|c: char| !c.is_alphabetic()).any(|w| {
                w.to_lowercase() == self.from
                    || (w.to_lowercase() == self.to.to_lowercase() && w != self.to)
            })
        })
    }

    fn candidate(item: &Item, edited: &str, s: &Settings) -> Result<Self> {
        if item.paste_failed || item.kind.is_some() || item.action() != "dictation" {
            return Err(UNAVAILABLE);
        }
        let original = &item.text;
        let saved = item.correction_scope.clone().ok_or(UNAVAILABLE)?;
        if scope(&saved[0], original, s).as_ref() != Some(&saved) {
            return Err(UNAVAILABLE);
        }
        if !plain(edited) {
            return Err(INVALID);
        }
        let tokens = words(original);
        let revised = words(edited);
        if tokens.len() != revised.len() {
            return Err(INVALID);
        }
        let i = tokens
            .iter()
            .zip(&revised)
            .position(|(a, b)| a.as_str() != b.as_str())
            .ok_or(INVALID)?;
        let from = tokens[i].as_str();
        let to = revised[i].as_str();
        if !spelling(from, to)
            || tokens
                .iter()
                .filter(|w| w.as_str().to_lowercase() == from)
                .count()
                != 1
            || original[..tokens[i].start()] != edited[..revised[i].start()]
            || original[tokens[i].end()..] != edited[revised[i].end()..]
        {
            return Err(INVALID);
        }
        let (before, cue) = [true, false]
            .into_iter()
            .find_map(|side| neighbour(original, &tokens, i, side).map(|w| (side, w)))
            .ok_or(INVALID)?;
        let rule = Self {
            id: uuid::Uuid::new_v4().to_string(),
            scope: saved,
            from: from.into(),
            to: to.into(),
            cue,
            before,
            confirmations: vec![item.id.clone()],
        };
        if rule.reserved(s) {
            return Err(CONFLICT);
        }
        Ok(rule)
    }

    fn same_key(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.from == other.from
            && self.cue == other.cue
            && self.before == other.before
    }
}

impl Store {
    pub fn open(root: &Path) -> Self {
        let path = root.join("corrections.json");
        let state = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(State::default()),
            Ok(data) => serde_json::from_slice::<State>(&data).ok().filter(|s| {
                s.rules.len() <= LIMIT
                    && s.rules.iter().all(|r| {
                        spelling(&r.from, &r.to)
                            && valid_word(&r.cue)
                            && (1..=2).contains(&r.confirmations.len())
                            && (r.confirmations.len() == 1
                                || r.confirmations[0] != r.confirmations[1])
                    })
            }),
            _ => None,
        };
        Self {
            path,
            state,
            version: 0,
        }
    }

    pub fn ticket(&self, app: String, s: &Settings) -> Option<Ticket> {
        if !self.state.as_ref()?.enabled
            || !eligible(s)
            || Profile::classify(&app, &s.translate.layout_exclusions) == Profile::Terminal
            || s.translate
                .layout_exclusions
                .iter()
                .any(|e| e.eq_ignore_ascii_case(&app))
        {
            return None;
        }
        Some(Ticket {
            app,
            version: self.version,
        })
    }

    pub fn valid(&self, t: &Ticket) -> bool {
        t.version == self.version && self.state.as_ref().is_some_and(|s| s.enabled)
    }

    pub fn source(&self, t: &Ticket, text: &str, s: &Settings) -> Option<[String; 2]> {
        self.valid(t).then_some(())?;
        let key = scope(&t.app, text, s)?;
        (words(text).len() >= 2).then_some(key)
    }

    pub fn apply(&self, t: &Ticket, text: &str, s: &Settings) -> Option<String> {
        let key = self.source(t, text, s)?;
        let tokens = words(text);
        let mut found = None;
        for r in &self.state.as_ref()?.rules {
            if r.scope != key || r.confirmations.len() != 2 || r.reserved(s) {
                continue;
            }
            let mut hits = tokens
                .iter()
                .enumerate()
                .filter(|(_, w)| w.as_str().to_lowercase() == r.from);
            let Some((i, word)) = hits.next() else {
                continue;
            };
            if word.as_str() != r.from
                || hits.next().is_some()
                || neighbour(text, &tokens, i, r.before).as_ref() != Some(&r.cue)
            {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some((word.range(), &r.to));
        }
        let (range, value) = found?;
        let mut output = text.to_owned();
        output.replace_range(range, value);
        Some(output)
    }

    pub fn change(&mut self, action: Action, item: Option<&Item>, s: &Settings) -> Result<State> {
        let mut next = self.state.clone().ok_or(IO)?;
        match action {
            Action::Get => return Ok(next),
            Action::Enable { enabled } => next.enabled = enabled,
            Action::Remember { id, text } => {
                if !next.enabled {
                    return Err(UNAVAILABLE);
                }
                let src = item.filter(|i| i.id == id).ok_or(UNAVAILABLE)?;
                let candidate = Rule::candidate(src, &text, s)?;
                if next.rules.iter().any(|r| r.confirmations.contains(&id)) {
                    return Err(CONFLICT);
                }
                if let Some(rule) = next.rules.iter_mut().find(|r| r.same_key(&candidate)) {
                    if rule.to != candidate.to || rule.confirmations.len() >= 2 {
                        return Err(CONFLICT);
                    }
                    rule.confirmations.push(id);
                } else {
                    if next.rules.len() >= LIMIT {
                        return Err(UNAVAILABLE);
                    }
                    next.rules.push(candidate);
                }
            }
            Action::Edit { id, to } => {
                let rule = next
                    .rules
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or(UNAVAILABLE)?;
                if !spelling(&rule.from, &to) || rule.to == to {
                    return Err(INVALID);
                }
                rule.to = to;
                if rule.reserved(s) {
                    return Err(CONFLICT);
                }
                rule.confirmations.truncate(1);
            }
            Action::Undo { id } => {
                let rule = next
                    .rules
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or(UNAVAILABLE)?;
                rule.confirmations.pop();
                next.rules.retain(|r| !r.confirmations.is_empty());
            }
            Action::Forget { id } => next.rules.retain(|r| r.id != id),
            Action::Clear => next.rules.clear(),
        }
        write_json(&self.path, &next).map_err(|_| IO)?;
        self.version = self.version.wrapping_add(1);
        self.state = Some(next.clone());
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    const RAW: &str = "Открой проект аира.";
    const FIXED: &str = "Открой проект Aerra.";
    fn setup() -> (tempfile::TempDir, Store, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path());
        let s = Settings {
            dictionary: vec![],
            snippets: vec![],
            ..Default::default()
        };
        assert!(store.state.as_ref().is_some_and(|state| state.enabled));
        assert!(!store.path.exists());
        store.change(Enable { enabled: true }, None, &s).unwrap();
        (dir, store, s)
    }
    fn source(s: &Settings) -> Item {
        let mut i = Item::new(RAW.to_owned(), s.engine);
        i.correction_scope = scope("cursor.exe", RAW, s);
        i
    }
    fn remember(store: &mut Store, s: &Settings, i: &Item, text: &str) -> Result<State> {
        store.change(
            Remember {
                id: i.id.clone(),
                text: text.into(),
            },
            Some(i),
            s,
        )
    }
    fn twice(store: &mut Store, s: &Settings) -> String {
        remember(store, s, &source(s), FIXED).unwrap();
        let next = remember(store, s, &source(s), FIXED).unwrap();
        next.rules[0].id.clone()
    }
    #[test]
    fn repeat_requires_independent_confirmation_and_matching_context() {
        let (dir, mut store, s) = setup();
        let messages = |s: &Settings| {
            [false, true].map(|tuned| crate::postprocess::messages("New", s, tuned, false))
        };
        let before = messages(&s);
        let first = source(&s);
        remember(&mut store, &s, &first, FIXED).unwrap();
        let old = store.ticket("cursor.exe".into(), &s).unwrap();
        assert_eq!(store.apply(&old, RAW, &s), None);
        assert!(matches!(
            remember(&mut store, &s, &first, FIXED),
            Err(CONFLICT)
        ));
        assert!(matches!(
            remember(&mut store, &s, &source(&s), "Открой проект Aira."),
            Err(CONFLICT)
        ));
        remember(&mut store, &s, &source(&s), FIXED).unwrap();
        assert!(!store.valid(&old));
        let store = Store::open(dir.path());
        let t = store.ticket("cursor.exe".into(), &s).unwrap();
        assert_eq!(store.apply(&t, RAW, &s).as_deref(), Some(FIXED));
        assert_eq!(
            store.apply(&t, "Не запускай проект аира.", &s).as_deref(),
            Some("Не запускай проект Aerra.")
        );
        for text in [
            "Корень аира.",
            "Открой проект. аира.",
            "Открой проект аира. аира.",
            "Открой проект аира. Аира.",
            "Открой проект аира.exe",
            "проект аира 42",
            "Відкрий проект аира.",
            "проект Аира.",
        ] {
            assert!(store.apply(&t, text, &s).is_none());
        }
        let other = store.ticket("telegram.exe".into(), &s).unwrap();
        assert!(store.apply(&other, RAW, &s).is_none());
        assert!(store.ticket("pwsh.exe".into(), &s).is_none());
        let stored = std::fs::read_to_string(&store.path).unwrap();
        assert!(!stored.contains("Открой"));
        assert!(!serde_json::to_string(&s).unwrap().contains("аира"));
        assert_eq!(messages(&s), before);
    }

    #[test]
    fn withdraw_edit_forget_and_disable_revoke_in_flight_work() {
        let (dir, mut store, s) = setup();
        let id = twice(&mut store, &s);
        let ticket = || "cursor.exe".to_owned();
        let t = store.ticket(ticket(), &s).unwrap();
        store.change(Enable { enabled: false }, None, &s).unwrap();
        assert!(store.ticket(ticket(), &s).is_none());
        assert!(remember(&mut store, &s, &source(&s), FIXED).is_err());
        store.change(Enable { enabled: true }, None, &s).unwrap();
        assert!(store.apply(&t, RAW, &s).is_none());
        let t = store.ticket(ticket(), &s).unwrap();
        assert!(store.apply(&t, RAW, &s).is_some());
        let next = store.change(Undo { id: id.clone() }, None, &s).unwrap();
        assert_eq!(next.rules[0].confirmations.len(), 1);
        assert!(store.apply(&t, RAW, &s).is_none());
        let t = store.ticket(ticket(), &s).unwrap();
        assert!(store.apply(&t, RAW, &s).is_none());
        remember(&mut store, &s, &source(&s), FIXED).unwrap();
        store
            .change(
                Edit {
                    id: id.clone(),
                    to: "Aira".into(),
                },
                None,
                &s,
            )
            .unwrap();
        let t = store.ticket(ticket(), &s).unwrap();
        assert!(store.apply(&t, RAW, &s).is_none());
        remember(&mut store, &s, &source(&s), "Открой проект Aira.").unwrap();
        let t = store.ticket(ticket(), &s).unwrap();
        assert_eq!(
            store.apply(&t, RAW, &s).as_deref(),
            Some("Открой проект Aira.")
        );
        store.change(Forget { id }, None, &s).unwrap();
        assert!(store.apply(&t, RAW, &s).is_none());
        twice(&mut store, &s);
        store.change(Clear, None, &s).unwrap();
        assert!(Store::open(dir.path()).state.unwrap().rules.is_empty());
    }

    #[test]
    fn invalid_sources_style_facts_and_personal_overrides() {
        let (_dir, mut store, s) = setup();
        let mut i = source(&s);
        i.raw_text = Some(FIXED.into());
        for text in [
            RAW,
            "Открой проект Аира.",
            "Открой проект аира!",
            "Закрой проект Aerra.",
            "Открой проект Анна.",
            "Открой проект 2026.",
            "Открой проект.",
            "Открой проект Aerra. Запусти его.",
        ] {
            assert!(matches!(remember(&mut store, &s, &i, text), Err(INVALID)));
        }
        i.paste_failed = true;
        assert!(remember(&mut store, &s, &i, FIXED).is_err());
        i.paste_failed = false;
        i.kind = Some("translation".into());
        assert!(remember(&mut store, &s, &i, FIXED).is_err());
        i.kind = None;
        i.correction_scope = None;
        assert!(remember(&mut store, &s, &i, FIXED).is_err());
        twice(&mut store, &s);
        let t = store.ticket("cursor.exe".into(), &s).unwrap();
        let mut excluded = s.clone();
        excluded
            .translate
            .layout_exclusions
            .push("Cursor.exe".into());
        let mut prompt = s.clone();
        prompt.ai_cleanup.enabled = true;
        prompt.ai_cleanup.prompt = Some("Keep case".into());
        for disabled in [
            excluded,
            prompt,
            Settings {
                language: "uk".into(),
                ..s.clone()
            },
            Settings {
                dictionary: vec!["аира".into()],
                ..s.clone()
            },
            Settings {
                dictionary: vec!["AERRA".into()],
                ..s.clone()
            },
            Settings {
                save_history: false,
                ..s.clone()
            },
            Settings {
                use_dictionary: false,
                ..s.clone()
            },
            Settings {
                caption_session: true,
                ..s.clone()
            },
            Settings {
                translate_audio: true,
                ..s.clone()
            },
            Settings {
                basic_cleanup: false,
                ..s.clone()
            },
        ] {
            assert!(store.apply(&t, RAW, &disabled).is_none());
        }
    }

    #[test]
    fn malformed_file_and_failed_save_do_not_activate_rules() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corrections.json");
        std::fs::write(&path, "{").unwrap();
        let mut store = Store::open(dir.path());
        assert!(matches!(
            store.change(Get, None, &Settings::default()),
            Err(IO)
        ));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "{");
        let (_dir, mut store, s) = setup();
        store.path = dir.path().to_path_buf();
        assert!(matches!(
            remember(&mut store, &s, &source(&s), FIXED),
            Err(IO)
        ));
        assert!(store.state.unwrap().rules.is_empty());
    }

    #[test]
    fn changing_manual_words_invalidates_old_jobs_even_after_reverting() {
        let (_dir, mut store, s) = setup();
        twice(&mut store, &s);
        for patch in [
            serde_json::json!({"dictionary":["аира"]}),
            serde_json::json!({"snippets":[{"trigger":"аира","text":"Manual"}]}),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut prefs =
                crate::settings::SettingsStore::open(dir.path(), None, |_, _| Ok(())).unwrap();
            prefs
                .update(serde_json::json!({"dictionary":[],"snippets":[]}))
                .unwrap();
            let old = prefs.get().clone();
            let ticket = store.ticket("cursor.exe".into(), &old).unwrap();
            assert!(store.apply(&ticket, RAW, &old).is_some());
            prefs.update(patch).unwrap();
            prefs
                .update(serde_json::json!({"dictionary":[],"snippets":[]}))
                .unwrap();
            assert!(store.apply(&ticket, RAW, &old).is_none());
        }
    }

    #[test]
    #[ignore = "bench/corrections.py drives the main-window actions on synthetic history"]
    fn corrections_ui_probe() {
        use crate::history::History;
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let legacy = root.join("legacy");
        let s = Settings {
            dictionary: vec![],
            snippets: vec![],
            ..Default::default()
        };
        let mut store = Store::open(root);
        let mut history = History::open(root, &legacy).unwrap();
        let mut seeded = false;
        for line in std::io::stdin().lines() {
            let action: Action = serde_json::from_str(&line.unwrap()).unwrap();
            let item = match &action {
                Remember { id, .. } => history.correction_source(id),
                _ => None,
            };
            let response = match store.change(action, item, &s) {
                Ok(state) => {
                    if state.enabled && !seeded {
                        let ticket = store.ticket("cursor.exe".into(), &s).unwrap();
                        for id in ["first", "second"] {
                            let mut item = Item::new(RAW.to_owned(), s.engine);
                            item.id = id.into();
                            item.correction_scope = store.source(&ticket, RAW, &s);
                            history.append(item).unwrap();
                        }
                        history = History::open(root, &legacy).unwrap();
                        seeded = true;
                    }
                    // Exercise the file that would be read after restarting.
                    store = Store::open(root);
                    let applied = store
                        .ticket("cursor.exe".into(), &s)
                        .and_then(|t| store.apply(&t, RAW, &s))
                        .is_some();
                    json!({"state":state,"applied":applied})
                }
                Err(code) => json!({"error":code}),
            };
            println!("corrections={response}");
        }
    }
}
