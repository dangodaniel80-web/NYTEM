//! What the last run did, and moving it back and forth: `/changes`, `/undo` and `/redo` on the
//! chat screen, and the same three as commands.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use crossterm::style::Stylize;
use serde::{Deserialize, Serialize};
use triple_m_core::proof::{self, Receipt};
use triple_m_core::secrets::strip_controls;
use triple_m_core::snapshot;

const SHOWN_LINES: usize = 60;
/// Above this many comparisons a changed part is shown as a whole, not line by line.
const DIFF_LIMIT: usize = 4_000_000;

/// One project's last receipt. The folder is in it, so a mix-up of names is noticed.
#[derive(Serialize, Deserialize)]
struct Saved {
    project: PathBuf,
    receipt: Receipt,
}

/// Receipts are kept in your own settings folder and never read from the project: a project you
/// downloaded could bring a false one.
fn folder() -> Option<PathBuf> {
    Some(crate::setup::config_path()?.with_file_name("last-jobs"))
}

fn file_for(folder: &Path, project: &Path) -> PathBuf {
    let name = snapshot::hash_text(&project.to_string_lossy());
    folder.join(format!("{name}.json"))
}

fn load_from(folder: &Path, root: &Path) -> Option<Receipt> {
    let project = root.canonicalize().ok()?;
    let text = std::fs::read_to_string(file_for(folder, &project)).ok()?;
    let saved: Saved = serde_json::from_str(&text).ok()?;
    (saved.project == project).then_some(saved.receipt)
}

fn save_to(folder: &Path, root: &Path, receipt: &Receipt) -> std::io::Result<()> {
    let project = root.canonicalize()?;
    std::fs::create_dir_all(folder)?;
    let path = file_for(folder, &project);
    let receipt = receipt.clone();
    std::fs::write(path, serde_json::to_string(&Saved { project, receipt })?)
}

/// The last run in this project that changed something, if there was one.
pub fn load(root: &Path) -> Option<Receipt> {
    load_from(&folder()?, root)
}

/// Remembers a run. If that fails only a later undo is lost, so nothing is stopped.
pub fn save(root: &Path, receipt: &Receipt) {
    if let Some(folder) = folder() {
        let _ = save_to(&folder, root, receipt);
    }
}

/// Remembers a run that was moved back or forth in the window, unless a newer one is there.
pub fn update(root: &Path, receipt: &Receipt) {
    if load(root).is_none_or(|last| last.snapshot == receipt.snapshot) {
        save(root, receipt);
    }
}

fn last(root: &Path) -> Result<Receipt> {
    load(root).ok_or_else(|| anyhow!("The agent has not changed anything here yet."))
}

/// Puts the last run's files back (`back`), or brings the agent's version back again. `call` is
/// how a command is written here: `/` on the chat screen, `triple-m ` elsewhere.
pub fn step(root: &Path, back: bool, call: &str, sure: impl FnOnce() -> bool) -> Result<()> {
    let mut receipt = last(root)?;
    if receipt.undone == back {
        if back {
            println!("  Already put back. {call}redo brings the agent's version back.");
        } else {
            println!("  Nothing to bring back: the agent's version is in place.");
        }
        return Ok(());
    }
    if back {
        println!("  This puts back the last thing the agent changed:");
    } else {
        println!("  This brings the agent's version back:");
    }
    for change in &receipt.changes {
        println!("    {}", strip_controls(&change.path));
    }
    if !sure() {
        println!("  Nothing changed.");
        return Ok(());
    }
    let left =
        proof::toggle(root, &mut receipt, snapshot::DEFAULT_LIMIT_BYTES).map_err(|e| anyhow!(e))?;
    save(root, &receipt);
    if back {
        println!("  Done. {call}redo brings the agent's version back.");
    } else {
        println!("  Done. {call}undo puts the files back again.");
    }
    if !left.is_empty() {
        println!(
            "  Left alone, because they were changed since: {}",
            strip_controls(&left.join(", "))
        );
    }
    Ok(())
}

/// The same from the command line: asks on a terminal, else it needs `--yes`.
pub fn command(root: &Path, back: bool, yes: bool) -> Result<()> {
    use std::io::{IsTerminal, Write};
    if !yes && !std::io::stdin().is_terminal() {
        bail!("There is no keyboard to ask on. Add --yes to do it.");
    }
    step(root, back, "triple-m ", || {
        yes || {
            print!("  Go on? [y] yes   [n] no  ");
            let _ = std::io::stdout().flush();
            let answer = crate::chat::ask_key() == 'y';
            println!();
            answer
        }
    })
}

