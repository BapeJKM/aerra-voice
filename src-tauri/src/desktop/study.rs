//! Explicit learning actions. No implicit link to recognition hints or caption retention.
use super::{
    commands::blocking,
    core::{lock, Core, IpcResult},
    shell,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc};
use tauri::{AppHandle, State, WebviewWindow};
use uuid::Uuid;

type AppCore<'a> = State<'a, Arc<Core>>;
const INVALID: &str = "invalid_setting";
const IO: &str = "study_io";

#[tauri::command]
pub(super) fn study_languages(core: AppCore<'_>) -> Vec<String> {
    let t = core.settings().translate;
    let mut list = vec![t.target];
    for language in t.favorites {
        if !list.contains(&language) {
            list.push(language);
        }
    }
    list
}

#[tauri::command]
pub(super) async fn study_translate(
    core: AppCore<'_>,
    term: String,
    before: String,
    after: String,
    target: String,
) -> IpcResult<Value> {
    if term.trim().is_empty()
        || !study_languages(core.clone()).contains(&target)
        || [&term, &before, &after]
            .iter()
            .any(|s| s.encode_utf16().count() > 3000)
    {
        return Err(INVALID.into());
    }
    let settings = core.settings().translate;
    let core = Arc::clone(core.inner());
    blocking(move || {
        let reply = if settings.local_model.is_some() {
            core.local_study(&settings, &term, &before, &after, &target)?
        } else {
            crate::translate::study(&term, &before, &after, &settings, &target)?
        };
        Ok(json!({"translation":reply.text,"detected":reply.detected}))
    })
    .await
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Entry {
    term: String,
    translation: String,
    example: String,
    target: String,
    detected: Option<String>,
    #[serde(default)]
    source: String,
    #[serde(default, skip_serializing)]
    dated: bool,
}

#[derive(Deserialize)]
pub(super) struct Query {
    term: String,
    target: String,
    #[serde(default)]
    source: String,
}

fn fold(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('’', "'")
        .to_lowercase()
}

#[derive(Serialize, Deserialize, Clone)]
struct Record {
    id: String,
    count: u64,
    #[serde(flatten)]
    entry: Entry,
    #[serde(default)]
    examples: Vec<String>,
    #[serde(default)]
    saved_ms: Option<u64>,
    #[serde(skip)]
    session: Option<u64>,
    #[serde(skip)]
    recent: std::collections::VecDeque<(u64, usize)>,
}

impl Record {
    fn same(&self, e: &Entry) -> bool {
        self.entry.target == e.target
            && self.entry.detected == e.detected
            && self.entry.source == e.source
            && fold(&self.entry.term) == fold(&e.term)
            && fold(&self.entry.translation) == fold(&e.translation)
    }
    fn matches(&self, q: &Query, session: Option<u64>) -> bool {
        self.entry.target == q.target
            && fold(&self.entry.term) == fold(&q.term)
            && self.entry.source == q.source.trim()
            && (!self.entry.source.is_empty() || (session.is_some() && self.session == session))
    }
}

type Rows = Vec<Record>;
fn read(path: &Path) -> Result<Rows, &'static str> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| IO),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(IO),
    }
}
fn write(path: &Path, rows: &Rows) -> Result<(), &'static str> {
    crate::settings::atomic_write(path, |file| {
        use std::io::Write;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, rows)?;
        writer.flush()
    })
    .map_err(|_| IO)
}
fn save(rows: &mut Rows, mut entry: Entry, session: Option<u64>) -> Result<(), &'static str> {
    entry.source = entry.source.trim().to_owned();
    if entry.term.trim().is_empty()
        || entry.term.encode_utf16().count() > 3000
        || entry.translation.trim().is_empty()
        || entry.translation.len() > 48000
        || !entry.example.contains(&entry.term)
        || entry.example.len() > 36000
        || entry.target.is_empty()
        || entry.target.len() > 128
        || entry.source.chars().count() > 100
        || entry.source.chars().any(char::is_control)
        || entry.detected.as_ref().is_some_and(|s| s.len() > 128)
    {
        return Err(INVALID);
    }
    let date = entry.dated.then(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    });
    let row = if let Some(i) = rows.iter().position(|row| row.same(&entry)) {
        let mut row = rows.remove(i);
        row.saved_ms = date.or(row.saved_ms);
        row.session = session.or(row.session);
        if row.entry.example != entry.example && !row.examples.contains(&entry.example) {
            row.examples.push(entry.example);
            row.count = row.count.max(1 + row.examples.len() as u64);
        }
        row
    } else {
        Record {
            id: Uuid::new_v4().to_string(),
            count: 1,
            entry,
            examples: Vec::new(),
            saved_ms: date,
            session,
            recent: Default::default(),
        }
    };
    rows.insert(0, row);
    Ok(())
}

