#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Access mode for a filesystem entry.
///
/// When two equally specific entries target the same path, we compare these by
/// conflict precedence rather than by capability breadth: `deny` beats
/// `write`, and `write` beats `read`.
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        Debug,
        Hash,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        serde::Serialize,
        serde::Deserialize,
        strum_macros::Display,
        schemars::JsonSchema,
        ts_rs::TS
    ),
    serde(rename_all = "lowercase"),
    strum(serialize_all = "lowercase")
)]
pub enum FileSystemAccessMode {
    Read,
    Write,
    /// `none` is a legacy input alias retained temporarily for compatibility.
    #[cfg_attr(not(verus_keep_ghost), serde(alias = "none"))]
    Deny,
}

impl FileSystemAccessMode {
    #[cfg_attr(verus_keep_ghost, verus_spec(out => ensures out == !(self is Deny)))]
    pub fn can_read(self) -> bool {
        !matches!(self, Self::Deny)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(out => ensures out == (self is Write)))]
    pub fn can_write(self) -> bool {
        matches!(self, Self::Write)
    }

    /// Return just the exception needed to keep inherited access within this
    /// ceiling. A read-only subtree can constrain a writable parent; it cannot
    /// grant a read where the parent gives no access.
    #[cfg_attr(verus_keep_ghost, verus_spec(out =>
        ensures
            #![verifier::proof_note("The effective mode after a carve-out has exactly the rights common to both inputs")]
            ({
                let result = match out { Some(mode) => mode, None => inherited };
                &&& (result is Write) == (self is Write && inherited is Write)
                &&& !(result is Deny) == (!(self is Deny) && !(inherited is Deny))
                &&& (out is Some) == (result != inherited)
            }),
            out is Some ==> out == Some(self),
    ))]
    pub fn restriction_on(self, inherited: Self) -> Option<Self> {
        if (inherited.can_write() && !self.can_write())
            || (inherited.can_read() && !self.can_read())
        {
            Some(self)
        } else {
            None
        }
    }

    /// Only positive grants contained in the request can be admitted as-is.
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures
            #![verifier::proof_note("A write requires a requested write, a read requires at least a requested read")]
            ok == ((grant is Write && self is Write) || (grant is Read && !(self is Deny))),
    ))]
    pub fn admits_grant(self, grant: Self) -> bool {
        grant.can_read() && self.restriction_on(grant).is_none()
    }
}
