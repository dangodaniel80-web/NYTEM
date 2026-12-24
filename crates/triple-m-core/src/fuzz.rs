//! Broken input for everything that reads text from a model, a project or the internet. None of it
//! may crash or hang. `cargo test` tries a few hundred inputs, always the same ones. For a longer
//! search with new input:
//!   TRIPLE_M_FUZZ_SECONDS=60 cargo test --release -p triple-m-core fuzz -- --nocapture

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::{
    actions, added_tests, agent, backlog, checks, deps, explain, mcp, model, proof, review, rules,
    secrets,
};

/// Good input to break, of every kind that is read.
const SEEDS: &[&str] = &[
    r#"{"action":"replace_text","path":"a.txt","old":"b\nc","new":"é\r\n","reason":"x"}"#,
    r#"{"action":"insert_text","path":"a.txt","line":2,"after":"b","text":"new\n"}"#,
    r#"```json
{"action":"run_command","command":["npm","test"],"reason":"run"}
```"#,
    r#"{"action":"finish","report":"Done. \u001b[31m"}"#,
    r#"{"choices":[{"message":{"content":"hi"}}]}"#,
    r#"{"error":{"code":"tool_use_failed","message":"try again in 1m2.5s","failed_generation":"<function=x>{\"a\":1}</function>"}}"#,
    r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
    "describe('a', () => {\n  it('b', () => {\n    const s = `x${'}'}`; // {\n  });\n});\n",
    "class T:\n    def test_a(self):\n        \"\"\"it's\"\"\"\n        assert f('#')\n",
    "#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() { let c = '{'; r#\"}\"#; }\n}\n",
    "func TestA(t *testing.T) {\n\tt.Run(\"x\", f)\n}\n",
    "@Test\nvoid a() { assertEquals(\"\"\"\n x\"\"\", 1); }\n",
    "test \"a\" do\n  assert ~s(x) == 1\nend\n",
    "test result: ok. 3 passed; 1 failed; 0 ignored\n# pass 18446744073709551615\n# fail 2\n",
    "Tests run: 5, Failures: 1, Errors: 0, Skipped: 0\n5 examples, 1 failure\nTests: 1 failed, 2 passed, 3 total\n",
    "[[rule]]\nid = \"a\"\npattern = \"(x+)+$\"\npaths = [\"**/*.rs\"]\ndescription = \"d\"\n",
    "[[check]]\nname = \"t\"\ncommand = [\"cargo\", \"test\"]\n",
    "[dependencies]\nserde = \"1\"\nx = { version = \"1\", path = \"..\" }\n",
    r#"{"dependencies":{"@a/b":"^1.0.0"},"devDependencies":{"c":"*"}}"#,
    "requests[socks]==2.0 ; python_version < '3'\n-r other.txt\ngit+https://x\n",
    r#"{"crate":{"created_at":"2026-01-01T00:00:00Z"},"time":{"created":"2026-01-01"}}"#,
    "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+é\n",
];

/// Pieces that often break text handling.
const PIECES: &[&str] = &[
    "\0",
    "\r\n",
    "\r",
    "é",
    "👩\u{200d}👩\u{200d}👧",
    "\u{feff}",
    "\u{2028}",
    "\"",
    "'",
    "`",
    "\"\"\"",
    "\\",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "<",
    "/*",
    "*/",
    "//",
    "#",
    "${",
    "r#\"",
    "\u{1b}[",
    "-1",
    "99999999999999999999",
    "null",
    "true",
    "..",
    "%",
    "\t",
    " ",
    "\n\n",
    "end",
    "do",
    "it(",
    "test(",
];

const FILES: &[&str] = &[
    "a.test.js",
    "test_a.py",
    "a.rs",
    "a_test.go",
    "ATest.java",
    "ATests.cs",
    "a_test.cpp",
    "a_spec.rb",
    "ATest.php",
    "ATests.swift",
    "a_test.exs",
    "a_test.dart",
    "a.txt",
];

struct Random(u64);

impl Random {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % most.max(1)
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    /// A good input with a few things cut, doubled, swapped or put in.
    fn broken(&mut self) -> String {
        let mut text: Vec<char> = self.pick(SEEDS).chars().collect();
        for _ in 0..self.below(8) {
            let at = self.below(text.len() + 1);
            let end = (at + self.below(20)).min(text.len());
            match self.below(5) {
                0 => drop(text.drain(at..end)),
                1 => text.truncate(at),
                2 => {
                    let copy = text[at..end].repeat(1 + self.below(60));
                    text.splice(at..at, copy);
                }
                3 => drop(text.splice(at..at, self.pick(SEEDS).chars())),
                _ => {
                    let piece = self
                        .pick(PIECES)
                        .repeat(1 + self.below(3) * self.below(100));
                    text.splice(at..at, piece.chars());
                }
            }
            text.truncate(20_000);
        }
        text.into_iter().collect()
    }
}

type Reader = fn(&mut Random, &str, &str);

