//! Single-use translation background owned by one caption worker. A worker
//! never changes source, session, configured language or target.
use std::time::{Duration, Instant};

pub(super) const GAP: Duration = Duration::from_secs(4);
const LIMIT: usize = 384;

// The front stays queued during HTTP. An overload evicts the oldest
// original first, and invalidates exactly that request.
#[derive(Default)]
pub(super) struct Pending(std::collections::VecDeque<Phrase>);

impl Pending {
    pub fn push(&mut self, phrase: Phrase) -> Option<Phrase> {
        let evicted = if self.0.len() >= 8 {
            self.0.pop_front()
        } else {
            None
        };
        self.0.push_back(phrase);
        evicted
    }
    pub fn front(&self) -> Option<&Phrase> {
        self.0.front()
    }
    pub fn owns(&self, segment: u64) -> bool {
        self.front().is_some_and(|p| p.segment == segment)
    }
    pub fn finish(&mut self, segment: u64) -> bool {
        if !self.owns(segment) {
            return false;
        }
        self.0.pop_front();
        true
    }
}

#[derive(Clone)]
pub(super) struct Phrase {
    pub segment: u64,
    pub group: u64,
    pub epoch: u64,
    pub text: String,
    pub at: Instant,
}

#[derive(Default)]
pub(super) struct Memory(Option<Phrase>);

impl Memory {
    pub fn advance(&mut self, current: &Phrase, language: &str, enabled: bool) -> Option<String> {
        let old = self.0.take();
        if !enabled || current.text.chars().count() > LIMIT || current.at.elapsed() > GAP {
            return None;
        }
        let key = language_key(&current.text, language)?;
        self.0 = Some(Phrase {
            segment: current.segment,
            group: current.group,
            epoch: current.epoch,
            at: current.at,
            text: current.text.clone(),
        });
        let prior = old?;
        if prior.epoch != current.epoch
            || prior.segment.checked_add(1) != Some(current.segment)
            || prior.at.elapsed() > GAP
            || current.at < prior.at
            || language_key(&prior.text, language)? != key
            || prior.text == current.text
        {
            return None;
        }
        Some(prior.text)
    }
}

// With automatic recognition no language tag is guaranteed. Require evidence
// in both originals. Do not treat every Latin-script phrase as English.
fn language_key<'a>(text: &str, selected: &'a str) -> Option<&'a str> {
    let lower = text.to_lowercase();
    let cyr = lower
        .chars()
        .any(|c| ('а'..='я').contains(&c) || "іїєґё".contains(c));
    let latin = lower.chars().any(|c| c.is_ascii_lowercase());
    if cyr && latin {
        return None;
    }
    if !matches!(selected, "auto" | "en" | "ru" | "uk") {
        return None;
    }
    if selected == "ru" || selected == "uk" {
        if !cyr {
            return None;
        }
        if selected == "ru" && lower.contains(['і', 'ї', 'є', 'ґ'])
            || selected == "uk" && lower.contains(['ы', 'э', 'ё', 'ъ'])
        {
            return None;
        }
        return Some(selected);
    }
    if cyr && selected == "auto" {
        return match (
            lower.contains(['і', 'ї', 'є', 'ґ']),
            lower.contains(['ы', 'э', 'ё', 'ъ']),
        ) {
            (true, false) => Some("uk"),
            (false, true) => Some("ru"),
            _ => None,
        };
    }
    if latin
        && lower
            .chars()
            .all(|c| !c.is_alphabetic() || c.is_ascii_alphabetic())
    {
        let mut words = lower.split(|c: char| !c.is_ascii_alphabetic());
        if words.any(|w| {
            matches!(
                w,
                "the"
                    | "it"
                    | "they"
                    | "this"
                    | "that"
                    | "we"
                    | "he"
                    | "she"
                    | "i"
                    | "you"
                    | "which"
                    | "are"
                    | "and"
                    | "with"
                    | "have"
                    | "from"
                    | "for"
                    | "would"
            )
        }) {
            return Some("en");
        }
    }
    None
}

