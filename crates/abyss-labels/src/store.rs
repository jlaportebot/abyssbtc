//! Built-in sets plus the label files of a directory, reloaded when the files change.

use crate::index::{Caps, LabelIndex, Part};
use crate::set::{parse_label_file, LabelSet};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Largest label file that is read; over a million rows fit.
pub const MAX_LABEL_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Extension of label files.
const EXTENSION: &str = "csv";

/// What tells a changed file from an unchanged one, besides its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Signature {
    len: u64,
    modified: Option<SystemTime>,
}

/// A label file found in the directory.
struct Found {
    path: PathBuf,
    /// `None` when the file cannot be examined.
    signature: Option<Signature>,
}

/// A label file as last loaded.
struct Loaded {
    signature: Option<Signature>,
    /// The newest version that could be read; empty if none could.
    set: LabelSet,
    /// Why the current version could not be read.
    failure: Option<String>,
}

/// What the reloader remembers between scans.
#[derive(Default)]
struct Files {
    loaded: BTreeMap<String, Loaded>,
    /// Why the directory could not be listed by the last scan.
    dir_failure: Option<String>,
    /// Warnings already given, so that each is logged once.
    warned: HashSet<String>,
}

impl Files {
    fn warn_once(&mut self, warning: String) {
        if !self.warned.contains(&warning) {
            tracing::warn!("{warning}");
            self.warned.insert(warning);
        }
    }
}

/// Built-in sets plus the `*.csv` files of a directory, reloaded when the files change.
pub struct LabelStore {
    dir: Option<PathBuf>,
    builtin: Vec<LabelSet>,
    /// Held for the whole of a reload, so that reloads do not overlap.
    files: Mutex<Files>,
    index: RwLock<Arc<LabelIndex>>,
    generation: AtomicU64,
}

impl LabelStore {
    /// Loads the built-in sets and the directory's files before returning.
    #[must_use]
    pub fn new(dir: Option<PathBuf>, builtin: Vec<LabelSet>) -> Self {
        let store = Self {
            dir,
            builtin,
            files: Mutex::default(),
            index: RwLock::default(),
            generation: AtomicU64::new(0),
        };
        let mut files = Files::default();
        store.refresh(&mut files);
        store.publish(&files);
        *store.files.lock().unwrap_or_else(PoisonError::into_inner) = files;
        store
    }

