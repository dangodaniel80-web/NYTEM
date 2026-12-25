//! A Model Context Protocol (MCP) server, so Claude Code and other AI tools can use nytem.
//!
//! The protocol is JSON-RPC 2.0, one message per line, over standard input and output. This
//! module only turns one incoming line into one reply line; `nytem mcp` does the reading and
//! writing.
//!
//! What the tools can do is deliberately small, and it is fixed here, not chosen by the tool that
//! calls them:
//! - they work on one project folder, set when the server starts. A caller cannot pick another;
//! - they never edit or delete project files. The one thing they write in the project is a
//!   snapshot, under `.nytem/snapshots`. A restore is shown as a preview only: to apply it, run
//!   `nytem restore` yourself;
//! - they never run project commands, unless the person started the server with `--prove`. Then
//!   `prove_start` and `prove_finish` run the project's own check, and nothing else;
//! - the tools that use a model send the uncommitted change to the model you configured
//!   (`NYTEM_PROVIDER`), with credentials removed, and say so in their description;
//! - every result has credentials removed before it is returned.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::agent::{run_agent, validate_manifest_path, AgentConfig};
use crate::capabilities::{dependency_check_report, rules_check_report};
use crate::error::CoreError;
use crate::explain::explain_repo;
use crate::model::ModelClient;
use crate::proof::State;
use crate::prove::Jobs;
use crate::review::review_repo;
use crate::rules_review::review_rules;
use crate::secrets::redact;
use crate::snapshot;

/// The protocol version used when the caller does not name one.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
/// The longest goal accepted by the `investigate` tool, in bytes.
pub const MAX_GOAL_BYTES: usize = 500;

/// Makes the model client when a tool needs one. Tools that do not use a model never call it.
pub type ClientFactory = Box<dyn Fn() -> Result<Box<dyn ModelClient>, CoreError> + Send + Sync>;

pub struct Server {
    root: PathBuf,
    make_client: ClientFactory,
    /// Where receipts are kept. Without it, there are no tools that run the project's check.
    jobs: Option<Jobs>,
}

struct ToolDef {
    name: &'static str,
    description: &'static str,
    /// Names of the required string arguments, with a short description each.
    args: &'static [(&'static str, &'static str)],
}

const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "snapshot",
        description: "Saves a copy of the project's files to .nytem/snapshots so changes can be undone later. Writes only there. Does not copy .env, .git or target/. Returns the snapshot id.",
        args: &[],
    },
    ToolDef {
        name: "list_snapshots",
        description: "Lists the snapshot ids saved for this project.",
        args: &[],
    },
    ToolDef {
        name: "restore_preview",
        description: "Shows which files a snapshot would put back. A preview only: nothing is changed. To apply it, the user runs `nytem restore <id> --yes` themselves.",
        args: &[("id", "the snapshot id from list_snapshots")],
    },
    ToolDef {
        name: "check_rules",
        description: "Checks the project against the pattern rules in rules.toml and lists every line that breaks one. No model is used.",
        args: &[],
    },
    ToolDef {
        name: "check_dependencies",
        description: "Checks each package name in a dependency file against its public registry (crates.io, npm or PyPI) for names that do not exist or are very new. Only package names are sent, to those registries.",
        args: &[("file", "Cargo.toml, package.json or requirements.txt, as a path inside the project")],
    },
    ToolDef {
        name: "review_change",
        description: "A model reviews the uncommitted change in the project and reports bugs and risks. The change is sent to the model configured for nytem, with credentials removed first.",
        args: &[],
    },
    ToolDef {
        name: "explain_change",
        description: "A model explains the uncommitted change for a human reviewer and lists what to check first. The change is sent to the model configured for nytem, with credentials removed first.",
        args: &[],
    },
    ToolDef {
        name: "check_written_rules",
        description: "A model says which written project rules (AGENTS.md, CLAUDE.md, rules.toml descriptions) the uncommitted change breaks. The rules and the change are sent to the model configured for nytem, with credentials removed first.",
        args: &[],
    },
    ToolDef {
        name: "investigate",
        description: "Runs nytem's own read-only agent: a model decides step by step which checks to run on the project (changed files, diff, rules, dependencies, review) and writes a report. It cannot change anything. It can take a few minutes and sends the change to the configured model, with credentials removed first.",
        args: &[("goal", "what to find out, in plain words (up to 500 bytes)")],
    },
];

