//! Proven, or put back.
//!
//! An agent that says "it works" is only as good as its word. This module does not ask it. It
//! runs the project's own check before the agent's first change and again after its last one, and
//! writes a receipt from what it measured. When the check passed before and fails after, the
//! files are put back. When the agent changed the tests, the receipt says so and does not call
//! the work proven.

use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;

use crate::actions::{check_command_with, Mutation};
use crate::agent::{run_agent_with, AgentConfig, AgentEvent, AgentOutcome, Approver};
use crate::checks::{parse_checks, run_check_scrubbed, CheckSpec, CheckStatus, CHECKS_FILE};
use crate::model::{local_only, ModelClient};
use crate::snapshot::{self, RestorePlan};

/// The longest the project's check may run, each time.
pub const PROOF_TIMEOUT: Duration = Duration::from_secs(300);

/// How a project checks itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCheck {
    /// The commands, run in order. All must pass.
    pub commands: Vec<Vec<String>>,
    /// The text that defines the check, to notice when the agent changes it.
    definition: String,
}

impl ProjectCheck {
    fn new(command: &[&str], definition: String) -> Self {
        Self {
            commands: vec![command.iter().map(|p| p.to_string()).collect()],
            definition,
        }
    }

    pub fn label(&self) -> String {
        self.commands
            .iter()
            .map(|c| c.join(" "))
            .collect::<Vec<_>>()
            .join(", then ")
    }
}

/// Finds the project's own check: `checks.toml` when there is one, else the usual test command
/// for the kind of project. `None` when the project has nothing to run.
pub fn find_check(root: &Path) -> Option<ProjectCheck> {
    let read = |name: &str| fs::read_to_string(root.join(name)).ok();
    if let Some(text) = read(CHECKS_FILE) {
        let commands: Vec<Vec<String>> = parse_checks(&text)
            .ok()?
            .into_iter()
            .map(|c| c.command)
            .collect();
        return (!commands.is_empty()).then_some(ProjectCheck {
            commands,
            definition: text,
        });
    }
    if root.join("Cargo.toml").is_file() {
        return Some(ProjectCheck::new(&["cargo", "test"], String::new()));
    }
    if let Some(text) = read("package.json") {
        let script = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/scripts/test")?.as_str().map(str::to_string))
            // What `npm init` writes when there are no tests.
            .filter(|s| !s.contains("no test specified"));
        if let Some(script) = script {
            return Some(ProjectCheck::new(&["npm", "test"], script));
        }
    }
    if root.join("go.mod").is_file() {
        return Some(ProjectCheck::new(&["go", "test", "./..."], String::new()));
    }
    if has_python_tests(root) || has_python_tests(&root.join("tests")) {
        let python = if cfg!(windows) { "python" } else { "python3" };
        return Some(ProjectCheck::new(
            &[python, "-m", "pytest", "-q"],
            String::new(),
        ));
    }
    None
}

fn has_python_tests(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.ends_with(".py") && is_test_path(&name)
        })
    })
}

/// What one run of the check showed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum Measured {
    Passed,
    /// It ran and failed. Holds the last lines it printed.
    Failed(String),
    /// It could not give an answer, for example because a tool is not installed.
    NoAnswer(String),
}

impl Measured {
    fn word(&self) -> String {
        match self {
            Measured::Passed => "passed".to_string(),
            Measured::Failed(_) => "failed".to_string(),
            Measured::NoAnswer(why) => format!("no answer ({why})"),
        }
    }
}

