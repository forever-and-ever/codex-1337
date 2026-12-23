use crate::ToolName;
#[cfg(verus_keep_ghost)]
use crate::identity::namespace;
use codex_protocol::tool_policy::ToolPolicyCeiling;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, Debug, Eq, PartialEq))]
pub enum ToolSources {
    All,
    /// Only dynamic handlers registered at startup, not built-in namesakes.
    DynamicOnly,
}

/// Supply through `ExtensionDataInit` before starting a thread. The host captures
/// the policy once; later extension-state changes cannot relax it. Callers must
/// supply it again when resuming a thread.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(not(verus_keep_ghost), derive(Clone, Debug))]
pub struct ToolPolicy {
    /// `None` keeps ordinary tool selection; an empty list permits no tools.
    /// Names include their namespace; plain names use the default namespace.
    /// Generated tools such as Code Mode's `exec` and `wait` must also be listed.
    pub allowed_tools: Option<Vec<ToolName>>,
    pub sources: ToolSources,
    /// Omit core tools unless the thread and every ready environment use a managed sandbox.
    /// The metadata-only `environment_info` lookup is exempt and still subject to `allowed_tools`.
    pub require_managed_sandbox: bool,
    /// Omit shell tools when unified exec is disabled, instead of using one-shot exec.
    pub require_unified_exec: bool,
    /// Advertise additional-permission arguments when the feature is enabled.
    pub expose_additional_permissions: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
pub type Key = (Seq<char>, Seq<char>);
pub open spec fn key(t: &ToolName) -> Key {
    (namespace(t), t.name@)
}
pub open spec fn listed(xs: Seq<ToolName>, end: int, k: Key) -> bool {
    exists|i: int| 0 <= i < end && #[trigger] key(&xs[i]) == k
}
pub open spec fn permits(p: &ToolPolicy, k: Key) -> bool {
    p.allowed_tools is None || listed((p.allowed_tools->Some_0)@, (p.allowed_tools->Some_0)@.len() as int, k)
}
proof fn extend(xs: Seq<ToolName>, i: int)
    requires 0 <= i < xs.len(),
    ensures forall|k: Key| #[trigger] listed(xs, i + 1, k) == (listed(xs, i, k) || key(&xs[i]) == k),
{
    assert(listed(xs, i + 1, key(&xs[i])));
}
proof fn appended(xs: Seq<ToolName>, t: ToolName)
    ensures forall|k: Key| #[trigger] listed(xs.push(t), xs.len() as int + 1, k) == (listed(xs, xs.len() as int, k) || key(&t) == k),
{
    extend(xs.push(t), xs.len() as int);
    assert forall|k: Key| #[trigger] listed(xs.push(t), xs.len() as int, k) == listed(xs, xs.len() as int, k) by {
        let ys = xs.push(t);
        if listed(xs, xs.len() as int, k) {
            let i = choose|i:int| 0 <= i < xs.len() && #[trigger] key(&xs[i]) == k;
            assert(key(&ys[i]) == k);
        }
        if listed(ys, xs.len() as int, k) {
            let i = choose|i:int| 0 <= i < xs.len() && #[trigger] key(&ys[i]) == k;
            assert(key(&xs[i]) == k);
        }
    }
}
}

