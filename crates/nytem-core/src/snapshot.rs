//! Snapshots: copies of the working tree, taken before an agent run and restored on request.
//!
//! A snapshot is stored under `.nytem/snapshots/<id>/`: the copies in `files/`, next to a
//! `manifest.json` that records the SHA-256 and size of every file. Restore checks the stored
//! copies against the manifest before it writes anything.
//!
//! When the agent creates a file, that is recorded in `created.json` in the same folder. Restore
//! removes such a file only while it still holds exactly what the agent wrote. Any other file
//! that is not in the snapshot is left alone.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::CoreError;
use crate::registry::is_valid_id;

/// The largest total size of one snapshot, as set in the technical design.
pub const DEFAULT_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;

/// The folder in a project that holds its snapshots, and its name before the program was renamed.
const HOME: &str = ".nytem";
const OLD_HOME: &str = ".triple-m";
const MANIFEST: &str = "manifest.json";
/// The folder inside a snapshot that holds the copied files, so a project file named
/// `manifest.json` cannot collide with the snapshot's own record.
const FILES: &str = "files";
/// Files the agent created after the snapshot was taken, with the hash of what it wrote.
const RUN_LOG: &str = "run.json";
const CREATED: &str = "created.json";
/// Version 1 kept the copies directly in the snapshot folder. It can still be restored.
const SCHEMA_VERSION: u32 = 2;
/// Never copied, at any depth: git data, build output, snapshots, and the local secrets file.
/// Folders of downloaded or built files that a package manager can recreate are skipped too:
/// copying them would fill the disk and stop the snapshot from being taken at all.
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    HOME,
    OLD_HOME,
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
];
/// The most snapshots one project may hold. Each one is a full copy, so an unattended caller
/// cannot fill the disk by taking them forever.
pub const MAX_SNAPSHOTS: usize = 50;
const SKIPPED_FILES: &[&str] = &[".env"];

/// One file in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Path relative to the working tree, with `/` as the separator.
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

/// The record stored next to a snapshot's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub created_unix: u64,
    /// True when the agent took it by itself before its first change. Only these are ever
    /// removed to make room for a new one.
    #[serde(default)]
    pub automatic: bool,
    pub files: Vec<ManifestEntry>,
}

/// What a restore would do, or did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestorePlan {
    /// Files that differ from the snapshot or are missing. Applying the restore overwrites them.
    pub to_write: Vec<String>,
    /// Files that already match the snapshot.
    pub unchanged: usize,
    /// Files the agent created since the snapshot, unchanged since then. Applying the restore
    /// removes them.
    pub to_remove: Vec<String>,
    /// Other files that exist now but are not in the snapshot. Restore leaves them alone.
    pub kept: Vec<String>,
}

/// A new snapshot id from the current time, such as `1733241600-123`. Two ids made by one program
/// are never the same, also when they are made within one millisecond.
pub fn new_id() -> String {
    static LAST: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    *last = millis(SystemTime::now()).max(*last + 1);
    format!("{}-{:03}", *last / 1000, *last % 1000)
}

/// Copies the working tree into a new snapshot. Fails, and leaves nothing behind, if the
/// id is taken or the total size is over `limit_bytes`.
pub fn create(root: &Path, id: &str, limit_bytes: u64) -> Result<Manifest, CoreError> {
    create_inner(root, id, limit_bytes, false, &[])
}

/// Like `create`, for the snapshot the agent takes before its first change. When the store is
/// full, the oldest snapshots taken this way are removed to make room, so a project never
/// reaches a point where the agent can no longer work. Snapshots you took yourself are kept.
pub fn create_automatic(root: &Path, id: &str, limit_bytes: u64) -> Result<Manifest, CoreError> {
    create_inner(root, id, limit_bytes, true, &[])
}

/// Like `create_automatic`, but never removes the snapshots named in `keep`, because going back
/// depends on them. When nothing else can go, the store holds one more than its limit.
pub fn create_keeping(
    root: &Path,
    id: &str,
    limit_bytes: u64,
    keep: &[&str],
) -> Result<Manifest, CoreError> {
    create_inner(root, id, limit_bytes, true, keep)
}

