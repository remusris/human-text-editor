//! The documents shown in the sidebar: a folder of document directories,
//! plus the exports that have been opened, kept in its `Imported` folder.
//!
//! ```text
//! <library>/
//!   Default.htedoc/          a document (see crate::store)
//!   Notes.htedoc/
//!   Imported/
//!     Essay.hte.json         an export, opened read-only
//!   .last-open               name of the document open at last quit
//! ```
//!
//! A document's name is its directory name without `.htedoc`, so renaming
//! one renames the directory. Plain file operations; nothing here knows about
//! the UI.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DOCUMENT_EXTENSION: &str = "htedoc";
const IMPORTED_SUFFIX: &str = ".hte.json";
const IMPORTED_DIR: &str = "Imported";
const LAST_OPEN: &str = ".last-open";
const MAX_NAME_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// An editable document directory.
    Document,
    /// An export, opened read-only.
    Imported,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub kind: EntryKind,
    pub name: String,
    pub path: PathBuf,
}

/// How a document or import is removed: to the system Trash in the app, for
/// good in tests (which must not fill the user's Trash).
pub type Discard = fn(&Path) -> io::Result<()>;

fn move_to_trash(path: &Path) -> io::Result<()> {
    #[allow(unused_mut)]
    let mut trash = trash::TrashContext::default();
    // The default asks Finder over Apple Events, which needs an Automation
    // permission; the file manager API needs none.
    #[cfg(target_os = "macos")]
    trash::macos::TrashContextExtMacos::set_delete_method(
        &mut trash,
        trash::macos::DeleteMethod::NsFileManager,
    );
    trash
        .delete(path)
        .map_err(|error| io::Error::other(error.to_string()))
}

