use std::time::Duration;

use crate::capability::Capability;
use crate::error::CoreError;

/// Runs one capability and stops it if it takes longer than `limit`.
pub async fn run_with_timeout(
    capability: &dyn Capability,
    input: &str,
    limit: Duration,
) -> Result<String, CoreError> {
    let id = capability.id().to_string();
    tracing::info!(capability = %id, "starting capability");
    match tokio::time::timeout(limit, capability.run(input)).await {
        Err(_) => {
            tracing::warn!(capability = %id, ?limit, "capability timed out");
            Err(CoreError::Timeout { id, limit })
        }
        Ok(Err(source)) => {
            tracing::warn!(capability = %id, "capability failed");
            Err(CoreError::Capability { id, source })
        }
        Ok(Ok(output)) => {
            tracing::info!(capability = %id, "capability finished");
            Ok(output)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::CapabilityError;
    use crate::test_support::{Behaviour, Fake};

    #[tokio::test]
    async fn returns_the_output_of_a_finished_capability() {
        let fake = Fake::new("echo", Behaviour::Echo);
        let output = run_with_timeout(&fake, "hello", Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(output, "hello");
    }

    #[tokio::test]
    async fn stops_a_capability_that_takes_too_long() {
        let fake = Fake::new("slow", Behaviour::Sleep(Duration::from_secs(5)));
        let err = run_with_timeout(&fake, "", Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Timeout { ref id, .. } if id == "slow"));
    }

    #[tokio::test]
    async fn reports_a_capability_failure_with_its_id() {
        let fake = Fake::new("broken", Behaviour::Fail);
        let err = run_with_timeout(&fake, "", Duration::from_secs(60))
            .await
            .unwrap_err();
        match err {
            CoreError::Capability { id, source } => {
                assert_eq!(id, "broken");
                assert_eq!(source, CapabilityError::Failed("broken on purpose".into()));
            }
            other => panic!("expected a capability error, got {other:?}"),
        }
    }
}