fn create_inner(
    root: &Path,
    id: &str,
    limit_bytes: u64,
    automatic: bool,
    keep: &[&str],
) -> Result<Manifest, CoreError> {
    let dir = snapshot_dir(root, id)?;
    if dir.exists() {
        return Err(CoreError::SnapshotExists(id.to_string()));
    }
    // How many must go before this one fits, and which ones may.
    let existing = list(root)?;
    let excess = (existing.len() + 1).saturating_sub(MAX_SNAPSHOTS);
    let mut to_drop = Vec::new();
    if excess > 0 {
        if automatic {
            let may_go: Vec<String> = existing
                .into_iter()
                .filter(|id| !keep.contains(&id.as_str()))
                .collect();
            to_drop = oldest_automatic(root, &may_go, excess);
        }
        if to_drop.len() < excess && keep.is_empty() {
            return Err(CoreError::SnapshotLimit(MAX_SNAPSHOTS));
        }
    }
    let sources = collect_files(root)?;
    let total: u64 = sources.iter().map(|(_, _, bytes)| *bytes).sum();
    if total > limit_bytes {
        return Err(CoreError::SnapshotTooLarge {
            bytes: total,
            limit: limit_bytes,
        });
    }

    keep_out_of_git(root)?;
    let written = (|| -> Result<Manifest, CoreError> {
        let mut files = Vec::with_capacity(sources.len());
        for (rel, source, _) in &sources {
            let target = dir.join(FILES).join(rel);
            let (sha256, bytes) = copy_and_hash(source, &target)?;
            files.push(ManifestEntry {
                path: rel.clone(),
                sha256,
                bytes,
            });
        }
        let manifest = Manifest {
            schema_version: SCHEMA_VERSION,
            id: id.to_string(),
            created_unix: unix_now(),
            automatic,
            files,
        };
        let text = serde_json::to_string_pretty(&manifest)?;
        fs::create_dir_all(&dir).map_err(|e| io_err(&dir, e))?;
        write_file(&dir.join(MANIFEST), text.as_bytes())?;
        Ok(manifest)
    })();

    let manifest = match written {
        Ok(manifest) => manifest,
        Err(err) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
    };
    // Only now that the new snapshot is safely written.
    for old in to_drop {
        match fs::remove_dir_all(&old) {
            Ok(()) => tracing::info!(path = %old.display(), "old automatic snapshot removed"),
            Err(e) => tracing::warn!(path = %old.display(), "could not remove a snapshot: {e}"),
        }
    }
    tracing::info!(
        snapshot = id,
        files = manifest.files.len(),
        bytes = total,
        "snapshot written"
    );
    Ok(manifest)
}

/// The folders of the oldest snapshots the agent took by itself, at most `count`.
fn oldest_automatic(root: &Path, ids: &[String], count: usize) -> Vec<PathBuf> {
    let mut found: Vec<(u64, String, PathBuf)> = ids
        .iter()
        .filter_map(|id| {
            let dir = snapshot_dir(root, id).ok()?;
            let manifest = read_manifest(&dir, id).ok()?;
            manifest
                .automatic
                .then(|| (manifest.created_unix, id.clone(), dir))
        })
        .collect();
    found.sort();
    found.into_iter().take(count).map(|(_, _, d)| d).collect()
}

/// The project folder for snapshots. A project that has some from before the new name keeps using
/// that folder, so none of them is lost.
fn home(root: &Path) -> PathBuf {
    let (new, old) = (root.join(HOME), root.join(OLD_HOME));
    if !new.exists() && old.join("snapshots").is_dir() {
        old
    } else {
        new
    }
}

/// Where a project's snapshots are.
pub fn store(root: &Path) -> PathBuf {
    home(root).join("snapshots")
}

/// Puts a `.gitignore` in `.nytem` so `git add .` never commits snapshots, which can hold
/// copies of files the project itself ignores.
fn keep_out_of_git(root: &Path) -> Result<(), CoreError> {
    let dir = home(root);
    let ignore = dir.join(".gitignore");
    if fs::symlink_metadata(&ignore).is_ok() {
        return Ok(());
    }
    fs::create_dir_all(&dir).map_err(|e| io_err(&dir, e))?;
    write_file(&ignore, b"*\n")
}

/// Records what the agent wrote to `rel` after snapshot `id` was taken, so a restore can remove
/// it. `is_new` says the file did not exist before this write. A file that already existed and
/// was not made by the agent is not recorded: it is someone else's, so a restore must not remove
/// it. A file that is in the snapshot is not recorded either: a restore puts it back.
pub fn record_created(root: &Path, id: &str, rel: &str, is_new: bool) -> Result<(), CoreError> {
    let dir = snapshot_dir(root, id)?;
    let manifest = read_manifest(&dir, id)?;
    let cleaned = rel.trim().replace('\\', "/");
    let plain: PathBuf = Path::new(&cleaned)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    let path = checked_relative_path(&plain.to_string_lossy())?;
    let key = relative(Path::new(""), &path);
    if manifest.files.iter().any(|f| f.path == key) {
        return Ok(());
    }
    let mut created = read_created(&dir)?;
    if !is_new && !created.contains_key(&key) {
        return Ok(());
    }
    created.insert(key, hash_file(&root.join(&path))?);
    let text = serde_json::to_string_pretty(&created)?;
    write_file(&dir.join(CREATED), text.as_bytes())
}

