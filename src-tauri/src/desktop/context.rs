//! A short-lived reference to a delivered dictation. No second text archive.
//! Only the final local spelling pass can use it, after any remote work.
use super::destination::Destination;
use crate::settings::Settings;
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(120);
const MAX_DRAFT: usize = 256;

#[derive(Clone)]
pub(super) struct Entry {
    window: usize,
    pub id: String,
    pub destination: Destination,
    at: Instant,
    epoch: u64,
}

#[derive(Default)]
pub(super) struct Recent(Vec<Entry>);

impl Recent {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn expire(&mut self) {
        self.0.retain(|entry| entry.at.elapsed() < TTL);
    }
    pub fn forget_window(&mut self, window: usize) {
        self.0.retain(|entry| entry.window != window);
    }
    pub fn forget(&mut self, id: &str) {
        self.0.retain(|entry| entry.id != id);
    }

    pub fn record(&mut self, window: usize, destination: &Destination, id: String, epoch: u64) {
        self.expire();
        self.forget_window(window);
        if self.0.len() >= 4 {
            self.0.remove(0);
        }
        self.0.push(Entry {
            window,
            destination: destination.clone(),
            id,
            epoch,
            at: Instant::now(),
        });
    }

    pub fn get(&self, window: usize, epoch: u64) -> Option<Entry> {
        self.0
            .iter()
            .find(|e| e.window == window && e.epoch == epoch && e.at.elapsed() < TTL)
            .cloned()
    }
}

pub(super) struct Correction {
    pub text: String,
    pub draft: Option<(Entry, String)>,
}

pub(super) fn allowed(start: &Settings, current: &Settings) -> bool {
    start.can_save_to(current)
        && start.use_dictionary
        && current.use_dictionary
        && start.translate.sharing.valid()
        && !start.translate_audio
        && !start.caption_session
        && start.translate.layout_exclusions == current.translate.layout_exclusions
}

pub(super) fn plain(s: &str, settings: &Settings) -> bool {
    !s.is_empty()
        && s.len() <= MAX_DRAFT
        && !s.contains(['@', '/', '\\', '_', '#', '<', '>', '`', '='])
        && !s.chars().any(char::is_control)
        && !settings
            .snippets
            .iter()
            .any(|entry| !entry.text.is_empty() && s.contains(&entry.text))
}

// Compare sounds only within a pair of distinctive spellings. Never infer a
// proper name from an isolated acronym, a partial match or a numeric token.
pub(super) fn sounds(word: &str) -> Option<String> {
    let mut result = String::new();
    for c in word.chars().flat_map(char::to_lowercase) {
        let sound = match c {
            'а' => 'a',
            'я' => {
                result.push_str("ya");
                continue;
            }
            'е' | 'э' | 'є' => 'e',
            'і' | 'и' | 'ы' => 'i',
            'о' | 'ё' => 'o',
            'у' | 'ю' => 'u',
            'й' => 'y',
            'в' | 'w' => 'v',
            'б' => 'b',
            'г' | 'ґ' => 'g',
            'д' => 'd',
            'з' => 'z',
            'к' | 'q' | 'c' => 'k',
            'л' => 'l',
            'м' => 'm',
            'н' => 'n',
            'п' => 'p',
            'р' => 'r',
            'с' => 's',
            'т' => 't',
            'ф' => 'f',
            'х' => 'h',
            'x' => {
                result.push_str("ks");
                continue;
            }
            'a'..='z' => c,
            _ => return None,
        };
        if !result.ends_with(sound) {
            result.push(sound);
        }
    }
    Some(result)
}

fn close(name: &str, spoken: &str) -> bool {
    if name.eq_ignore_ascii_case(spoken) {
        return true;
    }
    if !spoken
        .chars()
        .all(|c| matches!(c, 'А'..='я' | 'і' | 'І' | 'ґ' | 'Ґ' | 'є' | 'Є' | 'ё' | 'Ё'))
    {
        return false;
    }
    let (Some(key), Some(raw)) = (sounds(name), sounds(spoken)) else {
        return false;
    };
    // A stressed English short u often maps to Cyrillic а. Keep all other
    // vowel positions distinct (e.g. a name must not become its homophone).
    let short_u = |word: &str| {
        key.len() == word.len()
            && key
                .bytes()
                .zip(word.bytes())
                .all(|(a, b)| a == b || (a == b'u' && b == b'a'))
    };
    short_u(&raw)
        || (name.ends_with('e')
            && key
                .strip_suffix('e')
                .is_some_and(|stem| stem == raw || stem.replace('a', "ey") == raw))
        || (spoken.ends_with(['е', 'і']) && raw.get(..raw.len() - 1).is_some_and(short_u))
        || (spoken.chars().all(char::is_uppercase)
            && raw.len() >= 3
            && !raw.contains(['a', 'e', 'i', 'o', 'u', 'y'])
            && key.replace(['a', 'e', 'i', 'o', 'u', 'y'], "") == raw)
}

fn compound(name: &str) -> Option<(&str, &str)> {
    let split = name[1..].find(|c: char| c.is_ascii_uppercase())? + 1;
    (split >= 3 && name.len() - split >= 3).then(|| name.split_at(split))
}