/// Shows the last receipt, then every changed file line by line.
pub fn show(root: &Path) -> Result<()> {
    let receipt = last(root)?;
    for line in receipt.render().lines() {
        println!("  {line}");
    }
    if receipt.undone {
        println!("  These files were put back. This is what the agent had changed:");
    }
    for change in &receipt.changes {
        println!();
        println!("  {}", strip_controls(&change.path).bold());
        let stored = |id: &str| snapshot::stored_text(root, id, &change.path);
        let before = match change.before {
            Some(_) => stored(&receipt.snapshot),
            None => Some(String::new()),
        };
        let after = match (&change.after, receipt.undone, &receipt.agent_version) {
            (None, ..) => Some(String::new()),
            (_, true, Some(id)) => stored(id),
            _ => std::fs::read_to_string(root.join(&change.path)).ok(),
        };
        let (Some(before), Some(after)) = (before, after) else {
            println!("    (not a text file, or gone)");
            continue;
        };
        let lines = diff(&strip_controls(&before), &strip_controls(&after));
        for (sign, line) in lines.iter().take(SHOWN_LINES) {
            let text = format!("    {sign} {line}");
            match sign {
                '+' => println!("{}", text.green()),
                _ => println!("{}", text.red()),
            }
        }
        if lines.len() > SHOWN_LINES {
            println!("    ... and {} more lines", lines.len() - SHOWN_LINES);
        }
    }
    Ok(())
}

/// The lines taken out (`-`) and put in (`+`), in order. Lines that stayed are left out.
fn diff(before: &str, after: &str) -> Vec<(char, String)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let out = |line: &&str| ('-', line.to_string());
    let put = |line: &&str| ('+', line.to_string());
    if a.len().saturating_mul(b.len()) > DIFF_LIMIT {
        return a.iter().map(out).chain(b.iter().map(put)).collect();
    }
    // `same[i][j]` is the most lines that can stay the same from `a[i]` and `b[j]` on.
    let mut same = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            same[i][j] = if a[i] == b[j] {
                same[i + 1][j + 1] + 1
            } else {
                same[i + 1][j].max(same[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut lines) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if j == b.len() || (i < a.len() && same[i + 1][j] >= same[i][j + 1]) {
            lines.push(out(&a[i]));
            i += 1;
        } else {
            lines.push(put(&b[j]));
            j += 1;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use triple_m_core::proof::Verdict;

    #[test]
    fn a_receipt_is_kept_outside_the_project_and_only_for_that_project() {
        let (store, a, b) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let receipt = Receipt {
            verdict: Verdict::StillWorking,
            summary: String::new(),
            check: None,
            before: None,
            after: None,
            changed: vec![],
            created: vec![],
            tests_changed: vec![],
            not_ours: vec![],
            changes: vec![],
            snapshot: "one".into(),
            put_back: false,
            undone: false,
            agent_version: None,
        };
        assert_eq!(load_from(store.path(), a.path()), None);
        save_to(store.path(), a.path(), &receipt).unwrap();
        assert_eq!(load_from(store.path(), a.path()), Some(receipt));
        assert_eq!(load_from(store.path(), b.path()), None);
        assert_eq!(std::fs::read_dir(a.path()).unwrap().count(), 0);
        // A file that was copied to another project's name is refused.
        let name =
            |dir: &tempfile::TempDir| file_for(store.path(), &dir.path().canonicalize().unwrap());
        std::fs::copy(name(&a), name(&b)).unwrap();
        assert_eq!(load_from(store.path(), b.path()), None);
    }

    #[test]
    fn a_diff_shows_only_what_changed() {
        let found = diff("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n");
        let found: Vec<String> = found.iter().map(|(s, l)| format!("{s}{l}")).collect();
        assert_eq!(found, ["-b", "+B", "+e"]);
        assert!(diff("same\n", "same\n").is_empty());
        assert_eq!(diff("", "new\n"), [('+', "new".to_string())]);
        assert_eq!(diff("old\n", ""), [('-', "old".to_string())]);
    }
}
