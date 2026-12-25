//! Proof for work that nytem did not do itself.
//!
//! Claude Code, Codex, Cursor, Antigravity or a person changes the files. Nytem runs the
//! project's check before and after, and writes the same receipt as for its own agent. It never
//! puts files back by itself here: it cannot tell the AI's edits from yours.
//!
//! What was measured is kept in the user's own settings folder and never read from the project: a
//! project you downloaded could bring a false start or receipt.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::proof::{Receipt, Start, Verdict};
use crate::snapshot;

/// The last receipt and the open start of each project.
#[derive(Debug, Clone)]
pub struct Jobs {
    folder: PathBuf,
}

/// The folder of the project is in it, so a mix-up of names is noticed.
#[derive(Serialize, Deserialize)]
struct Saved {
    project: PathBuf,
    receipt: Receipt,
}

#[derive(Serialize, Deserialize)]
struct SavedStart {
    project: PathBuf,
    start: Start,
    /// Whether the work was measured and had not broken anything.
    settled: bool,
}

impl Jobs {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    fn file(&self, project: &Path, ending: &str) -> PathBuf {
        let name = snapshot::hash_text(&project.to_string_lossy());
        self.folder.join(format!("{name}{ending}"))
    }

    fn read<T: DeserializeOwned>(&self, project: &Path, ending: &str) -> Option<T> {
        let text = std::fs::read_to_string(self.file(project, ending)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn write(&self, project: &Path, ending: &str, what: &impl Serialize) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.folder)?;
        std::fs::write(self.file(project, ending), serde_json::to_string(what)?)
    }

    /// The last work in this project that changed something, if there was any.
    pub fn receipt(&self, root: &Path) -> Option<Receipt> {
        let project = root.canonicalize().ok()?;
        let saved: Saved = self.read(&project, ".json")?;
        (saved.project == project).then_some(saved.receipt)
    }

    pub fn save_receipt(&self, root: &Path, receipt: &Receipt) -> std::io::Result<()> {
        let project = root.canonicalize()?;
        let saved = Saved {
            project: project.clone(),
            receipt: receipt.clone(),
        };
        self.write(&project, ".json", &saved)
    }

    fn open(&self, root: &Path) -> Option<SavedStart> {
        let project = root.canonicalize().ok()?;
        let saved: SavedStart = self.read(&project, ".start.json")?;
        (saved.project == project).then_some(saved)
    }

    fn save_start(&self, root: &Path, start: &Start, settled: bool) -> Result<(), String> {
        let project = root.canonicalize().map_err(|e| e.to_string())?;
        let saved = SavedStart {
            project: project.clone(),
            start: start.clone(),
            settled,
        };
        self.write(&project, ".start.json", &saved)
            .map_err(|e| format!("the start could not be saved: {e}"))
    }

    /// Measures the project before the work. Work that was started before and not finished, or
    /// that broke something, is not forgotten this way: starting again on top of it would make
    /// broken files look like they were always broken. `anyway` is for the person to say.
    pub fn start(
        &self,
        root: &Path,
        anyway: bool,
        limit: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Start, String> {
        if let Some(open) = self.open(root).filter(|open| !open.settled && !anyway) {
            // When its snapshot is gone it can never be finished, so it does not count.
            let changed = snapshot::all_changes(root, &open.start.snapshot);
            if changed.is_ok_and(|changes| !changes.is_empty()) {
                return Err(ALREADY.to_string());
            }
        }
        let start = Start::new(root, limit, cancel)?;
        self.save_start(root, &start, false)?;
        Ok(start)
    }

    /// Measures the work since the start and remembers the receipt, so `nytem undo` can put it
    /// back. The start stays: after a fix the work can be measured again from the same point.
    pub fn finish(
        &self,
        root: &Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Start, Option<Receipt>), String> {
        let open = self.open(root).ok_or(NOT_STARTED)?;
        let receipt = open.start.finish(root, cancel)?;
        if let Some(receipt) = &receipt {
            self.save_receipt(root, receipt)
                .map_err(|e| format!("the receipt could not be saved: {e}"))?;
            let stopped = cancel.is_some_and(|c| c.load(Ordering::Relaxed));
            let settled = receipt.verdict != Verdict::Broke && !stopped;
            self.save_start(root, &open.start, settled)?;
        }
        Ok((open.start, receipt))
    }
}

const ALREADY: &str = "There is work here that was started and not measured, or that broke something, and files have changed since. Finish that first, so nothing it broke is hidden.";
const NOT_STARTED: &str =
    "Nothing was started here. Start before the work, so there is something to compare with.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::CHECKS_FILE;
    use crate::snapshot::DEFAULT_LIMIT_BYTES as LIMIT;
    use std::fs;

    const GOOD: &str = "pub fn a() {}\n";
    const BAD: &str = "pub fn a( {}\n";