fn words(text: &str) -> Vec<regex::Match<'_>> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[\p{L}\p{N}_]+").unwrap());
    RE.find_iter(text).collect()
}

fn near(gap: &str) -> bool {
    gap.chars().count() <= 10
        && gap.chars().all(|c| c == ' ' || c.is_alphabetic())
        && gap.split_whitespace().count() <= 1
}

fn pair(previous: &str) -> Option<(&str, &str, &str)> {
    let names = words(previous)
        .into_iter()
        .filter(|m| {
            let w = m.as_str();
            (4..=24).contains(&w.len())
                && w.as_bytes()[0].is_ascii_uppercase()
                && w.bytes().all(|b| b.is_ascii_alphabetic())
                && w.bytes().any(|b| b.is_ascii_lowercase())
        })
        .collect::<Vec<_>>();
    let [a, b] = names.as_slice() else {
        return None;
    };
    let (first, second) = (a.as_str(), b.as_str());
    let distinctive = |name| {
        sounds(name).is_some_and(|s| s.replace(['a', 'e', 'i', 'o', 'u', 'y'], "").len() >= 3)
    };
    if !distinctive(first) || !distinctive(second) || sounds(first)? == sounds(second)? {
        return None;
    }
    if !near(&previous[a.end()..b.start()])
        || first.eq_ignore_ascii_case(second)
        || (compound(first).is_none() && compound(second).is_none())
    {
        return None;
    }
    Some((first, second, &previous[a.end()..b.start()]))
}

pub(super) fn useful(prior: &str, settings: &Settings) -> bool {
    plain(prior, settings) && pair(prior).is_some()
}