    /// The current index.
    #[must_use]
    pub fn index(&self) -> Arc<LabelIndex> {
        Arc::clone(&self.index.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Grows by one with every reload that changed something. A caller keying a cache by it reads
    /// it before [`LabelStore::index`].
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Scan the directory again and reparse the changed files; `true` if anything changed.
    /// This blocks on file I/O.
    pub fn reload_if_changed(&self) -> bool {
        let mut files = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.refresh(&mut files) {
            return false;
        }
        self.publish(&files);
        self.generation.fetch_add(1, Ordering::Release);
        true
    }

    /// Bring `files` up to date with the directory; `true` if a file was added, changed or removed,
    /// or the directory stopped or started being readable. A directory that cannot be read keeps
    /// everything already loaded: one I/O error must not drop a sanctions list.
    fn refresh(&self, files: &mut Files) -> bool {
        match self.scan(files) {
            Ok(found) => {
                let recovered = files.dir_failure.take().is_some();
                Self::apply(files, found) || recovered
            }
            Err(reason) => {
                files.warn_once(reason.clone());
                files.dir_failure.replace(reason.clone()) != Some(reason)
            }
        }
    }

    /// Load the new and changed files of a complete listing and forget the removed ones.
    fn apply(files: &mut Files, found: BTreeMap<String, Found>) -> bool {
        let before = files.loaded.len();
        files.loaded.retain(|name, _| found.contains_key(name));
        let mut changed = files.loaded.len() != before;
        for (name, file) in found {
            let previous = files.loaded.get(&name);
            if previous.is_some_and(|p| p.signature == file.signature) {
                continue;
            }
            let loaded = load(&name, &file, files.loaded.remove(&name));
            files.loaded.insert(name, loaded);
            changed = true;
        }
        changed
    }

    /// The label files of the directory by set name; none when it is unset or does not exist.
    fn scan(&self, files: &mut Files) -> Result<BTreeMap<String, Found>, String> {
        let Some(dir) = &self.dir else {
            return Ok(BTreeMap::new());
        };
        match fs::read_dir(dir) {
            Ok(entries) => self.collect(files, entries.map(|e| e.map(|e| e.path()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(self.unreadable(&error)),
        }
    }

    /// The label files among `entries`; an entry that cannot be listed fails the whole scan.
    fn collect(
        &self,
        files: &mut Files,
        entries: impl Iterator<Item = io::Result<PathBuf>>,
    ) -> Result<BTreeMap<String, Found>, String> {
        let mut found = BTreeMap::new();
        for entry in entries {
            let path = entry.map_err(|error| self.unreadable(&error))?;
            self.consider(path, files, &mut found);
        }
        Ok(found)
    }

    fn unreadable(&self, error: &io::Error) -> String {
        let dir = self.dir.as_deref().unwrap_or_else(|| Path::new(""));
        format!(
            "cannot read the labels directory {}: {error}",
            dir.display()
        )
    }

    /// Add `path` to `found` if it is a label file that no built-in set shadows.
    fn consider(&self, path: PathBuf, files: &mut Files, found: &mut BTreeMap<String, Found>) {
        if path.extension().is_none_or(|e| e != EXTENSION) {
            return;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            files.warn_once(format!("ignoring {}: not a UTF-8 name", path.display()));
            return;
        };
        if self.builtin.iter().any(|set| set.name == name) {
            files.warn_once(format!(
                "ignoring {}: a built-in set's name",
                path.display()
            ));
            return;
        }
        let signature = match fs::metadata(&path) {
            // Directories, pipes and devices are not label files.
            Ok(meta) if !meta.is_file() => return,
            Ok(meta) => Some(Signature {
                len: meta.len(),
                modified: meta.modified().ok(),
            }),
            Err(_) => None,
        };
        found.insert(name.to_owned(), Found { path, signature });
    }

    /// Build the index of what is loaded and make it current.
    fn publish(&self, files: &Files) {
        let directory = files.dir_failure.as_deref();
        let builtin = self.builtin.iter().map(|set| Part {
            set,
            failure: directory,
        });
        let loaded = files.loaded.values().map(|file| Part {
            set: &file.set,
            failure: directory.or(file.failure.as_deref()),
        });
        let parts: Vec<Part<'_>> = builtin.chain(loaded).collect();
        let index = Arc::new(LabelIndex::merge(&parts, Caps::default()));
        *self.index.write().unwrap_or_else(PoisonError::into_inner) = index;
    }
}

/// Parse a new or changed file. One that cannot be read keeps what `previous` held.
fn load(name: &str, found: &Found, previous: Option<Loaded>) -> Loaded {
    let file = format!("{name}.{EXTENSION}");
    let now = unix_time();
    match read_label_file(&found.path, MAX_LABEL_FILE_BYTES) {
        Ok(text) => Loaded {
            signature: found.signature,
            set: parse_label_file(name, Some(&file), &text, now),
            failure: None,
        },
        Err(reason) => {
            tracing::warn!(path = %found.path.display(), %reason, "label file not loaded");
            let empty = || LabelSet::empty(name, Some(&file), now);
            Loaded {
                signature: found.signature,
                set: previous.map_or_else(empty, |p| p.set),
                failure: Some(reason),
            }
        }
    }
}

/// The text of a regular file of at most `limit` bytes, or why it cannot be had.
fn read_label_file(path: &Path, limit: u64) -> Result<String, String> {
    let read = |path: &Path| -> io::Result<Vec<u8>> {
        // Checked before opening: opening a pipe would block.
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut bytes = Vec::new();
        File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read(path).map_err(|error| format!("cannot read the file: {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("file is larger than the limit of {limit} bytes"));
    }
    String::from_utf8(bytes).map_err(|error| {
        let offset = error.utf8_error().valid_up_to();
        format!("file is not UTF-8 (first bad byte at offset {offset})")
    })
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests;
