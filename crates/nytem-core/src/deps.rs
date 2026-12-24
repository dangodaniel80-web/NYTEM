//! Dependency check: reads a dependency file and checks every name against its public
//! registry. It flags names that do not exist, and names first published very recently.
//!
//! Only package names leave this machine, and only to crates.io, the npm registry and PyPI.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::Value;

use crate::error::CoreError;

/// A name first published within this many days is flagged as recent.
pub const RECENT_DAYS: i64 = 30;

/// Gap between two requests to the same registry. crates.io asks crawlers to stay near one request per second.
pub const REQUEST_GAP: Duration = Duration::from_secs(1);

/// The user agent sent to registries. It names the tool and project, and no person.
pub const USER_AGENT: &str =
    "nytem/0.1 (dependency check; https://github.com/dangodaniel80-web/triple-m)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecosystem {
    Crates,
    Npm,
    Pypi,
}

impl Ecosystem {
    pub fn label(self) -> &'static str {
        match self {
            Ecosystem::Crates => "crates.io",
            Ecosystem::Npm => "npm",
            Ecosystem::Pypi => "PyPI",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub ecosystem: Ecosystem,
    pub name: String,
}

/// What the registry says about one name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// The name exists. `first_published` is the earliest upload or creation date, when the registry gives one.
    Found {
        first_published: Option<DateTime<Utc>>,
    },
    /// The registry has no package with this name.
    Missing,
}

/// The verdict for one dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Recent {
        first_published: DateTime<Utc>,
    },
    Missing,
    /// The name is not a valid package name, so it was not sent to any registry.
    Invalid,
    /// The registry could not be read.
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub dependency: Dependency,
    pub outcome: Outcome,
}

/// Looks up names in a registry. Tests use a fake; the CLI uses `HttpRegistry`.
pub trait RegistryClient {
    fn lookup(&self, dependency: &Dependency) -> Result<Lookup, CoreError>;
}

/// Reads a dependency file. The file name decides the format.
pub fn parse_manifest(file_name: &str, text: &str) -> Result<Vec<Dependency>, CoreError> {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    match base {
        "Cargo.toml" => parse_cargo_toml(text),
        "package.json" => parse_package_json(text),
        "requirements.txt" => Ok(parse_requirements(text)),
        _ => Err(CoreError::UnsupportedFile(file_name.to_string())),
    }
}

/// Crate names from the dependency tables. Path and workspace-inherited entries are local, so they are skipped.
pub fn parse_cargo_toml(text: &str) -> Result<Vec<Dependency>, CoreError> {
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| invalid("Cargo.toml", e))?;
    let mut names = BTreeSet::new();
    let mut tables = Vec::new();
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(found) = table.get(key).and_then(|v| v.as_table()) {
            tables.push(found);
        }
    }
    if let Some(workspace) = table.get("workspace").and_then(|v| v.as_table()) {
        if let Some(found) = workspace.get("dependencies").and_then(|v| v.as_table()) {
            tables.push(found);
        }
    }
    for deps in tables {
        for (name, spec) in deps {
            let local = spec
                .as_table()
                .is_some_and(|t| t.contains_key("path") || t.contains_key("workspace"));
            if !local {
                names.insert(name.clone());
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|name| Dependency {
            ecosystem: Ecosystem::Crates,
            name,
        })
        .collect())
}

