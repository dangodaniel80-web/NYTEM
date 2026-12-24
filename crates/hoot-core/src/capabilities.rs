//! Built-in capabilities. Each one is read-only: it reads files and writes nothing.
//! Checks that run commands or change files are not here yet. They need an explicit
//! approval step before the orchestrator can start them.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::capability::{Capability, CapabilityError};
use crate::deps::{self, CheckResult, HttpRegistry, Outcome, RECENT_DAYS};
use crate::rules::{self, Violation, RULES_FILE};

/// Input: a project folder that holds `rules.toml`. Output: each rule violation.
pub struct RulesCheck;

#[async_trait]
impl Capability for RulesCheck {
    fn id(&self) -> &str {
        "rules-check"
    }

    fn description(&self) -> &str {
        "Finds lines that break a rule in rules.toml. Input: a project folder."
    }

    async fn run(&self, input: &str) -> Result<String, CapabilityError> {
        let root = PathBuf::from(input);
        blocking(move || rules_check_report(&root)).await
    }
}

/// Runs the pattern rules in `rules.toml` over a project folder and returns the report.
pub fn rules_check_report(root: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(root.join(RULES_FILE))
        .map_err(|e| format!("no {RULES_FILE} in {}: {e}", root.display()))?;
    let rules = rules::parse_rules(&text).map_err(|e| e.to_string())?;
    let violations = rules::check_tree(root, &rules).map_err(|e| e.to_string())?;
    Ok(rules_report(&violations))
}

/// Input: a dependency file (Cargo.toml, package.json or requirements.txt). Output: a verdict per name.
pub struct DependencyCheck;

#[async_trait]
impl Capability for DependencyCheck {
    fn id(&self) -> &str {
        "dependency-check"
    }

    fn description(&self) -> &str {
        "Checks each dependency name against its public registry. Input: a dependency file."
    }

    async fn run(&self, input: &str) -> Result<String, CapabilityError> {
        let path = PathBuf::from(input);
        blocking(move || dependency_check_report(&path)).await
    }
}

/// Checks each dependency name in a manifest against its public registry and returns the report.
pub fn dependency_check_report(path: &Path) -> Result<String, String> {
    if crate::model::local_only() {
        return Err("Local-only mode is on, so package names are not looked up on crates.io, npm or PyPI. Turn local-only off to check dependencies.".to_string());
    }
    let name = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {name}: {e}"))?;
    let dependencies = deps::parse_manifest(&name, &text).map_err(|e| e.to_string())?;
    let client = HttpRegistry::from_env().map_err(|e| e.to_string())?;
    let results = deps::check_dependencies(&dependencies, &client, chrono::Utc::now(), RECENT_DAYS);
    Ok(deps_report(&results))
}

/// Runs blocking work off the async threads, and turns its failure into a capability error.
async fn blocking<F>(work: F) -> Result<String, CapabilityError>
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(report)) => Ok(report),
        Ok(Err(message)) => Err(CapabilityError::Failed(message)),
        Err(join) => Err(CapabilityError::Failed(format!("the work stopped: {join}"))),
    }
}

/// One line per violation, then a count.
pub fn rules_report(violations: &[Violation]) -> String {
    let mut out = String::new();
    for v in violations {
        out.push_str(&format!(
            "{}:{} [{}] {}\n",
            v.path, v.line, v.rule_id, v.text
        ));
    }
    out.push_str(&format!("{} violation(s)", violations.len()));
    out
}

/// One line per name with its verdict, then a count of problems.
pub fn deps_report(results: &[CheckResult]) -> String {
    let mut out = String::new();
    let mut problems = 0usize;
    for r in results {
        let registry = r.dependency.ecosystem.label();
        let name = &r.dependency.name;
        let line = match &r.outcome {
            Outcome::Ok => format!("ok {name} ({registry})"),
            Outcome::Recent { first_published } => {
                format!(
                    "RECENT {name} ({registry}), first published {}",
                    first_published.format("%Y-%m-%d")
                )
            }
            Outcome::Missing => {
                problems += 1;
                format!("MISSING {name} ({registry})")
            }
            Outcome::Invalid => {
                problems += 1;
                format!("INVALID {name}")
            }
            Outcome::Error(message) => {
                problems += 1;
                format!("ERROR {name} ({registry}): {message}")
            }
        };
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str(&format!("{} checked, {problems} problem(s)", results.len()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deps::{Dependency, Ecosystem};

    #[test]
    fn rules_report_lists_each_violation() {
        let violations = vec![Violation {
            rule_id: "no-todo".into(),
            description: "d".into(),
            path: "a.md".into(),
            line: 3,
            text: "TODO".into(),
        }];
        let report = rules_report(&violations);
        assert!(report.contains("a.md:3 [no-todo] TODO"));
        assert!(report.ends_with("1 violation(s)"));
    }

    #[test]
    fn deps_report_counts_only_real_problems() {
        let results = vec![
            CheckResult {
                dependency: Dependency {
                    ecosystem: Ecosystem::Npm,
                    name: "react".into(),
                },
                outcome: Outcome::Ok,
            },
            CheckResult {
                dependency: Dependency {
                    ecosystem: Ecosystem::Pypi,
                    name: "nope".into(),
                },
                outcome: Outcome::Missing,
            },
        ];
        let report = deps_report(&results);
        assert!(report.contains("ok react (npm)"));
        assert!(report.contains("MISSING nope (PyPI)"));
        assert!(report.ends_with("2 checked, 1 problem(s)"));
    }

    #[tokio::test]
    async fn rules_check_reports_a_missing_rules_file_as_a_failure() {
        let dir = tempfile::TempDir::new().unwrap();
        let err = RulesCheck
            .run(dir.path().to_str().unwrap())
            .await
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Failed(ref m) if m.contains(RULES_FILE)));
    }

    #[tokio::test]
    async fn rules_check_runs_against_a_folder() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join(RULES_FILE),
            "[[rule]]\nid = \"no-todo\"\ndescription = \"d\"\npattern = \"TODO\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("a.md"), "TODO here\n").unwrap();
        let report = RulesCheck.run(dir.path().to_str().unwrap()).await.unwrap();
        assert!(report.contains("a.md:1 [no-todo]"));
    }
}
