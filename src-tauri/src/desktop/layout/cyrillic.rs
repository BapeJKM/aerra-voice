//! Russian and Ukrainian share the same physical keys (ы/і, э/є, ъ/ї), so the
//! same keystrokes are a word in one language and noise in the other. These
//! rules decide every RU<->UK rewrite as a class, without word lists:
//! a word in either language is never rewritten, an output word uses one
//! alphabet, and the user, not the fixer, owns the Russian/Ukrainian keyboard.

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
/// Unknown evidence keeps the text as typed.
pub(super) fn swap_allowed(
    old: &str,
    new: &str,
    target: &str,
    mut known: impl FnMut(&str, &str) -> Option<bool>,
) -> bool {
    single_script(target, new)
        && known("ru", old) == Some(false)
        && known("uk", old) == Some(false)
        && known(target, new) == Some(true)
}

/// The keyboard to leave after an edit. A RU<->UK edit keeps the user's
/// keyboard: switching would make Windows type the other language's letters
/// into the next words. An edit into Cyrillic from another layout returns to
/// the Cyrillic keyboard the user last typed on, when known.
pub(super) fn keyboard_after<L: Copy>(from: (&str, L), chosen: (&str, L), home: Option<L>) -> L {
    if pair(from.0, chosen.0) {
        return from.1;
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
        let table = profiles::lookup(lang).unwrap().observation(word);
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
                    let got = keyboard_after((from, 1), (chosen, 2), home);
                    let want = if pair(from, chosen) {
                        1
                    } else if cyrillic(chosen) && home.is_some() {
                        9
                    } else {
                        2
                    };
                    assert_eq!(got, want, "{from}->{chosen} home {home:?}");
                    // Never move between the Russian and Ukrainian keyboards.
                    assert!(!(pair(from, chosen) && got != 1));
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
                assert!(!swap_allowed(word, &keys(word, target), target, known), "{word}");
                let typed = keys(word, target);
                if known(target, &typed) == Some(true) {
                    assert!(!swap_allowed(&typed, word, lang, known), "{typed}");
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
            assert!(!swap_allowed(ru, uk, "uk", known), "{ru}");
            assert!(!swap_allowed(uk, ru, "ru", known), "{uk}");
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
                    assert!(swap_allowed(&typed, &word, lang, known), "{typed}");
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
                    if swap_allowed(old, new, target, known) {
                        assert!(single_script(target, new), "{new}");
                        assert!(known("ru", old) == Some(false) && known("uk", old) == Some(false));
                    }
                }
            }
        }
    }

    // A surzhik writer on the Russian keyboard: Russian words come out intact,
    // Ukrainian words come out as Russian-key noise and are restored when that
    // noise is a word in neither language. The keyboard never changes.
    #[test]
    fn surzhik_lines_keep_the_keyboard_and_valid_words() {
        let ru = swappable("ru");
        let uk = swappable("uk");
        let mut seed = 0x2545_f491_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % n
        };
        let (mut checked, mut fixed) = (0, 0);
        for _ in 0..1000 {
            let mut keyboard = "ru";
            for _ in 0..8 {
                let (word, lang) = if next(2) == 0 {
                    (&ru[next(ru.len())], "ru")
                } else {
                    (&uk[next(uk.len())], "uk")
                };
                let typed = if lang == keyboard { word.clone() } else { keys(word, keyboard) };
                let target = other(keyboard);
                let candidate = keys(&typed, target);
                let output = if swap_allowed(&typed, &candidate, target, known) {
                    keyboard = keyboard_after((keyboard, keyboard), (target, target), Some("ru"));
                    candidate
                } else {
                    typed.clone()
                };
                assert_eq!(keyboard, "ru");
                if lang == "ru" {
                    assert_eq!(&output, word);
                } else if known("ru", &typed) == Some(false) && known("uk", &typed) == Some(false) {
                    assert_eq!(&output, word);
                    fixed += 1;
                }
                checked += 1;
            }
        }
        assert_eq!(checked, 8000);
        assert!(fixed > 0);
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
