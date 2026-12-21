use crate::settings::{atomic_write, Engine};
use chrono::{Duration, Local, LocalResult, TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ITEMS: usize = 500;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub ts: f64,
    pub text: String,
    pub words: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_ms: Option<u64>,
    pub engine: Engine,
    #[serde(default)]
    pub paste_failed: bool,
    /// "translation" for translate mode; `text` is then the translation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// What made the entry: dictation, voice_translation, translate, show or quick.
    /// Entries saved before this field get one from `kind` and `audio_ms` when loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The recognized text before AI cleanup changed it, kept to judge the cleanup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correction_scope: Option<[String; 2]>,
    /// Live translations of one draft in the Translate window share a group; a newer one replaces
    /// the older, so history keeps the finished text, not every pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// Actions that come from speaking, the ones Home's word counts are about.
pub const SPOKEN: [&str; 2] = ["dictation", "voice_translation"];

impl Item {
    pub fn new(text: String, engine: Engine) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            ts: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
            audio_ms: None,
            words: text.split_whitespace().count(),
            text,
            engine,
            paste_failed: false,
            kind: None,
            source_text: None,
            target: None,
            detected: None,
            style: None,
            action: Some("dictation".into()),
            raw_text: None,
            correction_scope: None,
            group: None,
        }
    }

    /// The stored action, or the one an older entry implies.
    pub fn action(&self) -> &str {
        match (self.action.as_deref(), self.kind.as_deref()) {
            (Some(action), _) => action,
            (None, Some("translation")) if self.audio_ms.is_some() => "voice_translation",
            (None, Some("translation")) => "translate",
            _ => "dictation",
        }
    }

    pub fn is_spoken(&self) -> bool {
        SPOKEN.contains(&self.action())
    }

    pub fn translation(
        text: String,
        source_text: String,
        target: String,
        detected: Option<String>,
        style: String,
        engine: Engine,
        action: &str,
    ) -> Self {
        Self {
            action: Some(action.into()),
            kind: Some("translation".into()),
            source_text: Some(source_text),
            target: Some(target),
            detected,
            style: Some(style),
            ..Self::new(text, engine)
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Stats {
    pub words_today: usize,
    pub words_week: usize,
    pub words_total: usize,
    pub dictations_total: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Retention {
    #[default]
    Forever,
    Day,
    Week,
    Month,
}

pub struct History {
    retention: Retention,
    dirty: bool,
    path: PathBuf,
    items: Vec<Item>,
    retry_from: Option<PathBuf>,
}

impl History {
    pub fn pending(root: &Path, legacy: &Path) -> Self {
        Self {
            retention: Retention::Forever,
            dirty: false,
            path: root.join("history.jsonl"),
            items: Vec::new(),
            retry_from: Some(legacy.to_owned()),
        }
    }
    pub fn open(root: &Path, legacy: &Path) -> io::Result<Self> {
        let path = root.join("history.jsonl");
        let mut imported = false;
        let items = match fs::read_to_string(&path) {
            Ok(data) => data
                .lines()
                .filter_map(|line| serde_json::from_str::<Item>(line).ok())
                .filter(|item| !item.text.is_empty())
                .collect(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let legacy_path = legacy.join("history.jsonl");
                match fs::read_to_string(legacy_path) {
                    Ok(data) => {
                        imported = true;
                        import_legacy(&data)
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let mut items: Vec<Item> = items;
        for item in &mut items {
            item.action = Some(item.action().to_owned());
        }
        let mut history = Self {
            retention: Retention::Forever,
            dirty: false,
            path,
            items,
            retry_from: None,
        };
        history.trim();
        if imported {
            history.save()?;
        }
        Ok(history)
    }

    pub fn needs_reload(&self) -> bool {
        self.retry_from.is_some()
    }

    fn reload(&mut self) -> io::Result<()> {
        if let Some(legacy) = &self.retry_from {
            let mut loaded = Self::open(self.path.parent().unwrap(), legacy)?;
            loaded.items.append(&mut self.items);
            loaded.retention = self.retention;
            *self = loaded;
        }
        Ok(())
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub fn recent(&self, limit: usize) -> Vec<Item> {
        self.page(0, limit)
    }

    pub fn page(&self, offset: usize, limit: usize) -> Vec<Item> {
        self.items.iter().rev().skip(offset).take(limit).cloned().collect()
    }

    pub fn translations(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().rev().filter(|i| i.kind.as_deref() == Some("translation")
            && i.source_text.is_some() && i.target.is_some())
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn delivered(&self, id: &str) -> Option<&str> {
        self.items.iter().find(|item| item.id == id && !item.paste_failed && item.action() == "dictation")
            .map(|item| item.text.as_str())
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn correction_source(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id && i.correction_scope.is_some()
            && !i.paste_failed && i.kind.is_none() && i.action() == "dictation")
    }

    pub fn translation(&self, id: &str) -> Option<Item> {
        self.translations().find(|i| i.id == id).cloned()
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.expire(self.retention)
    }

    pub fn expire(&mut self, retention: Retention) -> io::Result<()> {
        self.retention = retention;
        self.reload()?;
        if retention != Retention::Forever {
            let count = self.items.len();
            self.trim();
            if count != self.items.len() {
                self.dirty = true;
            }
        }
        if self.dirty {
            self.save()?;
            self.dirty = false;
        }
        Ok(())
    }

    pub fn append(&mut self, item: Item) -> io::Result<()> {
        if let Some(group) = &item.group {
            // Requests can finish out of order: an entry started after this one already holds the
            // newer text of the draft, so this one is dropped.
            if self.items.iter().any(|old| old.group.as_ref() == Some(group) && old.ts > item.ts) {
                return Ok(());
            }
            self.items.retain(|old| old.group.as_ref() != Some(group));
        }
        self.items.push(item);
        self.reload()?;
        self.trim();
        self.save()
    }

    pub fn delete(&mut self, id: &str) -> io::Result<()> {
        self.reload()?;
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return Ok(());
        };
        let removed = self.items.remove(index);
        if let Err(error) = self.save() {
            self.items.insert(index, removed);
            return Err(error);
        }
        Ok(())
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.reload()?;
        let previous = std::mem::take(&mut self.items);
        if let Err(error) = self.save() {
            self.items = previous;
            return Err(error);
        }
        Ok(())
    }

    pub fn stats(&self) -> Stats {
        let now = Local::now();
        let start = now.date_naive().and_hms_opt(0, 0, 0).expect("midnight");
        let today = match Local.from_local_datetime(&start) {
            LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => time.timestamp() as f64,
            LocalResult::None => (now - Duration::hours(24)).timestamp() as f64,
        };
        let week = (now - Duration::days(7)).timestamp() as f64;
        let mut stats = Stats::default();
        // Home counts what was spoken; typed text sent to translation is not dictation.
        for item in self.items.iter().filter(|item| !item.paste_failed && item.is_spoken()) {
            stats.dictations_total += 1;
            stats.words_total += item.words;
            if item.ts >= week {
                stats.words_week += item.words;
            }
            if item.ts >= today {
                stats.words_today += item.words;
            }
        }
        stats
    }

    fn trim(&mut self) {
        let days = match self.retention {
            Retention::Forever => 0,
            Retention::Day => 1,
            Retention::Week => 7,
            Retention::Month => 30,
        };
        let cutoff = Local::now().timestamp() as f64 - days as f64 * 86400.0;
        let mut excess = self.items.iter().filter(|i| i.kind.as_deref() != Some("translation"))
            .count().saturating_sub(MAX_ITEMS);
        self.items.retain(|i| {
            if i.kind.as_deref() == Some("translation") {
                days == 0 || i.ts >= cutoff
            } else if excess > 0 {
                excess -= 1;
                false
            } else {
                true
            }
        });
    }

    fn save(&self) -> io::Result<()> {
        atomic_write(&self.path, |file| {
            for item in &self.items {
                serde_json::to_writer(&mut *file, item)?;
                file.write_all(b"\n")?;
            }
            Ok(())
        })
    }
}

fn import_legacy(data: &str) -> Vec<Item> {
    #[derive(Deserialize)]
    struct LegacyItem {
        ts: f64,
        text: String,
    }
    data.lines()
        .filter_map(|line| serde_json::from_str::<LegacyItem>(line).ok())
        .filter(|item| !item.text.trim().is_empty())
        .map(|record| {
            let mut item = Item::new(record.text, Engine::Local);
            item.ts = record.ts;
            item
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_pages_count_only_restorable_translations() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::open(dir.path(), dir.path()).unwrap();
        for word in ["old", "new"] {
            let item = Item::translation(word.into(), "Salut".into(), "English".into(),
                None, "chat".into(), Engine::Openrouter, "quick");
            h.append(item.clone()).unwrap();
            h.append(Item::new("private".into(), Engine::Local)).unwrap();
            h.items.push(Item { source_text: None, ..item });
        }
        let mut items = h.translations();
        assert_eq!(items.next().unwrap().text, "new");
        assert_eq!(items.next().unwrap().text, "old");
        assert!(items.next().is_none());
    }

    #[test]
    fn translations_outlive_the_dictation_cap_and_expire_only_by_choice() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::open(dir.path(), dir.path()).unwrap();
        let mut old = Item::translation("Hi".into(), "Salut".into(), "English".into(),
            None, "chat".into(), Engine::Openrouter, "quick");
        old.ts -= 8.0 * 86400.0;
        let id = old.id.clone();
        h.append(old).unwrap();
        h.items.extend((0..501).map(|_| Item::new("x".into(), Engine::Local)));
        h.append(Item::new("last".into(), Engine::Local)).unwrap();
        assert_eq!(h.page(500, 1)[0].id, id);
        h.expire(Retention::Month).unwrap();
        assert_eq!(h.translation(&id).unwrap().text, "Hi");
        h.expire(Retention::Week).unwrap();
        let h = History::open(dir.path(), dir.path()).unwrap();
        assert!(h.translation(&id).is_none());
        assert_eq!(h.recent(600).len(), 500);
    }

    #[test]
    fn a_live_draft_keeps_one_entry_per_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = History::open(dir.path(), dir.path()).unwrap();
        let live = |text: &str, group: Option<&str>| Item {
            group: group.map(str::to_owned),
            ..Item::translation(text.into(), text.into(), "German".into(), None, "chat".into(), Engine::Openrouter, "quick")
        };
        history.append(live("Hallo", Some("g1"))).unwrap();
        history.append(live("Hallo Welt", Some("g1"))).unwrap();
        history.append(live("Neu", Some("g2"))).unwrap();
        history.append(live("Enter", None)).unwrap();
        history.append(live("Enter", None)).unwrap();
        let texts: Vec<_> = History::open(dir.path(), dir.path()).unwrap().recent(10).into_iter().map(|i| i.text).collect();
        assert_eq!(texts, ["Enter", "Enter", "Neu", "Hallo Welt"]);
        // A slower reply to an older request of the draft never replaces the newer entry.
        let stale = Item { ts: 1.0, ..live("Hallo", Some("g1")) };
        history.append(stale).unwrap();
        let texts: Vec<_> = history.recent(10).into_iter().map(|i| i.text).collect();
        assert_eq!(texts, ["Enter", "Enter", "Neu", "Hallo Welt"]);
    }

    #[test]
    fn old_entries_get_an_action_and_only_speech_counts_as_words() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
        let lines = [
            format!(r#"{{"id":"a","text":"one two","engine":"local","ts":{now},"words":2}}"#),
            format!(r#"{{"id":"b","text":"three","engine":"openrouter","ts":{now},"words":1,"kind":"translation","audio_ms":900}}"#),
            format!(r#"{{"id":"c","text":"typed text here","engine":"openrouter","ts":{now},"words":3,"kind":"translation"}}"#),
        ];
        fs::write(root.join("history.jsonl"), lines.join("\n")).unwrap();
        let history = History::open(root, root).unwrap();
        let actions: Vec<_> = history.recent(3).iter().map(|i| i.action.clone().unwrap()).collect();
        assert_eq!(actions, ["translate", "voice_translation", "dictation"]);
        let stats = history.stats();
        assert_eq!((stats.dictations_total, stats.words_total, stats.words_today), (2, 3, 3));
        let quick = Item::translation("x".into(), "y".into(), "German".into(), None, "chat".into(), Engine::Openrouter, "quick");
        assert_eq!(quick.action(), "quick");
        assert!(!quick.is_spoken());
    }

    #[test]
    fn failed_pastes_are_recoverable_but_never_counted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("history.jsonl"),
            r#"{"id":"old","text":"old","engine":"local","ts":1.0,"words":1}"#,
        )
        .unwrap();
        let mut history = History::open(root, root).unwrap();
        let mut item = Item::new("recover this".into(), Engine::Local);
        item.paste_failed = true;
        history.append(item).unwrap();
        let history = History::open(root, root).unwrap();
        let recent = history.recent(1);
        assert!(recent[0].paste_failed);
        assert_eq!(recent[0].text, "recover this");
        let stats = history.stats();
        assert_eq!(
            (
                stats.dictations_total,
                stats.words_total,
                stats.words_today,
                stats.words_week
            ),
            (1, 1, 0, 0)
        );
    }

    #[test]
    fn failed_load_never_replaces_unread_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("history.jsonl");
        fs::create_dir(&path).unwrap();
        let mut h = History::pending(root, root);
        assert!(h.append(Item::new("queued".into(), Engine::Local)).is_err());
        assert!(h.clear().is_err());
        fs::remove_dir(&path).unwrap();
        fs::write(
            &path,
            serde_json::to_string(&Item::new("old".into(), Engine::Local)).unwrap(),
        )
        .unwrap();
        h.append(Item::new("new".into(), Engine::Local)).unwrap();
        let saved = History::open(root, root).unwrap();
        assert_eq!(
            saved
                .items
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>(),
            ["old", "queued", "new"]
        );
    }

    #[test]
    fn imports_once_skips_corrupt_records_and_trims_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("legacy");
        let new = dir.path().join("current");
        fs::create_dir(&old).unwrap();
        let mut file = fs::File::create(old.join("history.jsonl")).unwrap();
        for index in 0..501 {
            writeln!(file, "{{\"ts\":{index},\"text\":\"phrase {index}\"}}").unwrap();
        }
        writeln!(file, "broken").unwrap();
        drop(file);
        let mut history = History::open(&new, &old).unwrap();
        assert_eq!(history.recent(600).len(), 500);
        assert_eq!(history.recent(1)[0].text, "phrase 500");
        history.clear().unwrap();
        assert!(History::open(&new, &old).unwrap().recent(20).is_empty());
    }
}

#[cfg(test)]
mod translation_tests {
    use super::*;

    #[test]
    fn old_history_lines_still_load() {
        let line = r#"{"id":"a","ts":1.0,"text":"hi","words":1,"engine":"local","paste_failed":false}"#;
        let item: Item = serde_json::from_str(line).unwrap();
        assert!(item.kind.is_none() && item.source_text.is_none());
    }

    #[test]
    fn translation_item_round_trips() {
        let item = Item::translation(
            "Hi".into(),
            "Привет".into(),
            "English (US)".into(),
            Some("Russian".into()),
            "chat".into(),
            Engine::Openrouter,
            "translate",
        );
        let json = serde_json::to_string(&item).unwrap();
        assert!(json.contains(r#""kind":"translation""#));
        let back: Item = serde_json::from_str(&json).unwrap();
        assert_eq!(back.source_text.as_deref(), Some("Привет"));
        assert_eq!(back.detected.as_deref(), Some("Russian"));
        // Plain items do not grow new keys.
        let plain = serde_json::to_string(&Item::new("x".into(), Engine::Local)).unwrap();
        assert!(!plain.contains("kind"));
    }
}
