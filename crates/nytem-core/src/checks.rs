//! Checks runner: runs the commands a project lists in `checks.toml` and reports each one.
//!
//! Commands run without a shell, so text in the file cannot add extra commands. Each
//! check has a time limit. Output is kept only as its last lines.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::CoreError;
use crate::registry::is_valid_id;

/// The time limit for one check.
pub const DEFAULT_CHECK_TIMEOUT: Duration = Duration::from_secs(600);

/// How many trailing output lines a report keeps.
pub const TAIL_LINES: usize = 30;
/// The most output kept from one command, in bytes. Only the end is kept.
const MAX_CAPTURE_BYTES: usize = 512 * 1024;

/// The file that lists the checks, at the project root.
pub const CHECKS_FILE: &str = "checks.toml";

/// One command to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSpec {
    pub name: String,
    /// The program and its arguments. The first item is the program.
    pub command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckStatus {
    Passed,
    /// The command ran and exited with this code, or was stopped by a signal (`None`).
    Failed(Option<i32>),
    TimedOut,
    /// The program could not be started, for example because it is not installed.
    NotRunnable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub name: String,
    pub status: CheckStatus,
    /// The last lines of output, from stdout and stderr together.
    pub tail: Vec<String>,
}

#[derive(Deserialize)]
struct ChecksFile {
    #[serde(default)]
    check: Vec<RawCheck>,
}

#[derive(Deserialize)]
struct RawCheck {
    name: String,
    command: Vec<String>,
}

/// Reads the checks from the text of `checks.toml`. Names must be valid ids and unique,
/// and each command must have a program.
pub fn parse_checks(text: &str) -> Result<Vec<CheckSpec>, CoreError> {
    let file: ChecksFile =
        toml::from_str(text).map_err(|e| CoreError::InvalidChecks(e.to_string()))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut specs = Vec::new();
    for raw in file.check {
        if !is_valid_id(&raw.name) {
            return Err(CoreError::InvalidChecks(format!(
                "check name '{}' is not valid: use lowercase letters, digits and single dashes",
                raw.name
            )));
        }
        if !seen.insert(raw.name.clone()) {
            return Err(CoreError::InvalidChecks(format!(
                "check name '{}' appears more than once",
                raw.name
            )));
        }
        if raw.command.first().is_none_or(|p| p.trim().is_empty()) {
            return Err(CoreError::InvalidChecks(format!(
                "check '{}' has no program to run",
                raw.name
            )));
        }
        specs.push(CheckSpec {
            name: raw.name,
            command: raw.command,
        });
    }
    Ok(specs)
}

/// Runs one check in `root` and stops it after `limit`.
pub fn run_check(spec: &CheckSpec, root: &Path, limit: Duration) -> CheckResult {
    run_inner(spec, root, limit, false, None).0
}

/// Like `run_check`, but the command is started without any environment variable whose name
/// looks like a secret (KEY, TOKEN, SECRET, PASSWORD, ...), so a command chosen by a model does
/// not inherit your API keys. It also returns everything that was printed (up to the capture
/// limit), and stops the command when `cancel` is set.
pub(crate) fn run_check_full(
    spec: &CheckSpec,
    root: &Path,
    limit: Duration,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (CheckResult, String) {
    run_inner(spec, root, limit, true, cancel)
}

/// Whether a line is one where a test program or a compiler starts to say what went wrong.
fn says_what_failed(line: &str) -> bool {
    let line = line.trim_start();
    let starts = [
        "not ok ",
        "✖ ",
        "✗ ",
        "× ",
        "● ",
        "FAIL",
        "--- FAIL",
        "[  FAILED  ]",
        "[ERROR]",
        "E  ",
        "error",
        "Error",
        "ERROR",
        "fatal",
        "Traceback",
        "Failure",
        "(fail)",
        "Failed ",
    ];
    starts.iter().any(|s| line.starts_with(s))
        || [
            "panicked at",
            ": error",
            ": Failure",
            ": FAILED",
            "Error: ",
            "Failure/Error:",
        ]
        .iter()
        .any(|s| line.contains(s))
}

/// The part of a command's output that is worth reading. That is the end of it and, when the
/// command failed, also each place that says what failed: test programs print that before their
/// totals, so in a bigger project it is not in the last lines.
pub(crate) fn worth_reading(output: &str, failed: bool) -> String {
    const SHORT: usize = 100;
    const AFTER: usize = 24;
    const MOST_LINES: usize = 160;
    const MOST_CHARS: usize = 300;
    let lines: Vec<&str> = output.lines().collect();
    // A short one is not worth cutting.
    let last = if failed && lines.len() <= SHORT {
        SHORT
    } else {
        TAIL_LINES
    };
    let end = lines.len().saturating_sub(last);
    let mut keep = vec![false; lines.len()];
    keep[end..].fill(true);
    if failed {
        let mut left = MOST_LINES - TAIL_LINES;
        for at in (0..end).filter(|at| says_what_failed(lines[*at])) {
            for one in &mut keep[at.saturating_sub(2)..(at + AFTER).min(end)] {
                if !*one && left > 0 {
                    *one = true;
                    left -= 1;
                }
            }
        }
    }
    let mut text = String::new();
    let mut skipped = 0;
    for (line, keep) in lines.iter().zip(keep) {
        if !keep {
            skipped += 1;
            continue;
        }
        if skipped > 0 && failed {
            text.push_str(&format!("... ({skipped} lines left out)\n"));
        }
        skipped = 0;
        match line.char_indices().nth(MOST_CHARS) {
            Some((cut, _)) => text.push_str(&format!("{}...", &line[..cut])),
            None => text.push_str(line),
        }
        text.push('\n');
    }
    text.truncate(text.trim_end().len());
    text
}

/// True for names such as GROQ_API_KEY, GITHUB_TOKEN or DB_PASSWORD.
pub fn looks_like_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASS",
        "CREDENTIAL",
        "AUTH",
        "PRIVATE",
        "DATABASE_URL",
        "CONNECTION_STRING",
        "DSN",
        "COOKIE",
        "SESSION",
    ]
    .iter()
    .any(|word| upper.contains(word))
}