pub fn remove_permanently(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub struct Library {
    dir: PathBuf,
    discard: Discard,
}

impl Library {
    /// A library whose removals go to the system Trash.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self::with_discard(dir, move_to_trash)
    }

    pub fn with_discard(dir: impl Into<PathBuf>, discard: Discard) -> Self {
        Self {
            dir: dir.into(),
            discard,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn imported_dir(&self) -> PathBuf {
        self.dir.join(IMPORTED_DIR)
    }

    /// Documents, then imports, each sorted by name (ignoring case).
    pub fn list(&self) -> io::Result<Vec<Entry>> {
        let mut documents = Vec::new();
        match fs::read_dir(&self.dir) {
            Ok(dir) => {
                for item in dir.flatten() {
                    let path = item.path();
                    if path.is_dir()
                        && let Some(name) = document_name(&path)
                    {
                        documents.push(Entry {
                            kind: EntryKind::Document,
                            name,
                            path,
                        });
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut imported = Vec::new();
        if let Ok(dir) = fs::read_dir(self.imported_dir()) {
            for item in dir.flatten() {
                let path = item.path();
                if path.is_file()
                    && let Some(name) = imported_name(&path)
                {
                    imported.push(Entry {
                        kind: EntryKind::Imported,
                        name,
                        path,
                    });
                }
            }
        }
        for list in [&mut documents, &mut imported] {
            list.sort_by_cached_key(|e| (e.name.to_lowercase(), e.name.clone()));
        }
        documents.extend(imported);
        Ok(documents)
    }

    /// Make a new, empty document named `base`, or `base 2`, `base 3`, ...
    /// if that name is taken.
    pub fn create_document(&self, base: &str) -> io::Result<Entry> {
        fs::create_dir_all(&self.dir)?;
        let taken = self.names(EntryKind::Document)?;
        let name = unique_name(base, &taken);
        let path = self.document_path(&name);
        // Fails rather than adopting a directory that appeared meanwhile.
        fs::create_dir(&path)?;
        Ok(Entry {
            kind: EntryKind::Document,
            name,
            path,
        })
    }

    /// Check a rename without doing it: the cleaned-up name and where the
    /// entry would move, or `None` if the name is unchanged. Errors are
    /// sentences for the user.
    pub fn plan_rename(
        &self,
        entry: &Entry,
        new_name: &str,
    ) -> Result<Option<(String, PathBuf)>, String> {
        let name = validate_name(new_name)?;
        if name == entry.name {
            return Ok(None);
        }
        let others = self
            .names(entry.kind)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|n| n != &entry.name);
        // Most file systems these documents live on ignore case.
        if others
            .into_iter()
            .any(|n| n.to_lowercase() == name.to_lowercase())
        {
            return Err(format!("There is already something named “{name}”."));
        }
        let path = match entry.kind {
            EntryKind::Document => self.document_path(&name),
            EntryKind::Imported => self.imported_path(&name),
        };
        let case_only = name.to_lowercase() == entry.name.to_lowercase();
        if path.exists() && !case_only {
            return Err(format!("There is already something named “{name}”."));
        }
        Ok(Some((name, path)))
    }

    /// Give an entry a new name. On success returns the entry as it now is.
    /// Errors are sentences for the user.
    pub fn rename(&self, entry: &Entry, new_name: &str) -> Result<Entry, String> {
        let Some((name, path)) = self.plan_rename(entry, new_name)? else {
            return Ok(entry.clone());
        };
        fs::rename(&entry.path, &path).map_err(|e| format!("Could not rename: {e}"))?;
        if entry.kind == EntryKind::Document && self.last_opened().as_ref() == Some(&entry.name) {
            self.set_last_opened(&name);
        }
        Ok(Entry {
            kind: entry.kind,
            name,
            path,
        })
    }

    /// Move an entry to the Trash (or wherever this library discards to).
    pub fn remove(&self, entry: &Entry) -> io::Result<()> {
        (self.discard)(&entry.path)
    }

    /// Keep a copy of an export in the library. Importing a file that is
    /// already there (same bytes) returns the existing entry.
    pub fn import(&self, source: &Path) -> io::Result<Entry> {
        self.import_bytes(source, &fs::read(source)?)
    }

    /// [`Library::import`] of bytes already read from `source` (named after
    /// it), so that what is kept is exactly what was checked.
    pub fn import_bytes(&self, source: &Path, bytes: &[u8]) -> io::Result<Entry> {
        let dir = self.imported_dir();
        fs::create_dir_all(&dir)?;
        for entry in self.list()? {
            if entry.kind == EntryKind::Imported
                && fs::metadata(&entry.path).is_ok_and(|m| m.len() == bytes.len() as u64)
                && fs::read(&entry.path).is_ok_and(|existing| existing == bytes)
            {
                return Ok(entry);
            }
        }
        let base = imported_name(source)
            .or_else(|| source.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .and_then(|n| validate_name(&n).ok())
            .unwrap_or_else(|| "Imported".into());
        let name = unique_name(&base, &self.names(EntryKind::Imported)?);
        let path = self.imported_path(&name);
        let tmp = dir.join(format!(".{name}.tmp"));
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(Entry {
            kind: EntryKind::Imported,
            name,
            path,
        })
    }

    /// The document that was open when the app last quit.
    pub fn last_opened(&self) -> Option<String> {
        let name = fs::read_to_string(self.dir.join(LAST_OPEN)).ok()?;
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    pub fn set_last_opened(&self, name: &str) {
        // Only a convenience: failing to remember is not worth reporting.
        let _ = fs::write(self.dir.join(LAST_OPEN), name);
    }

    pub fn document_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.{DOCUMENT_EXTENSION}"))
    }

    fn imported_path(&self, name: &str) -> PathBuf {
        self.imported_dir().join(format!("{name}{IMPORTED_SUFFIX}"))
    }

    fn names(&self, kind: EntryKind) -> io::Result<Vec<String>> {
        Ok(self
            .list()?
            .into_iter()
            .filter(|e| e.kind == kind)
            .map(|e| e.name)
            .collect())
    }
}

/// The name of a document directory, if `path` is one.
pub fn document_name(path: &Path) -> Option<String> {
    (path.extension()? == DOCUMENT_EXTENSION)
        .then(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .flatten()
        .filter(|name| !name.is_empty() && !name.starts_with('.'))
}

fn imported_name(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_string_lossy();
    let name = file.strip_suffix(IMPORTED_SUFFIX)?;
    (!name.is_empty() && !name.starts_with('.')).then(|| name.to_string())
}

/// Trim a proposed name and check it can be a file name everywhere the
/// library might live. Errors are sentences for the user.
pub fn validate_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A name can't be empty.".into());
    }
    if name.starts_with('.') {
        return Err("A name can't start with a dot.".into());
    }
    if let Some(bad) = name
        .chars()
        .find(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
    {
        let shown = if bad.is_control() {
            "control characters".to_string()
        } else {
            format!("“{bad}”")
        };
        return Err(format!("A name can't contain {shown}."));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "A name can be at most {MAX_NAME_CHARS} characters long."
        ));
    }
    Ok(name.to_string())
}

fn unique_name(base: &str, taken: &[String]) -> String {
    let is_taken = |candidate: &str| {
        taken
            .iter()
            .any(|t| t.to_lowercase() == candidate.to_lowercase())
    };
    if !is_taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !is_taken(candidate))
        .expect("some number is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(name: &str) -> Library {
        let dir = std::env::temp_dir().join(format!(
            "hte-library-test-{name}-{}-{}",
            std::process::id(),
            hte_sysevents::clock::uptime_ns()
        ));
        let _ = fs::remove_dir_all(&dir);
        Library::with_discard(dir, remove_permanently)
    }

    fn names(library: &Library) -> Vec<(EntryKind, String)> {
        library
            .list()
            .unwrap()
            .into_iter()
            .map(|e| (e.kind, e.name))
            .collect()
    }

    #[test]
    fn new_documents_get_free_names_and_list_sorted() {
        let library = library("create");
        assert!(library.list().unwrap().is_empty());
        let first = library.create_document("Untitled").unwrap();
        assert_eq!(first.name, "Untitled");
        assert!(first.path.is_dir());
        assert_eq!(
            library.create_document("Untitled").unwrap().name,
            "Untitled 2"
        );
        assert_eq!(
            library.create_document("untitled").unwrap().name,
            "untitled 3"
        );
        library.create_document("apple").unwrap();
        // Not documents: ignored.
        fs::create_dir_all(library.dir().join("media")).unwrap();
        fs::write(library.dir().join("notes.txt"), "x").unwrap();
        fs::create_dir_all(library.dir().join(".hidden.htedoc")).unwrap();
        use EntryKind::Document as D;
        assert_eq!(
            names(&library),
            [
                (D, "apple".into()),
                (D, "Untitled".into()),
                (D, "Untitled 2".into()),
                (D, "untitled 3".into())
            ]
        );
        fs::remove_dir_all(library.dir()).unwrap();
    }

    #[test]
    fn renaming_moves_the_directory_and_keeps_its_contents() {
        let library = library("rename");
        let entry = library.create_document("Untitled").unwrap();
        fs::write(entry.path.join("document.json"), "{}").unwrap();
        library.set_last_opened("Untitled");

        let renamed = library.rename(&entry, "  Chapter 1  ").unwrap();
        assert_eq!(renamed.name, "Chapter 1");
        assert_eq!(renamed.path, library.dir().join("Chapter 1.htedoc"));
        assert!(!entry.path.exists());
        assert_eq!(
            fs::read_to_string(renamed.path.join("document.json")).unwrap(),
            "{}"
        );
        assert_eq!(library.last_opened().as_deref(), Some("Chapter 1"));

        // Changing only the case works too.
        let recased = library.rename(&renamed, "chapter 1").unwrap();
        assert_eq!(names(&library), [(EntryKind::Document, "chapter 1".into())]);
        assert!(recased.path.join("document.json").exists());
        fs::remove_dir_all(library.dir()).unwrap();
    }

    #[test]
    fn bad_and_taken_names_are_refused() {
        let library = library("refuse");
        let a = library.create_document("A").unwrap();
        library.create_document("B").unwrap();
        for bad in ["", "   ", ".secret", "a/b", "a:b", "a\\b", "tab\there"] {
            assert!(library.rename(&a, bad).is_err(), "{bad:?} was accepted");
        }
        assert!(library.rename(&a, &"x".repeat(MAX_NAME_CHARS + 1)).is_err());
        let taken = library.rename(&a, "b").unwrap_err();
        assert!(taken.contains("already"), "{taken}");
        // Nothing moved.
        assert!(a.path.is_dir());
        fs::remove_dir_all(library.dir()).unwrap();
    }

    #[test]
    fn imports_are_copied_listed_and_deduplicated() {
        let library = library("import");
        library.create_document("Mine").unwrap();
        let outside = library.dir().with_extension("outside");
        fs::create_dir_all(&outside).unwrap();
        let source = outside.join("Essay.hte.json");
        fs::write(&source, b"export bytes").unwrap();

        let imported = library.import(&source).unwrap();
        assert_eq!(imported.kind, EntryKind::Imported);
        assert_eq!(imported.name, "Essay");
        assert_eq!(fs::read(&imported.path).unwrap(), b"export bytes");
        // The same file again: the existing copy.
        assert_eq!(library.import(&source).unwrap(), imported);
        // A different file with the same name: a second copy.
        fs::write(&source, b"other bytes").unwrap();
        assert_eq!(library.import(&source).unwrap().name, "Essay 2");
        assert_eq!(
            names(&library),
            [
                (EntryKind::Document, "Mine".into()),
                (EntryKind::Imported, "Essay".into()),
                (EntryKind::Imported, "Essay 2".into())
            ]
        );
        // Imports and documents have separate names.
        let renamed = library.rename(&imported, "Mine").unwrap();
        assert_eq!(renamed.path, library.dir().join("Imported/Mine.hte.json"));

        library.remove(&renamed).unwrap();
        assert!(!renamed.path.exists());
        fs::remove_dir_all(library.dir()).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn removing_a_document_discards_its_directory() {
        let library = library("remove");
        let entry = library.create_document("Gone").unwrap();
        fs::write(entry.path.join("ledger.jsonl"), "").unwrap();
        library.remove(&entry).unwrap();
        assert!(library.list().unwrap().is_empty());
        fs::remove_dir_all(library.dir()).unwrap();
    }
}