/// What the agent did after a snapshot was taken, kept next to it. It is how a run's changes are
/// told apart from edits you made in the meantime.
#[derive(Debug, Default, Serialize, Deserialize)]
struct RunLog {
    /// Each file the agent wrote, with the hash it left.
    written: BTreeMap<String, String>,
    /// Each file or folder the agent deleted. A file may have taken a folder's place since.
    deleted: BTreeSet<String>,
    /// When each command ran, as milliseconds since 1970. A command can change any file.
    commands: Vec<(u64, u64)>,
}

fn change_log(
    root: &Path,
    id: &str,
    change: impl FnOnce(&mut RunLog) -> Result<(), CoreError>,
) -> Result<(), CoreError> {
    let dir = snapshot_dir(root, id)?;
    let mut log = read_log(&dir)?;
    change(&mut log)?;
    write_file(&dir.join(RUN_LOG), serde_json::to_string(&log)?.as_bytes())
}

fn read_log(dir: &Path) -> Result<RunLog, CoreError> {
    let path = dir.join(RUN_LOG);
    if !path.is_file() {
        return Ok(RunLog::default());
    }
    let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
    Ok(serde_json::from_str(&text)?)
}

/// Records that the agent wrote or deleted `rel`.
pub fn record_change(root: &Path, id: &str, rel: &str) -> Result<(), CoreError> {
    let cleaned = rel.trim().replace('\\', "/");
    let plain: PathBuf = Path::new(&cleaned)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    let path = checked_relative_path(&plain.to_string_lossy())?;
    let live = root.join(&path);
    let hash = if live.is_file() {
        Some(hash_file(&live)?)
    } else {
        None
    };
    change_log(root, id, |log| {
        let key = relative(Path::new(""), &path);
        match hash {
            Some(hash) => {
                log.written.insert(key, hash);
            }
            None => {
                log.deleted.insert(key);
            }
        }
        Ok(())
    })
}

