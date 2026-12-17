use super::session::Session;
use super::turn_context::TurnContext;
use crate::context::ContextualUserFragment;
use codex_login::auth::weekly_reserve::Admission;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::input_text;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Finish(u8),
    Descendants,
}

impl ContextualUserFragment for Notice {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("weekly_reserve".to_string())
    }

    fn role(&self) -> &'static str {
        "developer"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<weekly_reserve>\n", "\n</weekly_reserve>")
    }

    fn body(&self) -> ContentItem {
        input_text(match self {
            Self::Finish(percent) => format!(
                "This turn is within one percentage point of the {percent}% weekly ChatGPT reserve. End this turn now with progress and what remains."
            ),
            Self::Descendants => "A ChatGPT subagent is at or near its weekly reserve. For this turn, wind down work on that account and do not start more. Continue on your own provider.".to_owned(),
        })
    }
}

#[derive(Default)]
pub(super) struct Warnings(Option<Notice>);

impl Warnings {
    pub(super) async fn record(&mut self, session: &Session, turn: &TurnContext) {
        let notice = current_notice(session, turn).await;
        if notice != self.0
            && let Some(next) = notice
        {
            let item = ContextualUserFragment::into(next);
            session
                .record_conversation_items(turn, turn.model_info(), &[item])
                .await;
        }
        self.0 = notice;
    }
}

async fn current_notice(session: &Session, turn: &TurnContext) -> Option<Notice> {
    if let Some((reserve, payer)) = session.services.model_client.weekly_subscription() {
        return match reserve.admission(&payer).await {
            Admission::Finish { percent } => Some(Notice::Finish(percent)),
            _ => None,
        };
    }
    if turn.session_source.is_non_root_agent() {
        return None;
    }
    let reserve = session.services.auth_manager.weekly_reserve()?;
    // Live edges cover legacy children with independent session IDs.
    // Session membership also reaches through unloaded intermediate parents.
    // Release the registry before any quota reads; never wake an idle agent.
    let runtime = &session.services.local_agent_runtime;
    let manager = runtime.upgrade().ok()?;
    let descendants = runtime
        .list_live_agent_subtree_thread_ids(session.thread_id())
        .await
        .ok()?
        .into_iter()
        .collect::<HashSet<_>>();
    let payers = manager
        .threads
        .read()
        .await
        .values()
        .filter(|child| {
            matches!(
                child.session_source,
                SessionSource::SubAgent(SubAgentSource::ThreadSpawn { .. })
            ) && (child.session.session_id() == session.session_id()
                || descendants.contains(&child.session.thread_id()))
        })
        .filter_map(|child| {
            child
                .session
                .services
                .model_client
                .weekly_subscription()
                .map(|(_, id)| id)
        })
        .collect::<HashSet<_>>();
    for payer in payers {
        if matches!(
            reserve.admission(&payer).await,
            Admission::Finish { .. } | Admission::Blocked { .. }
        ) {
            return Some(Notice::Descendants);
        }
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::StartThreadOptions;
    use crate::ThreadManager;
    use codex_login::CodexAuth;
    use codex_login::auth::weekly_reserve::WeeklyReserve;
    use codex_protocol::protocol::RateLimitSnapshot;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;

    struct NearFloor;

    impl WeeklyReserve for NearFloor {
        fn enabled(&self) -> bool {
            true
        }

        fn observe(&self, _: &str, _: &RateLimitSnapshot) {}

        fn admission<'a>(
            &'a self,
            payer: &'a str,
        ) -> Pin<Box<dyn Future<Output = Admission> + Send + 'a>> {
            assert_eq!(payer, ":account_id");
            Box::pin(async { Admission::Finish { percent: 9 } })
        }
    }

    #[tokio::test]
    async fn root_warns_for_grandchild_not_unrelated_chat() -> anyhow::Result<()> {
        let mut oai = Box::pin(crate::config::test_config()).await;
        oai.model_provider.base_url = Some("http://127.0.0.1:1/v1".to_string());
        oai.chatgpt_base_url = "http://127.0.0.1:1".to_string();
        let manager = ThreadManager::with_models_provider_for_tests(
            CodexAuth::create_dummy_chatgpt_auth_for_testing(),
            oai.model_provider.clone(),
        );
        let reserve: Arc<dyn WeeklyReserve> = Arc::new(NearFloor);
        manager
            .auth_manager()
            .bind_weekly_reserve(Arc::downgrade(&reserve));
        let mut other = oai.clone();
        other.model_provider_id = "ollama".to_string();
        other.model_provider = other.model_providers["ollama"].clone();
        other.model_provider.base_url = Some("http://127.0.0.1:1/v1".to_string());
        let root = Box::pin(manager.start_thread(StartThreadOptions::new(other.clone()))).await?;
        let unrelated =
            Box::pin(manager.start_thread(StartThreadOptions::new(oai.clone()))).await?;
        let parent = &root.thread.session;
        let turn = parent.new_default_turn().await;
        assert_eq!(current_notice(parent, &turn).await, None);
        let child = |id, depth, config| StartThreadOptions {
            session_source: Some(SessionSource::SubAgent(SubAgentSource::ThreadSpawn {
                parent_thread_id: id,
                depth,
                agent_path: None,
                agent_nickname: None,
                agent_role: None,
            })),
            ..StartThreadOptions::new(config)
        };
        let middle = Box::pin(manager.start_thread(child(root.thread_id, 1, other))).await?;
        let leaf = Box::pin(manager.start_thread(child(middle.thread_id, 2, oai))).await?;
        let gpt = &leaf.thread.session;
        assert_eq!(
            current_notice(gpt, gpt.new_default_turn().await.as_ref()).await,
            Some(Notice::Finish(9))
        );
        assert_eq!(
            current_notice(parent, &turn).await,
            Some(Notice::Descendants)
        );
        let client = &unrelated.thread.session.services.model_client;
        let captured = client
            .auth_manager()
            .unwrap()
            .capture_job_source()?
            .credentials();
        let policy = captured.weekly_reserve().expect("captured policy");
        let payer = captured
            .auth_cached()
            .unwrap()
            .personal_account_id()
            .expect("captured payer");
        assert_eq!(
            policy.admission(&payer).await,
            Admission::Finish { percent: 9 }
        );
        Ok(())
    }
}
