//! Text only. The caller owns one transcript across capture pauses.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "invalid_setting";
const IO: &str = "cc_file_error";
const PAGE: usize = 120;

#[derive(Clone, Serialize, Deserialize)]
struct Row {
    index: usize,
    start_ms: u64,
    end_ms: u64,
    original: String,
    translation: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Transcript {
    rows: Vec<Row>,
    #[serde(skip)]
    pub keep: bool,
    #[serde(skip)]
    pub offset: usize,
    #[serde(skip)]
    started_ms: u64,
}

impl Transcript {
    pub fn new() -> Self {
        Self {
            started_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            ..Self::default()
        }
    }
    pub fn resume(&mut self) {
        self.offset = self.rows.len();
    }
    pub fn append(&mut self, [start, end]: [u64; 2], text: &str) -> usize {
        let index = self.rows.len() + 1;
        let start_ms = start.max(self.rows.last().map_or(0, |r| r.end_ms));
        self.rows.push(Row {
            index,
            start_ms,
            end_ms: end.max(start_ms + 1),
            original: text.to_owned(),
            translation: None,
        });
        index
    }
    pub fn translate(&mut self, segment: u64, text: &str) -> Option<usize> {
        let index = self
            .offset
            .checked_add(usize::try_from(segment).ok()?.checked_sub(1)?)?;
        let row = self.rows.get_mut(index)?;
        if row.translation.is_some() || text.trim().is_empty() {
            return None;
        }
        row.translation = Some(text.to_owned());
        Some(row.index)
    }

    pub fn page(&self, before: Option<usize>, after: Option<usize>) -> Result<Value> {
        let total = self.rows.len();
        let (start, end) = match (before, after) {
            (Some(_), Some(_)) => return Err(INVALID),
            (None, Some(start)) if start <= total => (start, total.min(start + PAGE)),
            (None, Some(_)) => return Err(INVALID),
            (before, None) => {
                let end = before
                    .unwrap_or(total + 1)
                    .checked_sub(1)
                    .filter(|n| *n <= total)
                    .ok_or(INVALID)?;
                (end.saturating_sub(PAGE), end)
            }
        };
        Ok(json!({"total":total,"keep":self.keep,"rows":&self.rows[start..end]}))
    }

    pub fn export(&self, format: &str, mode: &str) -> Result<String> {
        use std::fmt::Write;
        if !matches!(format, "txt" | "srt") || !matches!(mode, "original" | "translation" | "both") {
            return Err(INVALID);
        }
        let mut body = String::new();
        let mut index = 0;
        for row in &self.rows {
            let mut lines = Vec::new();
            if mode != "translation" {
                lines.push(row.original.as_str());
            }
            if mode != "original" {
                if let Some(text) = &row.translation {
                    lines.push(text);
                }
            }
            if lines.is_empty() {
                continue;
            }
            if format == "srt" {
                index += 1;
                let _ = write!(
                    body,
                    "{index}\r\n{} --> {}\r\n",
                    timestamp(row.start_ms),
                    timestamp(row.end_ms)
                );
            }
            for line in lines {
                // A blank line in recognition output cannot inject an extra SRT cue.
                for part in line.lines().map(str::trim).filter(|s| !s.is_empty()) {
                    body.push_str(&part.replace(['\r', '\0'], " "));
                    body.push_str("\r\n");
                }
            }
            if format == "srt" || mode == "both" {
                body.push_str("\r\n");
            }
        }
        Ok(body)
    }

    pub fn save(&self, folder: &Path) -> Result<()> {
        if !self.keep || self.rows.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(folder).map_err(|_| IO)?;
        let name = format!("{}-{}.json", self.started_ms, Uuid::new_v4());
        crate::settings::atomic_write(&folder.join(name), |file| {
            use std::io::Write;
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, self)?;
            writer.flush()
        })
        .map_err(|_| IO)
    }
}

fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn parse_id(id: &str) -> Option<u64> {
    let (stamp, key) = id.split_once('-')?;
    let time = stamp.parse::<u64>().ok()?;
    (time.to_string() == stamp && Uuid::parse_str(key).ok()?.to_string() == key).then_some(time)
}

