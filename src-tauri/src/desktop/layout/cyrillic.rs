//! Russian and Ukrainian share the same physical keys (ы/і, э/є, ъ/ї), so the
//! same keystrokes are a word in one language and noise in the other. These
//! rules decide every RU<->UK rewrite as a class, without word lists:
//! a word in either language is never rewritten, an output word uses one
//! alphabet, and the Russian/Ukrainian keyboard changes only when the text before
//! the word does not contradict the new language.

use super::profiles::Profile;

pub(super) fn cyrillic(lang: &str) -> bool {
    matches!(lang, "ru" | "uk")
}

pub(super) fn pair(a: &str, b: &str) -> bool {
    matches!((a, b), ("ru", "uk") | ("uk", "ru"))
}

// Letters the language does not have.
fn missing(lang: &str) -> &'static [char] {
    match lang {
        "ru" => &['і', 'ї', 'є', 'ґ'],
        "uk" => &['ы', 'э', 'ъ', 'ё'],
        _ => &[],
    }
}

/// One alphabet per word, and only letters the target language has.
pub(super) fn single_script(lang: &str, word: &str) -> bool {
    let (mut latin, mut cyr) = (false, false);
    for c in word.chars().flat_map(char::to_lowercase) {
        if missing(lang).contains(&c) {
            return false;
        }
        latin |= c.is_ascii_alphabetic();
        cyr |= ('\u{400}'..='\u{4ff}').contains(&c);
    }
    !(latin && cyr) && !(cyrillic(lang) && latin) && !(lang == "en" && cyr)
}

/// Is `word` a word of a language? Some(true) valid, Some(false) not a word,
/// None when the evidence cannot decide. `spelled` is the Windows spell
/// checker (None when its pack is missing); `table` the subtitle frequency
/// (None when unseen or outside 2-5 letters, Some(0) for a rare sighting).
pub(super) fn verdict(spelled: Option<bool>, table: Option<u32>, len: usize) -> Option<bool> {
    if spelled == Some(true) || table.is_some_and(|ppm| ppm > 0) {
        return Some(true);
    }
    if table == Some(0) {
        return None;
    }
    if spelled == Some(false) {
        return Some(false);
    }
    // Without a spell checker the table only covers short words.
    (2..=5).contains(&len).then_some(false)
}

/// A RU<->UK rewrite is allowed only when the typed token is a word in
/// neither language and the result is a word in the target language.
///
/// A longer token nobody has seen is noise ("поєтому", "которіе"), with one
/// exception: -і/-ы and -ій/-ый are regular endings in both languages, so it
/// may be a rare form of a real word ("программі" and "программы"). Then the words
/// before it have to be in the target language, see `lean`. Measured on rare
/// Ukrainian forms, these two endings are 94% of all such pairs. Shorter
/// unknown tokens stay as typed.
pub(super) fn swap_allowed(
    old: &str,
    new: &str,
    target: &str,
    lean: f32,
    mut known: impl FnMut(&str, &str) -> Option<bool>,
) -> bool {
    let source = if target == "ru" { "uk" } else { "ru" };
    let len = old.chars().count();
    let first = old.chars().zip(new.chars()).position(|(a, b)| a != b).unwrap_or(len);
    let tail: String = old.chars().skip(first).flat_map(char::to_lowercase).collect();
    let ending = matches!(tail.as_str(), "і" | "ы" | "ій" | "ый");
    single_script(target, new)
        && (!single_script(target, old) || known(target, old) == Some(false))
        && match known(source, old) {
            Some(word) => !word,
            None => len >= 6 && (!ending || lean > 0.0),
        }
        && known(target, new) == Some(true)
}

