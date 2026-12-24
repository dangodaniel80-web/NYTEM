use std::time::Duration;

use thiserror::Error;

use crate::capability::CapabilityError;

/// Every error the core library can return.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("capability id '{0}' is not valid: use lowercase letters, digits and single dashes")]
    InvalidId(String),

    #[error("a capability with id '{0}' is already registered")]
    DuplicateId(String),

    #[error("capability '{id}' did not finish within {limit:?}")]
    Timeout { id: String, limit: Duration },

    #[error("capability '{id}' failed: {source}")]
    Capability {
        id: String,
        #[source]
        source: CapabilityError,
    },

    #[error("problem backlog is invalid: {0}")]
    InvalidBacklog(String),

    #[error("problem backlog is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("could not access {path}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("snapshot id '{0}' is not valid: use lowercase letters, digits and single dashes")]
    InvalidSnapshotId(String),

    #[error("a snapshot with id '{0}' already exists")]
    SnapshotExists(String),

    #[error("no snapshot with id '{0}'")]
    SnapshotNotFound(String),

    #[error(
        "cannot check '{0}': only Cargo.toml, package.json and requirements.txt are supported"
    )]
    UnsupportedFile(String),

    #[error("could not read {file} as a dependency file: {message}")]
    InvalidManifest { file: String, message: String },

    #[error("could not read the certificate file {path}: {message}")]
    CertificateFile { path: String, message: String },

    #[error("could not reach the {registry} registry for '{name}': {message}")]
    Registry {
        registry: String,
        name: String,
        message: String,
    },

    #[error("checks file is invalid: {0}")]
    InvalidChecks(String),

    #[error("rules file is invalid: {0}")]
    InvalidRules(String),

    #[error("a plan has {steps} steps, over the limit of {limit}")]
    TooManySteps { steps: usize, limit: usize },

    #[error("orchestration failed: {0}")]
    Orchestration(String),

    #[error("model '{provider}' failed: {message}")]
    Model { provider: String, message: String },

    #[error("setting error: {0}")]
    Setting(String),

    #[error("snapshot is damaged or unsafe at '{0}'; nothing was restored")]
    SnapshotCorrupt(String),

    #[error("the working tree is {bytes} bytes, over the snapshot limit of {limit} bytes")]
    SnapshotTooLarge { bytes: u64, limit: u64 },

    #[error("this project already has {0} snapshots. Delete old ones from .nytem/snapshots (or .triple-m/snapshots) before taking another")]
    SnapshotLimit(usize),
}