pub(super) fn spelling(previous: &str, current: &str) -> Option<String> {
    if previous.len() > MAX_DRAFT || current.len() > MAX_DRAFT || current.is_ascii() {
        return None;
    }
    let (first, second, gap) = pair(previous)?;
    let tokens = words(current);
    let locate = |name: &str| {
        let mut hits = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            if close(name, token.as_str()) {
                hits.push(token.range());
            }
            if let (Some((left, right)), Some(next)) = (compound(name), tokens.get(i + 1)) {
                if &current[token.end()..next.start()] == " "
                    && close(left, token.as_str())
                    && close(right, next.as_str())
                {
                    hits.push(token.start()..next.end());
                }
            }
        }
        (hits.len() == 1).then(|| hits.remove(0))
    };
    let (left, right) = (locate(first)?, locate(second)?);
    if left.end > right.start || !near(&current[left.end..right.start]) {
        return None;
    }
    // A changed relation may signal a different subject. Never infer a new one.
    if gap.trim().to_lowercase() != current[left.end..right.start].trim().to_lowercase() {
        return None;
    }
    if current[left.clone()].is_ascii() && current[right.clone()].is_ascii() {
        return None;
    }
    let mut result = current.to_owned();
    result.replace_range(right, second);
    result.replace_range(left, first);
    (result != current).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_matching_names_without_replaying_the_previous_sentence() {
        for (prior, spoken, expected) in [
            (
                "Мы тестируем Qwen на RunPod.",
                "Не запускай КВН на ран поде до 17:00.",
                "Не запускай Qwen на RunPod до 17:00.",
            ),
            (
                "GitHub и Docker",
                "Проверь гит хаб и докер.",
                "Проверь GitHub и Docker.",
            ),
            (
                "OpenBox та Kernel",
                "Не чіпай опен бокс та кернел.",
                "Не чіпай OpenBox та Kernel.",
            ),
            (
                "DataLake и Redis",
                "Не трогай дата лейк и редис.",
                "Не трогай DataLake и Redis.",
            ),
        ] {
            assert_eq!(spelling(prior, spoken).as_deref(), Some(expected));
        }
    }

    #[test]
    fn uncertain_or_unrelated_speech_is_unchanged() {
        assert!(spelling("RunPod и Anna", "ран под и Инна").is_none());
        assert!(spelling("RunPod и Anna", "RunPod и Яна").is_none());
        assert!(spelling("RunPod и Docker", "ран под против докер").is_none());
        assert!(spelling("GitHub и Docker", "Проверь GitHub и декор").is_none());
        for raw in [
            "КВН сегодня по телевизору.",
            "Смотрим КВН. На ран поде сервер.",
            "КВН на 12 поде.",
            "КВН и КВН на ран поде",
            "КВН на ран не поде",
            "Не запускай.",
            "КВН на ран поде42",
            "Ран под и КВН",
            "Qwen на RunPod.",
        ] {
            assert!(spelling("Qwen на RunPod", raw).is_none());
        }
    }

    #[test]
    fn scope_expiry_deletion_and_permission() {
        let mut recent = Recent::default();
        for (w, id) in [(1, "doc"), (2, "chat"), (3, "other")] {
            recent.record(w, &Default::default(), id.into(), 7);
        }
        assert!(recent.get(4, 7).is_none());
        assert_eq!(recent.get(1, 7).unwrap().id, "doc");
        assert!(recent.get(1, 8).is_none());
        recent.forget("chat");
        assert!(recent.get(2, 7).is_none());
        recent.0[0].at -= TTL;
        assert!(recent.get(1, 7).is_none());
        recent.expire();
        assert_eq!(recent.0.len(), 1);
        recent.clear();
        assert!(recent.get(3, 7).is_none());
        let s = Settings::default();
        assert!(allowed(&s, &s));
        for other in [
            Settings {
                use_dictionary: false,
                ..s.clone()
            },
            Settings {
                save_history: false,
                ..s.clone()
            },
            Settings {
                history_epoch: 1,
                ..s.clone()
            },
        ] {
            assert!(!allowed(&s, &other) && !allowed(&other, &s));
        }
    }
    #[test]
    fn unrelated_windows_and_session_changes_do_not_restore_drafts() {
        let mut recent = Recent::default();
        for window in 1..=5 {
            recent.record(window, &Default::default(), window.to_string(), 0);
        }
        assert!(recent.get(1, 0).is_none());
        recent.record(2, &Default::default(), "new".into(), 0);
        assert_eq!(recent.get(2, 0).unwrap().id, "new");
        recent.forget("new");
        assert!(recent.get(2, 0).is_none());
        let s = Settings::default();
        assert!(!allowed(
            &Settings {
                caption_session: true,
                ..s.clone()
            },
            &s
        ));
        assert!(!allowed(
            &Settings {
                translate_audio: true,
                ..s.clone()
            },
            &s
        ));
        assert!(!plain("editor@example.org", &s));
        assert!(!plain("https://example.org", &s));
        assert!(!plain(&"a".repeat(257), &s));
    }

    fn word_errors(expected: &str, actual: &str) -> (usize, usize) {
        let terms = |s: &str| {
            words(s)
                .into_iter()
                .map(|m| m.as_str().to_lowercase())
                .collect::<Vec<_>>()
        };
        let gold = terms(expected);
        let mut row = (0..=gold.len()).collect::<Vec<_>>();
        for word in terms(actual) {
            let mut last = row[0];
            row[0] += 1;
            for (j, target) in gold.iter().enumerate() {
                let prior = row[j + 1];
                row[j + 1] = (last + usize::from(&word != target)).min(1 + prior.min(row[j]));
                last = prior;
            }
        }
        (row[gold.len()], gold.len())
    }

    #[test]
    fn score_preserves_numbers_and_negation() {
        assert_eq!(word_errors("Do not send 42.", "do send 43"), (2, 4));
        assert_eq!(word_errors("Ні, не треба.", "ні не треба"), (0, 3));
    }

    #[test]
    #[ignore = "bench/context_speech.py supplies synthetic fixtures on stdin"]
    fn context_speech_probe() {
        for line in std::io::stdin().lines() {
            let [prior, current, gold]: [String; 3] = serde_json::from_str(&line.unwrap()).unwrap();
            let start = Instant::now();
            let edited = spelling(&prior, &current);
            let elapsed = start.elapsed().as_micros();
            let exact = |text: &str| {
                text.trim().trim_end_matches(['.', '!', '?'])
                    == gold.trim().trim_end_matches(['.', '!', '?'])
            };
            let before = exact(&current);
            let after = exact(edited.as_deref().unwrap_or(&current));
            let (before_errors, count) = word_errors(&gold, &current);
            let (after_errors, _) = word_errors(&gold, edited.as_deref().unwrap_or(&current));
            println!(
                "score={} {} {} {elapsed} {before_errors} {after_errors} {count}",
                before as u8,
                after as u8,
                edited.is_some() as u8
            );
        }
    }

    #[test]
    #[ignore = "bench/profile_speech.py supplies synthetic fixtures on stdin"]
    fn profile_speech_probe() {
        use crate::desktop::profile::Profile;
        let settings = Settings {
            dictionary: vec![],
            snippets: vec![],
            ..Settings::default()
        };
        for line in std::io::stdin().lines() {
            let [exe, prior, current, gold]: [String; 4] =
                serde_json::from_str(&line.unwrap()).unwrap();
            let clean = crate::postprocess::clean(&current);
            for (use_profile, use_context) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let start = Instant::now();
                let mut output = clean.clone();
                if use_profile {
                    output = Profile::classify(&exe, &[]).apply(output, &settings);
                }
                // Synthetic same-draft continuation. Actual target checks have separate tests.
                if use_context && plain(&output, &settings) && useful(&prior, &settings) {
                    if let Some(edited) = spelling(&prior, &output) {
                        output = edited;
                    }
                }
                let elapsed = start.elapsed().as_micros();
                let exact = output.trim_end_matches(['.', '!', '?'])
                    == gold.trim_end_matches(['.', '!', '?']);
                let (errors, count) = word_errors(&gold, &output);
                let matches = |term: &str| words(&output).iter().any(|m| m.as_str() == term);
                println!(
                    "score={} {errors} {count} {elapsed} {} {} {}",
                    exact as u8,
                    (output != clean) as u8,
                    matches("Cargo") as u8,
                    matches("карго") as u8
                );
            }
        }
    }
}