/// npm package names from `dependencies` and `devDependencies`. Local, linked and git sources are skipped.
pub fn parse_package_json(text: &str) -> Result<Vec<Dependency>, CoreError> {
    let value: Value = serde_json::from_str(text).map_err(|e| invalid("package.json", e))?;
    let mut names = BTreeSet::new();
    for key in ["dependencies", "devDependencies"] {
        if let Some(map) = value.get(key).and_then(Value::as_object) {
            for (name, spec) in map {
                let spec = spec.as_str().unwrap_or("");
                let remote = ["file:", "link:", "workspace:", "git", "http", "npm:"]
                    .iter()
                    .any(|p| spec.starts_with(p));
                if !remote || spec.starts_with("npm:") {
                    names.insert(name.clone());
                }
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|name| Dependency {
            ecosystem: Ecosystem::Npm,
            name,
        })
        .collect())
}

/// PyPI names from a requirements file. Comments, options and version specifiers are dropped.
pub fn parse_requirements(text: &str) -> Vec<Dependency> {
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('-') {
            continue;
        }
        let name: String = line
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        if !name.is_empty() {
            names.insert(name);
        }
    }
    names
        .into_iter()
        .map(|name| Dependency {
            ecosystem: Ecosystem::Pypi,
            name,
        })
        .collect()
}

fn invalid(file: &str, message: impl std::fmt::Display) -> CoreError {
    CoreError::InvalidManifest {
        file: file.to_string(),
        message: message.to_string(),
    }
}

/// True when the name is safe to put in a registry URL: only the characters that package names use.
pub fn is_valid_name(ecosystem: Ecosystem, name: &str) -> bool {
    if name.is_empty() || name.len() > 214 {
        return false;
    }
    let allowed = |c: char| match ecosystem {
        Ecosystem::Crates => c.is_ascii_alphanumeric() || c == '-' || c == '_',
        Ecosystem::Pypi => c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'),
        Ecosystem::Npm => c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | '/'),
    };
    name.chars().all(allowed)
}

/// Checks every dependency and reports what each registry says.
/// A name is `Recent` when its first publication is within `recent_days` of `now`.
pub fn check_dependencies(
    dependencies: &[Dependency],
    client: &dyn RegistryClient,
    now: DateTime<Utc>,
    recent_days: i64,
) -> Vec<CheckResult> {
    dependencies
        .iter()
        .map(|dependency| {
            let outcome = if !is_valid_name(dependency.ecosystem, &dependency.name) {
                Outcome::Invalid
            } else {
                match client.lookup(dependency) {
                    Ok(Lookup::Missing) => Outcome::Missing,
                    Ok(Lookup::Found {
                        first_published: Some(first),
                    }) if first > now - ChronoDuration::days(recent_days) => Outcome::Recent {
                        first_published: first,
                    },
                    Ok(Lookup::Found { .. }) => Outcome::Ok,
                    Err(err) => Outcome::Error(err.to_string()),
                }
            };
            CheckResult {
                dependency: dependency.clone(),
                outcome,
            }
        })
        .collect()
}

/// Reads a crates.io answer: 404 is missing, 200 gives the crate's creation date.
pub fn crates_lookup(status: u16, body: &str) -> Result<Lookup, String> {
    match status {
        404 => Ok(Lookup::Missing),
        200 => {
            let value: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
            let created = value
                .pointer("/crate/created_at")
                .and_then(Value::as_str)
                .and_then(parse_date);
            Ok(Lookup::Found {
                first_published: created,
            })
        }
        other => Err(format!("HTTP {other}")),
    }
}

/// Reads an npm answer: 404 is missing, 200 gives `time.created`.
pub fn npm_lookup(status: u16, body: &str) -> Result<Lookup, String> {
    match status {
        404 => Ok(Lookup::Missing),
        200 => {
            let value: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
            let created = value
                .pointer("/time/created")
                .and_then(Value::as_str)
                .and_then(parse_date);
            Ok(Lookup::Found {
                first_published: created,
            })
        }
        other => Err(format!("HTTP {other}")),
    }
}

/// Reads a PyPI answer: 404 is missing, 200 gives the earliest upload across all releases.
pub fn pypi_lookup(status: u16, body: &str) -> Result<Lookup, String> {
    match status {
        404 => Ok(Lookup::Missing),
        200 => {
            let value: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
            let earliest = value
                .get("releases")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|releases| releases.values())
                .filter_map(Value::as_array)
                .flatten()
                .filter_map(|file| file.get("upload_time_iso_8601").and_then(Value::as_str))
                .filter_map(parse_date)
                .min();
            Ok(Lookup::Found {
                first_published: earliest,
            })
        }
        other => Err(format!("HTTP {other}")),
    }
}

