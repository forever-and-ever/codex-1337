//! Process-wide upper bound for the offline worker. The recorder is installed
//! in its private network namespace. Loopback in an ordinary client is not a
//! grant. Neither account rotation nor an unmanaged factory can remove the bound.
mod law;

use crate::NetworkPermit;
use crate::NetworkPolicyDenied;
use crate::OutboundProxyRoute;
use http::Request;
pub use law::Channel;
use law::Envelope;
use std::sync::OnceLock;
use url::Url;

const RECORDER: &str = "ws://127.0.0.1:16328/v1/responses";
static INSTALLATION: OnceLock<Envelope> = OnceLock::new();

/// Called by the dedicated entry point before constructing the runtime.
/// No configuration, credential or RPC can enroll another recipient.
pub fn install_offline() -> Result<(), NetworkPolicyDenied> {
    INSTALLATION
        .set(law::offline())
        .map_err(|_| NetworkPolicyDenied::Unavailable)
}

pub(crate) fn controlled() -> bool {
    INSTALLATION.get().is_some()
}

/// Early rejection before credential discovery. Never a transport permit.
pub fn allows(channel: Channel) -> bool {
    INSTALLATION.get().is_none_or(|limit| limit.admits(channel))
}

pub(crate) fn preflight(url: &Url) -> Result<(), NetworkPolicyDenied> {
    if controlled() && (url.as_str() != RECORDER || !allows(Channel::RecorderStream)) {
        return Err(NetworkPolicyDenied::Destination);
    }
    Ok(())
}

/// No ordinary HTTP transport is provisioned in this installation. Even
/// fixed clients and internally reconstructed retries must present this type.
pub(crate) struct Http(reqwest::Request);

impl Http {
    pub(crate) fn admit(request: reqwest::Request) -> Result<Self, NetworkPolicyDenied> {
        if controlled() {
            return Err(NetworkPolicyDenied::UnsupportedTransport);
        }
        Ok(Self(request))
    }

    pub(crate) fn request(&self) -> &reqwest::Request {
        &self.0
    }

    pub(crate) fn into_request(self) -> reqwest::Request {
        self.0
    }
}

/// Owns the exact upgrade across asynchronous resolution. The credential
/// lifetime is borrowed at preparation; dispatch cannot substitute a new one.
pub struct Upgrade<'a> {
    permit: &'a NetworkPermit,
    request: Pending,
}

enum Pending {
    Ordinary(Request<()>),
    Controlled(law::Attempt<Request<()>>),
}

/// The dialer accepts a resolved route and handshake only as a unit.
pub struct Dial(Request<()>, OutboundProxyRoute);

impl<'a> Upgrade<'a> {
    pub fn prepare(
        request: Request<()>,
        permit: &'a NetworkPermit,
    ) -> Result<Self, NetworkPolicyDenied> {
        permit.check()?;
        let Some(limit) = INSTALLATION.get() else {
            return Ok(Self {
                permit,
                request: Pending::Ordinary(request),
            });
        };
        // Check the raw request target: URL parsing alone normalizes dot
        // segments and alternate spellings of IP addresses.
        let mut hosts = request.headers().get_all(http::header::HOST).iter();
        if request.method() != http::Method::GET
            || request.uri() != RECORDER
            || hosts.next().is_none_or(|host| host != "127.0.0.1:16328")
            || hosts.next().is_some()
        {
            return Err(NetworkPolicyDenied::Destination);
        }
        let attempt = limit
            .prepare(Channel::RecorderStream, request)
            .ok_or(NetworkPolicyDenied::Destination)?;
        Ok(Self {
            permit,
            request: Pending::Controlled(attempt),
        })
    }

    pub fn commit(self, route: OutboundProxyRoute) -> Result<Dial, NetworkPolicyDenied> {
        let request = match self.request {
            Pending::Ordinary(request) if !controlled() => {
                self.permit.check()?;
                request
            }
            Pending::Controlled(attempt) if matches!(route, OutboundProxyRoute::Direct) => {
                let limit = INSTALLATION.get().ok_or(NetworkPolicyDenied::Unavailable)?;
                let scope = self.permit.bound_recipient()?;
                attempt
                    .commit(
                        limit.restrict(scope),
                        Channel::RecorderStream,
                        self.permit.check().is_ok(),
                    )
                    .ok_or(NetworkPolicyDenied::Revoked)?
            }
            _ => return Err(NetworkPolicyDenied::Destination),
        };
        Ok(Dial(request, route))
    }
}

impl Dial {
    pub fn into_parts(self) -> (Request<()>, OutboundProxyRoute) {
        (self.0, self.1)
    }
}

impl NetworkPermit {
    fn bound_recipient(&self) -> Result<Envelope, NetworkPolicyDenied> {
        if self
            .destination_url()
            .is_some_and(|url| url.as_str() == RECORDER)
        {
            Ok(law::offline())
        } else {
            Err(NetworkPolicyDenied::Destination)
        }
    }

    /// A socket may carry many requests. A revoked permit cannot release
    /// another frame, even if a replacement login reaches the same endpoint.
    pub fn release_frame<T>(&self, frame: T) -> Result<T, NetworkPolicyDenied> {
        let Some(limit) = INSTALLATION.get() else {
            self.check()?;
            return Ok(frame);
        };
        let scope = limit.restrict(self.bound_recipient()?);
        let channel = Channel::RecorderStream;
        let attempt = scope
            .prepare(channel, frame)
            .ok_or(NetworkPolicyDenied::Destination)?;
        attempt
            .commit(scope, channel, self.check().is_ok())
            .ok_or(NetworkPolicyDenied::Revoked)
    }
}
