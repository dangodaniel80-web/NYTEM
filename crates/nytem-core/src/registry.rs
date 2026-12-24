use std::collections::BTreeMap;

use crate::capability::Capability;
use crate::error::CoreError;

/// Holds the capabilities by id. Ids are kept sorted, so listings are stable.
#[derive(Default)]
pub struct Registry {
    items: BTreeMap<String, Box<dyn Capability>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a capability. Fails if its id is not valid or already taken.
    pub fn register(&mut self, capability: Box<dyn Capability>) -> Result<(), CoreError> {
        let id = capability.id().to_string();
        if !is_valid_id(&id) {
            return Err(CoreError::InvalidId(id));
        }
        if self.items.contains_key(&id) {
            return Err(CoreError::DuplicateId(id));
        }
        self.items.insert(id, capability);
        Ok(())
    }

    /// Looks up a capability by id.
    pub fn get(&self, id: &str) -> Option<&dyn Capability> {
        self.items.get(id).map(|capability| capability.as_ref())
    }

    /// Every registered id, in sorted order.
    pub fn ids(&self) -> impl Iterator<Item = &str> + '_ {
        self.items.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// True when `id` is 1 to 64 characters of lowercase letters, digits and single dashes,
/// with no dash at either end.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && !id.ends_with('-')
        && !id.contains("--")
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Behaviour, Fake};

    fn fake(id: &'static str) -> Box<dyn Capability> {
        Box::new(Fake::new(id, Behaviour::Echo))
    }

    #[test]
    fn lists_ids_in_sorted_order() {
        let mut registry = Registry::new();
        registry.register(fake("zeta-tool")).unwrap();
        registry.register(fake("alpha-tool")).unwrap();
        let ids: Vec<&str> = registry.ids().collect();
        assert_eq!(ids, ["alpha-tool", "zeta-tool"]);
        assert_eq!(registry.len(), 2);
    }

    #[test]
    fn rejects_a_duplicate_id() {
        let mut registry = Registry::new();
        registry.register(fake("same")).unwrap();
        let err = registry.register(fake("same")).unwrap_err();
        assert!(matches!(err, CoreError::DuplicateId(ref id) if id == "same"));
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn rejects_an_invalid_id() {
        let mut registry = Registry::new();
        for bad in ["Bad Id", "", "-lead", "trail-", "double--dash", "UPPER"] {
            let err = registry.register(fake_owned(bad)).unwrap_err();
            assert!(matches!(err, CoreError::InvalidId(_)), "accepted {bad:?}");
        }
        assert!(registry.is_empty());
    }

    #[test]
    fn get_finds_only_registered_ids() {
        let mut registry = Registry::new();
        registry.register(fake("present")).unwrap();
        assert!(registry.get("present").is_some());
        assert!(registry.get("absent").is_none());
    }

    #[test]
    fn an_empty_registry_reports_empty() {
        let registry = Registry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.ids().count(), 0);
    }

    #[test]
    fn id_rules_match_the_documented_format() {
        assert!(is_valid_id("hallucinated-packages"));
        assert!(is_valid_id("a1"));
        assert!(!is_valid_id(&"a".repeat(65)));
    }

    /// Builds a capability whose id is not `'static`, for the invalid-id cases.
    fn fake_owned(id: &str) -> Box<dyn Capability> {
        struct Owned(String);
        #[async_trait::async_trait]
        impl Capability for Owned {
            fn id(&self) -> &str {
                &self.0
            }
            fn description(&self) -> &str {
                "test"
            }
            async fn run(&self, input: &str) -> Result<String, crate::CapabilityError> {
                Ok(input.to_string())
            }
        }
        Box::new(Owned(id.to_string()))
    }
}
