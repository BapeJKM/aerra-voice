//! Local spelling only. Never send process identity, candidate terms or prior
//! text to an editor. The window can strengthen a weak cue, never supply one.
use crate::settings::Settings;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) enum Profile {
    Development,
    Chat,
    Mail,
    Notes,
    Terminal,
    #[default]
    Unknown,
}

struct Term {
    spoken: &'static [&'static str],
    spelling: &'static str,
    strong: &'static str,
    weak: &'static str,
    links: &'static str,
    adjacent: bool,
}

// Exact cue words in the preceding phrase. Keep ordinary senses out of the
// weak set (a delivery, a port or a package alone says very little).
const DEVELOPMENT: &[Term] = &[
    Term {
        spoken: &["карго"],
        spelling: "Cargo",
        links: "через в у",
        adjacent: true,
        strong: "зависимости зависимостей залежності залежностей крейт крейты крейти rust раст",
        weak: "сборку сборка збірку збірка",
    },
    Term {
        spoken: &["гитхаб", "гітхаб", "гитхабе", "гітхабі", "github"],
        spelling: "GitHub",
        links: "на в у из з",
        adjacent: true,
        strong: "репозиторий репозитория репозиторій коммит коміт репо",
        weak: "проект проєкт код",
    },
    Term {
        spoken: &["докер", "докере", "докері"],
        spelling: "Docker",
        links: "в у через для",
        adjacent: false,
        strong: "контейнер контейнеры контейнери микросервис мікросервіс",
        weak: "образ образа сервис сервіс",
    },
    Term {
        spoken: &["пайтон", "пітон", "питон", "питоне", "пітоні"],
        spelling: "Python",
        links: "на для",
        adjacent: false,
        strong: "скрипт интерпретатор інтерпретатор",
        weak: "код модуль",
    },
];
const GENERAL: &[Term] = &[
    Term {
        spoken: &["пдф", "pdf"],
        spelling: "PDF",
        links: "в у как як",
        adjacent: true,
        strong: "файл документ формат формате форматі",
        weak: "вложение вкладення приложи прикрепи прикріпи",
    },
    Term {
        spoken: &["смс", "sms"],
        spelling: "SMS",
        links: "по через",
        adjacent: true,
        strong: "отправить отправь отправил пришли надішли надіслати",
        weak: "ответь напиши відповідай",
    },
];
const FREIGHT: &str = "груз груза грузом грузы вантаж вантажі посылку посылка доставку доставка доставки перевезти отправили відправили порт порту судно судна таможня таможню митницю";
const MAX_TERMS: usize = 3;

fn literal(token: &str) -> bool {
    let token = token.trim_end_matches(['.', ',', '!', '?', ';', ':']);
    token.contains(['.', ',', '!', '?', ';', ':'])
        && !token
            .chars()
            .all(|c| c.is_ascii_digit() || ":.,".contains(c))
}

fn cue(words: &[&str], list: &str) -> bool {
    list.split_ascii_whitespace().any(|w| words.contains(&w))
}

impl Term {
    fn supported(&self, tokens: &[&str], boost: bool) -> bool {
        let Some((last, before)) = tokens.split_last() else {
            return false;
        };
        let cue_word = if self
            .links
            .split_ascii_whitespace()
            .any(|link| link == *last)
        {
            let Some(word) = before.last() else {
                return false;
            };
            word
        } else if self.adjacent {
            last
        } else {
            return false;
        };
        cue(&[*cue_word], self.strong) || boost && cue(&[*cue_word], self.weak)
    }

    fn reserved(&self, settings: &Settings) -> bool {
        settings.spelling(false).iter().any(|entry| {
            entry.split(|c: char| !c.is_alphanumeric()).any(|w| {
                w.eq_ignore_ascii_case(self.spelling)
                    || self.spoken.contains(&w.to_lowercase().as_str())
            })
        })
    }
}

