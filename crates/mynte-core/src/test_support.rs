//! Test-only capabilities. They are compiled only for `cargo test` and never ship.

use std::time::Duration;

use async_trait::async_trait;

use crate::capability::{Capability, CapabilityError};

pub(crate) enum Behaviour {
    Echo,
    Sleep(Duration),
    Fail,
}

pub(crate) struct Fake {
    id: &'static str,
    behaviour: Behaviour,
}

impl Fake {
    pub(crate) fn new(id: &'static str, behaviour: Behaviour) -> Self {
        Self { id, behaviour }
    }
}

#[async_trait]
impl Capability for Fake {
    fn id(&self) -> &str {
        self.id
    }

    fn description(&self) -> &str {
        "A test-only capability."
    }

    async fn run(&self, input: &str) -> Result<String, CapabilityError> {
        match &self.behaviour {
            Behaviour::Echo => Ok(input.to_string()),
            Behaviour::Sleep(duration) => {
                tokio::time::sleep(*duration).await;
                Ok(String::new())
            }
            Behaviour::Fail => Err(CapabilityError::Failed("broken on purpose".into())),
        }
    }
}
