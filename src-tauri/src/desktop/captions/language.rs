//! Which language a caption session is in, and whether a phrase leaves it.
//!
//! Recognizers that pick the language themselves pick it for each phrase alone, so one unclear
//! English phrase comes out as "Что ты слышишь?" between English neighbours. The neighbours know
//! better. Measured in docs/caption-noise.md.
use crate::translate::CODES;
use std::collections::VecDeque;
use whatlang::{Detector, Lang, Script};

/// Characters of recent captions that decide the language. A real change of language outweighs the
/// old one within a few phrases.
const RECENT: usize = 200;
/// Characters one phrase adds to them, so that a single long phrase cannot move the session.
const PHRASE: usize = 60;
/// Phrases during which a clearly heard one vouches for others in its language.
const VOUCH: usize = 8;
/// Hidden phrases in a row that count as a change of language.
const HIDDEN: usize = 2;
/// Letters needed before the recent captions say anything.
const ENOUGH: usize = 20;

/// The name the translators use.
fn name(lang: Lang) -> Option<&'static str> {
    let name = match lang {
        Lang::Eng => "English (US)",
        Lang::Cmn => "Chinese (Simplified)",
        Lang::Nob => "Norwegian",
        Lang::Slv => "Slovenian",
        Lang::Tgl => "Filipino",
        other => other.eng_name(),
    };
    CODES.iter().map(|(known, _)| *known).find(|known| *known == name)
}

pub(super) fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

fn merged(script: Script) -> Script {
    // Japanese mixes three scripts, so neighbouring phrases can differ in the main one.
    if matches!(script, Script::Hiragana | Script::Katakana) { Script::Mandarin } else { script }
}

fn script(text: &str) -> Option<Script> {
    whatlang::detect_script(text).map(merged)
}

fn detect(text: &str) -> Option<Lang> {
    whatlang::detect(text).filter(|found| found.is_reliable()).map(|found| found.lang())
}

/// Whether another language explains the text clearly better than the expected one. Naming the
/// language of a few words fails too often, choosing between two does not.
fn fits_better(text: &str, expected: Lang) -> bool {
    whatlang::detect_lang(text).filter(|&found| found != expected).is_some_and(|found| {
        Detector::with_allowlist(vec![expected, found]).detect(text)
            .is_some_and(|best| best.lang() == found && best.is_reliable())
    })
}

/// Follows one session. A language the user chose stays, "auto" follows the recent captions.
pub(in crate::desktop) struct Language {
    chosen: bool,
    script: Option<Script>,
    lang: Option<Lang>,
    recent: VecDeque<String>,
    /// The last phrases, with the text of those that were heard clearly.
    clear: VecDeque<Option<String>>,
    /// Phrases hidden since the last shown one.
    hidden: Vec<String>,
}

impl Language {
    pub(in crate::desktop) fn new(code: &str) -> Self {
        // Serbian is written in two scripts. A language the detector does not know has none here.
        let lang = crate::translate::speech_language(code).and_then(|chosen| {
            Lang::all().iter().copied().find(|&lang| lang != Lang::Srp && name(lang) == Some(chosen))
        });
        let script = lang.and_then(|lang| {
            Script::all().iter().copied().find(|script| script.langs().contains(&lang)).map(merged)
        });
        Self { chosen: code != "auto", script, lang, recent: VecDeque::new(),
            clear: VecDeque::new(), hidden: Vec::new() }
    }

    /// Whether the phrase is in another language than its session. Ask before `follow`.
    pub(in crate::desktop) fn left_by(&self, text: &str) -> bool {
        let (Some(expected), Some(written)) = (self.script, script(text)) else { return false };
        // In a bilingual conversation each language has clear phrases that speak for the unclear ones.
        if self.clear.iter().flatten().any(|clear| self.vouches(clear, written, text)) {
            return false;
        }
        // Recognizers mix Russian, Ukrainian and Belarusian inside right captions, so Cyrillic
        // text always stays in a Cyrillic session.
        written != expected || (written == Script::Latin
            && self.lang.is_some_and(|lang| fits_better(text, lang)))
    }

    fn vouches(&self, clear: &str, written: Script, text: &str) -> bool {
        if script(clear) != Some(written) {
            return false;
        }
        let Some(session) = self.lang.filter(|_| written == Script::Latin) else { return true };
        if self.script != Some(Script::Latin) {
            return true;
        }
        // The clear phrase has to be in another language itself, and explain this one better.
        whatlang::detect_lang(clear).is_some_and(|other| fits_better(clear, session)
            && Detector::with_allowlist(vec![session, other]).detect_lang(text) == Some(other))
    }

