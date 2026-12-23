//! Core library for triple-m: the capability trait, the registry, the problem
//! backlog and a runner that enforces a time limit.

pub mod actions;
mod added_tests;
pub mod agent;
pub mod backlog;
mod basic;
pub mod capabilities;
pub mod capability;
pub mod checks;
pub mod deps;
pub mod error;
pub mod explain;
pub mod mcp;
pub mod model;
pub mod orchestrator;
pub mod proof;
pub mod registry;
pub mod review;
pub mod rules;
pub mod rules_review;
pub mod runner;
pub mod sandbox;
pub mod secrets;
pub mod services;
pub mod snapshot;

#[cfg(test)]
pub(crate) mod test_support;

pub use backlog::{Backlog, Evidence, ExistingSolution, Problem, Scope, Status};
pub use capability::{Capability, CapabilityError};
pub use checks::{CheckResult, CheckSpec, CheckStatus};
pub use deps::{check_dependencies, Ecosystem, Outcome};
pub use error::CoreError;
pub use explain::ChangeExplain;
pub use model::{client_from_settings, ModelClient};
pub use orchestrator::{run_plan, run_plan_blocking, Limits, Step, StepReport};
pub use registry::Registry;
pub use review::DiffReview;
pub use rules::{Rule, Violation};
pub use rules_review::RulesReview;
pub use runner::{run_with_timeout, DEFAULT_TIMEOUT};
pub use snapshot::{Manifest, RestorePlan};

/// The problem backlog, compiled into the binary so the CLI works from any folder.
pub const EMBEDDED_BACKLOG: &str = include_str!("../../../problems.json");

/// The registry of built-in capabilities. Each one is read-only.
pub fn builtin_registry() -> Registry {
    let mut registry = Registry::new();
    registry
        .register(Box::new(capabilities::RulesCheck))
        .expect("built-in ids are valid and unique");
    registry
        .register(Box::new(capabilities::DependencyCheck))
        .expect("built-in ids are valid and unique");
    registry
}