fn path(folder: &Path, id: &str) -> Result<PathBuf> {
    parse_id(id).ok_or(INVALID)?;
    let path = folder.join(format!("{id}.json"));
    if !path.symlink_metadata().map_err(|_| IO)?.is_file() {
        return Err(IO);
    }
    Ok(path)
}

pub(super) fn list(folder: &Path) -> Result<Value> {
    let entries = match fs::read_dir(folder) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!([])),
        Err(_) => return Err(IO),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| IO)?;
        if !entry.file_type().map_err(|_| IO)?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        if let Some(time) = parse_id(id) {
            files.push(json!({"id":id,"started_ms":time}));
        }
    }
    files.sort_by_key(|s| std::cmp::Reverse(s["started_ms"].as_u64()));
    Ok(Value::Array(files))
}

pub(super) fn read(folder: &Path, id: &str) -> Result<Transcript> {
    let file = fs::File::open(path(folder, id)?).map_err(|_| IO)?;
    serde_json::from_reader(std::io::BufReader::new(file)).map_err(|_| IO)
}

pub(super) fn delete(folder: &Path, id: &str) -> Result<()> {
    fs::remove_file(path(folder, id)?).map_err(|_| IO)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_translation_updates_one_row_and_pauses_keep_the_audio_clock() {
        let mut log = Transcript::new();
        log.append([400, 1050], "One");
        log.append([6200, 6989], "Two\n\nlines");
        assert_eq!(log.translate(1, "Один"), Some(1));
        assert_eq!(log.translate(1, "duplicate"), None);
        log.resume();
        assert_eq!(log.translate(1, "missing"), None);
        log.append([3_601_001, 3_601_345], "Three");
        assert_eq!(log.translate(1, "Три"), Some(3));
        assert_eq!(log.export("srt","translation").unwrap(),
            "1\r\n00:00:00,400 --> 00:00:01,050\r\nОдин\r\n\r\n2\r\n01:00:01,001 --> 01:00:01,345\r\nТри\r\n\r\n");
        assert!(log
            .export("srt", "both")
            .unwrap()
            .contains("2\r\n00:00:06,200 --> 00:00:06,989\r\nTwo\r\nlines\r\n\r\n3"));
        assert_eq!(
            log.export("txt", "original").unwrap(),
            "One\r\nTwo\r\nlines\r\nThree\r\n"
        );
        assert_eq!(log.export("txt", "translation").unwrap(), "Один\r\nТри\r\n");
        assert!(log.export("txt", "both").unwrap().starts_with("One\r\nОдин\r\n"));
        assert!(!log.export("srt", "original").unwrap().contains("Один"));
        assert_eq!(timestamp(360_000_000), "100:00:00,000");
    }
    #[test]
    fn long_session_pages_are_stable_and_only_opted_in_text_survives() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("captions");
        let mut log = Transcript::new();
        for n in 0..25000 {
            log.append([n * 1000, n * 1000 + 850], "Test");
        }
        assert_eq!(log.page(None, None).unwrap()["rows"][0]["index"], 24881);
        assert_eq!(log.page(Some(24881), None).unwrap()["rows"][119]["index"], 24880);
        assert_eq!(log.page(None, Some(119)).unwrap()["rows"][0]["index"], 120);
        assert!(log.export("srt", "translation").unwrap().is_empty());
        log.save(&folder).unwrap();
        assert!(!folder.exists());
        log.keep = true;
        log.save(&folder).unwrap();
        drop(log);
        let entries = list(&folder).unwrap();
        let id = entries[0]["id"].as_str().unwrap();
        let saved = read(&folder, id).unwrap();
        assert_eq!(saved.rows.len(), 25000);
        assert!(!saved.keep);
        assert_eq!(
            saved.export("srt", "both").unwrap().matches(" --> ").count(),
            25000
        );
        assert!(delete(&folder, &format!("../{id}")).is_err());
        delete(&folder, id).unwrap();
        assert_eq!(list(&folder).unwrap(), json!([]));
    }
}