/// Which language the last words of a line are in: positive for `target`,
/// negative for `source`, zero when nothing tells them apart. Only a word of
/// one language counts. "я", "так" or "до" are the same in Russian and
/// Ukrainian, so their frequency says nothing.
pub(super) fn lean(before: &str, source: Profile, target: Profile) -> f32 {
    before
        .rsplit(['\n', '\r'])
        .next()
        .unwrap_or("")
        .split_whitespace()
        .rev()
        .filter_map(|token| {
            let word = token.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
            let fits = |p: Profile| {
                single_script(p.lang, &word).then(|| p.observation(&word).is_some())
            };
            match (fits(source), fits(target)) {
                (Some(_), None) | (Some(true), Some(false)) => Some(-1.0),
                (None, Some(_)) | (Some(false), Some(true)) => Some(1.0),
                _ => None,
            }
        })
        .take(3)
        .sum()
}

/// The keyboard to leave after an edit. `lean` is what the words before the
/// edit say: positive for the new language, negative for the old one, zero when
/// they do not tell. A RU<->UK edit moves to the new keyboard unless those words
/// are in the old language: one Ukrainian word inside a Russian line must not
/// make Windows type the next Russian words with Ukrainian letters. An edit into
/// Cyrillic from another layout returns to the Cyrillic keyboard the user last
/// typed on, when known.
pub(super) fn keyboard_after<L: Copy>(
    from: (&str, L),
    chosen: (&str, L),
    home: Option<L>,
    lean: f32,
) -> L {
    if pair(from.0, chosen.0) {
        return if lean < 0.0 { from.1 } else { chosen.1 };
    }
    match home {
        Some(home) if cyrillic(chosen.0) => home,
        _ => chosen.1,
    }
}

#[cfg(test)]
mod tests {
    use super::super::profiles;
    use super::*;

    // The standard Windows Russian and Ukrainian layouts differ on three keys.
    fn keys(word: &str, to: &str) -> String {
        let (a, b) = if to == "uk" { ("ыэъЫЭЪ", "ієїІЄЇ") } else { ("ієїІЄЇ", "ыэъЫЭЪ") };
        word.chars()
            .map(|c| a.chars().position(|x| x == c).map_or(c, |i| b.chars().nth(i).unwrap()))
            .collect()
    }

