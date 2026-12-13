use crate::ModelProviderAdapter;
use crate::ModelProviderInfo;

impl ModelProviderInfo {
    pub fn uses_stock_openai_catalog(&self) -> bool {
        self.adapter == ModelProviderAdapter::OpenaiCompatible
            && self.is_openai()
            && self.requires_openai_auth
            && self.base_url.is_none()
            && self.model_catalog_url.is_none()
    }
}

impl ModelProviderAdapter {
    pub fn speaks_anthropic_messages(self) -> bool {
        match self {
            Self::ClaudeSubscription => true,
            Self::OpenaiCompatible | Self::OpenRouter => false,
        }
    }

    pub fn borrows_chatgpt(self) -> bool {
        match self {
            Self::ClaudeSubscription | Self::OpenRouter => true,
            Self::OpenaiCompatible => false,
        }
    }

    pub fn supports_background_scoring(self) -> bool {
        match self {
            Self::OpenaiCompatible | Self::ClaudeSubscription => true,
            Self::OpenRouter => false,
        }
    }
}