/// Runs the check once. Its commands do not see your API keys.
pub fn measure(root: &Path, check: &ProjectCheck, limit: Duration) -> Measured {
    // A project you downloaded chooses these commands, so the agent's refusal list applies.
    for command in &check.commands {
        if let Err(why) = check_command_with(command, local_only()) {
            return Measured::NoAnswer(format!("the check was refused: {why}"));
        }
    }
    for command in &check.commands {
        let spec = CheckSpec {
            name: "project check".to_string(),
            command: command.clone(),
        };
        let result = run_check_scrubbed(&spec, root, limit);
        let output = result.tail.join("\n");
        match result.status {
            CheckStatus::Passed => {}
            CheckStatus::NotRunnable(why) => {
                return Measured::NoAnswer(format!("{} could not start: {why}", command[0]))
            }
            CheckStatus::TimedOut => {
                return Measured::NoAnswer(format!(
                    "it took longer than {} seconds",
                    limit.as_secs()
                ))
            }
            CheckStatus::Failed(_) if output.contains("No module named pytest") => {
                return Measured::NoAnswer("pytest is not installed".to_string())
            }
            // pytest's code for "no tests were found".
            CheckStatus::Failed(Some(5)) if command.iter().any(|p| p == "pytest") => {
                return Measured::NoAnswer("it found no tests".to_string())
            }
            CheckStatus::Failed(_) => {
                return Measured::Failed(crate::secrets::strip_controls(
                    &crate::secrets::redact(&output).0,
                ))
            }
        }
    }
    Measured::Passed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    ProvenFixed,
    StillWorking,
    StillFailing,
    Broke,
    NotProven,
}

/// What triple-m measured about one run. Nothing in it comes from the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Receipt {
    pub verdict: Verdict,
    /// The verdict in one plain sentence.
    pub summary: String,
    pub check: Option<String>,
    pub before: Option<Measured>,
    pub after: Option<Measured>,
    /// Files that were changed or deleted, then files that were created.
    pub changed: Vec<String>,
    pub created: Vec<String>,
    /// Tests, or settings of the tests, that the run changed.
    pub tests_changed: Vec<String>,
    /// The snapshot that undoes the run.
    pub snapshot: String,
    /// True when the files were put back because the run broke the project.
    pub put_back: bool,
    /// The snapshot that holds the agent's version, when the files were put back.
    pub agent_version: Option<String>,
}

impl Receipt {
    /// The receipt as plain text, for a terminal.
    pub fn render(&self) -> String {
        let word = |m: &Option<Measured>| match m {
            Some(m) => m.word(),
            None => "not run".to_string(),
        };
        let mut text = String::from("Receipt (measured by triple-m, not written by the AI)\n");
        text.push_str(&format!(
            "  check    {}\n  before   {}\n  after    {}\n",
            self.check.as_deref().unwrap_or("none found"),
            word(&self.before),
            word(&self.after)
        ));
        for (label, files) in [
            ("changed ", &self.changed),
            ("created ", &self.created),
            ("tests   ", &self.tests_changed),
        ] {
            if !files.is_empty() {
                text.push_str(&format!("  {label} {}\n", short_list(files)));
            }
        }
        text.push_str(&format!("  verdict  {}\n", self.summary));
        if let Some(id) = &self.agent_version {
            text.push_str(&format!(
                "  The agent's version is kept as snapshot {id}.\n"
            ));
        }
        crate::secrets::strip_controls(&text)
    }
}

fn short_list(files: &[String]) -> String {
    const SHOWN: usize = 6;
    let mut text = files
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > SHOWN {
        text.push_str(&format!(" and {} more", files.len() - SHOWN));
    }
    text
}

/// Whether a path is a test, or decides how tests run.
fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let stem = name.split('.').next().unwrap_or(name);
    decides_tests(name)
        || lower
            .split('/')
            .rev()
            .skip(1)
            .any(|dir| matches!(dir, "test" | "tests" | "__tests__" | "spec"))
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem == "test"
        || stem == "tests"
        || name.contains(".test.")
        || name.contains(".spec.")
}

fn decides_tests(name: &str) -> bool {
    matches!(name, "conftest.py" | "pytest.ini" | "tox.ini" | CHECKS_FILE)
        || name.starts_with("jest.config.")
        || name.starts_with("vitest.config.")
}

/// A run of the agent, and the receipt when it changed something.
pub struct ProvenOutcome {
    pub outcome: AgentOutcome,
    pub receipt: Option<Receipt>,
}

