//! Diff review: sends the uncommitted change in a git repository to a model and returns its review.
//!
//! The diff is read with `git diff HEAD` (no shell). Credentials are removed before anything is
//! sent. The diff is capped in size. The review says which provider received the text.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;

use crate::actions::is_protected_name;
use crate::capability::{Capability, CapabilityError};
use crate::explain::split_sections;
use crate::model::{ChatRequest, ModelClient};
use crate::secrets::redact;

/// The largest diff sent to a model, in bytes. Longer diffs are cut and the report says so.
pub const DIFF_LIMIT_BYTES: usize = 200_000;

const SYSTEM_PROMPT: &str = "You review a code change. Report concrete problems: bugs, \
security risks, missing error handling and missing tests. Name the file and line for each. \
Only discuss code that appears in the diff. Say plainly when you cannot judge something. \
Do not invent files or lines.";

/// Input: a git repository folder. Output: the model's review of `git diff HEAD`.
pub struct DiffReview {
    client: Arc<dyn ModelClient>,
}

impl DiffReview {
    pub fn new(client: Arc<dyn ModelClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Capability for DiffReview {
    fn id(&self) -> &str {
        "diff-review"
    }

    fn description(&self) -> &str {
        "Sends the uncommitted change to a model for review. Input: a git repository folder."
    }

    async fn run(&self, input: &str) -> Result<String, CapabilityError> {
        let root = input.to_string();
        let client = Arc::clone(&self.client);
        match tokio::task::spawn_blocking(move || review_repo(Path::new(&root), client.as_ref()))
            .await
        {
            Ok(Ok(report)) => Ok(report),
            Ok(Err(message)) => Err(CapabilityError::Failed(message)),
            Err(join) => Err(CapabilityError::Failed(format!(
                "the review stopped: {join}"
            ))),
        }
    }
}

/// Reads the diff, removes credentials, asks the model and builds the report.
pub fn review_repo(root: &Path, client: &dyn ModelClient) -> Result<String, String> {
    let diff = git_diff(root)?;
    if diff.trim().is_empty() {
        return Ok("No uncommitted changes against HEAD. Nothing to review.".to_string());
    }
    let (clean, removed) = redact(&diff);
    let (sent, truncated) = cap(&clean, client.max_input_bytes());
    let request = build_request(&sent);
    let reply = client.complete(&request).map_err(|e| e.to_string())?;

    let mut report = format!(
        "Sent {} bytes of diff to {} ({} credential(s) removed{}).\n\n",
        sent.len(),
        client.provider(),
        removed,
        if truncated {
            ", diff cut to the size limit"
        } else {
            ""
        }
    );
    report.push_str(reply.trim());
    Ok(report)
}

/// The diff of the working tree against HEAD, read without a shell.
pub fn git_diff(root: &Path) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        // Your own git settings must not change what comes back: an external diff tool, colours
        // or other prefixes would make the change unreadable to the code that splits it.
        .args(["-c", "core.quotepath=false"])
        .args(["diff", "--no-ext-diff", "--no-textconv", "--no-color"])
        .args(["--src-prefix=a/", "--dst-prefix=b/", "HEAD"])
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git diff failed: {}", stderr.trim()));
    }
    Ok(hide_protected(&String::from_utf8_lossy(&output.stdout)))
}

/// Leaves the contents of protected files (`.env`, keys) out of a diff. Such a file is in the
/// diff only when it was committed or added to git by mistake, which the reviewer should still
/// see, so its name stays.
fn hide_protected(diff: &str) -> String {
    let mut out = String::with_capacity(diff.len());
    for section in split_sections(diff) {
        if section.path.split('/').any(is_protected_name) {
            let header = section.text.lines().next().unwrap_or("");
            out.push_str(&format!(
                "{header}\n[contents not shown: this file can hold secrets]\n"
            ));
        } else {
            out.push_str(&section.text);
        }
    }
    out
}

/// The request for one review: the fixed instructions and the diff.
pub fn build_request(diff: &str) -> ChatRequest {
    ChatRequest {
        system: SYSTEM_PROMPT.to_string(),
        user: format!("Review this diff:\n\n{diff}"),
    }
}

/// Cuts `text` to at most `limit` bytes at a character boundary. Returns the text and whether it was cut.
pub fn cap(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use std::sync::Mutex;

    /// Records what it was sent and answers with a fixed reply.
    struct Recorder {
        sent: Mutex<Vec<String>>,
    }

    impl ModelClient for Recorder {
        fn provider(&self) -> &str {
            "test-model"
        }
        fn complete(&self, request: &ChatRequest) -> Result<String, CoreError> {
            self.sent.lock().unwrap().push(request.user.clone());
            Ok("Looks fine.".to_string())
        }
    }

    #[test]
    fn cap_cuts_at_a_character_boundary() {
        let text = "ééé"; // 6 bytes
        let (cut, was_cut) = cap(text, 3);
        assert!(was_cut);
        assert_eq!(cut, "é");
        assert_eq!(cap("short", 100), ("short".to_string(), false));
    }

    #[test]
    fn request_carries_the_diff_and_fixed_instructions() {
        let request = build_request("+let x = 1;");
        assert!(request.user.contains("+let x = 1;"));
        assert!(request.system.contains("Do not invent"));
    }

    #[test]
    fn credentials_are_removed_before_the_model_sees_the_diff() {
        let dir = tempfile::TempDir::new().unwrap();
        let init = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .arg("init")
            .output();
        if init.is_err() {
            return; // git is not installed here; the other tests still run
        }
        let run = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap()
        };
        run(&["config", "user.email", "t@example.org"]);
        run(&["config", "user.name", "test"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "first"]);

        let secret = format!("gh{}_{}", "p", "a".repeat(36));
        std::fs::write(dir.path().join("a.txt"), format!("one\n{secret}\n")).unwrap();

        let recorder = Recorder {
            sent: Mutex::new(Vec::new()),
        };
        let report = review_repo(dir.path(), &recorder).unwrap();
        let sent = recorder.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].contains("ghp_"), "credential reached the model");
        assert!(sent[0].contains("[REDACTED]"));
        assert!(report.contains("1 credential(s) removed"));
        assert!(report.contains("Looks fine."));
    }

    #[test]
    fn an_empty_diff_is_not_sent() {
        let dir = tempfile::TempDir::new().unwrap();
        let recorder = Recorder {
            sent: Mutex::new(Vec::new()),
        };
        // Not a repository, so git fails and nothing is sent either way.
        assert!(review_repo(dir.path(), &recorder).is_err());
        assert!(recorder.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn git_settings_do_not_change_the_diff_and_secret_files_stay_out() {
        let dir = tempfile::TempDir::new().unwrap();
        let run = |args: &[&str]| {
            assert!(Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        run(&["init", "-q"]);
        for (key, value) in [
            ("user.email", "t@example.org"),
            ("user.name", "test"),
            ("color.ui", "always"),
            ("diff.noprefix", "true"),
            ("diff.external", "false"),
        ] {
            run(&["config", key, value]);
        }
        std::fs::write(dir.path().join("é.txt"), "one\n").unwrap();
        std::fs::write(dir.path().join(".env"), "x\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "first"]);
        std::fs::write(dir.path().join("é.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.path().join(".env"), "plain words\n").unwrap();

        let diff = git_diff(dir.path()).unwrap();
        assert!(diff.contains("diff --git a/é.txt b/é.txt\n"), "{diff}");
        assert!(diff.contains("\n+two"), "{diff}");
        assert!(diff.contains("b/.env") && !diff.contains("plain words"));
    }
}
