use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use ring::digest::{SHA256, digest};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

use crate::models::{Folder, Profile, Tag};
use crate::passphrase::hex;

use super::{DocStore, FOLDERS, IMPORT_MARKER, META, PROFILES, StorageError, TAGS, put_typed};

/// Why importing the old clear-text files failed.
#[derive(Debug, PartialEq, Eq)]
pub enum MigrationError {
    /// A file could not be read or is not valid JSON.
    Unreadable {
        /// The file name.
        file: &'static str,
        /// What is wrong, without any of the file's contents.
        reason: String,
    },
    /// An entry of a file is not a profile, tag or folder.
    BadItem {
        /// The file name.
        file: &'static str,
        /// The position of the entry.
        index: usize,
    },
    /// A document read back out of the vault does not match what was imported.
    VerificationFailed {
        /// Vault collection name (`"profiles"`, `"tags"`, or `"folders"`).
        collection: &'static str,
        /// The document id.
        id: String,
    },
    /// The vault says this file was imported before, but it has changed since.
    /// Nothing is imported or deleted, because the vault may have been edited
    /// since.
    ChangedSinceImport {
        /// The file name.
        file: &'static str,
    },
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { file, reason } => write!(f, "{file} cannot be read ({reason})"),
            Self::BadItem { file, index } => {
                write!(f, "entry {index} of {file} is not valid")
            }
            Self::VerificationFailed { collection, id } => write!(
                f,
                "{collection}/{id} did not read back from the vault the way it was written"
            ),
            Self::ChangedSinceImport { file } => write!(
                f,
                "{file} was imported earlier but has changed since; move it out of the app-data \
                 directory if you no longer need it"
            ),
        }
    }
}

impl std::error::Error for MigrationError {}

impl From<MigrationError> for StorageError {
    fn from(error: MigrationError) -> Self {
        Self::Migration(error)
    }
}

/// The three files an earlier version kept in clear text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Profiles,
    Tags,
    Folders,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Profiles, Self::Tags, Self::Folders];

    pub(super) fn file_name(self) -> &'static str {
        match self {
            Self::Profiles => "profiles.json",
            Self::Tags => "tags.json",
            Self::Folders => "folders.json",
        }
    }

    fn collection(self) -> &'static str {
        match self {
            Self::Profiles => PROFILES,
            Self::Tags => TAGS,
            Self::Folders => FOLDERS,
        }
    }

    /// Parses one entry as the type this file holds. Returns its id and the
    /// document as the app would save it, defaults filled in.
    fn normalize(self, raw: &Value) -> Option<(String, Value)> {
        fn run<T: DeserializeOwned + Serialize>(
            raw: &Value,
            id: impl Fn(&T) -> &str,
        ) -> Option<(String, Value)> {
            let typed: T = T::deserialize(raw).ok()?;
            let doc = serde_json::to_value(&typed).ok()?;
            Some((id(&typed).to_owned(), doc))
        }
        match self {
            Self::Profiles => run::<Profile>(raw, |p| &p.id),
            Self::Tags => run::<Tag>(raw, |t| &t.id),
            Self::Folders => run::<Folder>(raw, |f| &f.id),
        }
    }
}

/// What a finished import leaves behind.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// Documents imported.
    pub imported: usize,
    /// Files that were imported and verified but could not be deleted.
    pub not_removed: Vec<&'static str>,
}

impl MigrationReport {
    /// A warning for the window, when a clear-text file is still there.
    pub(super) fn warning(&self) -> Option<String> {
        if self.not_removed.is_empty() {
            return None;
        }
        Some(format!(
            "Your profiles were moved into the encrypted vault, but {} could not be deleted. \
             It still holds them in clear text: delete it yourself.",
            self.not_removed.join(", ")
        ))
    }
}

/// The digests of the files an import has verified, saved in the vault until
/// the files are gone.
///
/// If deleting a file fails, the next start must not import it again: the
/// vault may have been edited since, and importing would overwrite those
/// edits. With this record it deletes the file instead. The digest is what
/// tells "the file I imported" from "a different file that appeared later".
#[derive(Debug, Serialize, Deserialize)]
struct ImportMarker {
    files: BTreeMap<String, String>,
}

