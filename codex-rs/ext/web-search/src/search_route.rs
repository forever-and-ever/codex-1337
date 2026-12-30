use crate::tool::search_error_message;
use codex_api::ReqwestTransport;
use codex_api::SearchClient;
use codex_api::SearchRequest;
use codex_api::SearchResponse;
use codex_core::chatgpt_delegate::ChatgptDelegate;
use codex_extension_api::ExtensionData;
use codex_extension_api::FunctionCallError;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::NetworkPermit;
use codex_login::default_client::ClientRedirectPolicy;
use codex_login::default_client::create_client_for_route_async;
use codex_login::default_client::create_transport_for_routes_async;
use codex_model_provider::ACCOUNT_ROUTING_HEADER;
use codex_model_provider::SharedModelProvider;
use codex_model_provider::WorkspaceRoutingContext;
use codex_model_provider_info::SearchRoute;
use http::HeaderMap;
use std::sync::Arc;

pub(crate) struct SearchDispatch {
    client: SearchClient<ReqwestTransport>,
    caller_permit: Option<NetworkPermit>,
}

impl SearchDispatch {
    pub(crate) async fn search(
        &self,
        request: &SearchRequest,
        extra_headers: HeaderMap,
    ) -> Result<SearchResponse, String> {
        let search = self.client.search(request, extra_headers);
        match &self.caller_permit {
            Some(permit) => permit
                .run(search)
                .await
                .map_err(search_error_message)?
                .map_err(search_error_message),
            None => search.await.map_err(search_error_message),
        }
    }
}

pub(crate) enum SearchExecutor {
    Own(SharedModelProvider),
    ChatgptDelegate(Arc<ChatgptDelegate>),
}

impl SearchExecutor {
    pub(crate) fn from_route(
        route: &SearchRoute,
        thread_store: &ExtensionData,
        step_store: &ExtensionData,
    ) -> Option<Self> {
        if !codex_http_client::disclosure::allows(
            codex_http_client::disclosure::Channel::ChatgptSearch,
        ) {
            return None;
        }
        match route {
            SearchRoute::Unavailable => None,
            // Core captures the selected provider under step admission before contributors run.
            // Never recreate it from mutable thread credentials or an installation fallback.
            SearchRoute::Own { .. } => step_store
                .get::<SharedModelProvider>()
                .map(|provider| Self::Own(Arc::clone(provider.as_ref()))),
            SearchRoute::ChatgptDelegate => thread_store
                .get::<ChatgptDelegate>()
                .map(Self::ChatgptDelegate),
        }
    }

    pub(crate) async fn prepare(
        &self,
        model: &str,
        template: &HttpClientFactory,
        routing: &WorkspaceRoutingContext,
    ) -> Result<(SearchDispatch, String), FunctionCallError> {
        let (setup, model) = match self {
            Self::Own(provider) => (
                codex_model_provider::resolve_request(
                    &***provider,
                    None,
                    Some(routing),
                    template.clone(),
                )
                .await,
                model.to_owned(),
            ),
            Self::ChatgptDelegate(delegate) => {
                let (provider, model) = Box::pin(delegate.resolve())
                    .await
                    .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?;
                (
                    codex_model_provider::resolve_model_client_request(
                        &**provider,
                        None,
                        Some(routing),
                        template.clone(),
                    )
                    .await,
                    model,
                )
            }
        };
        let setup = setup
            .map_err(|error| FunctionCallError::RespondToModel(search_error_message(error)))?;
        let endpoint = setup.api_provider.url_for_path("alpha/search");
        // A borrowed account authorizes the transport, not the transfer of the
        // caller's conversation. Keep the caller's permit live for that exact URL.
        let caller_permit = if matches!(self, Self::ChatgptDelegate(_)) {
            let url = url::Url::parse(&endpoint)
                .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?;
            Some(
                template
                    .network_policy()
                    .acquire(&url)
                    .map_err(|error| FunctionCallError::RespondToModel(error.to_string()))?,
            )
        } else {
            None
        };
        let transport = if caller_permit.is_some()
            || setup.redirect_policy == ClientRedirectPolicy::Reject
            || setup
                .api_provider
                .headers
                .contains_key(ACCOUNT_ROUTING_HEADER)
        {
            create_client_for_route_async(
                setup.http_client_factory,
                endpoint,
                ClientRouteClass::Api,
                ClientRedirectPolicy::Reject,
            )
            .await
            .map(ReqwestTransport::from_http_client)
        } else {
            create_transport_for_routes_async(
                setup.http_client_factory,
                ClientRouteClass::Api,
                setup.redirect_policy,
            )
            .await
        }
        .map_err(|err| FunctionCallError::RespondToModel(search_error_message(err)))?;
        let client = SearchClient::new(transport, setup.api_provider, setup.api_auth);
        Ok((
            SearchDispatch {
                client,
                caller_permit,
            },
            model,
        ))
    }
}
