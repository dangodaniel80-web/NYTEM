//! Proven, or put back.
//!
//! An agent that says "it works" is only as good as its word. This module does not ask it. It
//! runs the project's own check before the agent's first change and again after its last one, and
//! writes a receipt from what it measured. When the check passed before and fails after, the
//! files are put back. When the agent changed the tests, the receipt says so and does not call
//! the work proven.

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::actions::{check_command_with, Mutation};
use crate::added_tests::{added_tests, count};
use crate::agent::{
    run_agent_with, AgentConfig, AgentEvent, AgentOutcome, Approver, GOAL_LIMIT_BYTES,
    SECOND_TRY_BYTES,
};
use crate::basic;
use crate::checks::{
    parse_checks, run_check_full, worth_reading, CheckSpec, CheckStatus, CHECKS_FILE,
};
use crate::model::{local_only, ModelClient};
use crate::review::cap;
use crate::snapshot::{self, Change};

/// The longest the project's check may run, each time.
pub const PROOF_TIMEOUT: Duration = Duration::from_secs(600);

/// How a project checks itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        // Without this, cargo stops at the first part of a project that fails, and the tests of
        // the other parts are never run.
        return Some(ProjectCheck::new(
            &["cargo", "test", "--no-fail-fast"],
            String::new(),
        ));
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
        // Without -v it does not say how many tests ran.
        return Some(ProjectCheck::new(
            &["go", "test", "-v", "./..."],
            String::new(),
        ));
    }
    if has_python_tests(root) || has_python_tests(&root.join("tests")) {
        let python = if cfg!(windows) { "python" } else { "python3" };
        return Some(ProjectCheck::new(
            &[python, "-m", "pytest", "-q"],
            String::new(),
        ));
    }
    other_languages(root)
}

/// The usual test command of the languages that have one.
fn other_languages(root: &Path) -> Option<ProjectCheck> {
    let has = |name: &str| root.join(name).exists();
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap_or_default();
    let ends = |endings: &[&str]| {
        fs::read_dir(root).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                endings.iter().any(|end| name.ends_with(end))
            })
        })
    };
    let simple = |command: &[&str]| Some(ProjectCheck::new(command, String::new()));
    if has("pom.xml") {
        return simple(&["mvn", "-B", "test"]);
    }
    if has("build.gradle") || has("build.gradle.kts") {
        return match (cfg!(windows), has("gradlew.bat"), has("gradlew")) {
            (true, true, _) => simple(&["./gradlew.bat", "test"]),
            (false, _, true) => simple(&["./gradlew", "test"]),
            _ => simple(&["gradle", "test"]),
        };
    }
    if ends(&[".sln", ".slnx", ".csproj", ".fsproj"]) {
        return simple(&["dotnet", "test"]);
    }
    if has("mix.exs") {
        return simple(&["mix", "test"]);
    }
    if has("Package.swift") {
        return simple(&["swift", "test"]);
    }
    if has("pubspec.yaml") && has("test") {
        let flutter = read("pubspec.yaml").contains("sdk: flutter");
        return simple(&[if flutter { "flutter" } else { "dart" }, "test"]);
    }
    if has("Gemfile") && has("spec") {
        return simple(&["bundle", "exec", "rspec"]);
    }
    if has("Gemfile") && has("test") && has("bin/rails") {
        return simple(&["bundle", "exec", "rails", "test"]);
    }
    if has("Gemfile") && has("test") && has("Rakefile") {
        return simple(&["bundle", "exec", "rake", "test"]);
    }
    if has("phpunit.xml") || has("phpunit.xml.dist") {
        return simple(&["php", "vendor/bin/phpunit"]);
    }
    let cmake = read("CMakeLists.txt");
    if cmake.contains("enable_testing") || cmake.contains("include(CTest)") {
        let command = |text: &str| text.split(' ').map(str::to_string).collect();
        return Some(ProjectCheck {
            commands: vec![
                command("cmake -S . -B build"),
                command("cmake --build build --config Debug"),
                command("ctest --test-dir build -C Debug --output-on-failure"),
            ],
            definition: String::new(),
        });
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Passed,
    Failed,
    TimedOut,
    /// Nothing is wrong, but there are no tests, so this proves little.
    NoTests,
    /// It could not give an answer, for example because a tool is not installed.
    NoAnswer,
}

/// What one run of the check showed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    pub state: State,
    /// The last lines printed when it failed, or the reason there is no answer.
    pub detail: String,
    /// How many tests passed and failed, when the output says so.
    pub passed: Option<usize>,
    pub failed: Option<usize>,
}

impl Measured {
    fn new(state: State, detail: impl Into<String>) -> Self {
        Self {
            state,
            detail: detail.into(),
            passed: None,
            failed: None,
        }
    }

    fn total(&self) -> Option<usize> {
        Some(self.passed? + self.failed?)
    }

    pub fn word(&self) -> String {
        let count = match (self.passed, self.failed) {
            (Some(p), Some(f)) if p + f > 0 => format!(" ({p} passed, {f} failed)"),
            _ => String::new(),
        };
        match self.state {
            State::Passed => format!("passed{count}"),
            State::Failed => format!("failed{count}"),
            State::TimedOut => "took too long".to_string(),
            State::NoTests => "nothing wrong, but no tests".to_string(),
            State::NoAnswer => format!("no answer ({})", self.detail),
        }
    }
}

/// Runs the check once. Its commands do not see your API keys.
pub fn measure(
    root: &Path,
    check: &ProjectCheck,
    limit: Duration,
    cancel: Option<&AtomicBool>,
) -> Measured {
    // A project you downloaded chooses these commands, so the agent's refusal list applies.
    for command in &check.commands {
        if let Err(why) = check_command_with(command, local_only()) {
            return Measured::new(State::NoAnswer, format!("the check was refused: {why}"));
        }
    }
    let mut all = String::new();
    for command in &check.commands {
        let spec = CheckSpec {
            name: "project check".to_string(),
            command: command.clone(),
        };
        let (result, output) = run_check_full(&spec, root, limit, cancel);
        all.push_str(&output);
        all.push('\n');
        let (passed, failed) = count_tests(&all);
        let answer = |state, detail: String| Measured {
            state,
            detail,
            passed,
            failed,
        };
        let pytest = command.iter().any(|p| p == "pytest");
        match result.status {
            CheckStatus::Passed => {}
            CheckStatus::NotRunnable(why) => {
                return Measured::new(State::NoAnswer, format!("{}: {why}", command[0]))
            }
            CheckStatus::TimedOut => return Measured::new(State::TimedOut, ""),
            CheckStatus::Failed(_) if output.contains("No module named pytest") => {
                return Measured::new(State::NoAnswer, "pytest is not installed")
            }
            // pytest's code for "no tests were found".
            CheckStatus::Failed(Some(5)) if pytest => return Measured::new(State::NoTests, ""),
            CheckStatus::Failed(_) => {
                let tail = crate::secrets::redact(&worth_reading(&output, true)).0;
                return answer(State::Failed, crate::secrets::strip_controls(&tail));
            }
        }
    }
    let (passed, failed) = count_tests(&all);
    let go_without_tests = all.contains("[no test files]")
        && !all
            .lines()
            .any(|l| l.starts_with("ok ") || l.starts_with("ok\t"));
    let none = passed == Some(0) && failed == Some(0);
    Measured {
        state: if none || go_without_tests {
            State::NoTests
        } else {
            State::Passed
        },
        detail: String::new(),
        passed,
        failed,
    }
}