// Count a line once, even when both the original and its translation contain the term.
// A lexical match cannot prove which sense was meant. Never learn a new example here.
fn encounter(rows: &mut Rows, line: (u64, usize), text: &str) -> bool {
    let text: Vec<_> = fold(text).chars().collect();
    let mut changed = false;
    for row in rows {
        if !row.recent.contains(&line)
            && row.entry.source.is_empty()
            && crate::translate::term_in(&text, &fold(&row.entry.term))
        {
            row.count = row.count.saturating_add(1);
            if row.recent.len() >= 64 {
                row.recent.pop_front();
            }
            row.recent.push_back(line);
            changed = true;
        }
    }
    changed
}

// Serialize mutations off the capture and translation threads. Never save raw cue text.
type Job = Box<dyn FnOnce(&mut Rows) -> Result<Value, &'static str> + Send>;
enum Event {
    Line(u64, usize, String),
    Request(
        Job,
        bool,
        std::sync::mpsc::Sender<Result<Value, &'static str>>,
    ),
}
pub(super) struct Store(std::sync::mpsc::Sender<Event>);
impl Store {
    pub fn open(path: std::path::PathBuf, app: AppHandle) -> std::io::Result<Self> {
        let (send, recv) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("caption-vocabulary".into())
            .spawn(move || {
                let mut rows = read(&path);
                for event in recv {
                    let mut changed = false;
                    match event {
                        Event::Line(session, index, text) => {
                            if let Ok(rows) = rows.as_mut() {
                                if encounter(rows, (session, index), &text) {
                                    changed = write(&path, rows).is_ok();
                                    if !changed {
                                        shell::private_event(
                                            &app,
                                            "main",
                                            "notify",
                                            json!({"level":"error","key":IO}),
                                        );
                                    }
                                }
                            }
                        }
                        Event::Request(job, modify, reply) => {
                            if rows.is_err() {
                                rows = read(&path);
                            }
                            let result = rows.as_mut().map_err(|e| *e).and_then(|rows| {
                                if !modify {
                                    return job(rows);
                                }
                                let mut next = rows.clone();
                                let output = job(&mut next)?;
                                write(&path, &next)?;
                                *rows = next;
                                changed = true;
                                Ok(output)
                            });
                            let _ = reply.send(result);
                        }
                    }
                    if changed {
                        shell::private_event(&app, "main", "study_changed", Value::Null);
                    }
                }
            })?;
        Ok(Self(send))
    }
    pub fn observe(&self, session: u64, index: usize, text: &str) {
        let _ = self.0.send(Event::Line(session, index, text.to_owned()));
    }
    fn run(&self, modify: bool, job: Job) -> Result<Value, &'static str> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.0
            .send(Event::Request(job, modify, tx))
            .map_err(|_| IO)?;
        rx.recv().map_err(|_| IO)?
    }
}