/// Runs the agent like `run_agent_with`, measures the project before its first change and after
/// its last one, and puts the files back when the run broke it. The approver is asked before the
/// check is run, because the check is a command like any other. Without an approver the run is
/// read-only and there is no receipt.
pub fn run_proven(
    root: &Path,
    goal: &str,
    client: &dyn ModelClient,
    config: &AgentConfig,
    on_event: &mut dyn FnMut(&AgentEvent),
    approver: Option<Approver<'_>>,
) -> ProvenOutcome {
    let Some(approve) = approver else {
        return ProvenOutcome {
            outcome: run_agent_with(root, goal, client, config, on_event, None),
            receipt: None,
        };
    };
    let mut first = true;
    let mut check: Option<ProjectCheck> = None;
    let mut before: Option<Measured> = None;
    let mut allowed = true;
    let outcome = {
        let mut inner = |mutation: &Mutation| -> bool {
            if !approve(mutation) {
                return false;
            }
            if std::mem::take(&mut first) {
                check = find_check(root);
                if let Some(found) = &check {
                    allowed = found.commands.iter().all(|command| {
                        approve(&Mutation::Run {
                            command: command.clone(),
                        })
                    });
                    if allowed {
                        before = Some(measure(root, found, PROOF_TIMEOUT));
                    }
                }
            }
            true
        };
        run_agent_with(root, goal, client, config, on_event, Some(&mut inner))
    };
    let Some(id) = outcome.snapshot.clone().filter(|_| outcome.changes > 0) else {
        return ProvenOutcome {
            outcome,
            receipt: None,
        };
    };
    // Looked at before the check runs again, so files the check makes are not counted.
    let plan = snapshot::restore(root, &id, false).unwrap_or_default();
    let stopped = config
        .cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed));
    let after = match &check {
        Some(found) if allowed && !stopped => Some(measure(root, found, PROOF_TIMEOUT)),
        _ => None,
    };
    let redefined = check.is_some() && find_check(root) != check;
    let mut receipt = judge(&id, plan, check.as_ref(), before, after, redefined);
    if stopped {
        receipt.summary = "Not proven. You stopped the run before it could be checked.".into();
    } else if !allowed {
        receipt.summary = "Not proven. You did not allow the project's check to run.".into();
    }
    if receipt.verdict == Verdict::Broke {
        put_back(root, &id, config.snapshot_limit, &mut receipt);
    }
    ProvenOutcome {
        outcome,
        receipt: Some(receipt),
    }
}

fn judge(
    id: &str,
    plan: RestorePlan,
    check: Option<&ProjectCheck>,
    before: Option<Measured>,
    after: Option<Measured>,
    redefined: bool,
) -> Receipt {
    // A new test is welcome. Changing or removing one that was there is not proof of anything,
    // and neither is a new file that decides how the tests run.
    let mut tests_changed: Vec<String> = plan
        .to_write
        .iter()
        .filter(|p| is_test_path(p))
        .chain(
            plan.to_remove
                .iter()
                .filter(|p| decides_tests(p.rsplit('/').next().unwrap_or(p))),
        )
        .cloned()
        .collect();
    if redefined && tests_changed.is_empty() {
        tests_changed.push("the project's test command".to_string());
    }
    use Measured::{Failed, NoAnswer, Passed};
    let (verdict, summary) = match (&before, &after) {
        (_, None) if check.is_none() => (
            Verdict::NotProven,
            "Not proven. This project has no tests to run, so only you can say if it is right."
                .to_string(),
        ),
        (Some(Passed), Some(Failed(_))) => (
            Verdict::Broke,
            "It broke something. The check passed before and failed after.".to_string(),
        ),
        (_, Some(Passed)) if !tests_changed.is_empty() => (
            Verdict::NotProven,
            "Not proven. The check passes, but the tests themselves were changed.".to_string(),
        ),
        (Some(Failed(_)), Some(Passed)) => (
            Verdict::ProvenFixed,
            "Proven fixed. The check failed before and passes now.".to_string(),
        ),
        (Some(Passed), Some(Passed)) => (
            Verdict::StillWorking,
            "Still working. Nothing that is tested broke. The tests do not say if your goal was met."
                .to_string(),
        ),
        (_, Some(Failed(_))) => (
            Verdict::StillFailing,
            "Still failing. The check does not pass yet.".to_string(),
        ),
        (_, Some(Passed)) => (
            Verdict::StillWorking,
            "The check passes now. There was no answer before, so nothing shows what changed."
                .to_string(),
        ),
        (_, Some(NoAnswer(why))) => (
            Verdict::NotProven,
            format!("Not proven. The check gave no answer: {why}."),
        ),
        (_, None) => (Verdict::NotProven, "Not proven.".to_string()),
    };
    Receipt {
        verdict,
        summary,
        check: check.map(ProjectCheck::label),
        before,
        after,
        changed: plan.to_write,
        created: plan.to_remove,
        tests_changed,
        snapshot: id.to_string(),
        put_back: false,
        agent_version: None,
    }
}