    /// `shown`: the phrase became a caption. `clear`: it was also long and surely recognized.
    pub(in crate::desktop) fn follow(&mut self, text: &str, shown: bool, clear: bool) {
        if self.chosen || letters(text) == 0 {
            return;
        }
        self.clear.push_back(clear.then(|| text.to_owned()));
        if self.clear.len() > VOUCH {
            self.clear.pop_front();
        }
        // One hidden phrase is a slip. Several in a row mean that the session itself is wrong.
        let phrase = text.chars().take(PHRASE).collect();
        if shown {
            self.hidden.clear();
            self.recent.push_back(phrase);
        } else {
            self.hidden.push(phrase);
            if self.hidden.len() < HIDDEN {
                return;
            }
            self.recent.extend(self.hidden.drain(..));
        }
        while self.recent.iter().map(|text| text.chars().count()).sum::<usize>() > RECENT {
            self.recent.pop_front();
        }
        let text = self.recent.iter().map(String::as_str).collect::<Vec<_>>().join(" ");
        if letters(&text) >= ENOUGH {
            let written = script(&text);
            if written != self.script {
                self.lang = None;
            }
            self.script = written;
            self.lang = detect(&text).or(self.lang);
        }
    }

    /// The language to translate a phrase from, when the translator cannot use what the phrase alone
    /// looks like. Any language it does know is left to its own guess.
    pub(in crate::desktop) fn source(&self, text: &str) -> Option<&'static str> {
        if self.script != Some(Script::Latin) || self.left_by(text) {
            return None;
        }
        let known = |lang: Lang| matches!(lang, Lang::Eng | Lang::Cmn)
            || CODES.iter().any(|(name, _)| *name == lang.eng_name());
        whatlang::detect_lang(text).filter(|&guess| !known(guess))?;
        self.lang.and_then(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(code: &str, phrases: &[&str]) -> Language {
        let mut language = Language::new(code);
        for phrase in phrases { language.follow(phrase, true, false); }
        language
    }

    const ENGLISH: [&str; 4] = [
        "We gotta go in the water, bro.", "You can use it.", "She said the deal was only for me.",
        "There is no way that this is happening right now.",
    ];

    #[test]
    fn a_phrase_in_another_language_stands_out_from_its_neighbours() {
        // Recognizers wrote these for English streams.
        let language = session("auto", &ENGLISH);
        for text in ["Что ты слышишь?", "감사합니다.", "哟哟", "Già vi siete tre!", "Dziękuję.",
            "Helemaal met zijn bro come on."] {
            assert!(language.left_by(text), "{text}");
        }
        // Alone the detector takes the first ones for Shona, Catalan and Finnish.
        for text in ["Bro, I'm not bro check!", "What happens if our problems? What did I do?",
            "Save up to two million dollars.", "Lucia!", "12", "..."] {
            assert!(!language.left_by(text), "{text}");
        }
    }

    #[test]
    fn related_languages_stay_in_one_session() {
        let language = session("auto", &["Экономичного общего вероба.", "Миротворцами были викликаны.",
            "Даниэль заявил, что вспышка была вызвана."]);
        assert!(!language.left_by("Рослини продукують кисень, яким дихає людина."));
        assert!(!session("uk", &[]).left_by("Регби, велоспорт"));
    }

    #[test]
    fn nothing_stands_out_before_the_session_has_a_language() {
        for phrases in [&[][..], &["Oh."]] {
            assert!(!session("auto", phrases).left_by("Что ты слышишь?"));
        }
    }

    #[test]
    fn auto_follows_a_real_change_of_language() {
        let mut language = session("auto", &ENGLISH);
        language.follow("Причиной дебатов стали разногласия относительно затрат на восстановление зданий после урагана.", true, false);
        assert!(!language.left_by("All right."), "one phrase must not move the session");
        assert!(language.left_by("Что ты слышишь?"));
        for text in ["Причиной дебатов стали разногласия.", "В различных местах Рима были установлены",
            "большие телевизионные экраны с помощью", "которых люди могли наблюдать за церемонией."] {
            language.follow(text, true, false);
        }
        assert!(!language.left_by("Каждый этап истории Китая"));
        assert!(language.left_by("All right."));
    }

    #[test]
    fn a_chosen_language_never_moves() {
        let russian = "Причиной дебатов стали разногласия относительно затрат.";
        let language = session("en", &[russian; 9]);
        assert!(language.left_by(russian));
        assert!(!language.left_by("All right."));
        // Serbian has two scripts and Albanian is unknown to the detector: leave every phrase alone.
        for code in ["sr", "sq"] {
            assert!(!session(code, &ENGLISH).left_by(russian));
            assert!(!session(code, &ENGLISH).left_by("All right."));
        }
    }

    #[test]
    fn japanese_and_chinese_characters_share_a_session() {
        let language = session("ja", &[]);
        for text in ["大丈夫", "ありがとう", "コーヒー"] {
            assert!(!language.left_by(text), "{text}");
        }
        assert!(language.left_by("감사합니다"));
    }

    #[test]
    fn translation_starts_from_the_session_language() {
        let language = session("auto", &ENGLISH);
        // The guess is Javanese, which the translator does not know.
                assert_eq!(language.source("take a bad turn and you hit a civilian."), Some("English (US)"));
        // A guess the translator knows stays, it may be right. This one is Catalan.
        assert_eq!(language.source("What? Can I answer his question?"), None);
        assert_eq!(language.source("Что ты слышишь?"), None);
        assert_eq!(language.source("Nein, Pull Scheiße!"), None);
        assert_eq!(session("auto", &[]).source("Yes."), None);
        let russian = session("auto", &["Причиной дебатов стали разногласия относительно затрат."]);
        assert_eq!(russian.source("Є такі."), None);
    }

    #[test]
    fn only_languages_unknown_to_the_detector_have_no_name() {
        let named = |known: &str| Lang::all().iter().any(|&lang| name(lang) == Some(known));
        let missing: Vec<_> = CODES.iter().map(|(known, _)| *known).filter(|known| !named(known)).collect();
        assert_eq!(missing, ["English (UK)", "Chinese (Traditional)", "Kazakh", "Albanian", "Bosnian",
            "Icelandic", "Malay", "Swahili"]);
    }

    /// Runs phrases with their confidence through the rule and returns those that were hidden.
    fn hidden<'a>(phrases: &[(&'a str, f32)]) -> Vec<&'a str> {
        let mut language = Language::new("auto");
        phrases.iter().filter(|(text, confidence)| {
            let sure = *confidence >= 0.75;
            let shown = !language.left_by(text) || sure;
            language.follow(text, shown, sure && letters(text) >= 12);
            !shown
        }).map(|(text, _)| *text).collect()
    }

    const E: [&str; 3] = ["She said that the deal was only for me and nobody else here.",
        "There is no way that this is happening to us right now, man.", "What do you think about the new house that they bought?"];
    const R: [&str; 3] = ["Причиной дебатов стали разногласия относительно всех затрат.",
        "В различных местах Рима были установлены большие экраны.", "Каждый этап истории Китая был особой династией правителей."];
    const S: [&str; 3] = ["No me puedo creer que esto nos esté pasando ahora mismo, tío.",
        "¿Qué piensas de la casa nueva que compraron tus hermanos?", "Ella dijo que el trato era solamente para mí y para nadie más."];

    #[test]
    fn alternating_languages_keep_their_unsure_phrases() {
        for other in [R, S] {
            let turns = [(E[0], 0.9), (other[0], 0.9), (E[1], 0.5), (other[1], 0.5), (E[2], 0.5),
                (other[2], 0.5), (E[0], 0.5), (other[0], 0.5)];
            assert!(hidden(&turns).is_empty(), "{:?}", hidden(&turns));
        }
    }

    #[test]
    fn a_conversation_with_short_turns_keeps_both_speakers() {
        let turns = [("Where are you going now?", 0.9), ("Я иду домой, а ты?", 0.9), ("Me too.", 0.5),
            ("Хорошо.", 0.5), ("See you.", 0.4), ("Давай, пока.", 0.4), ("Bye.", 0.5), ("Пока!", 0.5)];
        assert!(hidden(&turns).is_empty(), "{:?}", hidden(&turns));
    }

    #[test]
    fn unsure_phrases_do_not_open_the_door_to_more() {
        let turns = [(E[0], 0.9), (E[1], 0.9), (E[2], 0.9), ("Что ты слышишь?", 0.5), (E[0], 0.5), ("Пока!", 0.5),
            (E[1], 0.5), ("Già vi siete tre!", 0.7), (E[2], 0.5)];
        assert_eq!(hidden(&turns), ["Что ты слышишь?", "Пока!", "Già vi siete tre!"]);
    }

    #[test]
    fn one_hidden_phrase_does_not_move_a_young_session() {
        let turns = [("We gotta go in the water now.", 0.6), (R[0], 0.5), ("You can use it.", 0.5), (R[1], 0.5)];
        assert_eq!(hidden(&turns), [R[0], R[1]]);
    }

    #[test]
    fn a_wrong_first_phrase_is_left_behind() {
        // One clear phrase is enough, and without any the second hidden one moves the session.
        assert_eq!(hidden(&[(R[0], 0.5), (E[0], 0.9), (E[1], 0.5), (E[2], 0.5)]), [""; 0]);
        assert_eq!(hidden(&[(R[0], 0.5), (E[0], 0.5), (E[1], 0.5), (E[2], 0.5), (E[0], 0.5)]), [E[0], E[1]]);
    }
}
