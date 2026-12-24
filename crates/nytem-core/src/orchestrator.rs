//! Orchestrator: runs a plan of capability steps, several at a time.
//!
//! The main agent builds a plan and calls `run_plan`. Each step names a capability and gives
//! it an input, and every spawn is logged with its reason. Capabilities receive only their
//! input, so they cannot start other capabilities. Depth is one by construction.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::error::CoreError;
use crate::registry::Registry;
use crate::runner::run_with_timeout;

/// The most steps one plan may hold, as set in the technical design.
pub const MAX_STEPS: usize = 20;
/// The most steps that run at the same time.
pub const MAX_PARALLEL: usize = 4;
/// The time limit for one step.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// Limits for one plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_steps: usize,
    pub max_parallel: usize,
    pub step_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_steps: MAX_STEPS,
            max_parallel: MAX_PARALLEL,
            step_timeout: STEP_TIMEOUT,
        }
    }
}

/// One planned run of one capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub capability: String,
    pub input: String,
    /// Why the main agent started this step. It is logged with the spawn.
    pub reason: String,
}

/// What one step produced: its output, or the reason it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    pub capability: String,
    pub input: String,
    pub outcome: Result<String, String>,
}

/// Runs the steps and returns one report per step, in the same order as the plan.
/// A failed step does not stop the others.
pub async fn run_plan(
    registry: Arc<Registry>,
    steps: Vec<Step>,
    limits: Limits,
) -> Result<Vec<StepReport>, CoreError> {
    if steps.len() > limits.max_steps {
        return Err(CoreError::TooManySteps {
            steps: steps.len(),
            limit: limits.max_steps,
        });
    }
    let gate = Arc::new(Semaphore::new(limits.max_parallel.max(1)));
    let count = steps.len();
    let mut reports: Vec<Option<StepReport>> = (0..count).map(|_| None).collect();
    let mut set = JoinSet::new();

    for (index, step) in steps.into_iter().enumerate() {
        if registry.get(&step.capability).is_none() {
            reports[index] = Some(StepReport {
                outcome: Err(format!("no capability named '{}'", step.capability)),
                capability: step.capability,
                input: step.input,
            });
            continue;
        }
        tracing::info!(
            capability = %step.capability,
            reason = %step.reason,
            "spawn decision"
        );
        let registry = Arc::clone(&registry);
        let gate = Arc::clone(&gate);
        let timeout = limits.step_timeout;
        set.spawn(async move {
            let _permit = gate.acquire_owned().await;
            let outcome = match registry.get(&step.capability) {
                Some(capability) => run_with_timeout(capability, &step.input, timeout)
                    .await
                    .map_err(|e| e.to_string()),
                None => Err(format!("no capability named '{}'", step.capability)),
            };
            (
                index,
                StepReport {
                    capability: step.capability,
                    input: step.input,
                    outcome,
                },
            )
        });
    }

    while let Some(joined) = set.join_next().await {
        let (index, report) =
            joined.map_err(|e| CoreError::Orchestration(format!("a step stopped: {e}")))?;
        reports[index] = Some(report);
    }
    reports
        .into_iter()
        .map(|slot| {
            slot.ok_or_else(|| CoreError::Orchestration("a step produced no report".into()))
        })
        .collect()
}

/// Runs a plan from synchronous code, such as the command-line program.
pub fn run_plan_blocking(
    registry: Arc<Registry>,
    steps: Vec<Step>,
    limits: Limits,
) -> Result<Vec<StepReport>, CoreError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CoreError::Orchestration(e.to_string()))?;
    runtime.block_on(run_plan(registry, steps, limits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Behaviour, Fake};
    use std::time::Instant;

    fn registry_with(fakes: Vec<Fake>) -> Arc<Registry> {
        let mut registry = Registry::new();
        for fake in fakes {
            registry.register(Box::new(fake)).unwrap();
        }
        Arc::new(registry)
    }

    fn step(capability: &str, input: &str) -> Step {
        Step {
            capability: capability.to_string(),
            input: input.to_string(),
            reason: "test".to_string(),
        }
    }

    #[test]
    fn reports_come_back_in_plan_order() {
        let registry = registry_with(vec![Fake::new("echo", Behaviour::Echo)]);
        let steps = vec![
            step("echo", "one"),
            step("echo", "two"),
            step("echo", "three"),
        ];
        let reports = run_plan_blocking(registry, steps, Limits::default()).unwrap();
        let inputs: Vec<&str> = reports.iter().map(|r| r.input.as_str()).collect();
        assert_eq!(inputs, ["one", "two", "three"]);
        assert!(reports.iter().all(|r| r.outcome.is_ok()));
    }

    #[test]
    fn an_unknown_capability_fails_only_its_own_step() {
        let registry = registry_with(vec![Fake::new("echo", Behaviour::Echo)]);
        let steps = vec![step("missing", "x"), step("echo", "ok")];
        let reports = run_plan_blocking(registry, steps, Limits::default()).unwrap();
        assert!(matches!(&reports[0].outcome, Err(m) if m.contains("missing")));
        assert_eq!(reports[1].outcome, Ok("ok".to_string()));
    }

    #[test]
    fn a_failing_step_does_not_stop_the_others() {
        let registry = registry_with(vec![
            Fake::new("broken", Behaviour::Fail),
            Fake::new("echo", Behaviour::Echo),
        ]);
        let reports = run_plan_blocking(
            registry,
            vec![step("broken", ""), step("echo", "fine")],
            Limits::default(),
        )
        .unwrap();
        assert!(reports[0].outcome.is_err());
        assert_eq!(reports[1].outcome, Ok("fine".to_string()));
    }

    #[test]
    fn a_plan_over_the_step_limit_is_refused() {
        let registry = registry_with(vec![Fake::new("echo", Behaviour::Echo)]);
        let steps: Vec<Step> = (0..MAX_STEPS + 1).map(|_| step("echo", "x")).collect();
        let err = run_plan_blocking(registry, steps, Limits::default()).unwrap_err();
        assert!(matches!(err, CoreError::TooManySteps { .. }));
    }

    #[test]
    fn a_slow_step_is_stopped_at_the_step_limit() {
        let registry = registry_with(vec![Fake::new(
            "slow",
            Behaviour::Sleep(Duration::from_secs(5)),
        )]);
        let limits = Limits {
            step_timeout: Duration::from_millis(50),
            ..Limits::default()
        };
        let reports = run_plan_blocking(registry, vec![step("slow", "")], limits).unwrap();
        assert!(matches!(&reports[0].outcome, Err(m) if m.contains("did not finish")));
    }

    #[test]
    fn no_more_than_the_parallel_limit_run_at_once() {
        // Four 100 ms steps with a parallel limit of two need at least two rounds.
        let registry = registry_with(vec![Fake::new(
            "nap",
            Behaviour::Sleep(Duration::from_millis(100)),
        )]);
        let steps: Vec<Step> = (0..4).map(|_| step("nap", "")).collect();
        let limits = Limits {
            max_parallel: 2,
            ..Limits::default()
        };
        let started = Instant::now();
        run_plan_blocking(registry, steps, limits).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(190),
            "ran too fast: {:?}",
            started.elapsed()
        );
    }
}
