//! Local persistence. A document is a plain directory:
//!
//! ```text
//! <name>.htedoc/
//!   document.json     blocks, text, styles, and each character's record id
//!   ledger.jsonl      one input record per line (append-only; a record that
//!                     changes later is appended again, last line wins)
//!   segments.jsonl    one audio/video segment description per line
//!   media/audio/*.wav
//!   media/video/*/    JPEG frames
//! ```
//!
//! Nothing leaves this directory.

use crate::doc::Doc;
use crate::provenance::Record;
use hte_media::Segment;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub struct Store {
    dir: PathBuf,
}

#[derive(Default)]
pub struct Loaded {
    pub doc: Doc,
    pub records: Vec<Record>,
    pub segments: Vec<Segment>,
    /// Problems worth telling the user about (unreadable files). Loading
    /// never fails outright: what can be read is used.
    pub warnings: Vec<String>,
}

impl Store {
    /// Where the document lives when no path is given on the command line:
    /// the user's application-data directory.
    pub fn default_dir() -> PathBuf {
        Self::app_dir().join("Default.htedoc")
    }

    /// The key exports are signed with: one per installation, kept next to
    /// the default document, never inside a document or an export.
    pub fn signing_key_path() -> PathBuf {
        Self::app_dir().join("signing.key")
    }

    /// The application's own data directory.
    pub fn app_dir() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let data = if cfg!(target_os = "macos") {
            home.join("Library/Application Support")
        } else {
            // XDG base directory: an absolute $XDG_DATA_HOME, else ~/.local/share.
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"))
        };
        data.join("Human Text Editor")
    }

    pub fn open(dir: impl Into<PathBuf>) -> io::Result<(Store, Loaded)> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let store = Store { dir };
        let mut loaded = Loaded::default();

        let doc_path = store.dir.join("document.json");
        match fs::read(&doc_path) {
            Ok(bytes) => match serde_json::from_slice::<Doc>(&bytes) {
                Ok(doc) => loaded.doc = doc,
                Err(error) => {
                    // Never overwrite a document we could not read.
                    let backup = store
                        .dir
                        .join(format!("document.unreadable-{}.json", unix_secs()));
                    fs::rename(&doc_path, &backup)?;
                    loaded.warnings.push(format!(
                        "document.json could not be read ({error}); it was kept as {}",
                        backup.display()
                    ));
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let (records, bad) = read_jsonl::<Record>(&store.dir.join("ledger.jsonl"))?;
        if bad > 0 {
            loaded.warnings.push(format!(
                "{bad} unreadable line(s) in ledger.jsonl were skipped"
            ));
        }
        // Later lines supersede earlier ones for the same id.
        let mut by_id = std::collections::BTreeMap::new();
        for record in records {
            by_id.insert(record.id, record);
        }
        loaded.records = by_id.into_values().collect();

        let (segments, bad) = read_jsonl::<Segment>(&store.dir.join("segments.jsonl"))?;
        if bad > 0 {
            loaded.warnings.push(format!(
                "{bad} unreadable line(s) in segments.jsonl were skipped"
            ));
        }
        loaded.segments = segments;

        Ok((store, loaded))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn media_dir(&self) -> PathBuf {
        self.dir.join("media")
    }

    /// Replace `document.json` atomically: a crash mid-write leaves the
    /// previous version intact.
    pub fn save_doc(&self, doc: &Doc) -> io::Result<()> {
        let tmp = self.dir.join("document.json.tmp");
        let mut file = File::create(&tmp)?;
        serde_json::to_writer_pretty(&mut file, doc).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&tmp, self.dir.join("document.json"))
    }

    pub fn append_records(&self, records: &[Record]) -> io::Result<()> {
        append_jsonl(&self.dir.join("ledger.jsonl"), records)
    }

    pub fn append_segments(&self, segments: &[Segment]) -> io::Result<()> {
        append_jsonl(&self.dir.join("segments.jsonl"), segments)
    }
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn append_jsonl<T: Serialize>(path: &Path, items: &[T]) -> io::Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let mut buffer = Vec::new();
    for item in items {
        serde_json::to_writer(&mut buffer, item).map_err(io::Error::other)?;
        buffer.push(b'\n');
    }
    // One write per batch keeps lines whole even if the process dies.
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&buffer)
}

/// Returns the parsed lines and the number of lines that failed to parse.
fn read_jsonl<T: DeserializeOwned>(path: &Path) -> io::Result<(Vec<T>, usize)> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(error) => return Err(error),
    };
    let mut items = Vec::new();
    let mut bad = 0;
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&line) {
            Ok(item) => items.push(item),
            Err(_) => bad += 1,
        }
    }
    Ok((items, bad))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Pos, Style};
    use crate::provenance::{InputKind, Ledger};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hte-store-test-{name}-{}-{}",
            std::process::id(),
            hte_sysevents::clock::uptime_ns()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn round_trip_document_and_ledger() {
        let dir = temp_dir("roundtrip");
        let (store, loaded) = Store::open(&dir).unwrap();
        assert!(loaded.doc.is_blank());
        assert!(loaded.records.is_empty() && loaded.warnings.is_empty());

        let mut ledger = Ledger::new(Vec::new(), 0);
        let id = ledger.push_keyless(InputKind::Paste, "paste", 123);
        ledger.get_mut(id).unwrap().text = "hi".into();
        let mut doc = Doc::new();
        doc.insert(Pos::new(0, 0), "hi", Style::BOLD, id);
        store.save_doc(&doc).unwrap();
        store.append_records(&ledger.take_unsaved(false)).unwrap();

        // The same record saved again later (it changed): last line wins.
        ledger.get_mut(id).unwrap().text = "hi!".into();
        ledger.touch(id);
        store.append_records(&ledger.take_unsaved(false)).unwrap();

        let (_, loaded) = Store::open(&dir).unwrap();
        assert_eq!(loaded.doc, doc);
        assert_eq!(loaded.records.len(), 1);
        assert_eq!(loaded.records[0].text, "hi!");
        assert!(!dir.join("document.json.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreadable_document_is_preserved_not_overwritten() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("document.json"), b"{ not json").unwrap();
        fs::write(dir.join("ledger.jsonl"), b"garbage\n\n").unwrap();

        let (store, loaded) = Store::open(&dir).unwrap();
        assert!(loaded.doc.is_blank());
        assert_eq!(loaded.warnings.len(), 2);
        store.save_doc(&loaded.doc).unwrap();

        let kept: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("document.unreadable-")
            })
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(kept[0].path()).unwrap(), b"{ not json");
        fs::remove_dir_all(&dir).unwrap();
    }
}
