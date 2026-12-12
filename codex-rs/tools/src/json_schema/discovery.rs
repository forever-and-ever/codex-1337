//! The native Responses dialect omits constraints such as maximum and maxItems.
//! Retain the sanitized, compacted external schema for discovery only when
//! narrowing it to that dialect would change the contract.

use super::JsonSchema;
use serde_json::Value;
use std::sync::Arc;

impl JsonSchema {
    pub(super) fn retain_constraints(&mut self, source: Value) -> serde_json::Result<()> {
        if source != serde_json::to_value(&*self)? {
            self.code_mode_input = Some(Arc::new(source));
        }
        Ok(())
    }

    pub(crate) fn discovery_schema(&self) -> serde_json::Result<Value> {
        match &self.code_mode_input {
            Some(source) => Ok(source.as_ref().clone()),
            None => serde_json::to_value(self),
        }
    }
}