impl Profile {
    pub fn classify(exe: &str, excluded: &[String]) -> Self {
        if excluded.iter().any(|name| name.eq_ignore_ascii_case(exe)) {
            return Self::Unknown;
        }
        match exe {
            "cursor.exe" | "code.exe" | "devenv.exe" | "idea64.exe" | "pycharm64.exe"
            | "rustrover64.exe" => Self::Development,
            "telegram.exe" | "discord.exe" | "slack.exe" | "whatsapp.exe" | "ms-teams.exe" => {
                Self::Chat
            }
            "outlook.exe" | "olk.exe" | "thunderbird.exe" => Self::Mail,
            "obsidian.exe" | "notepad.exe" | "onenote.exe" | "notion.exe" => Self::Notes,
            "windowsterminal.exe" | "cmd.exe" | "powershell.exe" | "pwsh.exe" | "conhost.exe" => {
                Self::Terminal
            }
            _ => Self::Unknown,
        }
    }

    // Work on completed Clean output after explicit spelling and snippets.
    // Avoid reinterpreting a command, identifier, quoted term or address.
    #[cfg(test)]
    pub fn apply(self, text: String, s: &Settings) -> String {
        self.correct(&text, s).unwrap_or(text)
    }

    pub fn correct(self, text: &str, s: &Settings) -> Option<String> {
        if matches!(self, Self::Unknown | Self::Terminal)
            || !s.use_dictionary
            || !s.translate.sharing.valid()
            || s.caption_session
            || s.translate_audio
            || (!s.basic_cleanup_active() && !s.ai_cleanup.enabled)
            || (s.ai_cleanup.enabled && s.ai_cleanup.prompt.is_some())
            || text.len() > 1024
            || text
                .chars()
                .any(|c| !c.is_alphanumeric() && !" .,!?;:".contains(c))
            || text.split_whitespace().any(literal)
            || s.snippets
                .iter()
                .any(|entry| !entry.text.is_empty() && text.contains(&entry.text))
        {
            return None;
        }

        let mut edits = Vec::new();
        let mut start = 0;
        for clause in text.split_inclusive(['.', ',', '!', '?', ';', ':']) {
            let content = clause.trim_end_matches(['.', ',', '!', '?', ';', ':']);
            let lower = content.to_lowercase();
            let words: Vec<_> = lower.split_whitespace().collect();
            let freight = cue(&words, FREIGHT)
                || words
                    .windows(2)
                    .any(|w| w == ["зависимости", "от"] || w == ["залежності", "від"]);
            let mut offset = 0;
            for (i, word) in content.split_whitespace().enumerate() {
                let pos = offset + content[offset..].find(word).unwrap();
                offset = pos + word.len();
                let nearby = &words[..i];
                let sets = [
                    (
                        if freight { &[][..] } else { DEVELOPMENT },
                        self == Self::Development,
                    ),
                    (GENERAL, matches!(self, Self::Chat | Self::Mail)),
                ];
                let Some(term) = sets.into_iter().find_map(|(terms, boost)| {
                    terms
                        .iter()
                        .find(|term| term.spoken.contains(&word) && term.supported(nearby, boost))
                }) else {
                    continue;
                };
                if term.reserved(s) {
                    continue;
                }
                edits.push((start + pos..start + pos + word.len(), term.spelling));
                if edits.len() > MAX_TERMS {
                    return None;
                }
            }
            start += clause.len();
        }
        if edits.is_empty() {
            return None;
        }
        let mut result = text.to_owned();
        for (range, value) in edits.into_iter().rev() {
            result.replace_range(range, value);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Profile::*;

    fn empty() -> Settings {
        Settings {
            dictionary: vec![],
            snippets: vec![],
            ..Settings::default()
        }
    }

    #[test]
    fn topic_outweighs_window() {
        for p in [Development, Chat, Mail, Notes] {
            for (raw, expected) in [
                (
                    "Обновить зависимости через карго.",
                    "Обновить зависимости через Cargo.",
                ),
                (
                    "Не обновляй зависимости через карго до 17:00.",
                    "Не обновляй зависимости через Cargo до 17:00.",
                ),
                (
                    "Онови залежності через карго.",
                    "Онови залежності через Cargo.",
                ),
                (
                    "Проверь репозиторий на гитхаб.",
                    "Проверь репозиторий на GitHub.",
                ),
                ("Запусти контейнер в докер.", "Запусти контейнер в Docker."),
                ("Пришли документ в пдф.", "Пришли документ в PDF."),
                ("Отправь смс на номер 120.", "Отправь SMS на номер 120."),
            ] {
                assert_eq!(p.apply(raw.into(), &empty()), expected);
            }
        }
    }

    #[test]
    fn preserve_uncertainty_and_literals() {
        for p in [Development, Chat, Mail, Notes, Terminal, Unknown] {
            for raw in [
                "Отправили груз через карго.",
                "В зависимости от цены отправим через карго.",
                "Проверь карго.",
                "Докер разгружает контейнер.",
                "Салат из редиса.",
                "Проверь зависимости. Отправим через карго.",
                "В зависимости от карго.",
                "Обновить зависимости через Карго Иванова.",
                "cargo build --release",
                "cargo update",
                concat!("git ", "commit github"),
                "git send sms",
                "Контейнер разгрузил докер.",
                "Этот контейнер разгружает докер.",
                "Напиши скрипт о питоне.",
                "Посмотри на зависимости и купи брюки карго.",
                "git push origin main",
                "fn cargo() {}",
                "C:\\src\\cargo",
                "Обновить зависимости в /opt/карго",
                "Обновить зависимости карго.lock",
                "Обновить зависимости через @карго",
                "Обновить зависимости через «карго».",
                "Обновить зависимости через карго-2.",
                "Обновить зависимости через карго42.",
                "Update cargo dependencies.",
                "Do not ship cargo.",
                "Не трогай 1.20.",
            ] {
                assert_eq!(p.apply(raw.into(), &empty()), raw);
            }
        }
    }

    #[test]
    fn exact_process_only_and_weak_evidence() {
        for (exe, p) in [
            ("cursor.exe", Development),
            ("telegram.exe", Chat),
            ("outlook.exe", Mail),
            ("obsidian.exe", Notes),
            ("windowsterminal.exe", Terminal),
            ("chrome.exe", Unknown),
            ("mycursor.exe", Unknown),
            ("", Unknown),
        ] {
            assert_eq!(Profile::classify(exe, &[]), p);
            assert_eq!(Profile::classify(exe, &[exe.to_uppercase()]), Unknown);
            let weak = "Проверь проект на гитхаб.";
            assert_eq!(
                p.apply(weak.into(), &empty()),
                if p == Development {
                    "Проверь проект на GitHub."
                } else {
                    weak
                }
            );
            let attach = "Прикрепи пдф.";
            assert_eq!(
                p.apply(attach.into(), &empty()),
                if matches!(p, Chat | Mail) {
                    "Прикрепи PDF."
                } else {
                    attach
                }
            );
            if matches!(p, Unknown | Terminal) {
                let raw = "Обнови зависимости через карго.";
                assert_eq!(p.apply(raw.into(), &empty()), raw);
            }
        }
    }

    #[test]
    fn explicit_choices_and_other_sessions_win() {
        let raw = "Обнови зависимости через карго.";
        let mut s = empty();
        s.ai_cleanup.enabled = true;
        s.ai_cleanup.prompt = Some("Keep the transcript.".into());
        assert_eq!(Development.apply(raw.into(), &s), raw);
        s.ai_cleanup.prompt = None;
        s.save_history = false;
        assert_eq!(
            Chat.apply(raw.into(), &s),
            "Обнови зависимости через Cargo."
        );
        for disabled in [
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
                ..empty()
            },
            Settings {
                dictionary: vec!["карго".into()],
                ..s.clone()
            },
            Settings {
                dictionary: vec!["через карго.".into()],
                ..s.clone()
            },
            Settings {
                dictionary: vec!["CARGO".into()],
                ..s.clone()
            },
            Settings {
                snippets: vec![crate::settings::Snippet {
                    trigger: "abc".into(),
                    text: raw.into(),
                }],
                ..s.clone()
            },
        ] {
            assert_eq!(Development.apply(raw.into(), &disabled), raw);
        }
    }

    #[test]
    fn bounded_and_stable_across_clauses() {
        let raw = "Формат пдф. Отправь смс. Скрипт на питоне.";
        let out = Notes.apply(raw.into(), &empty());
        assert_eq!(out, "Формат PDF. Отправь SMS. Скрипт на Python.");
        assert_eq!(Notes.apply(out.clone(), &empty()), out);
        let long = raw.repeat(2);
        // Keep punctuation-separated identifiers intact.
        assert_eq!(Chat.apply(long.clone(), &empty()), long);
        let over = format!("{raw} {raw}");
        assert_eq!(Chat.apply(over.clone(), &empty()), over);
    }
}
