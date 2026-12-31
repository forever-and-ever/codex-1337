//! The dedicated land server installs one policy before constructing any
//! clients. Early checks save work; only the final request can authorize I/O.
mod enrollment;
mod law;
#[cfg(test)]
mod tests;

use crate::NetworkPermit;
use crate::NetworkPolicyDenied;
use crate::NetworkPolicyDenied::Destination;
use crate::OutboundProxyRoute;
use crate::client::TransportClient;
use enrollment::Installation;
pub use enrollment::Scope;
use http::HeaderMap;
use http::Method;
use http::Request;
pub use law::Channel;
use law::Credential;
use law::Envelope;
use std::sync::OnceLock;
use url::Url;

static INSTALLATION: OnceLock<Authority> = OnceLock::new();

enum Authority {
    Fixed(Installation),
    HostBatch(std::path::PathBuf),
    Published {
        directory: std::path::PathBuf,
        ceiling: Envelope,
    },
}

impl Authority {
    fn read(&self) -> Result<std::borrow::Cow<'_, Installation>, NetworkPolicyDenied> {
        match self {
            Self::Fixed(policy) => Ok(std::borrow::Cow::Borrowed(policy)),
            Self::HostBatch(directory) => {
                let mut policy = Installation::read(directory, Scope::HOST.envelope())?;
                if let Installation::Connected(index) = &mut policy {
                    index
                        .retain(|_, grant| matches!(grant, enrollment::Enrollment::Chatgpt { .. }));
                }
                if !policy.envelope().admits(Channel::ChatgptResponses) {
                    return Err(NetworkPolicyDenied::Unavailable);
                }
                Ok(std::borrow::Cow::Owned(policy))
            }
            Self::Published { directory, ceiling } => {
                let policy = Installation::read(directory, *ceiling)?;
                Ok(std::borrow::Cow::Owned(policy))
            }
        }
    }

    fn install(self) -> Result<(), NetworkPolicyDenied> {
        self.read()?;
        INSTALLATION
            .set(self)
            .map_err(|_| NetworkPolicyDenied::Unavailable)
    }
}

/// Only the disconnected launcher selects this role, never a credential file.
pub fn install_offline() -> Result<(), NetworkPolicyDenied> {
    Authority::Fixed(Installation::Offline).install()
}

/// The terminal speaks to its enrolled backends, never to a provider or recorder.
pub fn install_controller() -> Result<(), NetworkPolicyDenied> {
    Authority::Fixed(Installation::Connected(std::collections::BTreeMap::new())).install()
}

/// Fixed enrollment for a process-lifetime rehearsal.
pub fn install_connected(bytes: &[u8]) -> Result<(), NetworkPolicyDenied> {
    Authority::Fixed(Installation::parse(bytes)?).install()
}

/// The service supplies a fixed ceiling independently of the rotating grant directory.
pub fn install_worker(
    directory: std::path::PathBuf,
    ceiling: &[u8],
) -> Result<(), NetworkPolicyDenied> {
    let scope: Scope =
        serde_json::from_slice(ceiling).map_err(|_| NetworkPolicyDenied::Unavailable)?;
    Authority::Published {
        directory,
        ceiling: scope.envelope(),
    }
    .install()
}

/// The operator's live enrollment can narrow, never expand, the Host ceiling.
pub fn install_host(directory: std::path::PathBuf) -> Result<(), NetworkPolicyDenied> {
    Authority::Published {
        directory,
        ceiling: Scope::HOST.envelope(),
    }
    .install()
}

/// Check the entire Host publication on every read, then retain only the direct subscription.
pub fn install_host_batch(directory: std::path::PathBuf) -> Result<(), NetworkPolicyDenied> {
    Authority::HostBatch(directory).install()
}

/// A controlled process never falls back to writable desktop credentials.
pub fn grant_directory() -> Option<&'static std::path::Path> {
    match INSTALLATION.get()? {
        Authority::Published { directory, .. } | Authority::HostBatch(directory) => Some(directory),
        Authority::Fixed(_) => None,
    }
}

/// True for every installation with a fixed or rotating disclosure policy.
pub fn controlled() -> bool {
    INSTALLATION.get().is_some()
}

pub fn allows(channel: Channel) -> bool {
    INSTALLATION.get().is_none_or(|authority| {
        authority
            .read()
            .is_ok_and(|policy| policy.envelope().admits(channel))
    })
}

/// Selection is by installation policy, never a transient search failure.
pub fn direct_reader() -> bool {
    let Some(authority @ Authority::Published { ceiling, .. }) = INSTALLATION.get() else {
        return false;
    };
    authority
        .read()
        .is_ok_and(|live| ceiling.reader(live.envelope()))
}