impl ToolPolicy {
    #[cfg_attr(verus_keep_ghost, verus_spec(isolated =>
        ensures
            #![verifier::proof_note("The isolated dispatch path is selected exactly for dynamic-only handlers")]
            isolated == (self.sources is DynamicOnly),
    ))]
    pub fn dynamic_tools_only(&self) -> bool {
        matches!(self.sources, ToolSources::DynamicOnly)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(empty =>
        ensures
            #![verifier::proof_note("An empty list admits no dispatch and is not an unrestricted policy")]
            empty == (self.allowed_tools is Some && (self.allowed_tools->Some_0)@.len() == 0),
            empty ==> forall|k: Key| !#[trigger] permits(self, k),
    ))]
    pub fn excludes_all(&self) -> bool {
        matches!(&self.allowed_tools, Some(tools) if tools.is_empty())
    }

    /// A literal public query requires both the facade and its native executor.
    /// A partial match cannot serve a web-only request.
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("Both sides of the web binding must be inherited and no other tool survives")]
            ok == (limit is NoTools || (permits(old(self), ("web"@, "run"@))
                && permits(old(self), ("functions"@, "public_search"@)))),
            !ok ==> *final(self) == *old(self),
            ok ==> forall|k: Key| #[trigger] permits(final(self), k) ==
                (limit is WebSearchOnly && (k == ("web"@, "run"@) || k == ("functions"@, "public_search"@))),
            ok ==> forall|k: Key| #[trigger] permits(final(self), k) ==> permits(old(self), k),
            ok ==> final(self).allowed_tools is Some &&
                (final(self).allowed_tools->Some_0)@.len() == if limit is NoTools { 0int } else { 2int },
            final(self).sources == old(self).sources,
            final(self).require_managed_sandbox == old(self).require_managed_sandbox,
            final(self).require_unified_exec == old(self).require_unified_exec,
            final(self).expose_additional_permissions == old(self).expose_additional_permissions,
    ))]
    #[must_use]
    pub fn restrict_startup(&mut self, limit: ToolPolicyCeiling) -> bool {
        let mut tools = Vec::new();
        if let ToolPolicyCeiling::WebSearchOnly = limit {
            let native = ToolName {
                namespace: Some("web".to_string()),
                name: "run".to_string(),
            };
            let public = ToolName {
                namespace: None,
                name: "public_search".to_string(),
            };
            #[cfg(verus_keep_ghost)]
            proof! {
                reveal_strlit("web");
                assert(key(&native) == ("web"@, "run"@));
                assert(key(&public) == ("functions"@, "public_search"@));
            }
            if !self.allows(&native) || !self.allows(&public) {
                return false;
            }
            #[cfg(verus_keep_ghost)]
            proof! { appended(tools@, native); }
            tools.push(native);
            #[cfg(verus_keep_ghost)]
            proof! { appended(tools@, public); }
            tools.push(public);
        }
        self.allowed_tools = Some(tools);
        true
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        ensures
            #![verifier::proof_note("Match the effective allowlist")]
            result == permits(self, key(tool)),
    ))]
    pub fn allows(&self, tool: &ToolName) -> bool {
        let Some(tools) = &self.allowed_tools else {
            return true;
        };
        let mut i = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                self.allowed_tools is Some, self.allowed_tools->Some_0 == *tools,
                i <= tools.len(),
                forall|k: int| 0 <= k < i ==> #[trigger] key(&tools@[k]) != key(tool),
            decreases tools.len() - i,
        ))]
        while i < tools.len() {
            if tools[i].same_identity(tool) {
                #[cfg(verus_keep_ghost)]
                proof! { assert(key(&tools@[i as int]) == key(tool)); }
                return true;
            }
            i += 1;
        }
        false
    }

    /// Admission and indexing must use the same structured key.
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("Index exactly the tools permitted under their own names")]
            (out is Some) == permits(self, key(&tool)),
            out is Some ==> key(&(out->Some_0)) == key(&tool)
                && (out->Some_0).namespace is Some
                && ((out->Some_0).namespace->Some_0)@ == namespace(&tool),
    ))]
    pub fn registration_key(&self, tool: ToolName) -> Option<ToolName> {
        if self.allows(&tool) {
            Some(tool.with_default_namespace())
        } else {
            None
        }
    }

    /// Combine restrictions without granting access denied by either policy.
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            (out.allowed_tools is None) == (self.allowed_tools is None && other.allowed_tools is None),
            #![verifier::proof_note("Admit exactly the keys allowed by both policies")]
            forall|k: Key| #[trigger] permits(&out, k) == (permits(self, k) && permits(other, k)),
            (out.sources is DynamicOnly) == ((self.sources is DynamicOnly) || (other.sources is DynamicOnly)),
            out.require_managed_sandbox == (self.require_managed_sandbox || other.require_managed_sandbox),
            out.require_unified_exec == (self.require_unified_exec || other.require_unified_exec),
            out.expose_additional_permissions == (self.expose_additional_permissions && other.expose_additional_permissions),
    ))]
    pub fn intersect(&self, other: &Self) -> Self {
        let allowed_tools = match (&self.allowed_tools, &other.allowed_tools) {
            (Some(tools), _) => Some(other.restrict(tools)),
            (None, Some(tools)) => Some(self.restrict(tools)),
            (None, None) => None,
        };
        Self {
            allowed_tools,
            sources: if self.dynamic_tools_only() || other.dynamic_tools_only() {
                ToolSources::DynamicOnly
            } else {
                ToolSources::All
            },
            require_managed_sandbox: self.require_managed_sandbox || other.require_managed_sandbox,
            require_unified_exec: self.require_unified_exec || other.require_unified_exec,
            expose_additional_permissions: self.expose_additional_permissions
                && other.expose_additional_permissions,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures forall|k: Key| #[trigger] listed(out@, out@.len() as int, k) ==
            (listed(tools@, tools@.len() as int, k) && permits(self, k)),
    ))]
    fn restrict(&self, tools: &[ToolName]) -> Vec<ToolName> {
        let mut out = if self.allowed_tools.is_none() {
            Vec::<ToolName>::with_capacity(tools.len())
        } else {
            Vec::new()
        };
        let mut j = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                j <= tools.len(), out@.len() <= j,
                forall|k: Key| #[trigger] listed(out@, out@.len() as int, k) ==
                    (listed(tools@, j as int, k) && permits(self, k)),
            decreases tools.len() - j,
        ))]
        while j < tools.len() {
            #[cfg(verus_keep_ghost)]
            proof! { extend(tools@, j as int); }
            let tool = &tools[j];
            if self.allows(tool) {
                let copy = ToolName {
                    name: tool.name.clone(),
                    namespace: tool.namespace.clone(),
                };
                #[cfg(verus_keep_ghost)]
                proof! { appended(out@, copy); }
                out.push(copy);
            }
            j += 1;
        }
        out
    }
}