    /// A project whose check passes only when `src.rs` compiles, and a folder for the receipts.
    fn project(source: &str) -> (tempfile::TempDir, tempfile::TempDir, Jobs) {
        let (d, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(d.path().join("src.rs"), source).unwrap();
        fs::write(
            d.path().join(CHECKS_FILE),
            "[[check]]\nname = \"builds\"\ncommand = [\"rustc\", \"--crate-type\", \"lib\", \"--emit\", \"metadata\", \"--out-dir\", \"target\", \"src.rs\"]\n",
        )
        .unwrap();
        let jobs = Jobs::new(own.path().join("jobs"));
        (d, own, jobs)
    }

    fn finish(jobs: &Jobs, root: &Path) -> Receipt {
        jobs.finish(root, None).unwrap().1.unwrap()
    }

    #[test]
    fn work_by_another_tool_gets_a_receipt() {
        let (d, _own, jobs) = project(BAD);
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        fs::write(d.path().join("src.rs"), GOOD).unwrap();
        fs::write(d.path().join("new.txt"), "x").unwrap();
        let r = finish(&jobs, d.path());
        assert_eq!(r.verdict, Verdict::ProvenFixed, "{}", r.render());
        assert_eq!(
            (r.changed, r.created),
            (vec!["src.rs".into()], vec!["new.txt".into()])
        );
        // It is remembered, so it can be undone later.
        assert!(jobs.receipt(d.path()).unwrap().outside);
        // Nothing but the snapshot is kept in the project.
        assert_eq!(fs::read_dir(d.path().join(".nytem")).unwrap().count(), 2);
    }

    #[test]
    fn broken_work_stays_until_you_say_so_and_can_then_be_put_back() {
        let (d, _own, jobs) = project(GOOD);
        fs::write(d.path().join("gone.txt"), "keep me").unwrap();
        let start = jobs.start(d.path(), false, LIMIT, None).unwrap();
        fs::write(d.path().join("src.rs"), BAD).unwrap();
        fs::write(d.path().join("new.txt"), "x").unwrap();
        fs::remove_file(d.path().join("gone.txt")).unwrap();
        let mut r = finish(&jobs, d.path());
        assert_eq!(r.verdict, Verdict::Broke, "{}", r.render());
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), BAD);
        start.put_back(d.path(), &mut r, LIMIT).unwrap();
        assert!(r.summary.contains("it is as before"), "{}", r.summary);
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
        assert!(d.path().join("gone.txt").exists() && !d.path().join("new.txt").exists());
    }

    #[test]
    fn a_new_start_cannot_hide_what_was_broken() {
        let (d, _own, jobs) = project(GOOD);
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        // With nothing changed yet, starting again is harmless.
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        fs::write(d.path().join("src.rs"), BAD).unwrap();
        assert!(jobs.start(d.path(), false, LIMIT, None).is_err());
        assert_eq!(finish(&jobs, d.path()).verdict, Verdict::Broke);
        assert!(jobs.start(d.path(), false, LIMIT, None).is_err());
        // Repaired work is measured from the first start.
        fs::write(d.path().join("src.rs"), "pub fn b() {}\n").unwrap();
        assert_eq!(finish(&jobs, d.path()).verdict, Verdict::StillWorking);
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        // The person may always begin anew.
        fs::write(d.path().join("src.rs"), BAD).unwrap();
        jobs.start(d.path(), true, LIMIT, None).unwrap();
    }

    #[test]
    fn an_easier_check_is_neither_run_nor_proof() {
        let (d, _own, jobs) = project(GOOD);
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        fs::write(d.path().join("src.rs"), BAD).unwrap();
        let easy = "[[check]]\nname = \"builds\"\ncommand = [\"rustc\", \"--version\"]\n";
        fs::write(d.path().join(CHECKS_FILE), easy).unwrap();
        let r = finish(&jobs, d.path());
        assert_eq!(r.verdict, Verdict::Broke, "{}", r.render());
        fs::write(d.path().join("src.rs"), "pub fn b() {}\n").unwrap();
        let r = finish(&jobs, d.path());
        assert_eq!(r.verdict, Verdict::NotProven, "{}", r.render());
        assert_eq!(r.tests_changed, [CHECKS_FILE]);
    }

    #[test]
    fn finishing_needs_a_start_and_a_change() {
        let (d, _own, jobs) = project(GOOD);
        assert!(jobs.finish(d.path(), None).is_err());
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        assert!(jobs.finish(d.path(), None).unwrap().1.is_none());
        assert!(jobs.receipt(d.path()).is_none());
    }

    #[test]
    fn a_stopped_measurement_proves_nothing() {
        let (d, _own, jobs) = project(GOOD);
        let stop = AtomicBool::new(true);
        assert!(jobs.start(d.path(), false, LIMIT, Some(&stop)).is_err());
        jobs.start(d.path(), false, LIMIT, None).unwrap();
        fs::write(d.path().join("src.rs"), "pub fn b() {}\n").unwrap();
        let r = jobs.finish(d.path(), Some(&stop)).unwrap().1.unwrap();
        assert_eq!(r.verdict, Verdict::NotProven);
        assert!(r.summary.contains("stopped"), "{}", r.summary);
    }

    #[test]
    fn a_receipt_is_kept_outside_the_project_and_only_for_that_project() {
        let ((a, _own, jobs), b) = (project(GOOD), tempfile::tempdir().unwrap());
        assert_eq!(jobs.receipt(a.path()), None);
        jobs.start(a.path(), false, LIMIT, None).unwrap();
        fs::write(a.path().join("src.rs"), "pub fn b() {}\n").unwrap();
        let receipt = finish(&jobs, a.path());
        assert_eq!(jobs.receipt(a.path()), Some(receipt));
        assert_eq!(jobs.receipt(b.path()), None);
        // A file that was copied to another project's name is refused.
        for ending in [".json", ".start.json"] {
            let name = |dir: &Path| jobs.file(&dir.canonicalize().unwrap(), ending);
            fs::copy(name(a.path()), name(b.path())).unwrap();
        }
        assert_eq!(jobs.receipt(b.path()), None);
        assert!(jobs.finish(b.path(), None).is_err());
    }
}
