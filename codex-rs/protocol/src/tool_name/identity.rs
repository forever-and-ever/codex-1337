#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Namespace used for top-level function and custom tools.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    expect(
        clippy::redundant_static_lifetimes,
        reason = "Verus requires an explicit lifetime for a verified constant"
    )
)]
pub const DEFAULT_FUNCTION_NAMESPACE: &'static str = "functions";

/// Identifies a callable tool, preserving the namespace split when the model
/// provides one.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        Clone,
        Debug,
        serde::Deserialize,
        Eq,
        Hash,
        PartialEq,
        serde::Serialize,
        schemars::JsonSchema,
        ts_rs::TS
    )
)]
pub struct ToolName {
    pub name: String,
    pub namespace: Option<String>,
}

#[cfg(verus_keep_ghost)]
verus! {
// Only the namespace defaults. A dot in the name is never a separator.
pub open spec fn namespace(x: &ToolName) -> Seq<char> {
    match x.namespace {
        Some(s) if s@.len() > 0 => s@,
        _ => "functions"@,
    }
}
}

impl ToolName {
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("A registry key has exactly the canonical namespace and original local name")]
            out.name == self.name,
            out.namespace is Some && (out.namespace->Some_0)@ == namespace(&self),
            namespace(&out) == namespace(&self),
    ))]
    pub fn with_default_namespace(mut self) -> Self {
        match &self.namespace {
            Some(value) if !value.as_str().is_empty() => {}
            _ => self.namespace = Some(DEFAULT_FUNCTION_NAMESPACE.to_string()),
        }
        self
    }

    /// Borrow the dispatch namespace without flattening a dotted local name.
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Hooks and registry keys see the same namespace")]
            out@ == namespace(self),
    ))]
    pub fn canonical_namespace(&self) -> &str {
        match &self.namespace {
            Some(value) if !value.as_str().is_empty() => value.as_str(),
            _ => DEFAULT_FUNCTION_NAMESPACE,
        }
    }

    /// Compare wire identities, including omitted and empty default namespaces.
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Compare local names and canonical namespaces separately")]
            out == (self.name@ == other.name@ && namespace(self) == namespace(other))
    ))]
    pub fn same_identity(&self, other: &Self) -> bool {
        self.name == other.name && self.canonical_namespace() == other.canonical_namespace()
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        ensures
            #![verifier::proof_note("Recognize exactly the canonical default namespace")]
            result == (namespace(self) == "functions"@)
    ))]
    pub fn is_default_namespace(&self) -> bool {
        self.canonical_namespace() == DEFAULT_FUNCTION_NAMESPACE
    }
}
