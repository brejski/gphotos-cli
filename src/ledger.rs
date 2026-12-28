use crate::auth::config_dir;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// On-disk record of files that have already been uploaded AND added to an
/// album. Lets an interrupted `upload` run resume without re-sending the files
/// that already made it to Google Photos.
#[derive(Serialize, Deserialize, Default)]
struct LedgerFile {
    uploaded: HashMap<String, Entry>,
}

/// A fingerprint of a file as it was when we uploaded it. If the file on disk
/// later changes size or mtime, we treat it as new and upload it again.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Entry {
    size: u64,
    mtime: i64,
}

pub struct Ledger {
    entries: HashMap<String, Entry>,
    dirty: bool,
}

impl Ledger {
    /// Read the ledger from disk, or start an empty one if it is missing or
    /// unreadable.
    pub fn load() -> Self {
        let entries = ledger_path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str::<LedgerFile>(&text).ok())
            .map(|f| f.uploaded)
            .unwrap_or_default();
        Ledger {
            entries,
            dirty: false,
        }
    }

    /// Has this exact file (same path, size and mtime) already been uploaded?
    pub fn contains(&self, path: &Path) -> bool {
        match (key_for(path), fingerprint(path)) {
            (key, Some(fp)) => self.entries.get(&key) == Some(&fp),
            _ => false,
        }
    }

    /// Record that `path` has been uploaded and added to its album.
    pub fn mark_done(&mut self, path: &Path) {
        if let Some(fp) = fingerprint(path) {
            self.entries.insert(key_for(path), fp);
            self.dirty = true;
        }
    }

    /// Persist the ledger if anything changed since the last save. Best effort:
    /// a failure here must not abort an upload that already succeeded.
    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        if let Some(path) = ledger_path() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let file = LedgerFile {
                uploaded: self.entries.clone(),
            };
            if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
                if fs::write(&path, bytes).is_ok() {
                    self.dirty = false;
                }
            }
        }
    }
}

/// Stable key for a file across runs: its canonical absolute path when that can
/// be resolved, otherwise its path as given.
fn key_for(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// size + mtime fingerprint, or `None` if the file can't be read.
fn fingerprint(path: &Path) -> Option<Entry> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some(Entry {
        size: meta.len(),
        mtime,
    })
}

fn ledger_path() -> Option<PathBuf> {
    config_dir().ok().map(|d| d.join("uploaded.json"))
}

/// Delete the on-disk ledger, if present. Used by `logout`.
pub fn clear() -> std::io::Result<()> {
    if let Some(path) = ledger_path() {
        if path.exists() {
            return fs::remove_file(path);
        }
    }
    Ok(())
}
