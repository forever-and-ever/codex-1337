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
use http::HeaderMap;
use http::Method;
use http::Request;
pub use law::Channel;
use law::Credential;
use law::Envelope;
use std::sync::OnceLock;
use url::Url;

static INSTALLATION: OnceLock<Installation> = OnceLock::new();

/// Only the disconnected launcher selects this role, never a credential file.
pub fn install_offline() -> Result<(), NetworkPolicyDenied> {
    INSTALLATION
        .set(Installation::Offline)
        .map_err(|_| NetworkPolicyDenied::Unavailable)
}

/// Enrollment is immutable. A malformed or missing policy must abort startup.
pub fn install_connected(bytes: &[u8]) -> Result<(), NetworkPolicyDenied> {
    INSTALLATION
        .set(Installation::parse(bytes)?)
        .map_err(|_| NetworkPolicyDenied::Unavailable)
}

pub(crate) fn controlled() -> bool {
    INSTALLATION.get().is_some()
}

pub fn allows(channel: Channel) -> bool {
    INSTALLATION
        .get()
        .is_none_or(|policy| policy.envelope().admits(channel))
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
            | "/backend-api/wham/config/bundle",
            _,
        ) => Ok(Channel::ChatgptBootstrap),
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
        Ok(Self {
            limit: policy.envelope(),
            channel: route(url)?,
            credential: policy.identify(headers)?,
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
        attempt
            .commit(self.limit, self.channel, permit.check().is_ok())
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
        Self::authorize(policy, request, route, permit)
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
            (Channel::ChatgptResponses | Channel::RouterResponses, &Method::POST)
            | (Channel::ChatgptBootstrap | Channel::RouterCatalog, &Method::GET) => {}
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
            let binding = Binding::new(policy, url, request.headers())?;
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