/// Only offered when the person turned them on: they run a command that the project names.
const PROOF_TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "prove_start",
        description: "Call this before you change any file for a coding task. Runs the project's own tests and saves a copy of the files, so prove_finish can compare. Can take minutes.",
        args: &[],
    },
    ToolDef {
        name: "prove_finish",
        description: "Call this after your last change. Runs the same tests again and returns a receipt measured by nytem: what passed before and after, and which files and tests changed. Show the receipt to the user word for word. Can take minutes.",
        args: &[],
    },
];

impl Server {
    pub fn new(root: PathBuf, make_client: ClientFactory) -> Self {
        Self {
            root,
            make_client,
            jobs: None,
        }
    }

    /// Adds the tools that run the project's check. Receipts are kept in `jobs`.
    pub fn with_proof(mut self, jobs: Jobs) -> Self {
        self.jobs = Some(jobs);
        self
    }

    fn tools(&self) -> impl Iterator<Item = &'static ToolDef> {
        let proof = self.jobs.as_ref().map_or(&[][..], |_| PROOF_TOOLS);
        proof.iter().chain(TOOLS)
    }

    /// Handles one incoming line. Returns the reply line, or None when no reply is due
    /// (a notification).
    pub fn handle_line(&self, line: &str) -> Option<String> {
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(e) => {
                return Some(error_reply(
                    Value::Null,
                    -32700,
                    &format!("parse error: {e}"),
                ));
            }
        };
        if !message.is_object() {
            return Some(error_reply(Value::Null, -32600, "expected one JSON object"));
        }
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A reply to something we sent. We send nothing, so ignore it.
            return None;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = id else {
            // A notification, such as notifications/initialized.
            return None;
        };
        let reply = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.tools_list()),
            "tools/call" => self.call(&params),
            other => Err((-32601, format!("method not found: {other}"))),
        };
        Some(match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
            Err((code, message)) => error_reply(id, code, &message),
        })
    }

    fn tools_list(&self) -> Value {
        let tools: Vec<Value> = self
            .tools()
            .map(|t| {
                let mut properties = serde_json::Map::new();
                let mut required = Vec::new();
                for (arg, what) in t.args {
                    properties.insert(
                        (*arg).to_string(),
                        json!({"type": "string", "description": what}),
                    );
                    required.push(json!(arg));
                }
                json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": {
                        "type": "object",
                        "properties": properties,
                        "required": required,
                    },
                })
            })
            .collect();
        json!({ "tools": tools })
    }

    fn initialize(&self, params: &Value) -> Value {
        let version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
        let proof = if self.jobs.is_some() {
            "When you change code here, call prove_start before the first change and prove_finish after the last one, then show the user the receipt word for word. If it says something broke, fix that and call prove_finish again, without weakening the tests. These two run the project's own tests; the other tools never run project commands."
        } else {
            "They never run project commands."
        };
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "nytem", "version": env!("CARGO_PKG_VERSION")},
            "instructions": format!(
                "nytem checks and reviews the project at {}. Its tools never edit or delete project files. {proof} Tools that use a model send the uncommitted change to the model the user configured, with credentials removed.",
                self.root.display()
            ),
        })
    }

    fn call(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((-32602, "tools/call needs a tool name".to_string()))?;
        let def = self
            .tools()
            .find(|t| t.name == name)
            .ok_or((-32602, format!("unknown tool: {name}")))?;
        let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
        for (arg, _) in def.args {
            let ok = arguments
                .get(*arg)
                .and_then(Value::as_str)
                .is_some_and(|v| !v.trim().is_empty());
            if !ok {
                return Ok(tool_result(Err(format!(
                    "the argument \"{arg}\" is required."
                ))));
            }
        }
        let text = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let outcome = match name {
            "prove_start" => self.prove_start(),
            "prove_finish" => self.prove_finish(),
            "snapshot" => self.snapshot(),
            "list_snapshots" => self.list_snapshots(),
            "restore_preview" => self.restore_preview(&text("id")),
            "check_rules" => rules_check_report(&self.root),
            "check_dependencies" => validate_manifest_path(&self.root, &text("file"))
                .and_then(|path| dependency_check_report(&path)),
            "review_change" => self.with_client(|c| review_repo(&self.root, c)),
            "explain_change" => self.with_client(|c| explain_repo(&self.root, c)),
            "check_written_rules" => self.with_client(|c| review_rules(&self.root, c)),
            "investigate" => self.investigate(&text("goal")),
            _ => Err("unknown tool".to_string()),
        };
        Ok(tool_result(outcome))
    }

    fn prove_start(&self) -> Result<String, String> {
        let jobs = self.jobs.as_ref().ok_or("unknown tool")?;
        let start = jobs
            .start(&self.root, false, snapshot::DEFAULT_LIMIT_BYTES, None)
            .map_err(|why| format!("Not started. {why} (Call prove_finish. The user can also run `nytem undo` or `nytem prove start --again`.)"))?;
        Ok(match &start.check {
            Some(check) => format!(
                "Started. Check: {}. Before: {}. Now do the work, then call prove_finish.",
                check.label(),
                start.before.word()
            ),
            None => "Started. This project has no tests that nytem can find, so the work can not be called proven. Now do the work, then call prove_finish.".to_string(),
        })
    }

    fn prove_finish(&self) -> Result<String, String> {
        let jobs = self.jobs.as_ref().ok_or("unknown tool")?;
        let (_, receipt) = jobs.finish(&self.root, None)?;
        let Some(receipt) = receipt else {
            return Ok("No file has changed since the start, so there is no receipt.".to_string());
        };
        let mut text = receipt.render();
        text.push_str("\nThe user can see every line with `nytem changes` and put the files back with `nytem undo`.\n");
        if let Some(after) = receipt.after.filter(|m| m.state == State::Failed) {
            text.push_str(&format!("\nWhat the check printed:\n{}\n", after.detail));
        }
        Ok(text)
    }

    fn with_client(
        &self,
        run: impl FnOnce(&dyn ModelClient) -> Result<String, String>,
    ) -> Result<String, String> {
        let client = (self.make_client)().map_err(|e| e.to_string())?;
        run(client.as_ref())
    }

    fn snapshot(&self) -> Result<String, String> {
        let id = snapshot::new_id();
        let manifest = snapshot::create(&self.root, &id, snapshot::DEFAULT_LIMIT_BYTES)
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "Snapshot {id} saved: {} files. Restore it with: nytem restore {id} --yes",
            manifest.files.len()
        ))
    }

    fn list_snapshots(&self) -> Result<String, String> {
        let ids = snapshot::list(&self.root).map_err(|e| e.to_string())?;
        Ok(if ids.is_empty() {
            "No snapshots yet.".to_string()
        } else {
            ids.join("\n")
        })
    }

    fn restore_preview(&self, id: &str) -> Result<String, String> {
        let plan = snapshot::restore(&self.root, id, false).map_err(|e| e.to_string())?;
        let mut text = format!(
            "Preview for snapshot {id}. Nothing was changed.\nFiles it would overwrite: {}\n",
            plan.to_write.len()
        );
        for path in &plan.to_write {
            text.push_str(&format!("  {path}\n"));
        }
        text.push_str(&format!(
            "Files the agent created that it would remove: {}\n",
            plan.to_remove.len()
        ));
        for path in &plan.to_remove {
            text.push_str(&format!("  {path}\n"));
        }
        text.push_str(&format!(
            "Files already matching: {}\nFiles not in the snapshot (left alone): {}\n",
            plan.unchanged,
            plan.kept.len()
        ));
        Ok(text)
    }

    fn investigate(&self, goal: &str) -> Result<String, String> {
        if goal.len() > MAX_GOAL_BYTES {
            return Err(format!("the goal is over {MAX_GOAL_BYTES} bytes."));
        }
        let client = (self.make_client)().map_err(|e| e.to_string())?;
        let outcome = run_agent(
            &self.root,
            goal,
            client.as_ref(),
            &AgentConfig::default(),
            &mut |_| {},
        );
        let mut text = outcome.report.trim().to_string();
        if !outcome.finished {
            if let Some(note) = &outcome.note {
                text.push_str(&format!(
                    "\n\n(The agent did not finish on its own: {note})"
                ));
            }
        }
        Ok(text)
    }
}