    fn other(lang: &str) -> &'static str {
        if lang == "ru" { "uk" } else { "ru" }
    }

    // The shipped table without any Windows spelling pack: the weakest lexicon.
    fn known(lang: &str, word: &str) -> Option<bool> {
        let table = profiles::lookup(lang).unwrap().attested(word);
        verdict(None, table, word.chars().count())
    }

    fn swappable(lang: &str) -> Vec<String> {
        profiles::conversation(lang)
            .into_iter()
            .filter(|(w, ppm)| *ppm > 0 && keys(w, other(lang)) != *w)
            .map(|(w, _)| w)
            .collect()
    }

    #[test]
    fn scripts() {
        for (lang, word) in [("uk", "ті"), ("ru", "ты"), ("uk", "Їжак"), ("en", "hello"), ("de", "für")] {
            assert!(single_script(lang, word), "{lang} {word}");
        }
        for (lang, word) in [
            ("uk", "ты"),
            ("ru", "ті"),
            ("ru", "обїєм"),
            ("uk", "тi"),
            ("ru", "тi"),
            ("en", "тi"),
            ("en", "привет"),
            ("uk", "ещё"),
        ] {
            assert!(!single_script(lang, word), "{lang} {word}");
        }
    }

    #[test]
    fn evidence() {
        assert_eq!(verdict(Some(true), None, 8), Some(true));
        assert_eq!(verdict(Some(false), Some(3), 3), Some(true));
        assert_eq!(verdict(Some(false), Some(0), 3), None);
        assert_eq!(verdict(None, Some(0), 3), None);
        assert_eq!(verdict(Some(false), None, 8), Some(false));
        assert_eq!(verdict(None, None, 4), Some(false));
        assert_eq!(verdict(None, None, 6), None);
    }

    #[test]
    fn keyboard_matrix() {
        let langs = ["en", "ru", "uk", "de"];
        for from in langs {
            for chosen in langs.into_iter().filter(|&l| l != from) {
                for home in [None, Some(9)] {
                    for lean in [-1.0, -0.1, 0.0, 1.0] {
                        let got = keyboard_after((from, 1), (chosen, 2), home, lean);
                        let want = if pair(from, chosen) {
                            if lean < 0.0 { 1 } else { 2 }
                        } else if cyrillic(chosen) && home.is_some() {
                            9
                        } else {
                            2
                        };
                        assert_eq!(got, want, "{from}->{chosen} home {home:?} lean {lean}");
                    }
                }
            }
        }
    }

    #[test]
    fn words_of_either_language_are_never_rewritten() {
        for lang in ["ru", "uk"] {
            let words = swappable(lang);
            assert!(words.len() >= 1000, "{lang}: {}", words.len());
            for word in &words {
                // Typed on its own keyboard, or produced by Windows on the other one.
                let target = other(lang);
                assert!(!swap_allowed(word, &keys(word, target), target, 0.0, known), "{word}");
                let typed = keys(word, target);
                if known(target, &typed) == Some(true) {
                    assert!(!swap_allowed(&typed, word, lang, 0.0, known), "{typed}");
                }
            }
        }
    }

    #[test]
    fn words_valid_in_both_languages_stay_as_typed() {
        let pairs: Vec<_> = swappable("ru")
            .into_iter()
            .map(|w| (keys(&w, "uk"), w))
            .filter(|(uk, _)| known("uk", uk) == Some(true))
            .collect();
        assert!(pairs.len() >= 100, "{}", pairs.len());
        for (uk, ru) in &pairs {
            assert!(!swap_allowed(ru, uk, "uk", 0.0, known), "{ru}");
            assert!(!swap_allowed(uk, ru, "ru", 0.0, known), "{uk}");
        }
    }

    #[test]
    fn noise_from_the_other_keyboard_is_restored() {
        for lang in ["ru", "uk"] {
            let target = other(lang);
            let mut restored = 0;
            for word in swappable(lang) {
                let typed = keys(&word, target);
                if known("ru", &typed) == Some(false) && known("uk", &typed) == Some(false) {
                    assert!(swap_allowed(&typed, &word, lang, 0.0, known), "{typed}");
                    restored += 1;
                }
            }
            assert!(restored >= 300, "{lang}: {restored}");
        }
    }

    #[test]
    fn every_allowed_rewrite_is_single_script_and_unambiguous() {
        for lang in ["ru", "uk"] {
            for word in swappable(lang) {
                let target = other(lang);
                let new = keys(&word, target);
                for (old, new, target) in [(&word, &new, target), (&new, &word, lang)] {
                    if swap_allowed(old, new, target, 0.0, known) {
                        assert!(single_script(target, new), "{new}");
                        assert!(known("ru", old) == Some(false) && known("uk", old) == Some(false));
                    }
                }
            }
        }
    }

    // Six letters and more, without any Windows spelling pack.
    #[test]
    fn longer_words_are_restored_and_real_ones_are_kept() {
        for (old, new, target) in [
            ("поєтому", "поэтому", "ru"),
            ("віполняй", "выполняй", "ru"),
            ("віглядит", "выглядит", "ru"),
            ("которіе", "которые", "ru"),
            ("сьогоднышній", "сьогоднішній", "uk"),
        ] {
            assert!(swap_allowed(old, new, target, 0.0, known), "{old}");
        }
        // Both readings are words, whatever the line is written in.
        for (old, new, target) in [("готові", "готовы", "ru"), ("машины", "машині", "uk")] {
            assert!(!swap_allowed(old, new, target, 3.0, known), "{old}");
        }
        // An unseen form that differs in the ending alone needs a line in that language.
        assert_eq!(known("uk", "программі"), None);
        assert!(!swap_allowed("программі", "программы", "ru", 0.0, known));
        assert!(!swap_allowed("программі", "программы", "ru", -1.0, known));
        assert!(swap_allowed("программі", "программы", "ru", 1.0, known));
    }

    // Types lines the way Windows would: every word comes out in the letters of the
    // current keyboard, then the fixer edits it and may change the keyboard.
    // Returns the share of wrong words left in the text.
    fn typing_errors(writes: &str, starts_on: &str, foreign: usize, after: impl Fn(&str, &str, f32) -> bool) -> f32 {
        let pick = |lang: &str| -> Vec<(String, u64)> {
            let mut sum = 0u64;
            profiles::conversation(lang)
                .into_iter()
                .filter(|(w, ppm)| *ppm > 0 && w.chars().count() >= 2)
                .map(|(w, ppm)| {
                    sum += ppm as u64;
                    (w, sum)
                })
                .collect()
        };
        let (own, guest) = (pick(writes), pick(other(writes)));
        let mut seed = 0x2545_f491_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let (mut wrong, mut total) = (0, 0);
        for _ in 0..3000 {
            let mut keyboard = if starts_on == "ru" { "ru" } else { "uk" };
            let mut line = String::new();
            for _ in 0..10 {
                let (pool, lang) = if next(100) < foreign as u64 { (&guest, other(writes)) } else { (&own, writes) };
                let at = next(pool.last().unwrap().1);
                let word = &pool[pool.partition_point(|(_, sum)| *sum <= at)].0;
                let mut typed = if lang == keyboard { word.clone() } else { keys(word, keyboard) };
                let target = if keyboard == "ru" { "uk" } else { "ru" };
                let fixed = keys(&typed, target);
                let lean = lean(
                    &line,
                    profiles::lookup(keyboard).unwrap(),
                    profiles::lookup(target).unwrap(),
                );
                if fixed != typed && swap_allowed(&typed, &fixed, target, lean, known) {
                    typed = fixed;
                    if after(keyboard, target, lean) {
                        keyboard = target;
                    }
                }
                wrong += usize::from(&typed != word);
                total += 1;
                line.push_str(&typed);
                line.push(' ');
            }
        }
        100.0 * wrong as f32 / total as f32
    }

    fn policy(from: &str, to: &str, lean: f32) -> bool {
        keyboard_after((from, false), (to, true), None, lean)
    }

    // Russian on the Ukrainian keyboard has to move to the Russian one.
    #[test]
    fn the_wrong_cyrillic_keyboard_is_left() {
        for (writes, starts) in [("ru", "uk"), ("uk", "ru")] {
            let stays = typing_errors(writes, starts, 0, |_, _, _| false);
            let now = typing_errors(writes, starts, 0, policy);
            assert!(now < stays * 0.85, "{writes} on {starts}: {now:.2} vs {stays:.2}");
        }
    }

    // Surzhik: a few words of the other language must not cost the main one.
    #[test]
    fn a_mixed_line_mostly_keeps_the_right_keyboard() {
        for foreign in [10, 25] {
            let stays = typing_errors("ru", "ru", foreign, |_, _, _| false);
            let always = typing_errors("ru", "ru", foreign, |_, _, _| true);
            let now = typing_errors("ru", "ru", foreign, policy);
            assert!(now < always * 0.85, "{foreign}%: {now:.2} vs {always:.2}");
            assert!(now < stays + 0.75, "{foreign}%: {now:.2} vs {stays:.2}");
        }
    }

    #[test]
    fn tables_have_no_cross_language_leakage() {
        for lang in ["ru", "uk"] {
            let rows = profiles::conversation(lang);
            assert!(rows.len() > 10_000, "{lang}");
            for (word, _) in rows {
                assert!(!word.chars().any(|c| missing(lang).contains(&c)), "{lang} {word}");
                let latin = word.chars().any(|c| c.is_ascii_alphabetic());
                let cyr = word.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
                assert!(!(latin && cyr), "{lang} {word}");
            }
        }
    }
}