/// On Windows, tools such as npm are `.cmd` files, which are not found by their bare name. This
/// looks for them where the system would. Elsewhere the name is used as it is.
pub fn find_program(root: &Path, program: &str) -> std::path::PathBuf {
    // Windows looks for `./tool` from the folder nytem was started in. Everywhere else, and
    // here, it means the one in the project.
    if cfg!(windows) && program.contains(['/', '\\']) {
        return root.join(program);
    }
    if cfg!(windows) && !program.contains('.') {
        if let Some(found) = std::env::var_os("PATH").and_then(|path| find_in(&path, program)) {
            return found;
        }
    }
    std::path::PathBuf::from(program)
}

fn find_in(path: &std::ffi::OsStr, program: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| ["exe", "cmd", "bat"].map(|ext| dir.join(format!("{program}.{ext}"))))
        .find(|file| file.is_file())
}

fn run_inner(
    spec: &CheckSpec,
    root: &Path,
    limit: Duration,
    scrub: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (CheckResult, String) {
    let (program, args) = match spec.command.split_first() {
        Some(parts) => parts,
        None => {
            let result = CheckResult {
                name: spec.name.clone(),
                status: CheckStatus::NotRunnable("no program".into()),
                tail: Vec::new(),
            };
            return (result, String::new());
        }
    };
    tracing::info!(check = %spec.name, "running check");
    let mut command = Command::new(find_program(root, program));
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if scrub {
        for (name, _) in std::env::vars_os() {
            // Git settings given this way come in sets. With only the names removed, for having KEY
            // in them, every git command would fail.
            let git = |n: &str| {
                ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"]
                    .iter()
                    .any(|part| n.starts_with(part))
            };
            if name
                .to_str()
                .is_some_and(|n| looks_like_secret_name(n) || git(n))
            {
                command.env_remove(&name);
            }
        }
    }
    let started = if scrub {
        crate::sandbox::spawn(command, root, &spec.command)
    } else {
        command.spawn()
    };
    let mut child = match started {
        Ok(child) => child,
        Err(err) => {
            let result = CheckResult {
                name: spec.name.clone(),
                status: CheckStatus::NotRunnable(err.to_string()),
                tail: Vec::new(),
            };
            return (result, String::new());
        }
    };

    let out_reader = child.stdout.take().map(read_all);
    let err_reader = child.stderr.take().map(read_all);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break CheckStatus::from_exit(status.code(), status.success()),
            Ok(None) if started.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                break CheckStatus::TimedOut;
            }
            Ok(None) if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) => {
                let _ = child.kill();
                let _ = child.wait();
                break CheckStatus::NotRunnable("it was stopped".to_string());
            }
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(err) => break CheckStatus::NotRunnable(err.to_string()),
        }
    };

    // Do not wait for the readers. A child that outlives the killed command can keep the
    // pipes open, so take whatever output has arrived so far.
    // A command that ended on its own has closed its pipes, so its readers are about to finish:
    // give them a moment, or a fast command's last output can be missed.
    let captures: Vec<Capture> = [out_reader, err_reader].into_iter().flatten().collect();
    let grace = Instant::now();
    while grace.elapsed() < Duration::from_secs(2)
        && !captures.iter().all(|c| c.done.load(Ordering::SeqCst))
    {
        thread::sleep(Duration::from_millis(5));
    }
    let mut output = String::new();
    for capture in &captures {
        if let Ok(text) = capture.buffer.lock() {
            output.push_str(&text);
        }
    }
    let lines: Vec<String> = output.lines().map(str::to_string).collect();
    let tail = lines[lines.len().saturating_sub(TAIL_LINES)..].to_vec();
    tracing::info!(check = %spec.name, ?status, "check finished");
    let result = CheckResult {
        name: spec.name.clone(),
        status,
        tail,
    };
    (result, output)
}