fn route(url: &Url) -> Result<Channel, NetworkPolicyDenied> {
    if url.as_str() == "ws://127.0.0.1:16328/v1/responses" {
        return Ok(Channel::RecorderStream);
    }
    if url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Destination);
    }
    match (url.scheme(), url.host_str(), url.path(), url.query()) {
        ("wss", Some("chatgpt.com"), "/backend-api/codex/responses", None) => {
            Ok(Channel::ChatgptStream)
        }
        ("https", Some("chatgpt.com"), "/backend-api/codex/responses", None) => {
            Ok(Channel::ChatgptResponses)
        }
        (
            "https",
            Some("chatgpt.com"),
            "/backend-api/codex/models"
            | "/backend-api/wham/accounts/check"
            | "/backend-api/wham/config/bundle"
            | "/backend-api/wham/usage",
            _,
        ) => Ok(Channel::ChatgptBootstrap),
        ("https", Some("chatgpt.com"), "/backend-api/codex/alpha/search", None) => {
            Ok(Channel::ChatgptSearch)
        }
        ("https", Some("api.anthropic.com"), "/v1/messages", None) => Ok(Channel::ClaudeMessages),
        ("https", Some("api.anthropic.com"), "/v1/models", _)
        | ("https", Some("api.anthropic.com"), "/api/oauth/usage", None) => {
            Ok(Channel::ClaudeBootstrap)
        }
        ("https", Some("openrouter.ai"), "/api/v1/responses", None) => Ok(Channel::RouterResponses),
        ("https", Some("openrouter.ai"), path, None) if catalog(path) => Ok(Channel::RouterCatalog),
        _ => Err(Destination),
    }
}

fn catalog(path: &str) -> bool {
    let Some(tail) = path.strip_prefix("/api/v1/") else {
        return false;
    };
    match tail.split('/').collect::<Vec<_>>().as_slice() {
        ["key" | "credits" | "models"] => true,
        ["model", author, name] | ["models", author, name, "endpoints"] => {
            !author.is_empty() && !name.is_empty()
        }
        _ => false,
    }
}

pub(crate) fn preflight(url: &Url) -> Result<(), NetworkPolicyDenied> {
    if controlled() && !allows(route(url)?) {
        return Err(Destination);
    }
    Ok(())
}

/// Derived from the final target, headers and live account, never the model label.
struct Binding {
    limit: Envelope,
    channel: Channel,
    credential: Credential,
    enrollment: Option<enrollment::Enrollment>,
}

impl Binding {
    fn new(
        policy: &Installation,
        url: &Url,
        headers: &HeaderMap,
    ) -> Result<Self, NetworkPolicyDenied> {
        let authority = &url[url::Position::BeforeHost..url::Position::AfterPort];
        match enrollment::single(headers, "host")? {
            Some(host) if host == authority.as_bytes() => {}
            None if url.scheme() == "https" => {}
            _ => return Err(Destination),
        }
        let (credential, enrollment) = policy.identify(headers)?;
        Ok(Self {
            limit: policy.envelope(),
            channel: route(url)?,
            credential,
            enrollment,
        })
    }

    fn prepare<T>(&self, payload: T) -> Result<law::Attempt<T>, NetworkPolicyDenied> {
        self.limit
            .prepare(self.channel, self.credential, payload)
            .ok_or(Destination)
    }

    fn commit<T>(
        &self,
        attempt: law::Attempt<T>,
        permit: &NetworkPermit,
    ) -> Result<T, NetworkPolicyDenied> {
        // A socket can outlive a login. Check the same grant again on every
        // frame; another live grant for this service cannot stand in for it.
        let current = match INSTALLATION.get() {
            Some(authority @ (Authority::Published { .. } | Authority::HostBatch(_))) => {
                authority.read()?.contains(self.enrollment.as_ref())
            }
            _ => true,
        };
        attempt
            .commit(
                self.limit,
                self.channel,
                current
                    && self
                        .enrollment
                        .as_ref()
                        .is_none_or(enrollment::Enrollment::current)
                    && permit.check().is_ok(),
            )
            .ok_or(NetworkPolicyDenied::Revoked)
    }
}

pub(crate) struct Http(reqwest::Request);