/// The result of a tool call. A failure is a result with `isError`, so the caller's model can
/// read the reason; it is not a protocol error.
fn tool_result(outcome: Result<String, String>) -> Value {
    let (text, is_error) = match outcome {
        Ok(text) => (text, false),
        Err(message) => (message, true),
    };
    let (clean, _) = redact(&text);
    json!({"content": [{"type": "text", "text": clean}], "isError": is_error})
}

fn error_reply(id: Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatRequest;
    use std::path::Path;

    struct Fake;
    impl ModelClient for Fake {
        fn provider(&self) -> &str {
            "fake"
        }
        fn complete(&self, _: &ChatRequest) -> Result<String, CoreError> {
            Ok("FAKE REPLY".to_string())
        }
    }

    fn server(root: &Path) -> Server {
        Server::new(root.to_path_buf(), Box::new(|| Ok(Box::new(Fake))))
    }

    fn ask(server: &Server, request: Value) -> Value {
        let line = server.handle_line(&request.to_string()).expect("a reply");
        serde_json::from_str(&line).unwrap()
    }

    fn call(server: &Server, name: &str, arguments: Value) -> Value {
        ask(
            server,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
        )
    }

    fn text_of(reply: &Value) -> String {
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn initialize_names_the_server_and_offers_tools() {
        let d = tempfile::tempdir().unwrap();
        let reply = ask(
            &server(d.path()),
            json!({"jsonrpc":"2.0","id":7,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        );
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(reply["result"]["serverInfo"]["name"], "nytem");
        assert!(reply["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn a_notification_gets_no_reply() {
        let d = tempfile::tempdir().unwrap();
        let line = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert!(server(d.path()).handle_line(line).is_none());
    }

    #[test]
    fn bad_input_gets_a_protocol_error() {
        let d = tempfile::tempdir().unwrap();
        let s = server(d.path());
        let reply: Value = serde_json::from_str(&s.handle_line("not json").unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32700);
        let reply = ask(&s, json!({"jsonrpc":"2.0","id":2,"method":"nope"}));
        assert_eq!(reply["error"]["code"], -32601);
        let reply = call(&s, "no_such_tool", json!({}));
        assert_eq!(reply["error"]["code"], -32602);
    }

    #[test]
    fn the_tool_list_has_no_tool_that_edits_or_runs_anything() {
        let d = tempfile::tempdir().unwrap();
        let reply = ask(
            &server(d.path()),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        let names: Vec<&str> = reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"review_change"));
        assert!(names.contains(&"investigate"));
        for forbidden in [
            "write_file",
            "delete_path",
            "run_command",
            "replace_text",
            "insert_text",
            "restore",
        ] {
            assert!(
                !names.contains(&forbidden),
                "{forbidden} must not be offered"
            );
        }
        for tool in reply["result"]["tools"].as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(!tool["description"].as_str().unwrap().is_empty());
        }
    }

    #[test]
    fn the_proof_tools_are_there_only_when_turned_on() {
        let (d, own) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = d.path().join("page.html");
        std::fs::write(&file, "<p>hi</p>").unwrap();
        let off = server(d.path());
        assert_eq!(
            call(&off, "prove_start", json!({}))["error"]["code"],
            -32602
        );
        let on = server(d.path()).with_proof(Jobs::new(own.path().to_path_buf()));
        let list = ask(&on, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
        assert_eq!(list["result"]["tools"][0]["name"], "prove_start");
        assert_eq!(
            call(&on, "prove_finish", json!({}))["result"]["isError"],
            true
        );
        assert!(text_of(&call(&on, "prove_start", json!({}))).starts_with("Started."));
        std::fs::write(&file, "<a href=\"nowhere.html\">hi</a>").unwrap();
        let receipt = text_of(&call(&on, "prove_finish", json!({})));
        assert!(receipt.contains("It broke something"), "{receipt}");
        // Another start does not make the broken file the new normal.
        let again = call(&on, "prove_start", json!({}));
        assert_eq!(again["result"]["isError"], true);
        assert!(std::fs::read_to_string(&file).unwrap().contains("nowhere"));
    }

    #[test]
    fn snapshots_can_be_made_listed_and_previewed_but_not_applied() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "one").unwrap();
        let s = server(d.path());
        let made = call(&s, "snapshot", json!({}));
        assert_eq!(made["result"]["isError"], false);
        let listed = text_of(&call(&s, "list_snapshots", json!({})));
        let id = listed.lines().next().unwrap().to_string();
        std::fs::write(d.path().join("a.txt"), "two").unwrap();
        let preview = text_of(&call(&s, "restore_preview", json!({"id": id})));
        assert!(preview.contains("Nothing was changed"));
        assert!(preview.contains("a.txt"));
        assert_eq!(
            std::fs::read_to_string(d.path().join("a.txt")).unwrap(),
            "two"
        );
    }

    #[test]
    fn a_missing_argument_is_a_tool_error_not_a_crash() {
        let d = tempfile::tempdir().unwrap();
        let reply = call(&server(d.path()), "restore_preview", json!({}));
        assert_eq!(reply["result"]["isError"], true);
        assert!(text_of(&reply).contains("\"id\" is required"));
    }

    #[test]
    fn check_dependencies_refuses_paths_outside_the_project() {
        let d = tempfile::tempdir().unwrap();
        let reply = call(
            &server(d.path()),
            "check_dependencies",
            json!({"file": "../Cargo.toml"}),
        );
        assert_eq!(reply["result"]["isError"], true);
    }

    #[test]
    fn model_tools_use_the_configured_model_and_results_are_cleaned() {
        let d = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(d.path())
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-q"]);
        std::fs::write(d.path().join("f.txt"), "a\n").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "x",
        ]);
        std::fs::write(d.path().join("f.txt"), "a\nb\n").unwrap();
        let reply = call(&server(d.path()), "review_change", json!({}));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert!(text_of(&reply).contains("FAKE REPLY"));
    }

    #[test]
    fn a_model_that_is_not_set_up_is_a_tool_error() {
        let d = tempfile::tempdir().unwrap();
        let s = Server::new(
            d.path().to_path_buf(),
            Box::new(|| {
                Err(CoreError::Model {
                    provider: "x".into(),
                    message: "not set up".into(),
                })
            }),
        );
        let reply = call(&s, "explain_change", json!({}));
        assert_eq!(reply["result"]["isError"], true);
    }

    #[test]
    fn secrets_in_results_are_removed() {
        let result = tool_result(Ok(format!("key sk-{}", "d".repeat(32))));
        assert!(!result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("sk-dddd"));
    }
}
