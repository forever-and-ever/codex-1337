//! Handle gateway OAuth responses in the compatibility onboarding widget.

use super::auth::AuthModeWidget;
use super::auth::SignInState;
use super::auth::onboarding_request_id;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::GatewayOAuthChangedNotification;
use codex_app_server_protocol::GatewayOAuthLoginParams;
use codex_app_server_protocol::GatewayOAuthLoginResponse;
use codex_app_server_protocol::GatewayOAuthReadParams;
use codex_app_server_protocol::GatewayOAuthReadResponse;
use codex_app_server_protocol::GatewayOAuthStatus;
use color_eyre::Result;

impl AuthModeWidget {
    pub(super) fn start_gateway_oauth(&mut self, provider_id: String) {
        *self
            .sign_in_state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = SignInState::GatewayOAuth {
            provider_id: provider_id.clone(),
            url: None,
        };
        let state = self.sign_in_state.clone();
        let frame = self.request_frame.clone();
        let handle = self.app_server_request_handle.clone();
        tokio::spawn(async move {
            let result: Result<()> = async {
                let status = handle
                    .request_typed::<GatewayOAuthReadResponse>(ClientRequest::GatewayOAuthRead {
                        request_id: onboarding_request_id(),
                        params: Some(GatewayOAuthReadParams {
                            model_provider: Some(provider_id.clone()),
                        }),
                    })
                    .await?;
                color_eyre::eyre::ensure!(
                    status.provider_id == provider_id,
                    "The selected gateway changed during sign-in."
                );
                if status.required
                    && status.status != Some(GatewayOAuthStatus::Succeeded)
                    && !crate::device_login::needs_device_login(
                        &status,
                        crate::device_login::prefer_device_login(),
                    )
                    .await
                {
                    handle
                        .request_typed::<GatewayOAuthLoginResponse>(
                            ClientRequest::GatewayOAuthLogin {
                                request_id: onboarding_request_id(),
                                params: Some(GatewayOAuthLoginParams {
                                    model_provider: Some(status.provider_id),
                                    ..Default::default()
                                }),
                            },
                        )
                        .await?;
                }
                Ok(())
            }
            .await;
            *state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = match result {
                Ok(()) => SignInState::GatewayConfigured,
                Err(err) => SignInState::GatewayOAuthFailed {
                    provider_id,
                    message: err.to_string(),
                },
            };
            frame.schedule_frame();
        });
    }

    pub(super) fn on_gateway_oauth_changed(
        &mut self,
        notification: GatewayOAuthChangedNotification,
    ) {
        let Some(auth_url) = notification.auth_url else {
            return;
        };
        let mut state = self
            .sign_in_state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let SignInState::GatewayOAuth { provider_id, url } = &mut *state
            && notification.provider_id == *provider_id
            && url.as_ref() != Some(&auth_url)
        {
            *url = Some(auth_url.clone());
            drop(state);
            self.request_frame.schedule_frame();
            tokio::task::spawn_blocking(move || {
                let _ = crate::controller::open_browser(&auth_url);
            });
        }
    }
}