// Refuse a verbatim echo of the background, or a newly invented currency.
// On uncertainty the overlay keeps the original instead of paraphrasing it.
pub(super) fn acceptable(before: Option<&str>, text: &str, output: &str) -> bool {
    let normalized = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    if let Some(prior) = before {
        let old = normalized(prior);
        if old.split_whitespace().count() >= 3
            && normalized(output).contains(&old)
            && !normalized(text).contains(&old)
        {
            return false;
        }
    }
    let currency = |s: &str| {
        let lower = s.to_lowercase();
        lower.contains(['$', '€', '£', '¥', '₽', '₴', '₹'])
            || lower.split(|c: char| !c.is_alphabetic()).any(|w| {
                matches!(
                    w,
                    "usd"
                        | "eur"
                        | "gbp"
                        | "dollar"
                        | "dollars"
                        | "euro"
                        | "euros"
                        | "евро"
                        | "євро"
                        | "dólares"
                        | "bucks"
                ) || w.starts_with("доллар")
                    || w.starts_with("долар")
                    || w.starts_with("рубл")
                    || w.starts_with("грив")
            })
    };
    !currency(output) || currency(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn phrase(segment: u64, text: &str) -> Phrase {
        Phrase {
            segment,
            text: text.into(),
            group: segment,
            epoch: 0,
            at: Instant::now(),
        }
    }
    #[test]
    fn overload_preserves_original_order_and_rejects_late_answers() {
        let mut pending = Pending::default();
        let mut shown = Vec::new();
        for n in 1..=16 {
            if let Some(old) = pending.push(phrase(n, "Text")) {
                shown.push(old.segment);
                assert!(!pending.finish(old.segment));
            }
        }
        assert_eq!(shown.len(), 8);
        while let Some(p) = pending.front() {
            let id = p.segment;
            assert!(pending.finish(id));
            assert!(!pending.finish(id));
            shown.push(id);
        }
        assert_eq!(shown, (1..=16).collect::<Vec<_>>());
    }

    #[test]
    fn ambiguous_language_does_not_inherit_context() {
        assert_eq!(language_key("Was willst du?", "auto"), None);
        assert_eq!(language_key("Ich will gehen", "en"), None);
        assert_eq!(language_key("Сегодня купил", "fr"), None);
        assert_eq!(language_key("Es funktioniert.", "en"), None);
    }

    #[test]
    fn only_adjacent_originals_never_a_translation_or_a_different_worker() {
        let first = phrase(1, "I bought a new GPU yesterday.");
        let next = phrase(2, "It cost me two grand.");
        let mut m = Memory::default();
        assert_eq!(m.advance(&first, "auto", true), None);
        assert!(Memory::default().advance(&next, "auto", true).is_none());
        let before = m.advance(&next, "auto", true);
        assert_eq!(before.as_deref(), Some(first.text.as_str()));
        assert!(acceptable(
            before.as_deref(),
            &next.text,
            "Она обошлась мне в две тысячи."
        ));
        for bad in [
            "Она стоила две тысячи долларов.",
            "It was $2000.",
            "I bought a new GPU yesterday! It cost me two grand.",
        ] {
            assert!(!acceptable(before.as_deref(), &next.text, bad));
        }
        assert!(acceptable(
            None,
            "I paid twenty dollars.",
            "Я заплатил 20 долларов."
        ));
        assert_eq!(
            m.advance(&phrase(3, "I can show you."), "auto", true),
            Some(next.text)
        );
    }

    #[test]
    fn gaps_missing_segments_language_switches_and_opt_out_break_the_chain() {
        let first = phrase(1, "I bought a new GPU yesterday.");
        for (mut next, enabled) in [
            (phrase(2, "It works."), false),
            (phrase(3, "It works."), true),
            (phrase(2, "Вона працює."), true),
            (phrase(2, "Es funktioniert."), true),
            (phrase(2, &"I ".repeat(400)), true),
            (phrase(2, &first.text), true),
        ] {
            let mut m = Memory::default();
            m.advance(&first, "auto", true);
            assert!(m.advance(&next, "auto", enabled).is_none());
            next.epoch += 1;
            m.advance(&first, "auto", true);
            assert!(m.advance(&next, "auto", true).is_none());
        }
        let mut m = Memory::default();
        m.advance(&first, "en", true);
        m.0.as_mut().unwrap().at -= GAP;
        assert!(m.advance(&phrase(2, "It works."), "en", true).is_none());
        m.advance(&first, "en", false);
        assert!(m.advance(&phrase(2, "It works."), "en", true).is_none());
        assert_eq!(language_key("Сьогодні вихідний", "ru"), None);
    }
}
