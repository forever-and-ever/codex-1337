//! Authorization after binding names and links to a configuration snapshot.
//! App enablement is a veto, not another tool preference.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// App and risk settings inherit independently; an absent global permits.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("An explicit setting wins even when it is false")]
        out == match local { Some(value) => value, None => global != Some(false) },
))]
pub(super) fn setting(local: Option<bool>, global: Option<bool>) -> bool {
    match local {
        Some(value) => value,
        None => global.unwrap_or(true),
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct Risk {
    pub(super) hint: Option<bool>,
    pub(super) enabled: bool,
}

impl Risk {
    #[cfg_attr(verus_keep_ghost, verus_spec(ok =>
        ensures ok == (self.enabled || self.hint == Some(false)),
    ))]
    fn permitted(self) -> bool {
        self.enabled || !self.hint.unwrap_or(true)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures
        ok ==> app_enabled,
        #![verifier::proof_note("Exact enablement including positive overrides")]
        ok == (app_enabled && (
            tool == Some(true)
            || (tool is None && default == Some(true))
            || (tool is None && default is None
                && (destructive.enabled || destructive.hint == Some(false))
                && (open_world.enabled || open_world.hint == Some(false))))),
))]
pub(super) fn enabled(
    app_enabled: bool,
    tool: Option<bool>,
    default: Option<bool>,
    destructive: Risk,
    open_world: Risk,
) -> bool {
    if !app_enabled {
        return false;
    }
    match (tool, default) {
        (Some(value), _) | (None, Some(value)) => value,
        (None, None) => destructive.permitted() && open_world.permitted(),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures
        #![verifier::proof_note("Managed policy takes precedence")]
        managed is Some ==> Some(out) == managed,
        managed is None && tool is Some ==> Some(out) == tool,
        managed is None && tool is None && link is Some ==> Some(out) == link,
        managed is None && tool is None && link is None && app is Some ==> Some(out) == app,
        managed is None && tool is None && link is None && app is None ==>
            out == if connector && global is Some { global->Some_0 } else { auto },
))]
pub(super) fn approval<T: Copy>(
    managed: Option<T>,
    tool: Option<T>,
    link: Option<T>,
    app: Option<T>,
    connector: bool,
    global: Option<T>,
    auto: T,
) -> T {
    if let Some(value) = managed {
        return value;
    }
    if let Some(value) = tool {
        return value;
    }
    if let Some(value) = link {
        return value;
    }
    if let Some(value) = app {
        return value;
    }
    if connector {
        global.unwrap_or(auto)
    } else {
        auto
    }
}