fn parse_date(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|date| date.with_timezone(&Utc))
}

/// Reads one registry answer: the HTTP status and body.
type AnswerParser = fn(u16, &str) -> Result<Lookup, String>;

/// The live registry client. It sends one request at a time and waits `REQUEST_GAP` between requests.
pub struct HttpRegistry {
    agent: ureq::Agent,
    last: Mutex<Option<Instant>>,
}

impl HttpRegistry {
    /// Builds the client. When `SSL_CERT_FILE` is set, its certificates are the only roots
    /// trusted, which is how curl and OpenSSL-based tools behind a TLS-inspecting proxy work.
    /// Otherwise ureq's built-in public roots are used.
    pub fn from_env() -> Result<Self, CoreError> {
        if crate::model::local_only() {
            return Err(CoreError::Setting(
                "Local-only mode is on, so package names are not looked up on crates.io, npm or PyPI. Turn local-only off (NYTEM_LOCAL_ONLY=0) to check dependencies.".to_string(),
            ));
        }
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .tls_config(crate::deps::tls_from_env()?)
            .build();
        Ok(Self {
            agent: ureq::Agent::new_with_config(config),
            last: Mutex::new(None),
        })
    }
}

/// TLS roots for outgoing requests, shared by the registry and model clients. When
/// `SSL_CERT_FILE` is set, its certificates are the only roots trusted, which is how
/// curl and OpenSSL-based tools behind a TLS-inspecting proxy work. Otherwise ureq's
/// built-in public roots are used.
pub(crate) fn tls_from_env() -> Result<ureq::tls::TlsConfig, CoreError> {
    let mut tls = ureq::tls::TlsConfig::builder();
    if let Some(path) = std::env::var_os("SSL_CERT_FILE") {
        let display = path.to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).map_err(|e| CoreError::CertificateFile {
            path: display.clone(),
            message: e.to_string(),
        })?;
        let mut certs = Vec::new();
        for item in ureq::tls::parse_pem(&bytes) {
            let item = item.map_err(|e| CoreError::CertificateFile {
                path: display.clone(),
                message: e.to_string(),
            })?;
            if let ureq::tls::PemItem::Certificate(cert) = item {
                certs.push(cert);
            }
        }
        if certs.is_empty() {
            return Err(CoreError::CertificateFile {
                path: display,
                message: "no certificates found".to_string(),
            });
        }
        tls = tls.root_certs(ureq::tls::RootCerts::Specific(std::sync::Arc::new(certs)));
    }
    Ok(tls.build())
}

impl HttpRegistry {
    fn throttle(&self) {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(previous) = *last {
            let elapsed = previous.elapsed();
            if elapsed < REQUEST_GAP {
                thread::sleep(REQUEST_GAP - elapsed);
            }
        }
        *last = Some(Instant::now());
    }

    fn get(&self, registry: &str, name: &str, url: &str) -> Result<(u16, String), CoreError> {
        self.throttle();
        let fail = |message: String| CoreError::Registry {
            registry: registry.to_string(),
            name: name.to_string(),
            message,
        };
        let response = self
            .agent
            .get(url)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| fail(e.to_string()))?;
        let status = response.status().as_u16();
        let body = response
            .into_body()
            .read_to_string()
            .map_err(|e| fail(e.to_string()))?;
        Ok((status, body))
    }
}

