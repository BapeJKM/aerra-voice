//! Hesitation sounds ("uh", "эм", "äh", "えー"). Captions hide a cue made only of them.
//! Basic dictation cleanup removes only the stricter `INLINE` subset inside a sentence.
//!
//! Only pure sounds are listed, never words that also carry meaning ("ну", "like", "also",
//! "ええ" = yes, "é" = is, "हूँ" = am). A cue is hidden only if every token is a sound, so
//! a miss leaves an extra "uh" on screen and can never remove part of a real sentence.
//!
//! Compiled on 2026-12-14 from the hesitation-sound column of
//! https://vcuts.app/blog/filler-words-in-other-languages (25 languages), the sound fillers in
//! https://en.wikipedia.org/wiki/Filler_(linguistics), the Russian, German and English filler
//! particles in Böttcher and Zellers 2024 (https://doi.org/10.3389/fpsyg.2024.1305862) and the
//! filler patterns of the Whisper / Open ASR Leaderboard English normalizer.

/// Stored after `squash`: lowercase, repeated letters collapsed, long-vowel marks removed.
const SOUNDS: &[&str] = &[
    // English (also Afrikaans, Irish, Indonesian, Filipino and other Latin-script speech)
    // "Huh?" and "Ugh" are reactions with meaning, so they stay out.
    "uh",
    "um",
    "uhm",
    "er",
    "erm",
    "ah",
    "ahm",
    "eh",
    "ehm",
    "em",
    "hm",
    "m",
    "mh",
    "mhm",
    "hum",
    // German, Dutch, Scandinavian, Finnish, Estonian, Hungarian, Turkish
    "äh",
    "ähm",
    "öh",
    "öhm",
    "øh",
    "øhm",
    "ö",
    "e",
    "ı",
    "ő",
    // French, Spanish, Italian, Portuguese, Romanian, Polish, Latvian, Lithuanian, Welsh
    "euh",
    "heum",
    "am",
    "ă",
    "y",
    "ē",
    "ym",
    // Russian, Ukrainian, Bulgarian, Kyrgyz
    "э",
    "эм",
    "м",
    "хм",
    "е",
    "гм",
    "ъ",
    // Greek
    "ε",
    "εμ",
    // Hebrew, Arabic, Persian
    "אה",
    "إه",
    "اه",
    "م",
    // Hindi
    "अ",
    "आ",
    // Japanese (long-vowel marks are removed by `squash`). "うん" and "ええ" mean yes.
    "え",
    "えと",
    "えっと",
    "あの",
    // Korean
    "어",
    "음",
    "아",
    "으",
    "엄",
    // Chinese
    "嗯",
    "呃",
    // Vietnamese
    "ơ",
];

/// Sounds that are never a word in any language, so dictation may drop them mid-sentence.
/// "um" (German around, Portuguese one), "er" (German he), "e" and "y" (and), "am", "ym"
/// and "ő" are words somewhere,
/// so they are removed only when stretched ("errr", "eee") or never.
const INLINE: &[&str] = &[
    "uh",
    "uhm",
    "erm",
    "hm",
    "mhm",
    "ahm",
    "ehm",
    "äh",
    "ähm",
    "öhm",
    "øh",
    "øhm",
    "euh",
    "heum",
    "э",
    "эм",
    "хм",
    "гм",
    "мхм",
    "ъ",
    "εμ",
    "えと",
    "えっと",
    "嗯",
    "呃",
];

/// A single letter held for a while ("ммм", "аа", "yyy", "ööö", "ăăă").
const HELD: &str = "аэыемmaeyöøăıεəē";

/// Lowercase, drop long-vowel marks and collapse non-kana letter runs ("ummm" to "um", "ээээ" to "э").
fn squash(token: &str) -> String {
    let mut out = String::new();
    for c in token
        .to_lowercase()
        .chars()
        .filter(|&c| c != 'ー' && c != '〜')
    {
        // Kana spell length with "ー"; a doubled kana is a different word ("ええ" means yes).
        if !out.ends_with(c) || ('\u{3040}'..='\u{30ff}').contains(&c) {
            out.push(c);
        }
    }
    out
}

fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{591}'..='\u{5c7}' | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