/// One entry of a legacy file.
struct LegacyDoc {
    id: String,
    /// The entry as it was written in the file.
    raw: Value,
    /// The entry as the app saves it.
    normalized: Value,
}

struct LegacyFile {
    kind: Kind,
    path: PathBuf,
    digest: String,
    bytes: Vec<u8>,
}

/// Future returned by the legacy-file removal callback.
pub(super) type RemoveFuture = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

/// Imports `profiles.json`, `tags.json` and `folders.json` from `dir` into
/// `store`, if they exist.
///
/// The order is the whole point:
///
/// 1. every file is parsed first, so a broken one stops everything;
/// 2. every document is written to the vault;
/// 3. every document is read back and compared with the file it came from;
/// 4. only then are the files deleted.
///
/// If a step fails, the files are untouched. The comparison is strict: every
/// field of every entry in a file has to be present, unchanged, in the vault,
/// so a field the app would drop is a failure, not a silent loss.
///
/// Returns `None` when there was nothing to import.
pub(crate) async fn migrate_legacy<S: DocStore>(
    store: &S,
    dir: &Path,
    remove: &(dyn Fn(&Path) -> RemoveFuture + Sync),
) -> Result<Option<MigrationReport>, StorageError> {
    let marker = match store.doc(META, IMPORT_MARKER).await? {
        Some(doc) => serde_json::from_value::<ImportMarker>(doc).ok(),
        None => None,
    };

    let files = read_legacy_files(dir).await?;
    if files.is_empty() {
        if marker.is_some() {
            store.delete_doc(META, IMPORT_MARKER).await?;
        }
        return Ok(None);
    }

    if let Some(marker) = marker {
        // Resume cleanup without re-importing because an earlier run verified these files before failing to delete them.
        for file in &files {
            let name = file.kind.file_name();
            if marker.files.get(name) != Some(&file.digest) {
                return Err(MigrationError::ChangedSinceImport { file: name }.into());
            }
        }
        return finish(store, &files, 0, remove).await.map(Some);
    }

    let mut imported = Vec::new();
    for file in &files {
        imported.push((file.kind, parse_legacy(file)?));
    }

    for (kind, docs) in &imported {
        for doc in docs {
            store
                .put_doc(kind.collection(), &doc.id, &doc.normalized)
                .await?;
        }
    }

    for (kind, docs) in &imported {
        for doc in docs {
            let stored = store.doc(kind.collection(), &doc.id).await?;
            let matches = stored
                .as_ref()
                .is_some_and(|stored| *stored == doc.normalized && json_covers(&doc.raw, stored));
            if !matches {
                return Err(MigrationError::VerificationFailed {
                    collection: kind.collection(),
                    id: doc.id.clone(),
                }
                .into());
            }
        }
    }

    let marker = ImportMarker {
        files: files
            .iter()
            .map(|file| (file.kind.file_name().to_owned(), file.digest.clone()))
            .collect(),
    };
    put_typed(store, META, IMPORT_MARKER, &marker).await?;

    let count = imported.iter().map(|(_, docs)| docs.len()).sum();
    finish(store, &files, count, remove).await.map(Some)
}

/// Deletes the verified files, and the marker once none is left.
async fn finish<S: DocStore>(
    store: &S,
    files: &[LegacyFile],
    imported: usize,
    remove: &(dyn Fn(&Path) -> RemoveFuture + Sync),
) -> Result<MigrationReport, StorageError> {
    let mut report = MigrationReport {
        imported,
        not_removed: Vec::new(),
    };
    for file in files {
        match remove(&file.path).await {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                warn!(file = file.kind.file_name(), error = %error, "could not delete a legacy file");
                report.not_removed.push(file.kind.file_name());
            }
        }
    }
    if report.not_removed.is_empty() {
        store.delete_doc(META, IMPORT_MARKER).await?;
    }
    Ok(report)
}