impl RegistryClient for HttpRegistry {
    fn lookup(&self, dependency: &Dependency) -> Result<Lookup, CoreError> {
        let name = dependency.name.as_str();
        let (registry, url, parse): (&str, String, AnswerParser) = match dependency.ecosystem {
            Ecosystem::Crates => (
                "crates.io",
                format!("https://crates.io/api/v1/crates/{name}"),
                crates_lookup,
            ),
            Ecosystem::Npm => (
                "npm",
                format!("https://registry.npmjs.org/{}", name.replace('/', "%2F")),
                npm_lookup,
            ),
            Ecosystem::Pypi => (
                "PyPI",
                format!("https://pypi.org/pypi/{name}/json"),
                pypi_lookup,
            ),
        };
        let (status, body) = self.get(registry, name, &url)?;
        parse(status, &body).map_err(|message| CoreError::Registry {
            registry: registry.to_string(),
            name: name.to_string(),
            message,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::collections::HashMap;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 3, 12, 0, 0).unwrap()
    }

    fn dep(ecosystem: Ecosystem, name: &str) -> Dependency {
        Dependency {
            ecosystem,
            name: name.to_string(),
        }
    }

    /// Answers from a fixed table. A name missing from the table is an error, so tests notice unexpected calls.
    struct Table(HashMap<String, Result<Lookup, String>>);

    impl RegistryClient for Table {
        fn lookup(&self, dependency: &Dependency) -> Result<Lookup, CoreError> {
            match self.0.get(&dependency.name) {
                Some(Ok(lookup)) => Ok(lookup.clone()),
                Some(Err(message)) => Err(CoreError::Registry {
                    registry: "test".into(),
                    name: dependency.name.clone(),
                    message: message.clone(),
                }),
                None => panic!("unexpected lookup for {}", dependency.name),
            }
        }
    }

    fn found(days_ago: i64) -> Lookup {
        Lookup::Found {
            first_published: Some(now() - ChronoDuration::days(days_ago)),
        }
    }

    #[test]
    fn cargo_parser_keeps_registry_crates_and_skips_local_ones() {
        let text = r#"
            [package]
            name = "app"
            [dependencies]
            serde = { version = "1", features = ["derive"] }
            local-core = { path = "../core" }
            [dev-dependencies]
            tempfile = "3"
            [workspace.dependencies]
            anyhow = "1"
            shared = { workspace = true }
        "#;
        let names: Vec<String> = parse_cargo_toml(text)
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["anyhow", "serde", "tempfile"]);
    }

    #[test]
    fn cargo_parser_reports_bad_toml() {
        let err = parse_cargo_toml("[dependencies\nx = ").unwrap_err();
        assert!(matches!(err, CoreError::InvalidManifest { ref file, .. } if file == "Cargo.toml"));
    }