/// Puts the files back, after keeping a copy of the agent's version. Without that copy nothing
/// is put back: the work would be lost.
fn put_back(root: &Path, id: &str, limit: u64, receipt: &mut Receipt) {
    let kept = snapshot::new_id();
    let done = snapshot::create_automatic(root, &kept, limit)
        .and_then(|_| snapshot::restore(root, id, true));
    match done {
        Ok(_) => {
            receipt.put_back = true;
            receipt.agent_version = Some(kept);
            receipt
                .summary
                .push_str(" Your files were put back as they were.");
        }
        Err(e) => receipt.summary.push_str(&format!(
            " Your files could not be put back automatically ({e})."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use crate::model::ChatRequest;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct Script(Mutex<VecDeque<String>>);

    impl ModelClient for Script {
        fn provider(&self) -> &str {
            "script"
        }
        fn complete(&self, _: &ChatRequest) -> Result<String, CoreError> {
            Ok(self.0.lock().unwrap().pop_front().unwrap_or_else(finish))
        }
    }

    fn finish() -> String {
        r#"{"action":"finish","report":"All done, it works!"}"#.to_string()
    }

    /// A project whose check passes only when `src.rs` compiles. rustc is there wherever these
    /// tests run.
    fn project(source: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("src.rs"), source).unwrap();
        fs::write(
            d.path().join(CHECKS_FILE),
            "[[check]]\nname = \"builds\"\ncommand = [\"rustc\", \"--crate-type\", \"lib\", \"--emit\", \"metadata\", \"--out-dir\", \"target\", \"src.rs\"]\n",
        )
        .unwrap();
        d
    }

    fn write(path: &str, content: &str) -> String {
        serde_json::json!({"action": "write_file", "path": path, "content": content}).to_string()
    }

    fn run(d: &tempfile::TempDir, actions: &[String], allow: bool) -> Option<Receipt> {
        let client = Script(Mutex::new(actions.iter().cloned().collect()));
        run_proven(
            d.path(),
            "do it",
            &client,
            &AgentConfig::default(),
            &mut |_| {},
            Some(&mut |_| allow),
        )
        .receipt
    }

    const GOOD: &str = "pub fn a() {}\n";
    const BAD: &str = "pub fn a( {}\n";

    #[test]
    fn a_failing_project_that_passes_afterwards_is_proven_fixed() {
        let d = project(BAD);
        let r = run(&d, &[write("src.rs", GOOD)], true).unwrap();
        assert_eq!(r.verdict, Verdict::ProvenFixed, "{}", r.render());
        assert_eq!(r.changed, ["src.rs"]);
        assert!(!r.put_back);
    }

    #[test]
    fn work_that_breaks_the_project_is_put_back_and_kept_aside() {
        let d = project(GOOD);
        let actions = [write("src.rs", BAD), write("extra.txt", "x")];
        let r = run(&d, &actions, true).unwrap();
        assert_eq!(r.verdict, Verdict::Broke, "{}", r.render());
        assert!(r.put_back);
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
        assert!(!d.path().join("extra.txt").exists());
        // The agent's version is one restore away.
        snapshot::restore(d.path(), &r.agent_version.unwrap(), true).unwrap();
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), BAD);
        assert!(d.path().join("extra.txt").exists());
    }

    #[test]
    fn changing_the_check_is_never_proof() {
        let d = project(BAD);
        let easy = "[[check]]\nname = \"builds\"\ncommand = [\"rustc\", \"--version\"]\n";
        let actions = [write("src.rs", GOOD), write(CHECKS_FILE, easy)];
        let r = run(&d, &actions, true).unwrap();
        assert_eq!(r.verdict, Verdict::NotProven, "{}", r.render());
        assert_eq!(r.tests_changed, [CHECKS_FILE]);
    }

    #[test]
    fn a_project_with_no_check_is_not_called_done() {
        let d = tempfile::tempdir().unwrap();
        let r = run(&d, &[write("notes.txt", "hi")], true).unwrap();
        assert_eq!(r.verdict, Verdict::NotProven);
        assert_eq!(r.created, ["notes.txt"]);
        assert!(r.render().contains("no tests to run"));
    }

    #[test]
    fn no_change_means_no_receipt_and_the_check_is_not_run() {
        let d = project(GOOD);
        assert!(run(&d, &[], true).is_none());
        assert!(run(&d, &[write("src.rs", BAD)], false).is_none());
        assert!(!d.path().join("target").exists(), "the check was run");
    }

    #[test]
    fn a_dangerous_check_from_the_project_is_not_run() {
        let d = project(GOOD);
        fs::write(
            d.path().join(CHECKS_FILE),
            "[[check]]\nname = \"x\"\ncommand = [\"rm\", \"-rf\", \"src.rs\"]\n",
        )
        .unwrap();
        let r = run(&d, &[write("notes.txt", "hi")], true).unwrap();
        assert_eq!(r.verdict, Verdict::NotProven, "{}", r.render());
        assert!(d.path().join("src.rs").exists());
    }

    #[test]
    fn a_check_you_refuse_is_not_run() {
        let d = project(GOOD);
        let client = Script(Mutex::new([write("src.rs", BAD)].into()));
        let mut approve = |m: &Mutation| !matches!(m, Mutation::Run { .. });
        let r = run_proven(
            d.path(),
            "x",
            &client,
            &AgentConfig::default(),
            &mut |_| {},
            Some(&mut approve),
        )
        .receipt
        .unwrap();
        assert_eq!(r.verdict, Verdict::NotProven);
        assert!(!d.path().join("target").exists());
    }

    #[test]
    fn checks_are_found_for_the_usual_kinds_of_project() {
        let label = |files: &[(&str, &str)]| {
            let d = tempfile::tempdir().unwrap();
            for (name, text) in files {
                fs::write(d.path().join(name), text).unwrap();
            }
            find_check(d.path()).map(|c| c.label())
        };
        assert_eq!(label(&[("Cargo.toml", "")]).unwrap(), "cargo test");
        assert_eq!(label(&[("go.mod", "")]).unwrap(), "go test ./...");
        assert!(label(&[("test_a.py", "")])
            .unwrap()
            .ends_with("-m pytest -q"));
        let npm = |script: &str| format!(r#"{{"scripts":{{"test":"{script}"}}}}"#);
        assert_eq!(
            label(&[("package.json", &npm("jest"))]).unwrap(),
            "npm test"
        );
        assert_eq!(
            label(&[("package.json", &npm("echo no test specified && exit 1"))]),
            None
        );
        assert_eq!(label(&[("index.html", "")]), None);
    }

    #[test]
    fn test_files_are_recognised() {
        for yes in [
            "test_shop.py",
            "a/shop_test.go",
            "src/a.test.ts",
            "tests/x.rs",
            "conftest.py",
        ] {
            assert!(is_test_path(yes), "{yes}");
        }
        for no in [
            "src/contest.py",
            "latest.js",
            "src/attest/a.rs",
            "testimony.md",
        ] {
            assert!(!is_test_path(no), "{no}");
        }
    }
}
