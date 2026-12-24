//! Rules check: finds lines in project files that break a rule written in `rules.toml`.
//!
//! Rules are patterns, so they can be checked without a model. Each rule is a regular
//! expression, optionally limited to some file types. Rules written in prose, such as
//! AGENTS.md or CLAUDE.md, are not checked here. Write them as patterns to enforce them.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::CoreError;
use crate::registry::is_valid_id;

/// The file that lists the rules, at the project root.
pub const RULES_FILE: &str = "rules.toml";

/// Files larger than this are skipped, so one huge file cannot stall the check.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Longest line text kept in a report.
const MAX_SHOWN: usize = 160;

/// Directories never checked, at any depth. Build output, git data, snapshots.
const SKIPPED_DIRS: &[&str] = &[".git", "target", ".nytem", ".triple-m", "node_modules"];
/// Files never checked, because they can hold secrets.
const SKIPPED_FILES: &[&str] = &[".env"];

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: String,
    pub description: String,
    pub pattern: regex::Regex,
    /// File extensions the rule applies to, such as `rs` or `ts`. Empty means every text file.
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub rule_id: String,
    pub description: String,
    /// Path relative to the project root, with `/` as the separator.
    pub path: String,
    pub line: usize,
    /// The offending line, trimmed and shortened.
    pub text: String,
}

#[derive(Deserialize)]
struct RulesFile {
    #[serde(default)]
    rule: Vec<RawRule>,
}

#[derive(Deserialize)]
struct RawRule {
    id: String,
    description: String,
    pattern: String,
    #[serde(default)]
    files: Vec<String>,
}

/// Reads the rules from the text of `rules.toml`. Ids must be valid and unique, and each
/// pattern must compile.
pub fn parse_rules(text: &str) -> Result<Vec<Rule>, CoreError> {
    let file: RulesFile =
        toml::from_str(text).map_err(|e| CoreError::InvalidRules(e.to_string()))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut rules = Vec::new();
    for raw in file.rule {
        if !is_valid_id(&raw.id) {
            return Err(CoreError::InvalidRules(format!(
                "rule id '{}' is not valid: use lowercase letters, digits and single dashes",
                raw.id
            )));
        }
        if !seen.insert(raw.id.clone()) {
            return Err(CoreError::InvalidRules(format!(
                "rule id '{}' appears more than once",
                raw.id
            )));
        }
        let pattern = regex::Regex::new(&raw.pattern).map_err(|e| {
            CoreError::InvalidRules(format!(
                "pattern of rule '{}' does not compile: {e}",
                raw.id
            ))
        })?;
        rules.push(Rule {
            id: raw.id,
            description: raw.description,
            pattern,
            extensions: raw
                .files
                .into_iter()
                .map(|e| e.trim_start_matches('.').to_string())
                .collect(),
        });
    }
    Ok(rules)
}

/// Checks every text file under `root` against every rule. Violations are sorted by path and line.
pub fn check_tree(root: &Path, rules: &[Rule]) -> Result<Vec<Violation>, CoreError> {
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();

    let mut violations = Vec::new();
    for (relative, path) in files {
        // The rules file holds the patterns themselves, so it is never checked against them.
        if relative == RULES_FILE {
            continue;
        }
        let Some(text) = read_text(&path) else {
            continue;
        };
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        for rule in rules {
            if !rule.extensions.is_empty() && !rule.extensions.contains(&extension) {
                continue;
            }
            for (index, line) in text.lines().enumerate() {
                if rule.pattern.is_match(line) {
                    violations.push(Violation {
                        rule_id: rule.id.clone(),
                        description: rule.description.clone(),
                        path: relative.clone(),
                        line: index + 1,
                        text: shorten(line.trim()),
                    });
                }
            }
        }
    }
    Ok(violations)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), CoreError> {
    let entries = fs::read_dir(dir).map_err(|e| io_err(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| io_err(dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| io_err(&path, e))?;
        if file_type.is_symlink() {
            continue;
        } else if file_type.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(root, &path, out)?;
            }
        } else if file_type.is_file() && !SKIPPED_FILES.contains(&name.as_str()) {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((relative, path));
        }
    }
    Ok(())
}