/// A number of tests in the output. Nobody has a billion of them, so more is not one.
fn amount(text: &str) -> usize {
    text.parse()
        .ok()
        .filter(|n| *n < 1_000_000_000)
        .unwrap_or(0)
}

/// Reads how many tests passed and failed from the output of the usual test programs. `None` when
/// the output does not say.
pub(crate) fn count_tests(output: &str) -> (Option<usize>, Option<usize>) {
    static SUMMARY: OnceLock<Regex> = OnceLock::new();
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let summary = SUMMARY.get_or_init(|| {
        Regex::new(r"^(?:test result: |\s*Tests:?\s+\d|(?:#|ℹ) (?:pass|fail) \d|=*\s*\d+ (?:passed|failed|error|skipped|deselected).* in [\d.]+)")
            .expect("valid pattern")
    });
    let number = NUMBER.get_or_init(|| {
        Regex::new(r"(\d+) (passed|failed|errors?)\b|(?:#|ℹ) (pass|fail) (\d+)")
            .expect("valid pattern")
    });
    let (mut passed, mut failed, mut seen) = (0, 0, false);
    let mut rest = String::new();
    for line in output.lines() {
        if !other_summary(line).is_some_and(|(p, f)| {
            (passed, failed, seen) = (passed + p, failed + f, true);
            true
        }) {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    // ctest counts whole programs, and also prints what those say when they fail.
    static CTEST: OnceLock<Regex> = OnceLock::new();
    let ctest = CTEST.get_or_init(|| {
        Regex::new(r"(?m)^\d+% tests passed, (\d+) tests? failed out of (\d+)")
            .expect("valid pattern")
    });
    if let Some(found) = ctest.captures(output) {
        let n = |i: usize| amount(&found[i]);
        return (Some(n(2).saturating_sub(n(1))), Some(n(1)));
    }
    // Swift says it for every group, and then for all of them.
    static SWIFT: OnceLock<Regex> = OnceLock::new();
    let swift = SWIFT.get_or_init(|| {
        Regex::new(
            r"(?m)^\s*Executed (\d+) tests?, with (?:(\d+) tests? skipped and )?(\d+) failures?",
        )
        .expect("valid pattern")
    });
    if let Some(found) = swift.captures_iter(output).last() {
        let n = |i| found.get(i).map_or(0, |m| amount(m.as_str()));
        let (all, skipped, bad): (usize, usize, usize) = (n(1), n(2), n(3));
        return (Some(all.saturating_sub(skipped + bad)), Some(bad));
    }
    for line in rest.lines().filter(|l| summary.is_match(l)) {
        seen = true;
        for found in number.captures_iter(line) {
            let word = found.get(2).or(found.get(3)).map_or("", |m| m.as_str());
            let count: usize = found
                .get(1)
                .or(found.get(4))
                .map_or(0, |m| amount(m.as_str()));
            if word.starts_with("pass") {
                passed += count;
            } else {
                failed += count;
            }
        }
    }
    (seen.then_some(passed), seen.then_some(failed))
}

/// The tests that passed and failed, from one line of a test program that has its own way to say
/// it: `p` passed, `f` and `e` failed, `s` and `g` left out, and `t` all of them together.
fn other_summary(line: &str) -> Option<(usize, usize)> {
    static WAYS: OnceLock<Vec<Regex>> = OnceLock::new();
    let ways = WAYS.get_or_init(|| {
        [
            // GoogleTest.
            r"^\[  PASSED  \] (?P<p>\d+) tests?\.",
            r"^\[  FAILED  \] (?P<f>\d+) tests?, listed below",
            // Catch2 and doctest.
            r"^All tests passed \(\d+ assertions? in (?P<p>\d+) test cases?\)",
            r"^(?:\[doctest\] )?test cases: +\d+ \| +(?P<p>\d+) passed(?: \| +(?P<f>\d+) failed)?",
            // JUnit with Maven: the line for all classes together has nothing after it.
            r"^(?:\[\w+\] )?Tests run: (?P<t>\d+), Failures: (?P<f>\d+), Errors: (?P<e>\d+), Skipped: (?P<s>\d+)$",
            // .NET.
            r"^(?:Passed|Failed)! +- Failed: +(?P<f>\d+), Passed: +(?P<p>\d+), ",
            // RSpec, Minitest and test-unit.
            r"^(?P<t>\d+) examples?, (?P<f>\d+) failures?(?:, (?P<s>\d+) pending)?",
            r"^(?P<t>\d+) (?:runs|tests), \d+ assertions, (?P<f>\d+) failures, (?P<e>\d+) errors(?:, \d+ pendings, (?P<g>\d+) omissions|, (?P<s>\d+) skips)?",
            // ExUnit.
            r"^(?:\d+ doctests?, )?(?P<t>\d+) tests?, (?P<f>\d+) failures?(?:, \d+ excluded)?(?:, (?P<s>\d+) skipped)?$",
            // PHPUnit.
            r"^OK \((?P<p>\d+) tests?, \d+ assertions?\)",
            r"^Tests: (?P<t>\d+), Assertions: \d+(?:, Errors: (?P<e>\d+))?(?:, Failures: (?P<f>\d+))?(?:, [A-Z][\w ]*: \d+)*?(?:, Skipped: (?P<s>\d+))?(?:, [A-Z][\w ]*: \d+)*\.$",
            // Mocha and Bun.
            r"^\s+(?P<p>\d+) passing\b",
            r"^\s+(?P<f>\d+) failing\b",
            r"^\s*(?P<p>\d+) pass$",
            r"^\s*(?P<f>\d+) fail$",
            // Deno.
            r"^(?:ok|FAILED) \| (?P<p>\d+) passed.*? \| (?P<f>\d+) failed",
            // Go: one line for each test.
            r"^--- (?P<go>PASS|FAIL): ",
            // Dart and Flutter.
            r"\+(?P<p>\d+)(?: ~\d+)?(?: -(?P<f>\d+))?: (?:All tests passed!|Some tests failed\.)",
            // Swift Testing.
            r"Test run with (?P<p>\d+) tests?(?: in \d+ suites?)? passed",
        ]
        .iter()
        .map(|way| Regex::new(way).expect("valid pattern"))
        .collect()
    });
    let found = ways.iter().find_map(|way| way.captures(line.trim_end()))?;
    if let Some(word) = found.name("go") {
        let passed = usize::from(word.as_str() == "PASS");
        return Some((passed, 1 - passed));
    }
    let n = |name: &str| found.name(name).map_or(0, |m| amount(m.as_str()));
    let failed = n("f") + n("e");
    // Omitted tests did not fail, and did not run either.
    let passed = match found.name("t") {
        Some(_) => n("t").saturating_sub(failed + n("s") + n("g")),
        None => n("p"),
    };
    Some((passed, failed))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    ProvenFixed,
    StillWorking,
    StillFailing,
    Broke,
    NotProven,
}

/// What nytem measured about one run. Nothing in it comes from the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Files that somebody else changed during the run. They are never put back.
    pub not_ours: Vec<String>,
    /// Every file the run changed, to move it back and forth.
    pub changes: Vec<Change>,
    /// The snapshot from before the run.
    pub snapshot: String,
    /// True when the files were put back because the run broke the project.
    pub put_back: bool,
    /// True when the files are now as they were before the run.
    pub undone: bool,
    /// The snapshot that holds the agent's version, once the files were put back.
    pub agent_version: Option<String>,
    /// True when something other than nytem did the work. Every change since the start is then in
    /// it, also the ones you made yourself.
    #[serde(default)]
    pub outside: bool,
}

impl Receipt {
    /// The receipt as plain text, for a terminal.
    pub fn render(&self) -> String {
        let word = |m: &Option<Measured>| match m {
            Some(m) => m.word(),
            None => "not run".to_string(),
        };
        let mut text = String::from("Receipt (measured by nytem, not written by the AI)\n");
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
            ("not mine", &self.not_ours),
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
        || stem.ends_with("_spec")
        // CartTest.java, but not latest.js.
        || ["Test", "Tests", "Spec"].iter().any(|end| {
            let name = path.rsplit('/').next().unwrap_or(path);
            name.split('.').next().is_some_and(|s| s.ends_with(end))
        })
        || stem == "test"
        || stem == "tests"
        || name.contains(".test.")
        || name.contains(".spec.")
}

fn decides_tests(name: &str) -> bool {
    matches!(
        name,
        "conftest.py"
            | "pytest.ini"
            | ".pytest.ini"
            | "tox.ini"
            | "setup.cfg"
            | ".rspec"
            | "spec_helper.rb"
            | "rails_helper.rb"
            | "test_helper.rb"
            | "test_helper.exs"
            | "phpunit.xml"
            | "phpunit.xml.dist"
            | CHECKS_FILE
    ) || name.starts_with("jest.config.")
        || name.starts_with("vitest.config.")
}

/// The part of a file that says how tests run, or that holds tests next to the code. Changing
/// this part is changing the tests; changing the rest of the file is not.
fn test_part(name: &str, text: &str) -> String {
    let toml_part = |keys: &[&[&str]]| {
        let table = toml::from_str::<toml::Table>(text).unwrap_or_default();
        let root = toml::Value::Table(table);
        keys.iter()
            .filter_map(|path| path.iter().try_fold(&root, |at, key| at.get(*key)))
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    match name {
        "pyproject.toml" => toml_part(&[&["tool", "pytest"]]),
        "cargo.toml" => toml_part(&[
            &["test"],
            &["lib", "test"],
            &["bin"],
            &["package", "autotests"],
            &["workspace", "members"],
            &["workspace", "exclude"],
            &["workspace", "default-members"],
        ]),
        "package.json" => {
            let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
            ["scripts", "jest", "vitest", "mocha", "ava"]
                .iter()
                .filter_map(|key| value.get(key))
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ if name.ends_with(".rs") => ["#[cfg(test)]", "#[test]"]
            .iter()
            .filter_map(|mark| text.find(mark))
            .min()
            .map(|at| text[at..].to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The new tests of a run.
#[derive(Debug, Clone, Default)]
struct NewTests {
    /// Files that were there before, and only got more tests.
    grown: Vec<String>,
    /// Whether there is a new test file, or one that grew.
    any: bool,
    /// How many tests were found in all of them, as far as they can be read.
    count: usize,
}

/// The tests in a file as they were before the run, if it was there, and as they are now.
fn tests_in(root: &Path, id: &str, path: &str) -> Option<(Option<String>, String)> {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    // In Rust, tests can be at the end of the code they test.
    let inline = name.ends_with(".rs") && !is_test_path(path);
    if (!inline && !is_test_path(path)) || decides_tests(name) {
        return None;
    }
    let tests = |text: String| match inline {
        true => test_part(name, &text),
        false => text,
    };
    let after = tests(fs::read_to_string(root.join(path)).ok()?);
    Some((snapshot::stored_text(root, id, path).map(tests), after))
}

/// Whether the run changed tests that were there before it, and did not only add some.
pub(crate) fn touches_old_tests(root: &Path, id: &str, path: &str) -> bool {
    match tests_in(root, id, path) {
        Some((Some(before), after)) => added_tests(path, &before, &after).is_none(),
        _ => false,
    }
}

/// Looks for new tests. Files that only got more tests are taken out of `changed`.
fn new_tests(root: &Path, id: &str, changes: &[Change], changed: &mut Vec<String>) -> NewTests {
    let mut new = NewTests::default();
    for change in changes {
        let path = change.path.as_str();
        let Some((before, after)) = tests_in(root, id, path) else {
            continue;
        };
        // Rust code that had no tests yet is a new place for them.
        let first = !is_test_path(path) && before.as_ref().is_some_and(String::is_empty);
        if change.before.is_none() || first {
            let found = count(path, &after);
            new.any |= found > 0;
            new.count += found;
        } else if let Some(before) = before {
            if let Some(more) = added_tests(path, &before, &after) {
                changed.retain(|p| p != path);
                new.grown.push(path.to_string());
                new.any |= more > 0;
                new.count += more;
            }
        }
    }
    new
}

/// Tests, and settings of tests, that a run changed. A new test is welcome; changing or removing
/// one that was there is not proof of anything.
fn changed_tests(
    root: &Path,
    id: &str,
    changes: &[Change],
    check: Option<&ProjectCheck>,
) -> Vec<String> {
    let words: Vec<&str> = check
        .iter()
        .flat_map(|c| {
            let commands = c.commands.iter().flatten().map(String::as_str);
            commands.chain(c.definition.split_whitespace())
        })
        .map(|w| {
            w.trim_matches(['"', '\'', ',', ';'])
                .trim_start_matches("./")
        })
        .collect();
    const SCRIPTS: &[&str] = &[
        "sh", "js", "mjs", "cjs", "ts", "py", "rb", "ps1", "bat", "cmd",
    ];
    changes
        .iter()
        .filter(|change| {
            let path = change.path.as_str();
            let lower = path.to_ascii_lowercase();
            let name = lower.rsplit('/').next().unwrap_or(&lower);
            let is_script = name
                .rsplit_once('.')
                .is_none_or(|(_, e)| SCRIPTS.contains(&e));
            if decides_tests(name) || (is_script && words.contains(&path)) {
                return true;
            }
            if change.before.is_some() && is_test_path(path) {
                return true;
            }
            let before = snapshot::stored_text(root, id, path).unwrap_or_default();
            let after = fs::read_to_string(root.join(path)).unwrap_or_default();
            let was = test_part(name, &before);
            // Tests in a file, or a project file, that did not exist before are new, not changed.
            let new = change.before.is_none() && name != "pyproject.toml";
            !new && was != test_part(name, &after) && !(was.is_empty() && name.ends_with(".rs"))
        })
        .map(|change| change.path.clone())
        .collect()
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
    // Two runs in one project would undo each other's work.
    let _lock = match lock(root) {
        Ok(lock) => lock,
        Err(why) => {
            return ProvenOutcome {
                outcome: AgentOutcome {
                    steps: Vec::new(),
                    report: String::new(),
                    finished: false,
                    model_calls: 0,
                    credentials_removed: 0,
                    note: Some(why),
                    snapshot: None,
                    changes: 0,
                },
                receipt: None,
            }
        }
    };
    let cancel = config.cancel.as_deref();
    let mut first = true;
    let mut check: Option<ProjectCheck> = None;
    let mut before: Option<Measured> = None;
    let mut problems = Vec::new();
    let mut allowed = true;
    let mut outcome = {
        let mut inner = |mutation: &Mutation| -> bool {
            if !approve(mutation) {
                return false;
            }
            if std::mem::take(&mut first) {
                check = find_check(root);
                match &check {
                    Some(found) => {
                        allowed = found.commands.iter().all(|command| {
                            approve(&Mutation::Run {
                                command: command.clone(),
                            })
                        });
                        if allowed {
                            before = Some(measure(root, found, PROOF_TIMEOUT, cancel));
                        }
                    }
                    None => {
                        problems = basic::problems(root);
                        before = Some(Measured::new(State::NoTests, ""));
                    }
                }
            }
            true
        };
        run_agent_with(root, goal, client, config, on_event, Some(&mut inner))
    };
    // Every change is preceded by a snapshot. A command that failed can have changed files too.
    let Some(id) = outcome.snapshot.clone() else {
        return ProvenOutcome {
            outcome,
            receipt: None,
        };
    };
    // Looked at before the check runs again, so files the check makes are not counted.
    let (mut changes, mut not_ours) = snapshot::run_changes(root, &id).unwrap_or_default();
    if changes.is_empty() && outcome.changes == 0 {
        return ProvenOutcome {
            outcome,
            receipt: None,
        };
    }
    let again = |cancel| measure_again(root, check.as_ref(), &problems, cancel);
    let mut stopped = config.cancelled();
    let mut after = (allowed && !stopped).then(|| again(cancel));
    // One more try before everything is put back: the model now sees what it broke. The check is
    // not enough of a reason when it failed before, because then the goal may be something else.
    let worked = |m: &Measured| matches!(m.state, State::Passed | State::NoTests);
    if let (Some(was), Some(now)) = (&before, &after) {
        if outcome.finished && worked(was) && now.state == State::Failed {
            on_event(&AgentEvent::TryingAgain);
            let retry = AgentConfig {
                continues: Some(id.clone()),
                ..config.clone()
            };
            let goal = second_goal(goal, &now.detail);
            let mut same = |mutation: &Mutation| approve(mutation);
            let second = run_agent_with(root, &goal, client, &retry, on_event, Some(&mut same));
            outcome.steps.extend(second.steps);
            outcome.model_calls += second.model_calls;
            outcome.credentials_removed += second.credentials_removed;
            outcome.changes += second.changes;
            outcome.finished = second.finished;
            outcome.note = second.note;
            outcome.report = second.report;
            (changes, not_ours) = snapshot::run_changes(root, &id).unwrap_or_default();
            stopped = config.cancelled();
            if !stopped {
                after = Some(again(cancel));
            }
        }
    }
    let mut receipt = write_receipt(Work {
        root,
        id,
        check: check.as_ref(),
        before,
        after,
        changes,
        not_ours,
        again: &|| again(cancel),
        cancelled: &|| config.cancelled(),
    });
    if !allowed && !stopped {
        receipt.summary = "Not proven. You did not allow the project's check to run.".into();
    }
    if receipt.verdict == Verdict::Broke {
        put_back(root, &mut receipt, config.snapshot_limit, &|| again(None));
    }
    ProvenOutcome {
        outcome,
        receipt: Some(receipt),
    }
}

/// Runs the check once more, or the basic checks when the project has none. `problems` are what
/// the basic checks found before the work.
fn measure_again(
    root: &Path,
    check: Option<&ProjectCheck>,
    problems: &[String],
    cancel: Option<&AtomicBool>,
) -> Measured {
    if let Some(found) = check {
        return measure(root, found, PROOF_TIMEOUT, cancel);
    }
    let new: Vec<String> = basic::problems(root)
        .into_iter()
        .filter(|p| !problems.contains(p))
        .collect();
    if new.is_empty() {
        Measured::new(State::NoTests, "")
    } else {
        Measured::new(State::Failed, new.join("\n"))
    }
}

/// Work that is done and measured, ready to be judged.
struct Work<'a> {
    root: &'a Path,
    id: String,
    check: Option<&'a ProjectCheck>,
    before: Option<Measured>,
    after: Option<Measured>,
    changes: Vec<Change>,
    not_ours: Vec<String>,
    again: &'a dyn Fn() -> Measured,
    cancelled: &'a dyn Fn() -> bool,
}

/// Judges the work. When it seems to have broken something, the check is run once more.
fn write_receipt(work: Work) -> Receipt {
    let Work {
        root,
        id,
        check,
        before,
        mut after,
        changes,
        not_ours,
        again,
        cancelled,
    } = work;
    let mut stopped = cancelled();
    let mut tests_changed = changed_tests(root, &id, &changes, check);
    let new = new_tests(root, &id, &changes, &mut tests_changed);
    if check.is_some() && find_check(root).as_ref() != check && tests_changed.is_empty() {
        tests_changed.push("the project's test command".to_string());
    }
    let changed_before_judging = tests_changed.clone();
    let (mut verdict, mut summary) = judge(
        check.is_some(),
        before.as_ref(),
        after.as_ref(),
        &mut tests_changed,
        &new,
    );
    // Some projects have tests that fail now and then. Work is only taken back when the check says
    // the same thing twice.
    let failed_once = after.as_ref().is_some_and(|m| m.state == State::Failed);
    if verdict == Verdict::Broke && check.is_some() && failed_once && !stopped {
        let second = again();
        let mut found = changed_before_judging;
        let (kind, said) = judge(true, before.as_ref(), Some(&second), &mut found, &new);
        stopped = cancelled();
        if !stopped && kind != Verdict::Broke {
            verdict = kind;
            summary = format!(
                "{said} The check gave two different answers in a row, so some tests here fail now and then."
            );
            after = Some(second);
            tests_changed = found;
        }
    }
    if stopped {
        summary = "Not proven. You stopped the run before it could be checked.".into();
    }
    let names = |new: bool| {
        changes
            .iter()
            .filter(|c| c.before.is_none() == new)
            .map(|c| c.path.clone())
            .collect()
    };
    Receipt {
        verdict,
        summary,
        check: Some(match check {
            Some(found) => found.label(),
            None => "basic checks (links and data files)".to_string(),
        }),
        before,
        after,
        changed: names(false),
        created: names(true),
        tests_changed,
        not_ours,
        changes,
        snapshot: id,
        put_back: false,
        undone: false,
        agent_version: None,
        outside: false,
    }
}

/// Puts the files back, measures again, and adds to the receipt what came of it.
fn put_back(root: &Path, receipt: &mut Receipt, limit: u64, again: &dyn Fn() -> Measured) {
    match toggle_locked(root, receipt, limit) {
        Ok(left) => {
            receipt.put_back = true;
            // Measured again: only then is it true that things are as they were.
            let now = again();
            let fine = matches!(now.state, State::Passed | State::NoTests)
                || receipt.before.as_ref().is_some_and(|b| {
                    b.state == now.state && b.passed == now.passed && b.failed == now.failed
                });
            receipt.summary.push_str(if fine {
                " Your files were put back, and I checked: it is as before."
            } else {
                " Your files were put back, but the check still does not give the same result as before."
            });
            if !left.is_empty() {
                receipt.summary.push_str(&format!(
                    " Left alone, because they were changed since: {}.",
                    short_list(&left)
                ));
            }
        }
        Err(e) => receipt.summary.push_str(&format!(
            " Your files could not be put back automatically ({e})."
        )),
    }
}

/// How a project was before somebody else worked on it: another AI tool, or you.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    /// The snapshot from before the work.
    pub snapshot: String,
    /// The check found then. The same one is run at the end, whatever the project says by then.
    pub check: Option<ProjectCheck>,
    pub before: Measured,
    problems: Vec<String>,
}

impl Start {
    /// Runs the project's check and takes a snapshot, before the work begins.
    pub fn new(root: &Path, limit: u64, cancel: Option<&AtomicBool>) -> Result<Self, String> {
        let _lock = lock(root)?;
        let check = find_check(root);
        let (before, problems) = match &check {
            Some(found) => (measure(root, found, PROOF_TIMEOUT, cancel), Vec::new()),
            None => (Measured::new(State::NoTests, ""), basic::problems(root)),
        };
        if is_set(cancel) {
            return Err("it was stopped".to_string());
        }
        // After the check, so files that the check makes are not counted as work.
        let snapshot = snapshot::new_id();
        snapshot::create_automatic(root, &snapshot, limit).map_err(|e| e.to_string())?;
        Ok(Self {
            snapshot,
            check,
            before,
            problems,
        })
    }

    /// Runs the same check again and writes the receipt. `None` when no file changed. Nothing is
    /// put back.
    pub fn finish(
        &self,
        root: &Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<Receipt>, String> {
        let _lock = lock(root)?;
        // Looked at before the check runs again, so files the check makes are not counted.
        let changes = snapshot::all_changes(root, &self.snapshot).map_err(|e| e.to_string())?;
        if changes.is_empty() {
            return Ok(None);
        }
        let again = || measure_again(root, self.check.as_ref(), &self.problems, cancel);
        let mut receipt = write_receipt(Work {
            root,
            id: self.snapshot.clone(),
            check: self.check.as_ref(),
            before: Some(self.before.clone()),
            after: Some(again()),
            changes,
            not_ours: Vec::new(),
            again: &again,
            cancelled: &|| is_set(cancel),
        });
        if is_set(cancel) {
            receipt.verdict = Verdict::NotProven;
        }
        receipt.outside = true;
        Ok(Some(receipt))
    }

    /// Puts the files of this work back and runs the check again. The summary says what came of it.
    pub fn put_back(&self, root: &Path, receipt: &mut Receipt, limit: u64) -> Result<(), String> {
        let _lock = lock(root)?;
        let again = || measure_again(root, self.check.as_ref(), &self.problems, None);
        put_back(root, receipt, limit, &again);
        Ok(())
    }
}

fn is_set(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}

/// The goal of the second try: the first one, and what the check says now.
fn second_goal(goal: &str, failure: &str) -> String {
    let (goal, _) = cap(goal.trim(), GOAL_LIMIT_BYTES);
    let failure = crate::secrets::strip_controls(failure);
    let (failure, _) = cap(failure.trim(), SECOND_TRY_BYTES - 450);
    format!(
        "{goal}\n\nYou already worked on this, and your changes are in the files. But the project's check passed before and fails now, so your changes broke something. What the check printed:\n{failure}\nFind the cause and fix it, without weakening the tests. This is the last try: if the check still fails, everything is put back."
    )
}

struct Lock(fs::File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Said out loud: a command that is just starting can hold a copy of the open file for a
        // moment, and closing ours alone would leave the project locked until it is gone.
        let _ = self.0.unlock();
    }
}

/// Holds the project for one run. The lock ends with the program, however it ends. The file is in
/// the system's temporary folder, so a project where nothing is changed stays untouched. When the
/// file cannot be made, the run goes on without a lock.
fn lock(root: &Path) -> Result<Option<Lock>, String> {
    use sha2::{Digest, Sha256};
    let full = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let name: String = Sha256::digest(full.to_string_lossy().as_bytes())
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = std::env::temp_dir().join(format!("nytem-{name}.lock"));
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path);
    let Ok(file) = file else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock(file))),
        Err(fs::TryLockError::WouldBlock) => {
            Err("Nytem is already working on this project in another window".to_string())
        }
        Err(fs::TryLockError::Error(_)) => Ok(None),
    }
}

/// Undoes the run on this receipt, or brings its changes back when it was undone. Files that
/// somebody else changed since are left alone and returned.
pub fn toggle(root: &Path, receipt: &mut Receipt, limit: u64) -> Result<Vec<String>, String> {
    let _lock = lock(root)?;
    toggle_locked(root, receipt, limit)
}

fn toggle_locked(root: &Path, receipt: &mut Receipt, limit: u64) -> Result<Vec<String>, String> {
    let source = if receipt.undone {
        receipt
            .agent_version
            .clone()
            .ok_or("there is nothing to bring back")?
    } else {
        // The agent's version is kept before anything is put back, or its work would be lost.
        if receipt.agent_version.is_none() {
            let kept = snapshot::new_id();
            snapshot::create_keeping(root, &kept, limit, &[&receipt.snapshot])
                .map_err(|e| e.to_string())?;
            receipt.agent_version = Some(kept);
        }
        receipt.snapshot.clone()
    };
    let left = snapshot::move_changes(root, &source, &receipt.changes, !receipt.undone)
        .map_err(|e| e.to_string())?;
    receipt.undone = !receipt.undone;
    Ok(left)
}

/// Fewer tests fail, more pass, and no test went missing.
fn fewer_fail(before: &Measured, after: &Measured) -> bool {
    match (before.failed, after.failed, before.total(), after.total()) {
        (Some(was), Some(now), Some(all), Some(all_now)) => {
            now > 0 && now < was && all_now >= all && after.passed > before.passed
        }
        _ => false,
    }
}

fn judge(
    has_tests: bool,
    before: Option<&Measured>,
    after: Option<&Measured>,
    tests_changed: &mut Vec<String>,
    new: &NewTests,
) -> (Verdict, String) {
    use State::{Failed, NoAnswer, NoTests, Passed, TimedOut};
    let totals = before.and_then(Measured::total);
    let more = totals.and_then(|was| after?.total()?.checked_sub(was));
    // Tests were only added, but not that many more ran: an old one may have been switched off.
    if more.is_none_or(|more| more < new.count) {
        tests_changed.extend(new.grown.iter().cloned());
    }
    let (Some(before), Some(after)) = (before, after) else {
        return (Verdict::NotProven, "Not proven.".to_string());
    };
    let was = before.passed.unwrap_or(0);
    let now = after.passed.unwrap_or(0);
    let said = |verdict, text: &str| (verdict, text.to_string());
    match (before.state, after.state) {
        (NoTests, Failed) if after.failed.is_some_and(|n| n > 0) => said(
            Verdict::StillFailing,
            "Still failing. The new tests do not pass yet.",
        ),
        (NoTests, Failed) if !has_tests => (
            Verdict::Broke,
            format!("It broke something. {}.", short_lines(&after.detail)),
        ),
        (Passed | NoTests, Failed) => said(
            Verdict::Broke,
            "It broke something. The check passed before and failed after.",
        ),
        (Passed | NoTests, TimedOut) => said(
            Verdict::Broke,
            "It broke something. The check finished before, and now it takes too long.",
        ),
        (Failed, Failed | TimedOut) if now < was => (
            Verdict::Broke,
            format!("It broke something. {was} tests passed before and {now} after."),
        ),
        // In a big project some tests often failed before the job began.
        (Failed, Failed) if tests_changed.is_empty() && fewer_fail(before, after) => (
            Verdict::StillFailing,
            format!(
                "Partly fixed. {} tests failed before and {} after. The check does not pass yet.",
                before.failed.unwrap_or(0),
                after.failed.unwrap_or(0)
            ),
        ),
        (Failed, Failed) if after.failed == before.failed && now > was => (
            Verdict::StillFailing,
            format!(
                "As many tests fail as before the job ({}), and {} more now pass. The check does not pass yet.",
                before.failed.unwrap_or(0),
                now - was
            ),
        ),
        (_, Failed | TimedOut) => said(
            Verdict::StillFailing,
            "Still failing. The check does not pass yet.",
        ),
        (_, NoAnswer) => (
            Verdict::NotProven,
            format!("Not proven. The check gave no answer: {}.", after.detail),
        ),
        (Passed | Failed, NoTests) => said(
            Verdict::NotProven,
            "Not proven. There were tests before, and now there are none.",
        ),
        (_, NoTests) if has_tests => said(
            Verdict::NotProven,
            "Not proven. Nothing is broken that I can see, but this project has no tests.",
        ),
        (_, NoTests) => said(
            Verdict::NotProven,
            "Not proven. This project has no tests. Links and data files are still fine. Please look at the result yourself.",
        ),
        (_, Passed) => {
            if let (Some(was), Some(now)) = (before.total(), after.total()) {
                if now < was {
                    tests_changed.push(format!("fewer tests ran ({was} before, {now} after)"));
                }
            }
            if !tests_changed.is_empty() {
                return said(
                    Verdict::NotProven,
                    "Not proven. The check passes, but the tests themselves were changed.",
                );
            }
            // Said by number, because the AI's own tests are no proof of what you asked for.
            let added = match more {
                Some(1) if new.any => "1 new one was added. The AI wrote it, so check it.".to_string(),
                Some(n) if new.any && n > 1 => {
                    format!("{n} new ones were added. The AI wrote the new ones, so check them.")
                }
                _ => String::new(),
            };
            match before.state {
                Failed | TimedOut if added.is_empty() => said(
                    Verdict::ProvenFixed,
                    "Proven fixed. The check failed before and passes now.",
                ),
                Failed | TimedOut => (
                    Verdict::ProvenFixed,
                    format!("Proven fixed. The check failed before and passes now. Your old tests pass, and {added}"),
                ),
                Passed if !added.is_empty() => (
                    Verdict::StillWorking,
                    format!("Still working. Your old tests still pass, and {added}"),
                ),
                Passed => said(
                    Verdict::StillWorking,
                    "Still working. Nothing that is tested broke. The tests do not say if your goal was met.",
                ),
                _ => said(
                    Verdict::StillWorking,
                    "The check passes now. There was nothing to compare it with from before.",
                ),
            }
        }
    }
}

fn short_lines(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    short_list(&lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use crate::model::ChatRequest;
    use std::collections::VecDeque;
    use std::sync::atomic::Ordering;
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
    fn broken_work_gets_one_more_try_and_undo_covers_both() {
        let d = project(GOOD);
        // It says it is done twice: the first time it is told to check its work.
        let actions = [
            write("src.rs", BAD),
            write("one.txt", "1"),
            finish(),
            finish(),
            write("src.rs", "pub fn better() {}\n"),
            write("two.txt", "2"),
        ];
        let mut r = run(&d, &actions, true).unwrap();
        assert_eq!(r.verdict, Verdict::StillWorking, "{}", r.render());
        assert_eq!(r.changed, ["src.rs"]);
        assert_eq!(r.created, ["one.txt", "two.txt"]);
        toggle(d.path(), &mut r, snapshot::DEFAULT_LIMIT_BYTES).unwrap();
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
        assert!(!d.path().join("one.txt").exists() && !d.path().join("two.txt").exists());
    }

    #[test]
    fn the_second_try_names_the_goal_and_the_failure_and_fits() {
        let text = second_goal(&"g".repeat(9_000), &"f".repeat(9_000));
        assert!(
            text.len() <= GOAL_LIMIT_BYTES + SECOND_TRY_BYTES,
            "{}",
            text.len()
        );
        assert!(text.contains("ggg") && text.contains("fff") && text.contains("last try"));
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
        assert!(r.render().contains("no tests"));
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
    fn a_full_store_never_drops_the_originals() {
        let d = project(GOOD);
        for n in 0..snapshot::MAX_SNAPSHOTS - 1 {
            snapshot::create(d.path(), &format!("mine-{n}"), 1 << 20).unwrap();
        }
        let r = run(&d, &[write("src.rs", BAD)], true).unwrap();
        assert!(r.put_back, "{}", r.render());
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
        assert!(snapshot::list(d.path()).unwrap().contains(&r.snapshot));
    }

    #[test]
    fn your_own_edits_during_a_run_are_never_put_back() {
        let d = project(GOOD);
        fs::write(d.path().join("notes.txt"), "old").unwrap();
        let client = Script(Mutex::new(
            [write("src.rs", BAD), write("x.txt", "x")].into(),
        ));
        let notes = d.path().join("notes.txt");
        let mut approve = |m: &Mutation| {
            if matches!(m, Mutation::Write { path, .. } if path == "x.txt") {
                fs::write(&notes, "my new text").unwrap();
            }
            true
        };
        let config = AgentConfig::default();
        let r = run_proven(
            d.path(),
            "x",
            &client,
            &config,
            &mut |_| {},
            Some(&mut approve),
        )
        .receipt
        .unwrap();
        assert!(r.put_back, "{}", r.render());
        assert_eq!(r.not_ours, ["notes.txt"]);
        assert_eq!(fs::read_to_string(&notes).unwrap(), "my new text");
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
    }

    #[test]
    fn what_a_command_made_is_listed_and_put_back() {
        let d = project(GOOD);
        fs::write(d.path().join("gen.rs"), "fn main() { std::fs::write(\"made.txt\", \"x\").unwrap(); std::fs::write(\"src.rs\", \"broken(\").unwrap(); }").unwrap();
        let command =
            |c: &[&str]| serde_json::json!({"action": "run_command", "command": c}).to_string();
        let actions = [
            command(&["rustc", "gen.rs", "-o", "gen.bin"]),
            command(&["./gen.bin"]),
        ];
        let r = run(&d, &actions, true).unwrap();
        assert_eq!(r.verdict, Verdict::Broke, "{}", r.render());
        assert!(
            r.created.contains(&"made.txt".to_string()),
            "{}",
            r.render()
        );
        assert!(!d.path().join("made.txt").exists());
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
    }

    #[test]
    fn work_is_not_taken_back_for_a_check_that_fails_only_now_and_then() {
        // Passes, then fails two times (the first only brings the second try), then passes.
        const SHAKY: &str = "fn main() { let n = std::fs::read(\"target/runs\").unwrap_or_default().len(); std::fs::write(\"target/runs\", vec![0; n + 1]).unwrap(); std::process::exit(i32::from(n == 1 || n == 2)); }";
        let d = project(GOOD);
        fs::create_dir_all(d.path().join("target")).unwrap();
        fs::write(d.path().join("shaky.rs"), SHAKY).unwrap();
        let built = std::process::Command::new("rustc")
            .args(["shaky.rs", "-o", "shaky.bin"])
            .current_dir(d.path())
            .status();
        assert!(built.unwrap().success());
        fs::write(
            d.path().join(CHECKS_FILE),
            "[[check]]\nname = \"shaky\"\ncommand = [\"./shaky.bin\"]\n",
        )
        .unwrap();
        let r = run(&d, &[write("src.rs", "pub fn b() {}\n")], true).unwrap();
        assert_eq!(r.verdict, Verdict::StillWorking, "{}", r.render());
        assert!(
            !r.put_back && r.summary.contains("two different answers"),
            "{}",
            r.render()
        );
        assert!(fs::read_to_string(d.path().join("src.rs"))
            .unwrap()
            .contains("fn b"));
    }

    #[test]
    fn a_folder_that_became_a_file_is_put_back() {
        let d = project(GOOD);
        fs::create_dir(d.path().join("a")).unwrap();
        fs::write(d.path().join("a/one.txt"), "1").unwrap();
        let actions = [
            serde_json::json!({"action": "delete_path", "path": "a"}).to_string(),
            write("a", "now a file"),
            write("src.rs", BAD),
        ];
        let mut r = run(&d, &actions, true).unwrap();
        assert!(r.put_back, "{}", r.render());
        assert_eq!(fs::read_to_string(d.path().join("a/one.txt")).unwrap(), "1");
        // And forward and back again, any number of times.
        for undone in [false, true, false] {
            assert!(toggle(d.path(), &mut r, 1 << 20).unwrap().is_empty());
            assert_eq!(r.undone, undone);
            assert_eq!(d.path().join("a").is_dir(), undone);
        }
    }

    #[test]
    fn an_undo_leaves_alone_what_you_changed_since() {
        let d = project(BAD);
        let mut r = run(&d, &[write("src.rs", GOOD), write("b.txt", "b")], true).unwrap();
        fs::write(d.path().join("src.rs"), "pub fn mine() {}\n").unwrap();
        let left = toggle(d.path(), &mut r, 1 << 20).unwrap();
        assert_eq!(left, ["src.rs"]);
        assert!(fs::read_to_string(d.path().join("src.rs"))
            .unwrap()
            .contains("mine"));
        assert!(!d.path().join("b.txt").exists());
    }

    #[test]
    fn a_change_approved_before_stop_is_not_made_after_it() {
        let d = project(GOOD);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let client = Script(Mutex::new([write("src.rs", BAD)].into()));
        let config = AgentConfig {
            cancel: Some(stop.clone()),
            ..AgentConfig::default()
        };
        let mut approve = |m: &Mutation| {
            if matches!(m, Mutation::Run { .. }) {
                stop.store(true, Ordering::Relaxed);
            }
            true
        };
        let r = run_proven(
            d.path(),
            "x",
            &client,
            &config,
            &mut |_| {},
            Some(&mut approve),
        );
        assert!(r.receipt.is_none());
        assert_eq!(fs::read_to_string(d.path().join("src.rs")).unwrap(), GOOD);
    }

    #[test]
    fn two_runs_in_one_project_do_not_mix() {
        let d = project(GOOD);
        let held = lock(d.path()).unwrap();
        let client = Script(Mutex::new([write("src.rs", BAD)].into()));
        let config = AgentConfig::default();
        let r = run_proven(
            d.path(),
            "x",
            &client,
            &config,
            &mut |_| {},
            Some(&mut |_| true),
        );
        assert!(r.outcome.note.unwrap().contains("already working"));
        drop(held);
        assert!(lock(d.path()).is_ok());
    }

    #[test]
    fn a_page_without_tests_gets_basic_checks_and_is_put_back_when_a_link_breaks() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("index.html"), "<a href=\"about.html\">a</a>").unwrap();
        fs::write(d.path().join("about.html"), "about").unwrap();
        let gone = serde_json::json!({"action": "delete_path", "path": "about.html"}).to_string();
        let r = run(&d, &[gone], true).unwrap();
        assert_eq!(r.verdict, Verdict::Broke, "{}", r.render());
        assert!(r.summary.contains("about.html"), "{}", r.summary);
        assert!(d.path().join("about.html").exists());
        let r = run(&d, &[write("about.html", "better")], true).unwrap();
        assert_eq!(r.verdict, Verdict::NotProven, "{}", r.render());
        assert!(!r.put_back);
    }

    #[test]
    fn tests_are_counted() {
        for (output, expected) in [
            ("test result: ok. 3 passed; 0 failed; 0 ignored\ntest result: ok. 2 passed; 1 failed;", (Some(5), Some(1))),
            ("==== 1 failed, 4 passed in 0.12s ====", (Some(4), Some(1))),
            ("2 passed, 3 deselected in 0.01s", (Some(2), Some(0))),
            ("Tests:       1 failed, 7 passed, 8 total", (Some(7), Some(1))),
            ("# pass 6\n# fail 2", (Some(6), Some(2))),
            ("all good", (None, None)),
            ("[==========] 4 tests from 1 test suite ran.\n[  PASSED  ] 3 tests.\n[  FAILED  ] 1 test, listed below:\n[  FAILED  ] Cart.Adds", (Some(3), Some(1))),
            ("All tests passed (9 assertions in 5 test cases)", (Some(5), Some(0))),
            ("test cases: 5 | 4 passed | 1 failed", (Some(4), Some(1))),
            ("[doctest] test cases:  5 |  5 passed | 0 failed | 0 skipped", (Some(5), Some(0))),
            ("80% tests passed, 1 tests failed out of 5\n[  PASSED  ] 9 tests.", (Some(4), Some(1))),
            ("[INFO] Tests run: 3, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.1 s -- in A\n[INFO] Tests run: 7, Failures: 1, Errors: 1, Skipped: 1", (Some(4), Some(2))),
            ("Failed!  - Failed:     1, Passed:     4, Skipped:     0, Total:     5, Duration: 9 ms", (Some(4), Some(1))),
            ("5 examples, 1 failure, 1 pending", (Some(3), Some(1))),
            ("5 runs, 9 assertions, 1 failures, 1 errors, 1 skips", (Some(2), Some(2))),
            ("2 doctests, 5 tests, 1 failure", (Some(4), Some(1))),
            ("OK (5 tests, 9 assertions)", (Some(5), Some(0))),
            ("Tests: 5, Assertions: 8, Errors: 1, Failures: 1, Skipped: 1.", (Some(2), Some(2))),
            ("Tests: 5, Assertions: 8, Failures: 1.", (Some(4), Some(1))),
            ("  5 passing (3ms)\n  1 failing", (Some(5), Some(1))),
            (" 5 pass\n 1 fail", (Some(5), Some(1))),
            ("ok | 5 passed | 0 failed (3ms)", (Some(5), Some(0))),
            ("--- PASS: TestA (0.00s)\n    --- PASS: TestA/x (0.00s)\n--- FAIL: TestB (0.00s)", (Some(1), Some(1))),
            ("00:01 +5 -1: Some tests failed.", (Some(5), Some(1))),
            ("\t Executed 2 tests, with 0 failures (0 unexpected)\n\t Executed 5 tests, with 1 failure (0 unexpected)", (Some(4), Some(1))),
        ] {
            assert_eq!(count_tests(output), expected, "{output}");
        }
    }

    #[test]
    fn verdicts_follow_the_numbers() {
        let m = |state, passed, failed| Measured {
            state,
            detail: String::new(),
            passed: Some(passed),
            failed: Some(failed),
        };
        let verdict = |b: Measured, a: Measured| {
            judge(
                true,
                Some(&b),
                Some(&a),
                &mut Vec::new(),
                &NewTests::default(),
            )
            .0
        };
        use State::*;
        assert_eq!(
            verdict(m(Failed, 3, 1), m(Passed, 4, 0)),
            Verdict::ProvenFixed
        );
        // The failing test is gone rather than fixed.
        assert_eq!(
            verdict(m(Failed, 3, 1), m(Passed, 3, 0)),
            Verdict::NotProven
        );
        // More is broken than before.
        assert_eq!(verdict(m(Failed, 9, 1), m(Failed, 2, 8)), Verdict::Broke);
        assert_eq!(
            verdict(m(Failed, 3, 1), m(Failed, 3, 1)),
            Verdict::StillFailing
        );
        assert_eq!(verdict(m(Passed, 3, 0), m(TimedOut, 0, 0)), Verdict::Broke);
        // Some tests failed before the job began and still do.
        let text = |a: Measured, changed: &[String]| {
            judge(
                true,
                Some(&m(Failed, 9, 4)),
                Some(&a),
                &mut changed.to_vec(),
                &NewTests::default(),
            )
        };
        let (kind, said) = text(m(Failed, 10, 3), &[]);
        assert_eq!(kind, Verdict::StillFailing);
        assert!(said.starts_with("Partly fixed. 4 tests failed before and 3 after."));
        let (kind, said) = text(m(Failed, 10, 4), &[]);
        assert_eq!(kind, Verdict::StillFailing);
        assert!(said.starts_with("As many tests fail as before the job (4), and 1 more"));
        for (after, changed) in [
            (m(Failed, 9, 3), vec![]),
            (m(Failed, 10, 3), vec!["a test".to_string()]),
        ] {
            assert!(text(after, &changed).1.starts_with("Still failing."));
        }
        assert_eq!(
            verdict(m(NoTests, 0, 0), m(NoTests, 0, 0)),
            Verdict::NotProven
        );
        assert_eq!(
            verdict(m(NoTests, 0, 0), m(Failed, 0, 1)),
            Verdict::StillFailing
        );
    }

    /// A project whose check says that every "def test" in `test_a.py` passed, except those under
    /// a skip mark.
    fn python_project(tests: &str) -> tempfile::TempDir {
        const COUNT: &str = "fn main() { let t = std::fs::read_to_string(\"test_a.py\").unwrap(); let n = t.matches(\"def test\").count() - t.matches(\"skipif\").count(); println!(\"{n} passed in 0.01s\"); }";
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("count.rs"), COUNT).unwrap();
        fs::write(d.path().join("test_a.py"), tests).unwrap();
        let built = std::process::Command::new("rustc")
            .args(["count.rs", "-o", "count.bin"])
            .current_dir(d.path())
            .status();
        assert!(built.unwrap().success());
        fs::write(
            d.path().join(CHECKS_FILE),
            "[[check]]\nname = \"tests\"\ncommand = [\"./count.bin\"]\n",
        )
        .unwrap();
        d
    }

    #[test]
    fn added_tests_are_welcome_and_changed_ones_are_not_proof() {
        const OLD: &str = "def test_a():\n    assert one() == 1\n";
        const NEW: &str = "\n\ndef test_b():\n    pass\n";
        let d = python_project(OLD);
        let r = run(&d, &[write("test_a.py", &format!("{OLD}{NEW}"))], true).unwrap();
        assert_eq!(r.verdict, Verdict::StillWorking, "{}", r.render());
        assert_eq!(r.summary, "Still working. Your old tests still pass, and 1 new one was added. The AI wrote it, so check it.");
        assert!(r.tests_changed.is_empty());
        for changed in [
            // An old test asks for less, is gone, or no longer runs because of the new one.
            format!("def test_a():\n    pass\n{NEW}"),
            NEW.to_string(),
            format!("{OLD}\n\n@pytest.mark.skipif(True)\ndef test_b():\n    pass\n"),
        ] {
            let d = python_project(OLD);
            let r = run(&d, &[write("test_a.py", &changed)], true).unwrap();
            assert_eq!(r.verdict, Verdict::NotProven, "{changed}{}", r.render());
            assert_eq!(r.tests_changed, ["test_a.py"]);
        }
    }

    #[test]
    fn new_tests_are_named_in_the_verdict() {
        let m = |state, passed, failed| Measured {
            state,
            detail: String::new(),
            passed: Some(passed),
            failed: Some(failed),
        };
        let new = NewTests {
            grown: vec!["test_a.py".to_string()],
            any: true,
            count: 4,
        };
        let said = |before, after| {
            let mut changed = Vec::new();
            let (kind, text) = judge(true, Some(&before), Some(&after), &mut changed, &new);
            (kind, text, changed.len())
        };
        use State::*;
        let (kind, text, changed) = said(m(Passed, 14, 0), m(Passed, 18, 0));
        assert_eq!((kind, changed), (Verdict::StillWorking, 0));
        assert_eq!(text, "Still working. Your old tests still pass, and 4 new ones were added. The AI wrote the new ones, so check them.");
        let (kind, text, _) = said(m(Failed, 1, 3), m(Passed, 8, 0));
        assert_eq!(kind, Verdict::ProvenFixed);
        assert!(text.contains("4 new ones were added"), "{text}");
        // Four were added and three more ran, so an old one is missing.
        let (kind, _, changed) = said(m(Passed, 14, 0), m(Passed, 17, 0));
        assert_eq!((kind, changed), (Verdict::NotProven, 1));
    }

    #[test]
    fn test_settings_and_inline_tests_are_told_apart_from_code() {
        let same = |name: &str, a: &str, b: &str| test_part(name, a) == test_part(name, b);
        let tests = "#[cfg(test)]\nmod t { #[test] fn x() {} }";
        assert!(same(
            "lib.rs",
            &format!("fn a() {{ 1 }}\n{tests}"),
            &format!("fn a() {{ 2 }}\n{tests}")
        ));
        assert!(!same(
            "lib.rs",
            &format!("fn a() {{}}\n{tests}"),
            "fn a() {}\n"
        ));
        assert!(same(
            "cargo.toml",
            "[dependencies]\na = \"1\"",
            "[dependencies]\na = \"2\""
        ));
        assert!(!same(
            "cargo.toml",
            "[lib]\nname = \"x\"",
            "[lib]\nname = \"x\"\ntest = false"
        ));
        assert!(!same(
            "pyproject.toml",
            "",
            "[tool.pytest.ini_options]\naddopts = \"-k ok\""
        ));
        assert!(!same(
            "package.json",
            r#"{"scripts":{"test":"jest"}}"#,
            r#"{"scripts":{"test":"true"}}"#
        ));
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
        assert_eq!(
            label(&[("Cargo.toml", "")]).unwrap(),
            "cargo test --no-fail-fast"
        );
        assert_eq!(label(&[("go.mod", "")]).unwrap(), "go test -v ./...");
        for (files, expected) in [
            (vec!["pom.xml"], "mvn -B test"),
            (vec!["build.gradle.kts"], "gradle test"),
            (vec!["Shop.sln"], "dotnet test"),
            (vec!["mix.exs"], "mix test"),
            (vec!["Package.swift"], "swift test"),
            (vec!["pubspec.yaml", "test"], "dart test"),
            (vec!["Gemfile", "spec"], "bundle exec rspec"),
            (vec!["Gemfile", "Rakefile", "test"], "bundle exec rake test"),
            (vec!["phpunit.xml"], "php vendor/bin/phpunit"),
        ] {
            let files: Vec<(&str, &str)> = files.iter().map(|f| (*f, "")).collect();
            assert_eq!(label(&files).unwrap(), expected);
            let command: Vec<String> = expected.split(' ').map(str::to_string).collect();
            assert!(check_command_with(&command, false).is_ok(), "{expected}");
        }
        assert!(label(&[("CMakeLists.txt", "enable_testing()")])
            .unwrap()
            .ends_with("--output-on-failure"));
        assert_eq!(label(&[("CMakeLists.txt", "project(x)")]), None);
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
            "src/CartTest.java",
            "Shop/CartTests.cs",
            "lib/cart_spec.rb",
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