/// Reads whichever legacy files exist. A file that is there but cannot be
/// read is an error, not an absence.
async fn read_legacy_files(dir: &Path) -> Result<Vec<LegacyFile>, StorageError> {
    let mut files = Vec::new();
    for kind in Kind::ALL {
        let path = dir.join(kind.file_name());
        let present =
            tokio::fs::try_exists(&path)
                .await
                .map_err(|error| MigrationError::Unreadable {
                    file: kind.file_name(),
                    reason: error.kind().to_string(),
                })?;
        if !present {
            continue;
        }
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|error| MigrationError::Unreadable {
                file: kind.file_name(),
                reason: error.kind().to_string(),
            })?;
        files.push(LegacyFile {
            kind,
            digest: hex(digest(&SHA256, &bytes).as_ref()),
            path,
            bytes,
        });
    }
    Ok(files)
}

/// Parses a legacy file into documents. Where an id appears twice the later
/// entry wins, as it did when the app loaded the file.
fn parse_legacy(file: &LegacyFile) -> Result<Vec<LegacyDoc>, MigrationError> {
    let name = file.kind.file_name();
    // serde_json's messages can quote a value, so only the position is kept.
    let entries: Vec<Value> =
        serde_json::from_slice(&file.bytes).map_err(|error| MigrationError::Unreadable {
            file: name,
            reason: format!(
                "not a JSON array of entries, at line {} column {}",
                error.line(),
                error.column()
            ),
        })?;

    let mut docs: Vec<LegacyDoc> = Vec::with_capacity(entries.len());
    for (index, raw) in entries.into_iter().enumerate() {
        let (id, normalized) = file
            .kind
            .normalize(&raw)
            .ok_or(MigrationError::BadItem { file: name, index })?;
        let raw = canonicalize_legacy_aliases(file.kind, raw);
        let doc = LegacyDoc {
            id,
            raw,
            normalized,
        };
        match docs.iter_mut().find(|existing| existing.id == doc.id) {
            Some(existing) => *existing = doc,
            None => docs.push(doc),
        }
    }
    Ok(docs)
}

/// Normalizes known enum casing aliases that earlier clear-text files wrote
/// before `seleniumbase_rs::DriverMode` serialized lowercase (`"WebDriver"` ->
/// `"webdriver"`, `"Cdp"` -> `"cdp"`, `"Uc"` -> `"uc"`), without touching any
/// other field so unknown or dropped fields still fail verification.
fn canonicalize_legacy_aliases(kind: Kind, mut raw: Value) -> Value {
    if kind == Kind::Profiles
        && let Some(mode) = raw.get_mut("mode")
        && let Some(canonical) = match mode.as_str() {
            Some("WebDriver") => Some("webdriver"),
            Some("Cdp") => Some("cdp"),
            Some("Uc") => Some("uc"),
            _ => None,
        }
    {
        *mode = Value::String(canonical.to_owned());
    }
    raw
}

/// Whether `stored` holds everything `legacy` says.
///
/// Objects match when every key of `legacy` is in `stored` with a matching
/// value (extra keys in `stored`, such as defaults the app filled in, are
/// fine, and a `null` counts as absent). Numbers match by value, so `100` and
/// `100.0` agree.
pub(super) fn json_covers(legacy: &Value, stored: &Value) -> bool {
    match (legacy, stored) {
        (Value::Object(legacy), Value::Object(stored)) => {
            legacy.iter().all(|(key, value)| match stored.get(key) {
                Some(found) => json_covers(value, found),
                None => value.is_null(),
            })
        }
        (Value::Array(legacy), Value::Array(stored)) => {
            legacy.len() == stored.len()
                && legacy
                    .iter()
                    .zip(stored)
                    .all(|(legacy, stored)| json_covers(legacy, stored))
        }
        (Value::Number(legacy), Value::Number(stored)) => {
            legacy == stored || legacy.as_f64() == stored.as_f64()
        }
        (legacy, stored) => legacy == stored,
    }
}