/// The file as text, or `None` if it is too large, not UTF-8, or unreadable.
fn read_text(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > MAX_FILE_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn shorten(text: &str) -> String {
    if text.chars().count() <= MAX_SHOWN {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX_SHOWN).collect();
    format!("{cut}...")
}

fn io_err(path: &Path, source: std::io::Error) -> CoreError {
    CoreError::Io {
        path: path.display().to_string(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const RULES: &str = r#"
        [[rule]]
        id = "no-debug-print"
        description = "Remove debug printing before committing."
        pattern = 'println!\('
        files = ["rs"]

        [[rule]]
        id = "no-todo"
        description = "Resolve TODO markers first."
        pattern = 'TODO'
    "#;

    #[test]
    fn parses_rules_and_rejects_bad_ones() {
        assert_eq!(parse_rules(RULES).unwrap().len(), 2);
        let bad_pattern = "[[rule]]\nid = \"x\"\ndescription = \"d\"\npattern = \"(\"\n";
        assert!(
            matches!(parse_rules(bad_pattern), Err(CoreError::InvalidRules(ref m)) if m.contains("does not compile"))
        );
        let bad_id = "[[rule]]\nid = \"Bad Id\"\ndescription = \"d\"\npattern = \"x\"\n";
        assert!(matches!(
            parse_rules(bad_id),
            Err(CoreError::InvalidRules(_))
        ));
    }

    #[test]
    fn reports_each_matching_line_with_its_number() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "src/main.rs",
            "fn main() {\n    println!(\"hi\");\n}\n",
        );
        let violations = check_tree(dir.path(), &parse_rules(RULES).unwrap()).unwrap();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule_id, "no-debug-print");
        assert_eq!(violations[0].path, "src/main.rs");
        assert_eq!(violations[0].line, 2);
    }

    #[test]
    fn extension_limit_is_respected() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "notes.txt", "println!(\"not a rust file\")\n");
        let violations = check_tree(dir.path(), &parse_rules(RULES).unwrap()).unwrap();
        assert!(violations.iter().all(|v| v.rule_id != "no-debug-print"));
    }

    #[test]
    fn rules_without_file_limit_apply_to_every_text_file() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "a.md", "TODO write this\n");
        write(dir.path(), "b.py", "# TODO later\n");
        let violations = check_tree(dir.path(), &parse_rules(RULES).unwrap()).unwrap();
        let paths: Vec<&str> = violations.iter().map(|v| v.path.as_str()).collect();
        assert_eq!(paths, ["a.md", "b.py"]);
    }

    #[test]
    fn skips_build_output_secrets_and_binary_files() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "target/debug/x.rs", "TODO\n");
        write(dir.path(), ".git/HEAD", "TODO\n");
        write(dir.path(), ".env", "TODO=1\n");
        fs::write(
            dir.path().join("image.bin"),
            [0xff, 0xfe, 0x00, b'T', b'O', b'D', b'O'],
        )
        .unwrap();
        let violations = check_tree(dir.path(), &parse_rules(RULES).unwrap()).unwrap();
        assert!(violations.is_empty(), "unexpected: {violations:?}");
    }

    #[test]
    fn the_rules_file_is_not_checked_against_its_own_patterns() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), RULES_FILE, RULES);
        let violations = check_tree(dir.path(), &parse_rules(RULES).unwrap()).unwrap();
        assert!(violations.is_empty(), "unexpected: {violations:?}");
    }

    #[test]
    fn long_lines_are_shortened_in_the_report() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "long.md",
            &format!("TODO {}\n", "x".repeat(500)),
        );
        let violations = check_tree(dir.path(), &parse_rules(RULES).unwrap()).unwrap();
        assert!(violations[0].text.len() < 200);
        assert!(violations[0].text.ends_with("..."));
    }
}