/// Gives the input to one reader. The names say which one crashed.
const READERS: &[(&str, Reader)] = &[
    ("reply", |_, a, _| {
        let _ = agent::parse_action(a);
        let _ = model::parse_openai_reply(a);
        let _ = model::recover_function_call(a);
    }),
    ("service error", |r, a, _| {
        let status = [400, 413, 429, 503][r.below(4)];
        let message = model::groq_error_message(status, a);
        let _ = model::gemini_error_message(status, a);
        let _ = (
            model::is_rate_limit(&message),
            model::is_daily_limit(&message),
        );
        let _ = model::is_temporary_overload(&message);
    }),
    ("change", |r, a, b| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), a).unwrap();
        let mut args = serde_json::from_str(b).unwrap_or(Value::Null);
        if !args.is_object() {
            let lines: Vec<&str> = a.split_inclusive('\n').collect();
            let piece = lines.get(r.below(lines.len())).copied().unwrap_or("x");
            let line = [r.below(9) as u64, u64::MAX, 1 << 63][r.below(3)];
            args = json!({"path": "a.txt", "old": piece, "new": b, "text": b, "content": b,
                "after": piece, "before": piece, "line": line, "command": b});
        }
        let mut changes = vec![actions::insertion(dir.path(), &args, "a.txt")];
        for tool in ["write_file", "replace_text", "run_command"] {
            changes.push(actions::parse_mutation(tool, &args, "a.txt"));
        }
        for change in changes.into_iter().flatten() {
            let _ = change.describe();
            if let actions::Mutation::Run { command } = &change {
                // Only looked at. Nothing made up is ever run.
                let _ = (actions::check_command(command), actions::can_prove(command));
                continue;
            }
            let change = actions::with_real_line_breaks(dir.path(), change);
            if actions::check_mutation(dir.path(), &change).is_ok() {
                let _ = actions::apply(dir.path(), &change);
            }
        }
    }),
    ("tests", |r, a, b| {
        let file = r.pick(FILES);
        let _ = added_tests::added_tests(file, a, b);
        let _ = added_tests::added_tests(file, a, &format!("{a}{b}"));
        let _ = added_tests::count(file, a);
    }),
    ("test output", |r, a, _| {
        let _ = proof::count_tests(a);
        let _ = checks::worth_reading(a, r.below(2) == 0);
    }),
    ("project files", |_, a, _| {
        let _ = rules::parse_rules(a);
        let _ = checks::parse_checks(a);
        let _ = backlog::Backlog::from_json(a);
        for name in ["Cargo.toml", "package.json", "requirements.txt"] {
            let _ = deps::parse_manifest(name, a);
        }
    }),
    ("registries", |_, a, _| {
        let _ = deps::crates_lookup(200, a);
        let _ = deps::npm_lookup(200, a);
        let _ = deps::pypi_lookup(200, a);
    }),
    ("diff", |r, a, _| {
        let sections = explain::split_sections(a);
        let _ = explain::pack(&sections, r.below(400));
        let (cut, _) = review::cap(a, r.below(400));
        assert!(cut.len() <= a.len() + 200);
    }),
    ("secrets", |r, a, b| {
        // Put together here, so that no file holds something that looks like a real one.
        let key = format!(
            "-----{} RSA PRIVATE KEY-----\n{b}",
            ["BEGIN", "END"][r.below(2)]
        );
        let token = format!("{a}{}_{}", "ghp", "a1".repeat(r.below(40)));
        for text in [&key, &token] {
            let _ = secrets::redact(text);
            let _ = secrets::mask_private_key_bodies(text);
        }
        let (clean, _) = secrets::redact(a);
        let _ = secrets::strip_controls(&clean);
        let _ = secrets::mask_private_key_bodies(a);
    }),
    ("editor", |_, a, _| {
        let none: mcp::ClientFactory =
            Box::new(|| Err(crate::error::CoreError::Setting("no model".into())));
        // Only what lists and answers: a tool call would look at real files and the internet.
        if !a.contains("tools/call") {
            let _ = mcp::Server::new(std::env::temp_dir(), none).handle_line(a);
        }
    }),
];

#[test]
fn broken_input_never_crashes_or_hangs() {
    let seconds: Option<u64> = std::env::var("TRIPLE_M_FUZZ_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok());
    let seed = match seconds {
        Some(_) => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64,
        None => 0x5EED,
    };
    let mut random = Random(seed | 1);
    let start = Instant::now();
    let mut tried = 0u64;
    let mut slowest = (Duration::ZERO, "", String::new());
    loop {
        let done = match seconds {
            Some(s) => start.elapsed() >= Duration::from_secs(s),
            None => tried >= 300,
        };
        if done {
            break;
        }
        let (a, b) = (random.broken(), random.broken());
        for (name, read) in READERS {
            let before = Instant::now();
            let result = catch_unwind(AssertUnwindSafe(|| read(&mut random, &a, &b)));
            assert!(result.is_ok(), "'{name}' crashed on\n{a:?}\nand\n{b:?}");
            if before.elapsed() > slowest.0 {
                slowest = (before.elapsed(), name, a.clone());
            }
        }
        tried += 1;
    }
    println!("{tried} inputs, slowest {:?} in '{}'", slowest.0, slowest.1);
    // Far more than any of them needs, also on a busy computer.
    assert!(
        slowest.0 < Duration::from_secs(20),
        "'{}' took {:?} on\n{:?}",
        slowest.1,
        slowest.0,
        slowest.2
    );
}
