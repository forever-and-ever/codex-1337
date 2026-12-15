//! The native Responses dialect omits constraints such as maximum and maxItems.
//! Discovery shares the native description budget, not its lossy fallback.
//! It must still explain a tagged union when the provider receives only `{}`.

use super::JsonSchema;
use super::compaction;
use serde_json::Value;
use std::sync::Arc;

impl JsonSchema {
    /// TELOS(compact-contracts): fork only when the next native pass would
    /// erase constraints. Small inputs still share a single projection.
    pub(super) fn project_external(
        contract: &mut Value,
        budget: usize,
    ) -> serde_json::Result<Self> {
        match compaction::fit_descriptions(contract, budget)? {
            Some(native) => Ok(native),
            None => compaction::compact_structure(&mut contract.clone(), budget),
        }
    }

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
