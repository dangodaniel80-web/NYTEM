use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::registry::is_valid_id;

/// The only schema version this build reads.
const SCHEMA_VERSION: u32 = 1;

/// How the problem fits the plan: `mvp` ships first, `committed` follows, `stretch` is optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Mvp,
    Committed,
    Stretch,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Mvp => "mvp",
            Scope::Committed => "committed",
            Scope::Stretch => "stretch",
        }
    }
}

/// Where the problem stands in the build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Planned,
    InProgress,
    Built,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Planned => "planned",
            Status::InProgress => "in_progress",
            Status::Built => "built",
        }
    }
}

/// A source that supports one claim about the problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub claim: String,
    pub url: String,
}

/// A tool or practice that already tries to solve the problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExistingSolution {
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// One developer problem from the backlog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub id: String,
    pub rank: u32,
    pub title: String,
    pub scope: Scope,
    pub status: Status,
    pub summary: String,
    pub evidence: Vec<Evidence>,
    pub existing_solutions: Vec<ExistingSolution>,
    pub agent_action: String,
    pub difficulty: String,
}

/// The problem backlog file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backlog {
    pub schema_version: u32,
    pub problems: Vec<Problem>,
}

impl Backlog {
    /// Parses and checks a backlog. Fails on bad JSON, an unknown schema version,
    /// invalid or repeated ids and ranks, a problem with no evidence, or a non-HTTPS source.
    pub fn from_json(text: &str) -> Result<Self, CoreError> {
        let backlog: Backlog = serde_json::from_str(text)?;
        backlog.validate()?;
        Ok(backlog)
    }

    /// The backlog compiled into this build.
    pub fn embedded() -> Result<Self, CoreError> {
        Self::from_json(crate::EMBEDDED_BACKLOG)
    }

    fn validate(&self) -> Result<(), CoreError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(CoreError::InvalidBacklog(format!(
                "schema_version {} is not supported (expected {SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        let mut ids = BTreeSet::new();
        let mut ranks = BTreeSet::new();
        for problem in &self.problems {
            if !is_valid_id(&problem.id) {
                return Err(CoreError::InvalidBacklog(format!(
                    "problem id '{}' is not valid",
                    problem.id
                )));
            }
            if !ids.insert(problem.id.as_str()) {
                return Err(CoreError::InvalidBacklog(format!(
                    "problem id '{}' appears more than once",
                    problem.id
                )));
            }
            if !ranks.insert(problem.rank) {
                return Err(CoreError::InvalidBacklog(format!(
                    "rank {} appears more than once",
                    problem.rank
                )));
            }
            if problem.evidence.is_empty() {
                return Err(CoreError::InvalidBacklog(format!(
                    "problem '{}' has no evidence",
                    problem.id
                )));
            }
            for evidence in &problem.evidence {
                if !evidence.url.starts_with("https://") {
                    return Err(CoreError::InvalidBacklog(format!(
                        "evidence for '{}' must use an https:// link",
                        problem.id
                    )));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_PROBLEM: &str = r#"{
        "schema_version": 1,
        "problems": [{
            "id": "sample", "rank": 1, "title": "t", "scope": "mvp", "status": "planned",
            "summary": "s",
            "evidence": [{"claim": "c", "url": "https://example.org/a"}],
            "existing_solutions": [{"name": "n"}],
            "agent_action": "a", "difficulty": "easy"
        }]
    }"#;

    #[test]
    fn parses_a_valid_backlog() {
        let backlog = Backlog::from_json(ONE_PROBLEM).unwrap();
        assert_eq!(backlog.problems.len(), 1);
        assert_eq!(backlog.problems[0].existing_solutions[0].url, None);
    }

    #[test]
    fn embedded_backlog_holds_the_seven_developer_problems() {
        let backlog = Backlog::embedded().unwrap();
        assert_eq!(backlog.problems.len(), 7);
        let mut ranks: Vec<u32> = backlog.problems.iter().map(|p| p.rank).collect();
        ranks.sort_unstable();
        assert_eq!(ranks, [1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn embedded_backlog_matches_the_approved_scope() {
        // Approved plan: MVP = 5, 6, 7. Committed = 1, 4. Stretch = 2, 3.
        let backlog = Backlog::embedded().unwrap();
        let count = |scope: Scope| backlog.problems.iter().filter(|p| p.scope == scope).count();
        assert_eq!(count(Scope::Mvp), 3);
        assert_eq!(count(Scope::Committed), 2);
        assert_eq!(count(Scope::Stretch), 2);
    }

    #[test]
    fn rejects_a_repeated_id() {
        let text = ONE_PROBLEM.replace(
            "\"problems\": [{",
            "\"problems\": [{ \"id\": \"sample\", \"rank\": 2, \"title\": \"t\", \"scope\": \"mvp\", \"status\": \"planned\", \"summary\": \"s\", \"evidence\": [{\"claim\": \"c\", \"url\": \"https://example.org/b\"}], \"existing_solutions\": [], \"agent_action\": \"a\", \"difficulty\": \"e\" }, {",
        );
        let err = Backlog::from_json(&text).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBacklog(ref m) if m.contains("more than once")));
    }

    #[test]
    fn rejects_an_unknown_schema_version() {
        let text = ONE_PROBLEM.replace("\"schema_version\": 1", "\"schema_version\": 2");
        let err = Backlog::from_json(&text).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBacklog(_)));
    }

    #[test]
    fn rejects_a_problem_without_evidence() {
        let text = ONE_PROBLEM.replace(
            "\"evidence\": [{\"claim\": \"c\", \"url\": \"https://example.org/a\"}]",
            "\"evidence\": []",
        );
        let err = Backlog::from_json(&text).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBacklog(ref m) if m.contains("no evidence")));
    }

    #[test]
    fn rejects_a_plain_http_source() {
        let text = ONE_PROBLEM.replace("https://example.org/a", "http://example.org/a");
        let err = Backlog::from_json(&text).unwrap_err();
        assert!(matches!(err, CoreError::InvalidBacklog(ref m) if m.contains("https")));
    }

    #[test]
    fn rejects_an_unknown_status() {
        let text = ONE_PROBLEM.replace("\"planned\"", "\"maybe\"");
        assert!(matches!(Backlog::from_json(&text), Err(CoreError::Json(_))));
    }
}
