use super::Channel;
use super::Http;
use super::Installation;
use super::NetworkPolicyDenied;
use super::OutboundProxyRoute;
use crate::NetworkPolicy;
use http::Method;
use reqwest::Request;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

#[test]
fn a_saved_login_and_an_allowed_destination_do_not_authorize_their_cross_product() {
    assert!(Installation::parse(br#"{"mode":"offline"}"#).is_err());
    let digest = |s: &str| format!("{:x}", Sha256::digest(s.as_bytes()));
    let direct = json!({"kind":"chatgpt","account_id":"team","sha256":digest("first"),"expires_at":i64::MAX});
    let relay = json!({"kind":"openrouter","sha256":digest("second")});
    let enroll = |credentials| {
        Installation::parse(&serde_json::to_vec(&json!({"credentials":credentials})).unwrap())
    };
    assert!(enroll(json!([direct, {"kind":"openrouter","sha256":digest("first")}])).is_err());
    assert!(enroll(json!([relay, {"kind":"new-service"}])).is_err());
    let subscription = json!({"kind":"claude","sha256":digest("third")});
    let all = enroll(json!([direct, relay, subscription])).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let host = |credentials| {
        std::fs::write(
            directory.path().join("enrollment.json"),
            serde_json::to_vec(&json!({"credentials":credentials})).unwrap(),
        )
        .unwrap();
        Installation::read(directory.path(), super::Scope::HOST.envelope())
    };
    assert!(host(json!([direct, relay, subscription])).is_err());
    assert!(host(json!([direct])).is_ok());
    assert!(host(json!([relay])).is_ok());
    let both = host(json!([direct, relay])).unwrap();
    let relay_only = enroll(json!([relay])).unwrap();
    let claude_only = enroll(json!([subscription])).unwrap();
    for (policy, oai, claude) in [
        (&all, true, true),
        (&both, true, false),
        (&relay_only, false, false),
        (&claude_only, false, true),
        (&Installation::Offline, false, false),
    ] {
        let envelope = policy.envelope();
        assert_eq!(envelope.admits(Channel::ChatgptSearch), oai);
        assert_eq!(envelope.admits(Channel::ChatgptReview), oai);
        assert_eq!(envelope.admits(Channel::ChatgptFarmName), oai);
        assert_eq!(envelope.admits(Channel::ClaudeReview), claude);
        assert_eq!(envelope.admits(Channel::ClaudeFarmName), claude);
        for channel in [
            Channel::BackgroundReview,
            Channel::ChatgptTitle,
            Channel::ClaudeTitle,
            Channel::AuxiliaryThread,
        ] {
            assert!(!envelope.admits(channel));
        }
    }
    let login = NetworkPolicy::unmanaged()
        .independent_account_scope()
        .unwrap();
    let account = login.clone().for_current_account();
    let send = |policy: &Installation, request: Request| {
        let permit = account.acquire(request.url())?;
        Http::authorize(policy, request, &OutboundProxyRoute::Direct, &permit)
    };
    let inference = |url: &str, token: &str| {
        let mut request = Request::new(Method::POST, url.parse().unwrap());
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        if token == "first" {
            request
                .headers_mut()
                .insert("chatgpt-account-id", "team".parse().unwrap());
        }
        request
    };
    let chat = "https://chatgpt.com/backend-api/codex/responses";
    let router = "https://openrouter.ai/api/v1/responses";
    let claude = "https://api.anthropic.com/v1/messages";
    let routes = [(chat, "first"), (router, "second"), (claude, "third")];
    for (url, expected) in routes {
        for (_, token) in routes {
            assert_eq!(send(&all, inference(url, token)).is_ok(), token == expected);
        }
    }
    let expired = enroll(json!([
        {"kind":"chatgpt","account_id":"team","sha256":digest("first"),"expires_at":1},
        {"kind":"claude","sha256":digest("third"),"expires_at":1},
        relay,
    ]))
    .unwrap();
    assert!(!expired.envelope().admits(Channel::ChatgptReview));
    assert!(!expired.envelope().admits(Channel::ClaudeFarmName));
    let router_ceiling = relay_only.envelope();
    assert!(router_ceiling.reader(router_ceiling));
    assert!(!router_ceiling.reader(Installation::Offline.envelope()));
    assert!(!all.envelope().reader(expired.envelope()));
    assert!(!all.envelope().reader(router_ceiling));
    assert!(send(&expired, inference(chat, "first")).is_err());
    assert!(send(&expired, inference(claude, "third")).is_err());
    assert!(send(&expired, inference(router, "second")).is_ok());
    assert!(send(&both, inference(claude, "third")).is_err());
    assert!(send(&both, inference(chat, "first")).is_ok());
    assert!(send(&relay_only, inference(router, "second")).is_ok());
    assert!(send(&relay_only, inference(chat, "first")).is_err());
    assert!(send(&both, inference(router, "first")).is_err());
    assert!(send(&both, inference(chat, "second")).is_err());
    assert!(send(&both, inference(router, "other")).is_err());
    assert!(
        send(
            &both,
            inference("https://openrouter.ai/api/v1/batches", "second")
        )
        .is_err()
    );
    let controller = Installation::Connected(std::collections::BTreeMap::new());
    for (url, token) in routes {
        assert!(send(&controller, inference(url, token)).is_err());
    }
    let search = "https://chatgpt.com/backend-api/codex/alpha/search";
    // The same rotating Host publication can include both services. A
    // desktop job sees only its ChatGPT grant, including after rotation.
    let job = super::Authority::HostBatch(directory.path().to_owned());
    let snapshot = job.read().unwrap();
    for url in [chat, search] {
        assert!(send(&snapshot, inference(url, "first")).is_ok());
    }
    assert!(send(&snapshot, inference(router, "second")).is_err());
    assert!(host(json!([relay])).is_ok());
    assert!(job.read().is_err());
    assert!(host(json!([direct, relay, subscription])).is_err());
    assert!(job.read().is_err());
    assert!(host(json!([direct])).is_ok());
    assert!(job.read().is_ok());
    let mut query = inference(search, "first");
    *query.body_mut() = Some(r#"{"input":"fixture"}"#.into());
    for policy in [
        &controller,
        &relay_only,
        &claude_only,
        &expired,
        &Installation::Offline,
    ] {
        assert!(send(policy, query.try_clone().unwrap()).is_err());
    }
    assert!(send(&all, inference(search, "second")).is_err());
    assert!(send(&all, inference(search, "third")).is_err());
    assert!(send(&all, query.try_clone().unwrap()).is_ok());
    *query.method_mut() = Method::GET;
    assert!(send(&all, query).is_err());
    for path in [
        "alpha/search?redirect=1",
        "responses/compact",
        "memories/trace_summarize",
    ] {
        let url = format!("https://chatgpt.com/backend-api/codex/{path}");
        assert!(send(&all, inference(&url, "first")).is_err());
    }
    let mut bootstrap = inference("https://chatgpt.com/backend-api/codex/models", "first");
    *bootstrap.method_mut() = Method::GET;
    assert!(send(&all, bootstrap.try_clone().unwrap()).is_ok());
    *bootstrap.body_mut() = Some("not a catalog read".into());
    assert!(send(&all, bootstrap).is_err());
    let mut ambiguous = inference(chat, "first");
    ambiguous
        .headers_mut()
        .append("authorization", "Bearer second".parse().unwrap());
    assert!(send(&both, ambiguous).is_err());
    let mut changed = inference(chat, "first");
    changed
        .headers_mut()
        .insert("chatgpt-account-id", "personal".parse().unwrap());
    assert!(send(&both, changed).is_err());
    let pending = inference(chat, "first");
    let permit = account.acquire(pending.url()).unwrap();
    login.invalidate();
    assert!(matches!(
        Http::authorize(&both, pending, &OutboundProxyRoute::Direct, &permit),
        Err(NetworkPolicyDenied::Revoked)
    ));
}
