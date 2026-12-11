//! Forward explicit programs while leaving entitlement and model policy to the server.

use codex_api::AccessPrograms;
use codex_features::Feature;
use codex_login::CodexAuth;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::turn_input::CyberAccessProgram;
use std::sync::Arc;

pub use crate::session::turn_context::ContinuationCyberAccessProgram;
pub use crate::session::turn_context::prepare_prediction;
pub(crate) use crate::session::turn_context::record_prediction_source;

/// Host requirement for every model request issued by this thread.
///
/// Install in thread extension data before startup and reapply on cold resume.
/// Core snapshots it before extension callbacks; it is not inherited or persisted.
/// Every request must resolve to one listed program; backend authorization remains authoritative.
#[derive(Clone, Debug)]
pub struct RequiredCyberAccessPrograms {
    pub allowed: Vec<CyberAccessProgram>,
}

pub(crate) struct RequiredCyberAccessProgramsSnapshot(pub Arc<RequiredCyberAccessPrograms>);

impl RequiredCyberAccessPrograms {
    /// Read Core's startup snapshot, independent of later edits to the public attachment.
    pub fn for_thread(data: &codex_extension_api::ExtensionData) -> Option<Arc<Self>> {
        data.get::<RequiredCyberAccessProgramsSnapshot>()
            .map(|snapshot| Arc::clone(&snapshot.0))
    }
}

/// Configured support for explicit Cyber programs on API-key requests.
#[derive(Clone, Copy, Debug)]
pub enum ApiKeyCyberAccessPrograms {
    UnsupportedProvider,
    Disabled,
    Enabled,
}

impl ApiKeyCyberAccessPrograms {
    /// Captures the same provider and feature policy used by ordinary model requests.
    pub fn from_config(config: &crate::config::Config) -> Self {
        if !config
            .model_provider
            .supports_cyber_access_programs(&config.model_provider_id)
        {
            Self::UnsupportedProvider
        } else if config.features.enabled(Feature::ApiKeyCyberAccessPrograms) {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }

    pub(crate) fn validate_provider(self, program: Option<CyberAccessProgram>) -> Result<()> {
        if program.is_some() && matches!(self, Self::UnsupportedProvider) {
            return Err(CodexErr::InvalidRequest(
                "The selected provider does not support explicit access programs.".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn for_provider(
    config: &crate::config::Config,
    program: Option<CyberAccessProgram>,
) -> Option<CyberAccessProgram> {
    program.filter(|_| {
        config
            .model_provider
            .supports_cyber_access_programs(&config.model_provider_id)
    })
}

/// Resolves an explicit program using the request's current authentication.
pub fn for_auth(
    auth: Option<&CodexAuth>,
    program: Option<CyberAccessProgram>,
    policy: ApiKeyCyberAccessPrograms,
) -> Result<Option<AccessPrograms>> {
    let Some(program) = program else {
        return Ok(None);
    };
    policy.validate_provider(Some(program))?;
    let auth = auth.ok_or_else(|| {
        CodexErr::InvalidRequest("An explicit access program requires authentication.".into())
    })?;
    if auth.is_chatgpt_auth() || matches!(auth, CodexAuth::Headers(_)) {
        return Ok(Some(program.into()));
    }
    if !auth.is_api_key_auth() {
        return Err(CodexErr::InvalidRequest(
            "Explicit access programs are not supported by this account's credentials.".into(),
        ));
    }
    if matches!(policy, ApiKeyCyberAccessPrograms::Disabled) {
        return Err(CodexErr::InvalidRequest(
            "Cyber access programs are disabled for this API-key session.".into(),
        ));
    }
    Ok(Some(program.into()))
}