    #[test]
    fn package_json_parser_skips_local_and_git_sources() {
        let text = r#"{
            "dependencies": {"react": "^19.0.0", "local-lib": "file:../lib", "from-git": "git+https://x/y.git"},
            "devDependencies": {"vitest": "^2.0.0", "linked": "link:../other"}
        }"#;
        let names: Vec<String> = parse_package_json(text)
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["react", "vitest"]);
    }

    #[test]
    fn requirements_parser_drops_versions_comments_and_options() {
        let text = "# pinned\nrequests==2.31.0\nnumpy>=1.26 ; python_version > '3.8'\n-r other.txt\n\nPyYAML[full] # extras\n";
        let names: Vec<String> = parse_requirements(text)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["PyYAML", "numpy", "requests"]);
    }

    #[test]
    fn parse_manifest_picks_the_format_by_file_name() {
        let deps = parse_manifest("sub/requirements.txt", "flask\n").unwrap();
        assert_eq!(deps, [dep(Ecosystem::Pypi, "flask")]);
        let err = parse_manifest("go.mod", "module x").unwrap_err();
        assert!(matches!(err, CoreError::UnsupportedFile(_)));
    }

    #[test]
    fn name_validation_blocks_url_tricks() {
        assert!(is_valid_name(Ecosystem::Crates, "serde_json"));
        assert!(!is_valid_name(Ecosystem::Crates, "../admin"));
        assert!(!is_valid_name(Ecosystem::Crates, "a?b=c"));
        assert!(is_valid_name(Ecosystem::Npm, "@types/node"));
        assert!(!is_valid_name(Ecosystem::Pypi, "a/b"));
        assert!(!is_valid_name(Ecosystem::Npm, ""));
    }

    #[test]
    fn missing_recent_and_old_names_get_the_right_outcome() {
        let deps = [
            dep(Ecosystem::Npm, "gone"),
            dep(Ecosystem::Npm, "fresh"),
            dep(Ecosystem::Npm, "old"),
        ];
        let table = Table(HashMap::from([
            ("gone".to_string(), Ok(Lookup::Missing)),
            ("fresh".to_string(), Ok(found(5))),
            ("old".to_string(), Ok(found(400))),
        ]));
        let outcomes: Vec<Outcome> = check_dependencies(&deps, &table, now(), RECENT_DAYS)
            .into_iter()
            .map(|r| r.outcome)
            .collect();
        assert_eq!(outcomes[0], Outcome::Missing);
        assert!(matches!(outcomes[1], Outcome::Recent { .. }));
        assert_eq!(outcomes[2], Outcome::Ok);
    }

    #[test]
    fn a_failed_lookup_is_reported_not_hidden() {
        let deps = [dep(Ecosystem::Crates, "serde")];
        let table = Table(HashMap::from([(
            "serde".to_string(),
            Err("HTTP 503".to_string()),
        )]));
        let results = check_dependencies(&deps, &table, now(), RECENT_DAYS);
        assert!(matches!(results[0].outcome, Outcome::Error(ref m) if m.contains("503")));
    }

    #[test]
    fn an_invalid_name_is_never_sent_to_a_registry() {
        // The table has no entry for this name, so a lookup would panic the test.
        let deps = [dep(Ecosystem::Crates, "../../etc")];
        let table = Table(HashMap::new());
        let results = check_dependencies(&deps, &table, now(), RECENT_DAYS);
        assert_eq!(results[0].outcome, Outcome::Invalid);
    }

    #[test]
    fn crates_answer_gives_the_creation_date() {
        let body = r#"{"crate":{"name":"serde","created_at":"2014-12-05T20:20:39.487502Z"}}"#;
        match crates_lookup(200, body).unwrap() {
            Lookup::Found { first_published } => {
                assert_eq!(
                    first_published.unwrap().format("%Y-%m-%d").to_string(),
                    "2014-12-05"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(crates_lookup(404, "").unwrap(), Lookup::Missing);
        assert!(crates_lookup(500, "").is_err());
    }

    #[test]
    fn npm_answer_gives_the_created_date_and_tolerates_none() {
        let body = r#"{"name":"react","time":{"created":"2011-10-26T17:46:21.942Z"}}"#;
        assert!(matches!(
            npm_lookup(200, body).unwrap(),
            Lookup::Found {
                first_published: Some(_)
            }
        ));
        assert!(matches!(
            npm_lookup(200, r#"{"name":"x"}"#).unwrap(),
            Lookup::Found {
                first_published: None
            }
        ));
        assert_eq!(npm_lookup(404, "").unwrap(), Lookup::Missing);
    }

    #[test]
    fn pypi_answer_uses_the_earliest_upload() {
        let body = r#"{"releases":{
            "2.0.0":[{"upload_time_iso_8601":"2024-05-01T10:00:00.000000Z"}],
            "1.0.0":[{"upload_time_iso_8601":"2019-02-03T08:30:00.000000Z"},
                     {"upload_time_iso_8601":"2019-02-04T08:30:00.000000Z"}],
            "0.0.0":[]
        }}"#;
        match pypi_lookup(200, body).unwrap() {
            Lookup::Found { first_published } => {
                assert_eq!(
                    first_published.unwrap().format("%Y-%m-%d").to_string(),
                    "2019-02-03"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(pypi_lookup(404, "").unwrap(), Lookup::Missing);
    }
}