impl CheckStatus {
    fn from_exit(code: Option<i32>, success: bool) -> Self {
        if success {
            CheckStatus::Passed
        } else {
            CheckStatus::Failed(code)
        }
    }

    pub fn is_pass(&self) -> bool {
        matches!(self, CheckStatus::Passed)
    }
}

/// Reads a pipe in the background. The text read so far is shared through the returned buffer.
fn read_all<R: Read + Send + 'static>(mut pipe: R) -> Capture {
    let buffer = Arc::new(Mutex::new(String::new()));
    let done = Arc::new(AtomicBool::new(false));
    let writer = Arc::clone(&buffer);
    let finished = Arc::clone(&done);
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if let Ok(mut text) = writer.lock() {
                        text.push_str(&String::from_utf8_lossy(&chunk[..read]));
                        // Keep only the end of very long output, so a command that prints
                        // without stopping cannot use up all the memory.
                        if text.len() > MAX_CAPTURE_BYTES * 2 {
                            let mut cut = text.len() - MAX_CAPTURE_BYTES;
                            while !text.is_char_boundary(cut) {
                                cut += 1;
                            }
                            text.drain(..cut);
                        }
                    }
                }
            }
        }
        finished.store(true, Ordering::SeqCst);
    });
    Capture { buffer, done }
}