impl Http {
    /// A fixed client or a transport-internal retry has no route evidence.
    pub(crate) fn admit(
        client: &TransportClient,
        mut request: reqwest::Request,
    ) -> Result<Self, NetworkPolicyDenied> {
        if controlled() {
            return Err(NetworkPolicyDenied::UnsupportedTransport);
        }
        client.complete_headers(&mut request);
        Ok(Self(request))
    }

    pub(crate) fn routed(
        client: &TransportClient,
        mut request: reqwest::Request,
        route: &OutboundProxyRoute,
        permit: &NetworkPermit,
    ) -> Result<Self, NetworkPolicyDenied> {
        client.complete_headers(&mut request);
        let Some(policy) = INSTALLATION.get() else {
            return Ok(Self(request));
        };
        Self::authorize(policy.read()?.as_ref(), request, route, permit)
    }

    fn authorize(
        policy: &Installation,
        request: reqwest::Request,
        route: &OutboundProxyRoute,
        permit: &NetworkPermit,
    ) -> Result<Self, NetworkPolicyDenied> {
        if !matches!(route, OutboundProxyRoute::Direct)
            || permit.destination_url() != Some(request.url())
        {
            return Err(Destination);
        }
        let binding = Binding::new(policy, request.url(), request.headers())?;
        match (binding.channel, request.method()) {
            (
                Channel::ChatgptResponses
                | Channel::ChatgptSearch
                | Channel::RouterResponses
                | Channel::ClaudeMessages,
                &Method::POST,
            ) => {}
            (
                Channel::ChatgptBootstrap | Channel::RouterCatalog | Channel::ClaudeBootstrap,
                &Method::GET,
            ) if request.body().is_none() => {}
            _ => return Err(Destination),
        }
        binding.commit(binding.prepare(request)?, permit).map(Self)
    }

    pub(crate) fn request(&self) -> &reqwest::Request {
        &self.0
    }

    pub(crate) fn into_request(self) -> reqwest::Request {
        self.0
    }
}

/// Own the exact request across asynchronous resolution. A lease is issued
/// only for the handshake that consumes this upgrade.
pub struct Upgrade<'a> {
    permit: &'a NetworkPermit,
    request: Pending,
}

enum Pending {
    Ordinary(Request<()>),
    Controlled(Binding, law::Attempt<Request<()>>),
}

pub struct Dial(Request<()>, OutboundProxyRoute);

impl<'a> Upgrade<'a> {
    pub fn prepare(
        request: Request<()>,
        permit: &'a NetworkPermit,
    ) -> Result<Self, NetworkPolicyDenied> {
        permit.check()?;
        let request = if let Some(policy) = INSTALLATION.get() {
            let url = permit.destination_url().ok_or(Destination)?;
            // URL parsing alone would normalize alternate hosts and dot segments.
            if request.method() != Method::GET || request.uri() != url.as_str() {
                return Err(Destination);
            }
            let binding = Binding::new(policy.read()?.as_ref(), url, request.headers())?;
            if !matches!(
                binding.channel,
                Channel::RecorderStream | Channel::ChatgptStream
            ) {
                return Err(Destination);
            }
            let attempt = binding.prepare(request)?;
            Pending::Controlled(binding, attempt)
        } else {
            Pending::Ordinary(request)
        };
        Ok(Self { permit, request })
    }

    pub fn commit(
        self,
        route: OutboundProxyRoute,
    ) -> Result<(Dial, StreamLease), NetworkPolicyDenied> {
        let (request, binding) = match self.request {
            Pending::Ordinary(request) if !controlled() => {
                self.permit.check()?;
                (request, None)
            }
            Pending::Controlled(binding, attempt)
                if matches!(route, OutboundProxyRoute::Direct) =>
            {
                (binding.commit(attempt, self.permit)?, Some(binding))
            }
            _ => return Err(Destination),
        };
        Ok((
            Dial(request, route),
            StreamLease {
                permit: self.permit.clone(),
                binding,
            },
        ))
    }
}

impl Dial {
    pub fn into_parts(self) -> (Request<()>, OutboundProxyRoute) {
        (self.0, self.1)
    }
}

pub struct StreamLease {
    permit: NetworkPermit,
    binding: Option<Binding>,
}

impl StreamLease {
    pub fn network(&self) -> &NetworkPermit {
        &self.permit
    }

    /// Opening a socket is not authority to keep sending after account rotation.
    pub fn release_frame<T>(&self, frame: T) -> Result<T, NetworkPolicyDenied> {
        match &self.binding {
            Some(binding) => binding.commit(binding.prepare(frame)?, &self.permit),
            None if !controlled() => {
                self.permit.check()?;
                Ok(frame)
            }
            None => Err(Destination),
        }
    }
}