#[tauri::command]
pub(super) async fn study_words(
    core: AppCore<'_>,
    window: WebviewWindow,
    action: String,
    entry: Option<Entry>,
    id: Option<String>,
    query: Option<Query>,
    session: Option<u64>,
) -> IpcResult<Value> {
    let main = window.label() == "main";
    if !main && window.label() != "captions" {
        return Err(INVALID.into());
    }
    let core = core.inner().clone();
    blocking(move || {
        let active = session.filter(|s| lock(&core.captions).study_active(*s));
        let modify = matches!(action.as_str(), "delete" | "save");
        Ok(core.study.run(
            modify,
            Box::new(move |rows| {
                match (action.as_str(), entry, id, query) {
                    ("list", None, None, None) if main => return Ok(json!(rows)),
                    ("delete", None, Some(id), None) if main => rows.retain(|row| row.id != id),
                    ("save", Some(entry), None, None) if main || entry.source.is_empty() => {
                        save(rows, entry, active)?
                    }
                    ("hints", None, None, Some(q)) if main || q.source.is_empty() => {
                        let hints: Vec<_> = rows
                            .iter()
                            .filter(|row| row.matches(&q, active))
                            .map(|row| json!({"translation":row.entry.translation,"detected":row.entry.detected}))
                            .collect();
                        return Ok(json!(hints));
                    }
                    _ => return Err(INVALID),
                }
                Ok(Value::Null)
            }),
        )?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn word(term: &str, example: &str, translation: &str, source: &str) -> Entry {
        Entry {
            term: term.into(),
            example: example.into(),
            translation: translation.into(),
            target: "Russian".into(),
            detected: Some("English".into()),
            source: source.into(),
            dated: false,
        }
    }
    #[test]
    fn lexical_repeats_keep_distinct_examples_and_senses() {
        let mut rows = Vec::new();
        for phrase in [
            "I can figure out why",
            "We figure out what",
            "I can figure out why",
        ] {
            save(&mut rows, word("figure out", phrase, "понять", ""), Some(1)).unwrap();
        }
        assert_eq!(
            (rows.len(), rows[0].examples.len(), rows[0].count),
            (1, 1, 2)
        );
        assert!(!encounter(&mut rows, (1, 1), "figure outside"));
        assert!(encounter(&mut rows, (1, 2), "FIGURE OUT!"));
        assert!(encounter(&mut rows, (1, 3), "figure out"));
        assert!(!encounter(&mut rows, (1, 2), "figure out"));
        assert_eq!(rows[0].count, 4);
        save(
            &mut rows,
            word("I'm down", "I'm down for it", "я согласен", ""),
            None,
        )
        .unwrap();
        save(
            &mut rows,
            word("I'm down", "I'm down today", "мне грустно", ""),
            None,
        )
        .unwrap();
        assert_eq!(rows.len(), 3);
    }
    #[test]
    fn no_source_guess_or_session_persistence() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("words.json");
        let mut rows = read(&path).unwrap();
        let mut item = word("bank", "river bank", "берег", "Channel A");
        item.dated = true;
        save(&mut rows, item, Some(12)).unwrap();
        let query = |source: &str| Query {
            source: source.into(),
            term: "bank".into(),
            target: "Russian".into(),
        };
        assert!(rows[0].matches(&query("Channel A"), None));
        assert!(!rows[0].matches(&query("Channel B"), Some(12)));
        assert!(!rows[0].matches(&query(""), Some(12)));
        assert!(!encounter(&mut rows, (12, 1), "bank"));
        save(
            &mut rows,
            word("bank", "bank account", "банк", ""),
            Some(12),
        )
        .unwrap();
        save(&mut rows, word("bank", "bank account", "банк", ""), None).unwrap();
        assert!(rows[0].matches(&query(""), Some(12)));
        assert!(!rows[0].matches(&query(""), Some(13)));
        write(&path, &rows).unwrap();
        let stored = read(&path).unwrap();
        assert!(stored[0].saved_ms.is_none() && stored[1].saved_ms.is_some());
        assert!(!stored[0].matches(&query(""), Some(12)));
        assert!(stored[1].matches(&query("Channel A"), None));
        fs::write(&path, b"broken").unwrap();
        assert!(read(&path).is_err());
    }
}