/// Output being read from a pipe in the background, and whether the pipe has reached its end.
struct Capture {
    buffer: Arc<Mutex<String>>,
    done: Arc<AtomicBool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, command: &[&str]) -> CheckSpec {
        CheckSpec {
            name: name.to_string(),
            command: command.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// A command that exits with `code`, on Unix or Windows.
    fn exit_with(code: i32) -> Vec<String> {
        if cfg!(windows) {
            vec!["cmd".into(), "/C".into(), format!("exit {code}")]
        } else {
            vec!["sh".into(), "-c".into(), format!("exit {code}")]
        }
    }

    /// A command that prints one line and then sleeps long enough to hit a short limit.
    fn print_then_sleep() -> Vec<String> {
        if cfg!(windows) {
            vec![
                "cmd".into(),
                "/C".into(),
                "echo hello & ping -n 10 127.0.0.1 >nul".into(),
            ]
        } else {
            vec!["sh".into(), "-c".into(), "echo hello; sleep 10".into()]
        }
    }

    #[test]
    fn a_failure_far_from_the_end_is_kept() {
        let mut output = String::new();
        for i in 0..200 {
            output.push_str(&format!("ok {i} - works\n"));
            if i == 90 {
                output.push_str("not ok 91 - sorts\n  error: 'wrong order'\n");
            }
        }
        output.push_str("# fail 1\n");
        let text = worth_reading(&output, true);
        assert!(text.contains("not ok 91 - sorts\n  error: 'wrong order'"));
        assert!(text.starts_with("... (89 lines left out)\nok 89"), "{text}");
        assert!(text.ends_with("# fail 1"));
        assert!(text.lines().count() < 70);
        // Without a failure, the end is enough.
        assert_eq!(worth_reading(&output, false).lines().count(), TAIL_LINES);
        // Many failures cannot fill everything, and the end always stays.
        let many = "not ok 1 - x\n".repeat(5_000) + "# fail 5000";
        let text = worth_reading(&many, true);
        assert!(text.lines().count() < 170 && text.ends_with("# fail 5000"));
        let syntax = format!("# SyntaxError: here\n{}", "at x\n".repeat(60));
        assert!(worth_reading(&syntax, true).starts_with("# SyntaxError"));
        assert!(worth_reading(&"é".repeat(5_000), true).len() < 700);
        assert_eq!(worth_reading("", true), "");
    }

    #[test]
    fn parses_named_checks_in_order() {
        let text = r#"
            [[check]]
            name = "unit-tests"
            command = ["cargo", "test", "--workspace"]

            [[check]]
            name = "lint"
            command = ["cargo", "clippy"]
        "#;
        let specs = parse_checks(text).unwrap();
        assert_eq!(
            specs[0],
            spec("unit-tests", &["cargo", "test", "--workspace"])
        );
        assert_eq!(specs[1].name, "lint");
    }

    #[test]
    fn a_file_with_no_checks_has_none() {
        assert!(parse_checks("").unwrap().is_empty());
    }

    #[test]
    fn rejects_a_bad_name_a_repeated_name_and_an_empty_command() {
        let bad_name = "[[check]]\nname = \"Bad Name\"\ncommand = [\"x\"]\n";
        assert!(matches!(
            parse_checks(bad_name),
            Err(CoreError::InvalidChecks(_))
        ));

        let repeated = "[[check]]\nname = \"a\"\ncommand = [\"x\"]\n[[check]]\nname = \"a\"\ncommand = [\"y\"]\n";
        assert!(
            matches!(parse_checks(repeated), Err(CoreError::InvalidChecks(ref m)) if m.contains("more than once"))
        );

        let empty = "[[check]]\nname = \"a\"\ncommand = []\n";
        assert!(matches!(
            parse_checks(empty),
            Err(CoreError::InvalidChecks(_))
        ));
    }

    #[test]
    fn a_passing_command_is_passed() {
        let dir = std::env::temp_dir();
        let result = run_check(
            &spec("ok", &[]).with(exit_with(0)),
            &dir,
            DEFAULT_CHECK_TIMEOUT,
        );
        assert_eq!(result.status, CheckStatus::Passed);
    }

    #[test]
    fn a_failing_command_keeps_its_exit_code() {
        let dir = std::env::temp_dir();
        let result = run_check(
            &spec("bad", &[]).with(exit_with(3)),
            &dir,
            DEFAULT_CHECK_TIMEOUT,
        );
        assert_eq!(result.status, CheckStatus::Failed(Some(3)));
    }

    #[test]
    fn a_slow_command_is_stopped_at_the_limit() {
        let dir = std::env::temp_dir();
        let started = Instant::now();
        let result = run_check(
            &spec("slow", &[]).with(print_then_sleep()),
            &dir,
            Duration::from_secs(1),
        );
        assert_eq!(result.status, CheckStatus::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(result.tail.iter().any(|line| line.contains("hello")));
    }

    #[test]
    fn a_missing_program_is_reported_not_crashed() {
        let dir = std::env::temp_dir();
        let result = run_check(
            &spec("ghost", &["this-program-does-not-exist-zz9"]),
            &dir,
            DEFAULT_CHECK_TIMEOUT,
        );
        assert!(matches!(result.status, CheckStatus::NotRunnable(_)));
    }

    impl CheckSpec {
        fn with(mut self, command: Vec<String>) -> Self {
            self.command = command;
            self
        }
    }

    #[cfg(unix)]
    #[test]
    fn very_long_output_is_cut_to_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let spec = CheckSpec {
            name: "lots".into(),
            command: vec![
                "seq".into(),
                "-f".into(),
                "%.0f".into(),
                "1".into(),
                "3000000".into(),
            ],
        };
        let result = run_check(&spec, dir.path(), Duration::from_secs(60));
        assert!(result.status.is_pass());
        assert_eq!(result.tail.last().map(String::as_str), Some("3000000"));
    }

    #[test]
    fn names_that_look_like_secrets_are_recognised() {
        for name in [
            "GROQ_API_KEY",
            "github_token",
            "DB_PASSWORD",
            "AWS_SESSION_TOKEN",
            "DATABASE_URL",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "NPM_CONFIG_AUTH",
        ] {
            assert!(looks_like_secret_name(name), "{name}");
        }
        assert!(!looks_like_secret_name("PATH"));
        assert!(!looks_like_secret_name("HOME"));
    }

    #[test]
    fn a_windows_script_is_found_on_the_path_and_exe_comes_first() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("tool.cmd"), "@echo off\r\necho hello-cmd\r\n").unwrap();
        let path = d.path().as_os_str();
        assert_eq!(find_in(path, "tool"), Some(d.path().join("tool.cmd")));
        assert_eq!(find_in(path, "other"), None);
        if cfg!(windows) {
            let spec = CheckSpec {
                name: "cmd".into(),
                command: vec![d.path().join("tool.cmd").display().to_string()],
            };
            let result = run_check(&spec, d.path(), Duration::from_secs(20));
            assert!(result.status.is_pass(), "{result:?}");
            assert!(result.tail.join(" ").contains("hello-cmd"));
        }
        std::fs::write(d.path().join("tool.exe"), "").unwrap();
        assert_eq!(find_in(path, "tool"), Some(d.path().join("tool.exe")));
    }
}