/// Whether collapsing letter runs in `raw` (lowercase) reflects a held sound, not a word that
/// simply has a double letter ("eer" honour, "ее" her, "öö" night, "мм" millimetres).
fn held(raw: &str, squashed: &str) -> bool {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() == squashed.chars().count() {
        return true;
    }
    let longest_run = chars
        .chunk_by(|a, b| a == b)
        .map(<[char]>::len)
        .max()
        .unwrap_or(0);
    longest_run >= 3
        || raw.contains(['-', 'ー'])
        || matches!(raw, "umm" | "uhh" | "ahh" | "hmm" | "ehh")
        || (chars.len() == 2 && "аэыă".contains(squashed))
}

/// True when one dictated word (hyphens allowed, as in "э-э") is a hesitation sound that can
/// be removed from inside a sentence. Case does not matter.
pub(crate) fn inline_hesitation(word: &str) -> bool {
    let raw = word.to_lowercase();
    let squashed = squash(&raw.replace('-', ""));
    let single = squashed.chars().count() == 1;
    // "AAA" or "MMM" in capitals is a name or an abbreviation.
    if single && word.chars().count() > 1 && word.chars().all(char::is_uppercase) {
        return false;
    }
    INLINE.contains(&squashed.as_str())
        // Stretched sounds are not words even when their short form is ("errr", "ummm").
        || (raw.chars().count() > squashed.chars().count()
            && held(&raw, &squashed)
            && (SOUNDS.contains(&squashed.as_str()) || (single && HELD.contains(squashed.as_str()))))
}

/// True when the cue has letters and every word in it is a hesitation sound. Case does not
/// matter. "Uh-uh" (no) stays: a hyphenated pair counts as one word.
pub(crate) fn only_hesitation(text: &str) -> bool {
    let mut words = text
        .split(|c: char| !(c.is_alphanumeric() || is_mark(c) || c == 'ー' || c == '-'))
        .map(|w| w.trim_matches('-'))
        .filter(|w| !w.is_empty())
        .peekable();
    words.peek().is_some()
        && words.all(|w| {
            let raw = w.to_lowercase();
            let squashed = squash(&raw.replace('-', ""));
            SOUNDS.contains(&squashed.as_str()) && held(&raw, &squashed)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_drops_only_sounds_that_are_never_words() {
        for word in [
            "uh",
            "UMMM",
            "Ummm",
            "erm",
            "Errr",
            "Hmm",
            "ähm",
            "Euh",
            "Э-э",
            "эээ",
            "ЭМ",
            "м-м",
            "ммм",
            "аа",
            "ыыы",
            "yyy",
            "Eee",
            "ööö",
            "ăăă",
            "Ahh",
            "嗯",
            "えーと",
            "Мхм",
        ] {
            assert!(inline_hesitation(word), "{word}");
        }
        for word in [
            "er", "Er", "ем", "e", "y", "am", "ah", "a", "а", "м", "ym", "ő", "oh", "ну", "Ok",
            "ee", "ее", "mm", "summer", "Ummah", "ええ", "um", "Um", "eer", "AAA", "MMM", "öö",
            "ööm",
        ] {
            assert!(!inline_hesitation(word), "{word}");
        }
    }

    #[test]
    fn hides_cues_made_only_of_hesitation_sounds_in_many_languages() {
        for cue in [
            "Uh",
            "Uh.",
            "Ummm...",
            "Hmm?",
            "uh, um",
            "Э-э.",
            "Эм...",
            "Ммм",
            "Äh, ähm.",
            "Euh",
            "Yyy",
            "Eee",
            "Ööö",
            "ăăă",
            "ε",
            "えーと",
            "えー",
            "음",
            "嗯。",
            "Ъ",
            "אה",
            "Ym",
        ] {
            assert!(only_hesitation(cue), "{cue}");
        }
    }

    #[test]
    fn keeps_answers_reactions_and_real_sentences() {
        for cue in [
            "Yeah.",
            "Oh.",
            "No.",
            "Okay",
            "Да.",
            "Ну",
            "Вот",
            "Ну да",
            "Tight.",
            "Ум",
            "Uh, let's go",
            "Эм, давай завтра",
            "Hmm, that works",
            "ええ",
            "うん",
            "Huh?",
            "Ее?",
            "Ем",
            "אם",
            "Uh-uh.",
            "e\u{301}",
            "Öö",
            "é",
            "हूँ",
            "12",
            "",
            " ... ",
            "Me",
            "Ema",
            "Erm, maybe",
        ] {
            assert!(!only_hesitation(cue), "{cue}");
        }
    }
}