/// Records when a command ran.
pub fn record_command(
    root: &Path,
    id: &str,
    start: SystemTime,
    end: SystemTime,
) -> Result<(), CoreError> {
    change_log(root, id, |log| {
        log.commands.push((millis(start), millis(end)));
        Ok(())
    })
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// One file a run changed: its hash before and after. `None` means there was no file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// Every file that differs from snapshot `id` now, whoever changed it.
pub fn all_changes(root: &Path, id: &str) -> Result<Vec<Change>, CoreError> {
    let manifest = read_manifest(&snapshot_dir(root, id)?, id)?;
    let mut before: BTreeMap<String, String> = manifest
        .files
        .into_iter()
        .map(|f| (f.path, f.sha256))
        .collect();
    let mut changes = Vec::new();
    for (path, live, _) in collect_files(root)? {
        let after = Some(hash_file(&live)?);
        let before = before.remove(&path);
        if before != after {
            changes.push(Change {
                path,
                before,
                after,
            });
        }
    }
    // What is left was in the snapshot and is gone now.
    changes.extend(before.into_iter().map(|(path, hash)| Change {
        path,
        before: Some(hash),
        after: None,
    }));
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// What differs from snapshot `id` now: the changes the run made, and the paths that somebody
/// else changed in the meantime. A file counts as the run's when the agent wrote exactly what is
/// there now, or when it was last changed while one of its commands was running.
pub fn run_changes(root: &Path, id: &str) -> Result<(Vec<Change>, Vec<String>), CoreError> {
    let log = read_log(&snapshot_dir(root, id)?)?;
    // The system's file clock can be a few milliseconds behind.
    let by_command = |live: &Path| {
        let changed = fs::metadata(live).and_then(|m| m.modified()).map(millis);
        changed.is_ok_and(|at| {
            log.commands
                .iter()
                .any(|(start, end)| (start.saturating_sub(50)..=*end).contains(&at))
        })
    };
    let (ours, others): (Vec<Change>, Vec<Change>) =
        all_changes(root, id)?.into_iter().partition(|change| {
            if change.after.is_some() {
                return log.written.get(&change.path) == change.after.as_ref()
                    || by_command(&root.join(&change.path));
            }
            !log.commands.is_empty()
                || Path::new(&change.path)
                    .ancestors()
                    .any(|part| log.deleted.contains(&relative(Path::new(""), part)))
        });
    Ok((ours, others.into_iter().map(|c| c.path).collect()))
}

/// Moves a run's files back to how they were before it (`back`), or forward to how it left them.
/// `source` is the snapshot that holds the version wanted. A file that is not as the last move
/// left it was changed by somebody else since, so it is left alone and returned.
pub fn move_changes(
    root: &Path,
    source: &str,
    changes: &[Change],
    back: bool,
) -> Result<Vec<String>, CoreError> {
    let stored_root = snapshot_dir(root, source)?.join(FILES);
    let mut left_alone = Vec::new();
    let (mut removals, mut copies) = (Vec::new(), Vec::new());
    for change in changes {
        let (from, to) = if back {
            (&change.after, &change.before)
        } else {
            (&change.before, &change.after)
        };
        let rel = checked_relative_path(&change.path)?;
        let live = root.join(&rel);
        refuse_links(root, &live)?;
        let now = if live.is_file() {
            Some(hash_file(&live)?)
        } else {
            None
        };
        if now == *to {
            continue;
        }
        if now != *from {
            left_alone.push(change.path.clone());
            continue;
        }
        match to {
            None => removals.push(live),
            Some(hash) => {
                let stored = stored_root.join(&rel);
                if !stored.is_file() || hash_file(&stored)? != *hash {
                    return Err(CoreError::SnapshotCorrupt(change.path.clone()));
                }
                copies.push((stored, live));
            }
        }
    }
    replace_files(root, &copies, &removals)?;
    Ok(left_alone)
}

/// Removes first, then copies: a file may be where a folder has to go, or the other way round.
fn replace_files(
    root: &Path,
    copies: &[(PathBuf, PathBuf)],
    removals: &[PathBuf],
) -> Result<(), CoreError> {
    for live in removals {
        fs::remove_file(live).map_err(|e| io_err(live, e))?;
        // `remove_dir` only removes an empty folder, so this stops at the first one in use.
        for parent in live.ancestors().skip(1).take_while(|p| *p != root) {
            if fs::remove_dir(parent).is_err() {
                break;
            }
        }
    }
    for (stored, live) in copies {
        if let Some(parent) = live.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
        }
        if live.is_dir() {
            fs::remove_dir(live).map_err(|e| io_err(live, e))?;
        }
        fs::copy(stored, live).map_err(|e| io_err(live, e))?;
    }
    Ok(())
}

/// The text of a file as snapshot `id` holds it.
pub fn stored_text(root: &Path, id: &str, path: &str) -> Option<String> {
    let dir = snapshot_dir(root, id).ok()?;
    fs::read_to_string(dir.join(FILES).join(checked_relative_path(path).ok()?)).ok()
}

fn read_created(dir: &Path) -> Result<BTreeMap<String, String>, CoreError> {
    let path = dir.join(CREATED);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
    Ok(serde_json::from_str(&text)?)
}

/// Snapshot ids in the store, sorted. Empty when no snapshot exists yet.
pub fn list(root: &Path) -> Result<Vec<String>, CoreError> {
    let store = store(root);
    if !store.is_dir() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for entry in read_dir(&store)? {
        let entry = entry.map_err(|e| io_err(&store, e))?;
        if entry.file_type().map_err(|e| io_err(&store, e))?.is_dir() {
            ids.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    ids.sort();
    Ok(ids)
}

/// Works out what restoring snapshot `id` would change. When `apply` is true, it also
/// makes those changes. Every stored copy is checked against the manifest first, so a
/// damaged snapshot is refused before anything is written.
pub fn restore(root: &Path, id: &str, apply: bool) -> Result<RestorePlan, CoreError> {
    let dir = snapshot_dir(root, id)?;
    let manifest = read_manifest(&dir, id)?;
    let (stored_root, created) = if manifest.schema_version == 1 {
        (dir.clone(), BTreeMap::new())
    } else {
        (dir.join(FILES), read_created(&dir)?)
    };

    let mut plan = RestorePlan::default();
    let mut copies = Vec::new();
    for entry in &manifest.files {
        let rel = checked_relative_path(&entry.path)?;
        let stored = stored_root.join(&rel);
        if !stored.is_file() || hash_file(&stored)? != entry.sha256 {
            return Err(CoreError::SnapshotCorrupt(entry.path.clone()));
        }
        let live = root.join(&rel);
        if live.is_file() && hash_file(&live)? == entry.sha256 {
            plan.unchanged += 1;
        } else {
            plan.to_write.push(entry.path.clone());
            copies.push((stored, live));
        }
    }

    let in_snapshot: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    let mut removals = Vec::new();
    for (rel, live, _) in collect_files(root)? {
        if in_snapshot.contains(rel.as_str()) {
            continue;
        }
        // `collect_files` lists only regular files inside the project and follows no links, so
        // nothing named in `created.json` can reach outside it.
        match created.get(&rel) {
            Some(hash) if *hash == hash_file(&live)? => {
                plan.to_remove.push(rel);
                removals.push(live);
            }
            _ => plan.kept.push(rel),
        }
    }

    if apply {
        // Check every destination first, so a bad one stops the restore before any file is
        // written. Writing through a symbolic link would change a file outside the project.
        for (_, live) in &copies {
            refuse_links(root, live)?;
        }
        replace_files(root, &copies, &removals)?;
        tracing::info!(
            snapshot = id,
            written = copies.len(),
            removed = removals.len(),
            "snapshot restored"
        );
    }
    Ok(plan)
}

/// Fails if `live`, or any folder between `root` and it, is a symbolic link.
fn refuse_links(root: &Path, live: &Path) -> Result<(), CoreError> {
    let rel = live.strip_prefix(root).unwrap_or(live);
    let mut current = root.to_path_buf();
    for part in rel.components() {
        current.push(part);
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if meta.file_type().is_symlink() {
                return Err(CoreError::SnapshotCorrupt(format!(
                    "{} is a symbolic link, so it will not be written through",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

fn snapshot_dir(root: &Path, id: &str) -> Result<PathBuf, CoreError> {
    if !is_valid_id(id) {
        return Err(CoreError::InvalidSnapshotId(id.to_string()));
    }
    Ok(store(root).join(id))
}

fn read_manifest(dir: &Path, id: &str) -> Result<Manifest, CoreError> {
    let path = dir.join(MANIFEST);
    if !path.is_file() {
        return Err(CoreError::SnapshotNotFound(id.to_string()));
    }
    let text = fs::read_to_string(&path).map_err(|e| io_err(&path, e))?;
    let manifest: Manifest = serde_json::from_str(&text)?;
    if !(1..=SCHEMA_VERSION).contains(&manifest.schema_version) || manifest.id != id {
        return Err(CoreError::SnapshotCorrupt(MANIFEST.to_string()));
    }
    Ok(manifest)
}

/// Turns a manifest path into a safe relative path. Anything that is not a plain name,
/// such as `..`, an absolute path or a drive prefix, is refused.
fn checked_relative_path(path: &str) -> Result<PathBuf, CoreError> {
    let mut out = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => {
                // A snapshot never holds these, so a manifest that names one was not made by
                // nytem. Refusing them stops a planted snapshot from writing git hooks or
                // the secrets file. A colon or a trailing dot or space can name something else
                // on Windows, such as a stream of another file.
                let name = part.to_string_lossy();
                let lower = name.to_ascii_lowercase();
                let trimmed = lower.trim_end_matches(['.', ' ']);
                if SKIPPED_DIRS.contains(&trimmed)
                    || SKIPPED_FILES.contains(&trimmed)
                    || name.contains(':')
                    || trimmed.len() != lower.len()
                {
                    return Err(CoreError::SnapshotCorrupt(path.to_string()));
                }
                out.push(part);
            }
            _ => return Err(CoreError::SnapshotCorrupt(path.to_string())),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(CoreError::SnapshotCorrupt(path.to_string()));
    }
    Ok(out)
}

/// Every copied file in the working tree as (relative path, absolute path, size), sorted by path.
fn collect_files(root: &Path) -> Result<Vec<(String, PathBuf, u64)>, CoreError> {
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf, u64)>) -> Result<(), CoreError> {
    for entry in read_dir(dir)? {
        let entry = entry.map_err(|e| io_err(dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| io_err(&path, e))?;
        if file_type.is_symlink() {
            tracing::warn!(path = %path.display(), "skipping symbolic link");
        } else if file_type.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(root, &path, out)?;
            }
        } else if file_type.is_file() && !SKIPPED_FILES.contains(&name.as_str()) {
            let bytes = entry.metadata().map_err(|e| io_err(&path, e))?.len();
            out.push((relative(root, &path), path, bytes));
        }
    }
    Ok(())
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Copies `source` to `target` and returns the SHA-256 and byte count of what was copied.
fn copy_and_hash(source: &Path, target: &Path) -> Result<(String, u64), CoreError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let mut input = File::open(source).map_err(|e| io_err(source, e))?;
    let mut output = File::create(target).map_err(|e| io_err(target, e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = input.read(&mut buffer).map_err(|e| io_err(source, e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        output
            .write_all(&buffer[..read])
            .map_err(|e| io_err(target, e))?;
        total += read as u64;
    }
    // Keep the mode, so a script that could be run can still be run after a restore.
    #[cfg(unix)]
    {
        let mode = input.metadata().map_err(|e| io_err(source, e))?;
        fs::set_permissions(target, mode.permissions()).map_err(|e| io_err(target, e))?;
    }
    Ok((to_hex(hasher.finalize().as_slice()), total))
}

fn hash_file(path: &Path) -> Result<String, CoreError> {
    let mut input = File::open(path).map_err(|e| io_err(path, e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer).map_err(|e| io_err(path, e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(to_hex(hasher.finalize().as_slice()))
}

/// The SHA-256 of a text, as hex.
pub fn hash_text(text: &str) -> String {
    to_hex(Sha256::digest(text.as_bytes()).as_slice())
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let mut file = File::create(path).map_err(|e| io_err(path, e))?;
    file.write_all(bytes).map_err(|e| io_err(path, e))
}

fn read_dir(dir: &Path) -> Result<fs::ReadDir, CoreError> {
    fs::read_dir(dir).map_err(|e| io_err(dir, e))
}

fn io_err(path: &Path, source: io::Error) -> CoreError {
    CoreError::Io {
        path: path.display().to_string(),
        source,
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// SHA-256 of the five bytes "hello".
    const HELLO_SHA: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel)).unwrap()
    }

    #[test]
    fn snapshots_from_before_the_new_name_are_still_used() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.txt", "one");
        create(dir.path(), "s1", DEFAULT_LIMIT_BYTES).unwrap();
        fs::rename(dir.path().join(HOME), dir.path().join(OLD_HOME)).unwrap();
        write(dir.path(), "a.txt", "two");
        create(dir.path(), "s2", DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(list(dir.path()).unwrap(), ["s1", "s2"]);
        assert!(!dir.path().join(HOME).exists());
        restore(dir.path(), "s1", true).unwrap();
        assert_eq!(read(dir.path(), "a.txt"), "one");
    }

    #[test]
    fn create_records_every_file_with_its_hash() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        write(dir.path(), "sub/b.txt", "hello");
        let manifest = create(dir.path(), "snap-1", DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(manifest.files[0].path, "a.txt");
        assert_eq!(manifest.files[0].sha256, HELLO_SHA);
        assert_eq!(manifest.files[1].path, "sub/b.txt");
        assert_eq!(manifest.files[1].bytes, 5);
        assert!(dir
            .path()
            .join(".nytem/snapshots/snap-1/manifest.json")
            .is_file());
    }

    #[test]
    fn create_skips_git_build_output_snapshots_and_env() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "keep.txt", "k");
        write(dir.path(), ".git/HEAD", "ref");
        write(dir.path(), "target/debug/app", "bin");
        write(dir.path(), "nested/target/out", "bin");
        write(dir.path(), ".env", "KEY=1");
        let manifest = create(dir.path(), "snap-2", DEFAULT_LIMIT_BYTES).unwrap();
        let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["keep.txt"]);
    }

    #[test]
    fn create_refuses_a_tree_over_the_limit_and_leaves_nothing_behind() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "big.txt", "12345");
        let err = create(dir.path(), "too-big", 4).unwrap_err();
        assert!(matches!(
            err,
            CoreError::SnapshotTooLarge { bytes: 5, limit: 4 }
        ));
        assert!(!dir.path().join(".nytem/snapshots/too-big").exists());
    }

    #[test]
    fn create_refuses_an_existing_id() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "dup", DEFAULT_LIMIT_BYTES).unwrap();
        let err = create(dir.path(), "dup", DEFAULT_LIMIT_BYTES).unwrap_err();
        assert!(matches!(err, CoreError::SnapshotExists(_)));
    }

    #[test]
    fn create_refuses_an_invalid_id() {
        let dir = TempDir::new().unwrap();
        let err = create(dir.path(), "../escape", DEFAULT_LIMIT_BYTES).unwrap_err();
        assert!(matches!(err, CoreError::InvalidSnapshotId(_)));
    }

    #[test]
    fn list_returns_sorted_ids() {
        let dir = TempDir::new().unwrap();
        assert!(list(dir.path()).unwrap().is_empty());
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "beta", DEFAULT_LIMIT_BYTES).unwrap();
        create(dir.path(), "alpha", DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(list(dir.path()).unwrap(), ["alpha", "beta"]);
    }

    #[test]
    fn dry_run_changes_nothing() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "s1", DEFAULT_LIMIT_BYTES).unwrap();
        write(dir.path(), "a.txt", "changed");
        let plan = restore(dir.path(), "s1", false).unwrap();
        assert_eq!(plan.to_write, ["a.txt"]);
        assert_eq!(read(dir.path(), "a.txt"), "changed");
    }

    #[test]
    fn apply_restores_changed_files_and_keeps_new_ones() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "s1", DEFAULT_LIMIT_BYTES).unwrap();
        write(dir.path(), "a.txt", "changed");
        write(dir.path(), "new.txt", "new");
        let plan = restore(dir.path(), "s1", true).unwrap();
        assert_eq!(plan.to_write, ["a.txt"]);
        assert_eq!(plan.kept, ["new.txt"]);
        assert_eq!(read(dir.path(), "a.txt"), "hello");
        assert_eq!(read(dir.path(), "new.txt"), "new");
    }

    #[test]
    fn a_tampered_stored_copy_is_refused_before_anything_is_written() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        write(dir.path(), "b.txt", "other");
        create(dir.path(), "s1", DEFAULT_LIMIT_BYTES).unwrap();
        write(dir.path(), ".nytem/snapshots/s1/files/b.txt", "tampered");
        write(dir.path(), "a.txt", "changed");
        let err = restore(dir.path(), "s1", true).unwrap_err();
        assert!(matches!(err, CoreError::SnapshotCorrupt(ref p) if p == "b.txt"));
        assert_eq!(read(dir.path(), "a.txt"), "changed");
    }

    #[test]
    fn a_manifest_path_that_leaves_the_tree_is_refused() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "s1", DEFAULT_LIMIT_BYTES).unwrap();
        let manifest = dir.path().join(".nytem/snapshots/s1/manifest.json");
        let text = fs::read_to_string(&manifest)
            .unwrap()
            .replace("\"a.txt\"", "\"../escape.txt\"");
        fs::write(&manifest, text).unwrap();
        let err = restore(dir.path(), "s1", true).unwrap_err();
        assert!(matches!(err, CoreError::SnapshotCorrupt(_)));
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
    }

    #[test]
    fn restoring_a_missing_snapshot_reports_not_found() {
        let dir = TempDir::new().unwrap();
        let err = restore(dir.path(), "nope", false).unwrap_err();
        assert!(matches!(err, CoreError::SnapshotNotFound(_)));
    }

    /// Makes a snapshot of one file, then renames that file inside the manifest and the store,
    /// as a planted snapshot would.
    fn plant(dir: &TempDir, fake_path: &str) {
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "snap-x", DEFAULT_LIMIT_BYTES).unwrap();
        let store = dir.path().join(".nytem/snapshots/snap-x");
        let files = store.join(FILES);
        let target = files.join(fake_path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        // Read, then write: copying onto "a.txt:stream" while a.txt is open fails on Windows.
        let bytes = fs::read(files.join("a.txt")).unwrap();
        fs::write(&target, bytes).unwrap();
        let manifest = store.join("manifest.json");
        let text = fs::read_to_string(&manifest)
            .unwrap()
            .replace("a.txt", fake_path);
        fs::write(manifest, text).unwrap();
    }

    #[test]
    fn a_planted_snapshot_cannot_write_git_hooks_or_the_secrets_file() {
        for bad in [
            ".git/hooks/pre-commit",
            ".env",
            "sub/.git/config",
            ".nytem/x",
            "a.txt:stream",
            "a.txt.",
        ] {
            let dir = TempDir::new().unwrap();
            plant(&dir, bad);
            let err = restore(dir.path(), "snap-x", true).unwrap_err();
            assert!(matches!(err, CoreError::SnapshotCorrupt(_)), "{bad}: {err}");
            assert!(
                !dir.path().join(bad).exists() || bad == "a.txt.",
                "{bad} was written"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn restore_does_not_write_through_a_symbolic_link() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "snap-1", DEFAULT_LIMIT_BYTES).unwrap();
        fs::remove_file(dir.path().join("a.txt")).unwrap();
        let victim = outside.path().join("victim.txt");
        fs::write(&victim, "original").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("a.txt")).unwrap();
        assert!(restore(dir.path(), "snap-1", true).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "original");

        // A link in a folder on the way counts too.
        let dir2 = TempDir::new().unwrap();
        write(dir2.path(), "sub/b.txt", "hello");
        create(dir2.path(), "snap-2", DEFAULT_LIMIT_BYTES).unwrap();
        fs::remove_dir_all(dir2.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir2.path().join("sub")).unwrap();
        assert!(restore(dir2.path(), "snap-2", true).is_err());
        assert!(!outside.path().join("b.txt").exists());
    }

    #[test]
    fn snapshots_skip_downloaded_folders_and_are_capped_in_number() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        write(dir.path(), "node_modules/pkg/index.js", "big");
        let manifest = create(dir.path(), "snap-1", DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(manifest.files.len(), 1);
        for i in 2..=MAX_SNAPSHOTS {
            create(dir.path(), &format!("snap-{i}"), DEFAULT_LIMIT_BYTES).unwrap();
        }
        let err = create(dir.path(), "one-too-many", DEFAULT_LIMIT_BYTES).unwrap_err();
        assert!(matches!(err, CoreError::SnapshotLimit(_)));
    }

    #[test]
    fn a_project_file_named_manifest_json_is_restored() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "manifest.json", "{\"name\":\"my extension\"}");
        write(dir.path(), "created.json", "mine");
        create(dir.path(), "ext", DEFAULT_LIMIT_BYTES).unwrap();
        write(dir.path(), "manifest.json", "broken");
        restore(dir.path(), "ext", true).unwrap();
        assert_eq!(
            read(dir.path(), "manifest.json"),
            "{\"name\":\"my extension\"}"
        );
        assert_eq!(read(dir.path(), "created.json"), "mine");
    }

    #[test]
    fn a_snapshot_from_an_older_version_can_still_be_restored() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "changed");
        write(dir.path(), ".nytem/snapshots/old/a.txt", "hello");
        write(
            dir.path(),
            ".nytem/snapshots/old/manifest.json",
            &format!(
                r#"{{"schema_version":1,"id":"old","created_unix":1,"files":[{{"path":"a.txt","sha256":"{HELLO_SHA}","bytes":5}}]}}"#
            ),
        );
        restore(dir.path(), "old", true).unwrap();
        assert_eq!(read(dir.path(), "a.txt"), "hello");
    }

    #[cfg(unix)]
    #[test]
    fn restore_keeps_a_script_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        write(dir.path(), "run.sh", "hello");
        let path = dir.path().join("run.sh");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        create(dir.path(), "x", DEFAULT_LIMIT_BYTES).unwrap();
        fs::remove_file(&path).unwrap();
        restore(dir.path(), "x", true).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn snapshots_are_kept_out_of_git() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "g", DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(read(dir.path(), ".nytem/.gitignore"), "*\n");
    }

    #[test]
    fn restore_removes_only_created_files_that_nobody_changed_since() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "c", DEFAULT_LIMIT_BYTES).unwrap();
        write(dir.path(), "new/agent.txt", "by the agent");
        write(dir.path(), "edited.txt", "by the agent");
        write(dir.path(), "mine.txt", "by me");
        record_created(dir.path(), "c", "./new/agent.txt", true).unwrap();
        record_created(dir.path(), "c", "edited.txt", true).unwrap();
        // Somebody else's file that the agent only changed is not the agent's to remove.
        record_created(dir.path(), "c", "mine.txt", false).unwrap();
        record_created(dir.path(), "c", "a.txt", true).unwrap();
        write(dir.path(), "edited.txt", "by the agent, then by me");

        let plan = restore(dir.path(), "c", false).unwrap();
        assert_eq!(plan.to_remove, ["new/agent.txt"]);
        assert_eq!(plan.kept, ["edited.txt", "mine.txt"]);
        assert!(dir.path().join("new/agent.txt").exists(), "a dry run");

        restore(dir.path(), "c", true).unwrap();
        assert!(!dir.path().join("new/agent.txt").exists());
        assert_eq!(read(dir.path(), "a.txt"), "hello");
        assert_eq!(read(dir.path(), "edited.txt"), "by the agent, then by me");
        assert_eq!(read(dir.path(), "mine.txt"), "by me");
    }

    #[test]
    fn a_full_store_drops_the_oldest_automatic_snapshot_but_never_yours() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.txt", "hello");
        create(dir.path(), "a-mine", DEFAULT_LIMIT_BYTES).unwrap();
        for i in 1..MAX_SNAPSHOTS {
            create_automatic(dir.path(), &format!("auto-{i:03}"), DEFAULT_LIMIT_BYTES).unwrap();
        }
        // Yours are never dropped to make room for another of yours.
        assert!(matches!(
            create(dir.path(), "b-mine", DEFAULT_LIMIT_BYTES),
            Err(CoreError::SnapshotLimit(_))
        ));
        create_automatic(dir.path(), "auto-new", DEFAULT_LIMIT_BYTES).unwrap();
        let ids = list(dir.path()).unwrap();
        assert_eq!(ids.len(), MAX_SNAPSHOTS);
        assert!(ids.contains(&"a-mine".to_string()) && ids.contains(&"auto-new".to_string()));
        assert!(!ids.contains(&"auto-001".to_string()));
    }
}
