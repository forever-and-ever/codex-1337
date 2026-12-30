//! A digest identifies an enrolled bearer. The account header selects a
//! workspace, not a credential. Neither one can stand in for the other.
use super::law;
use super::law::Credential;
use super::law::Envelope;
use crate::CHATGPT_ACCOUNT_ID_HEADER;
use crate::NetworkPolicyDenied;
use http::HeaderMap;
use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    credentials: Vec<Enrollment>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub chatgpt: bool,
    pub openrouter: bool,
    pub claude: bool,
}

impl Scope {
    pub fn intersect(&self, ceiling: &Self) -> Self {
        Self {
            chatgpt: self.chatgpt && ceiling.chatgpt,
            claude: self.claude && ceiling.claude,
            openrouter: self.openrouter && ceiling.openrouter,
        }
    }

    pub(super) const HOST: Self = Self {
        chatgpt: true,
        openrouter: true,
        claude: false,
    };

    /// A publisher may narrow the Host ceiling. Never add a login implicitly.
    pub fn valid_for_host(&self) -> bool {
        let Self {
            chatgpt,
            openrouter,
            claude,
        } = *self;
        (chatgpt || openrouter || claude)
            && (!chatgpt || Self::HOST.chatgpt)
            && (!openrouter || Self::HOST.openrouter)
            && (!claude || Self::HOST.claude)
    }

    pub(super) fn envelope(&self) -> Envelope {
        law::connected(self.chatgpt, self.openrouter, self.claude)
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Enrollment {
    Chatgpt {
        sha256: String,
        account_id: String,
        expires_at: i64,
    },
    OpenRouter {
        sha256: String,
    },
    Claude {
        sha256: String,
        expires_at: Option<i64>,
    },
}

impl Enrollment {
    fn key(&self) -> &str {
        match self {
            Self::Chatgpt { sha256, .. }
            | Self::OpenRouter { sha256 }
            | Self::Claude { sha256, .. } => sha256,
        }
    }

    pub(super) fn current(&self) -> bool {
        let expiry = match self {
            Self::Chatgpt { expires_at, .. }
            | Self::Claude {
                expires_at: Some(expires_at),
                ..
            } => *expires_at,
            Self::OpenRouter { .. }
            | Self::Claude {
                expires_at: None, ..
            } => return true,
        };
        expiry > 0
            && std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .is_ok_and(|now| now.as_secs() < expiry.unsigned_abs())
    }

    fn service(&self) -> law::Channel {
        match self {
            Self::Chatgpt { .. } => law::Channel::ChatgptResponses,
            Self::OpenRouter { .. } => law::Channel::RouterResponses,
            Self::Claude { .. } => law::Channel::ClaudeMessages,
        }
    }
}

#[derive(Clone)]
pub(super) enum Installation {
    Offline,
    Connected(BTreeMap<String, Enrollment>),
}

fn digest(token: &[u8]) -> String {
    format!("{:x}", Sha256::digest(token))
}

impl Installation {
    pub(super) fn read(
        directory: &std::path::Path,
        ceiling: Envelope,
    ) -> Result<Self, NetworkPolicyDenied> {
        let invalid = NetworkPolicyDenied::Unavailable;
        let mut file =
            std::fs::File::open(directory.join("enrollment.json")).map_err(|_| invalid)?;
        let age = file
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map_err(|_| invalid)?
            .elapsed()
            .map_err(|_| invalid)?;
        // The publisher runs every minute. A stopped publisher cannot renew authority.
        if age > std::time::Duration::from_secs(300) {
            return Err(invalid);
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|_| invalid)?;
        let policy = Self::parse(&bytes)?;
        if let Self::Connected(index) = &policy
            && index.values().all(|entry| ceiling.admits(entry.service()))
        {
            return Ok(policy);
        }
        Err(invalid)
    }

    pub(super) fn contains(&self, grant: Option<&Enrollment>) -> bool {
        matches!((self, grant), (Self::Connected(index), Some(entry)) if index.get(entry.key()) == Some(entry))
    }

    pub(super) fn parse(bytes: &[u8]) -> Result<Self, NetworkPolicyDenied> {
        let invalid = NetworkPolicyDenied::Unavailable;
        let Profile { credentials } = serde_json::from_slice(bytes).map_err(|_| invalid)?;
        if credentials.is_empty() {
            return Err(invalid);
        }
        let mut index = BTreeMap::new();
        for entry in credentials {
            let key = match &entry {
                Enrollment::Chatgpt {
                    sha256, account_id, ..
                } => {
                    if account_id.is_empty() || !account_id.bytes().all(|b| b.is_ascii_graphic()) {
                        return Err(invalid);
                    }
                    sha256
                }
                Enrollment::OpenRouter { sha256 } | Enrollment::Claude { sha256, .. } => sha256,
            };
            if key.len() != 64
                || !key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                || index.insert(key.clone(), entry).is_some()
            {
                return Err(invalid);
            }
        }
        Ok(Self::Connected(index))
    }

    pub(super) fn envelope(&self) -> Envelope {
        match self {
            Self::Offline => law::offline(),
            Self::Connected(index) => law::connected(
                index
                    .values()
                    .any(|item| matches!(item, Enrollment::Chatgpt { .. }) && item.current()),
                index
                    .values()
                    .any(|item| matches!(item, Enrollment::OpenRouter { .. })),
                index
                    .values()
                    .any(|item| matches!(item, Enrollment::Claude { .. }) && item.current()),
            ),
        }
    }

    pub(super) fn identify(
        &self,
        headers: &HeaderMap,
    ) -> Result<(Credential, Option<Enrollment>), NetworkPolicyDenied> {
        let denied = NetworkPolicyDenied::Destination;
        if [
            "proxy-authorization",
            "x-api-key",
            "api-key",
            "x-openai-agent-assertion",
            "openai-organization",
            "openai-project",
        ]
        .iter()
        .any(|key| headers.contains_key(*key))
        {
            return Err(denied);
        }
        let bearer = single(headers, "authorization")?
            .and_then(|value| value.strip_prefix(b"Bearer "))
            .filter(|value| !value.is_empty() && value.iter().all(u8::is_ascii_graphic))
            .ok_or(denied)?;
        let workspace = single(headers, CHATGPT_ACCOUNT_ID_HEADER)?;
        match self {
            Self::Offline if bearer == b"synthetic-key" && workspace.is_none() => {
                Ok((Credential::Fixture, None))
            }
            Self::Offline => Err(denied),
            Self::Connected(index) => {
                let entry = index.get(&digest(bearer)).ok_or(denied)?;
                let credential = match entry {
                    Enrollment::Chatgpt { account_id, .. }
                        if workspace == Some(account_id.as_bytes()) =>
                    {
                        Credential::Chatgpt
                    }
                    Enrollment::OpenRouter { .. } if workspace.is_none() => Credential::OpenRouter,
                    Enrollment::Claude { .. } if workspace.is_none() => Credential::Claude,
                    _ => return Err(denied),
                };
                Ok((credential, Some(entry.clone())))
            }
        }
    }
}

pub(super) fn single<'a>(
    headers: &'a HeaderMap,
    name: &str,
) -> Result<Option<&'a [u8]>, NetworkPolicyDenied> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(NetworkPolicyDenied::Destination);
    }
    Ok(first.map(http::HeaderValue::as_bytes))
}
