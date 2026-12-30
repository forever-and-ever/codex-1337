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
