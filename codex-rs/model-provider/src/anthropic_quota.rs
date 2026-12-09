//! Native subscription usage transport. The server owns polling and shared cooldowns.

use chrono::DateTime;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientBuilder;
use codex_http_client::RetryAfter;
use codex_login::AuthRuntimeConfig;
use codex_login::anthropic::AccountId;
use codex_protocol::protocol::RateLimitWindow;
use http::HeaderValue;
use serde::Deserialize;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

#[derive(Clone, Debug, PartialEq)]
pub struct AnthropicQuota {
    pub five_hour: Option<RateLimitWindow>,
    pub seven_day: Option<RateLimitWindow>,
    /// Weekly meters confined to one model, such as Fable, in the server's order.
    /// Their usage also counts against `seven_day`.
    pub seven_day_models: Vec<ModelWindow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelWindow {
    /// The server's display label for the model.
    pub model: String,
    pub window: RateLimitWindow,
}

#[derive(Debug)]
pub struct AnthropicQuotaError {
    pub message: String,
    pub retry_after: Option<RetryAfter>,
}

fn failure(message: impl Into<String>) -> AnthropicQuotaError {
    AnthropicQuotaError {
        message: message.into(),
        retry_after: None,
    }
}

/// Uses the same pinned account and refresh owner as native inference; never selects an account.
/// The caller bounds the complete operation, including waiting for credential refresh.
pub async fn read_anthropic_quota(
    runtime: &AuthRuntimeConfig,
    id: AccountId,
) -> Result<AnthropicQuota, AnthropicQuotaError> {
    let auth = crate::shared_state::process_shared_state()
        .anthropic_auth(runtime)
        .map_err(|_| failure("Claude account registry unavailable"))?;
    let http = HttpClientBuilder::new()
        .without_redirects()
        .without_request_logging()
        .build_respecting_outbound_proxy_policy(
            runtime.auth_route_config.http_client_factory(),
            USAGE_URL,
            ClientRouteClass::Auth,
        )
        .map_err(|_| failure("Claude usage HTTP client unavailable"))?;
    let account = auth.pin(id);
    let mut credentials = account
        .credentials()
        .await
        .map_err(|_| failure("Claude account credentials unavailable"))?;
    for attempt in 0..2 {
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", credentials.access_token()))
            .map_err(|_| failure("Invalid Claude bearer"))?;
        bearer.set_sensitive(true);
        let mut response = http
            .get(USAGE_URL)
            .header(http::header::AUTHORIZATION, bearer)
            .header("anthropic-beta", "oauth-2025-04-20")
            .send()
            .await
            .map_err(|_| failure("Claude quota transport failed"))?;
        if response.status() == http::StatusCode::UNAUTHORIZED && attempt == 0 {
            credentials = account
                .refresh_after_rejection(&credentials)
                .await
                .map_err(|_| failure("Claude account refresh failed"))?;
            continue;
        }
        if !response.status().is_success() {
            return Err(AnthropicQuotaError {
                message: format!(
                    "Claude quota unavailable (HTTP {})",
                    response.status().as_u16()
                ),
                retry_after: RetryAfter::from_headers(response.headers()),
            });
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("Claude quota body failed"))?
        {
            if body.len() + chunk.len() > 64 * 1024 {
                return Err(failure("Claude quota response is too large"));
            }
            body.extend_from_slice(&chunk);
        }
        let usage: Usage =
            serde_json::from_slice(&body).map_err(|_| failure("Invalid Claude quota response"))?;
        return usage.project();
    }
    unreachable!()
}

#[derive(Deserialize)]
struct Usage {
    five_hour: Option<Window>,
    seven_day: Option<Window>,
    /// Every meter, each classified by `kind`; only model-scoped weekly rows are read here.
    #[serde(default)]
    limits: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Window {
    utilization: f64,
    resets_at: Option<String>,
}

#[derive(Deserialize)]
struct Meter {
    percent: f64,
    resets_at: Option<String>,
    scope: Option<MeterScope>,
}

#[derive(Deserialize)]
struct MeterScope {
    model: Option<ScopeLabel>,
}

#[derive(Deserialize)]
struct ScopeLabel {
    display_name: String,
}

const WEEK_MINUTES: i64 = 10080;

impl Usage {
    fn project(self) -> Result<AnthropicQuota, AnthropicQuotaError> {
        if self.five_hour.is_none() && self.seven_day.is_none() {
            return Err(failure("Claude quota response contains no windows"));
        }
        let seven_day_models = self
            .limits
            .into_iter()
            .filter(|row| {
                row.get("kind").and_then(serde_json::Value::as_str) == Some("weekly_scoped")
            })
            .map(|row| {
                serde_json::from_value::<Meter>(row)
                    .map_err(|_| failure("Invalid Claude scoped quota meter"))
            })
            .filter_map(|meter| {
                meter
                    .map(|meter| {
                        // A meter scoped to a surface rather than a model is not a model window.
                        let model = meter.scope?.model?.display_name;
                        Some((model, meter.percent, meter.resets_at))
                    })
                    .transpose()
            })
            .map(|meter| {
                let (model, used, resets_at) = meter?;
                Ok(ModelWindow {
                    model,
                    window: window(used, resets_at, WEEK_MINUTES)?,
                })
            })
            .collect::<Result<_, _>>()?;
        let window = |value: Window, minutes| window(value.utilization, value.resets_at, minutes);
        Ok(AnthropicQuota {
            five_hour: self.five_hour.map(|value| window(value, 300)).transpose()?,
            seven_day: self
                .seven_day
                .map(|value| window(value, WEEK_MINUTES))
                .transpose()?,
            seven_day_models,
        })
    }
}

fn window(
    used_percent: f64,
    resets_at: Option<String>,
    minutes: i64,
) -> Result<RateLimitWindow, AnthropicQuotaError> {
    if !used_percent.is_finite() || used_percent < 0.0 {
        return Err(failure("Invalid Claude quota utilization"));
    }
    Ok(RateLimitWindow {
        used_percent,
        window_minutes: Some(minutes),
        resets_at: resets_at
            .map(|timestamp| {
                DateTime::parse_from_rfc3339(&timestamp)
                    .map(|time| time.timestamp())
                    .map_err(|_| failure("Invalid Claude quota reset time"))
            })
            .transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::Usage;

    #[test]
    fn model_scoped_meters_are_read_by_kind_not_label() {
        // Rows are classified by `kind`; labels are display text, and a scoped row
        // may name a surface instead of a model.
        let usage: Usage = serde_json::from_value(serde_json::json!({
            "five_hour": null,
            "seven_day": {"utilization": 56.0, "resets_at": "2026-12-12T18:00:00+00:00"},
            "limits": [
                {"kind": "weekly_all", "group": "weekly", "percent": 56.0,
                 "resets_at": "2026-12-12T18:00:00+00:00", "scope": null},
                {"kind": "weekly_scoped", "group": "weekly", "percent": 38.5,
                 "resets_at": "2026-12-12T18:00:00+00:00",
                 "scope": {"model": {"display_name": "Fable"}}},
                {"kind": "weekly_scoped", "group": "weekly", "percent": 3.0, "resets_at": null,
                 "scope": {"surface": {"display_name": "Cowork"}}},
                {"kind": "future_meter", "shape": "unknown"}
            ]
        }))
        .expect("usage parses");
        let quota = usage.project().expect("usage projects");
        assert_eq!(quota.five_hour, None);
        let [fable] = quota.seven_day_models.as_slice() else {
            panic!("one model window: {:?}", quota.seven_day_models);
        };
        assert_eq!(fable.model, "Fable");
        assert_eq!(fable.window.used_percent, 38.5);
        assert_eq!(fable.window.window_minutes, Some(10080));
        assert_eq!(fable.window.resets_at, Some(1_797_098_400));
    }
}
