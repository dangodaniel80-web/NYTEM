use async_trait::async_trait;
use thiserror::Error;

/// Reported by a capability that cannot finish its work.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CapabilityError {
    #[error("{0}")]
    Failed(String),
}

/// One developer problem the agent can solve.
///
/// A capability takes text in and gives text out. The runner only needs the id and
/// the run method, so it does not depend on what a capability does.
#[async_trait]
pub trait Capability: Send + Sync {
    /// Stable identifier such as `hallucinated-packages`: lowercase letters, digits
    /// and single dashes.
    fn id(&self) -> &str;

    /// One sentence that says what the capability does.
    fn description(&self) -> &str;

    /// Does the work for one input.
    async fn run(&self, input: &str) -> Result<String, CapabilityError>;
}
