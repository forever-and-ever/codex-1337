use std::collections::BTreeSet;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use codex_config::tool_gates::ToolGates;
use codex_protocol::ThreadId;
use codex_rollout::state_db::StateDbHandle;
use codex_state::ToolGateSkillReceipt;
use codex_thread_store::PersistContext;
use tokio::sync::Semaphore;

use super::Session;

pub(crate) enum ToolGateParent {
    Durable {
        thread: ThreadId,
        state: StateDbHandle,
    },
    Ephemeral(Arc<EphemeralToolGates>),
}

pub(crate) struct EphemeralToolGates {
    thread: ThreadId,
    tree: Arc<EphemeralTree>,
}

struct EphemeralTree {
    // Mutations reserve one writer across SQLite; readers only hold the state lock
    // long enough to take a snapshot of the in-memory grants.
    writer: Semaphore,
    state: Mutex<EphemeralTreeState>,
}

struct EphemeralTreeState {
    uplink: Option<Arc<ToolGateSkillReceipt>>,
    branches_state: Option<StateDbHandle>,
    nodes: HashMap<ThreadId, EphemeralNode>,
}

#[derive(Default)]
struct EphemeralNode {
    parent: Option<ThreadId>,
    skills: BTreeSet<String>,
    ephemeral_children: Vec<ThreadId>,
    durable_children: Vec<ThreadId>,
}

impl Session {
    pub(crate) async fn initialize_tool_gate_lineage(
        &self,
        parent: Option<&ToolGateParent>,
        configured_gates: &ToolGates,
    ) -> Result<()> {
        match self
            .register_tool_gate_lineage(parent, configured_gates)
            .await
        {
            Err(error) if configured_gates.is_empty() => {
                tracing::warn!(thread_id = %self.thread_id(), %error, "could not register optional tool gate lineage");
                Ok(())
            }
            result => result,
        }
    }

    async fn register_tool_gate_lineage(
        &self,
        parent: Option<&ToolGateParent>,
        configured_gates: &ToolGates,
    ) -> Result<()> {
        let thread = self.thread_id();
        if self.live_thread().is_none() {
            let gates = match parent {
                Some(ToolGateParent::Ephemeral(parent)) => {
                    parent.register_ephemeral_child(thread).await?
                }
                Some(ToolGateParent::Durable {
                    state,
                    thread: source,
                }) => EphemeralToolGates::new(
                    thread,
                    Some(state.observe_tool_gate_skills(*source).await?),
                ),
                None => EphemeralToolGates::new(thread, /*uplink*/ None),
            };
            self.services.thread_extension_data.insert(gates);
        } else if let (Some(state), Some(parent)) = (&self.services.state_db, parent) {
            if configured_gates.is_empty() {
                // Leave an unconfigured deferred writer lazy. Only opt in when startup
                // has already created the canonical rows through its normal history path.
                if state.get_thread(thread).await?.is_none() {
                    return Ok(());
                }
                if let ToolGateParent::Durable { thread: source, .. } = parent
                    && state.get_thread(*source).await?.is_none()
                {
                    return Ok(());
                }
            } else if state.get_thread(thread).await?.is_none() {
                self.try_ensure_rollout_materialized(PersistContext::Standard)
                    .await?;
            }
            match parent {
                ToolGateParent::Durable {
                    state: parent_state,
                    thread: source,
                } => {
                    check_same_state(state, parent_state)?;
                    state
                        .register_tool_gate_child(Some(*source), thread, &BTreeSet::new())
                        .await?;
                }
                ToolGateParent::Ephemeral(parent) => {
                    parent.register_durable_child(state, thread).await?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn ephemeral_tool_gates(&self) -> Option<Arc<EphemeralToolGates>> {
        self.services
            .thread_extension_data
            .get::<EphemeralToolGates>()
    }

    pub(super) fn release_ephemeral_tool_gates(&self) {
        self.services
            .thread_extension_data
            .remove::<EphemeralToolGates>();
    }

    pub(crate) async fn activate_tool_gate_skills(&self, skills: &BTreeSet<String>) -> Result<()> {
        if skills.is_empty() {
            return Ok(());
        }
        if let Some(gates) = self.ephemeral_tool_gates() {
            return gates.activate(skills).await;
        }
        let state = self
            .services
            .state_db
            .as_ref()
            .context("sticky tool gates require local thread state")?;
        self.try_ensure_rollout_materialized(PersistContext::Standard)
            .await?;
        state
            .activate_tool_gate_skills(self.thread_id(), skills)
            .await
    }

    pub(crate) async fn tool_gate_skills(&self) -> Result<BTreeSet<String>> {
        if let Some(gates) = self.ephemeral_tool_gates() {
            return gates.skills().await;
        }
        if let Some(state) = &self.services.state_db {
            return state.tool_gate_skills(self.thread_id()).await;
        }
        Ok(BTreeSet::new())
    }
}

impl EphemeralToolGates {
    fn new(thread: ThreadId, uplink: Option<ToolGateSkillReceipt>) -> Self {
        Self {
            thread,
            tree: Arc::new(EphemeralTree {
                writer: Semaphore::new(/*permits*/ 1),
                state: Mutex::new(EphemeralTreeState {
                    uplink: uplink.map(Arc::new),
                    branches_state: None,
                    nodes: HashMap::from([(thread, EphemeralNode::default())]),
                }),
            }),
        }
    }

    async fn register_ephemeral_child(&self, child: ThreadId) -> Result<Self> {
        let _writer = self.tree.writer.acquire().await?;
        let mut tree = self.tree.lock();
        ensure!(
            !tree.nodes.contains_key(&child),
            "duplicate ephemeral tool gate child {child}"
        );
        tree.nodes
            .get_mut(&self.thread)
            .context("missing ephemeral tool gate parent")?
            .ephemeral_children
            .push(child);
        tree.nodes.insert(
            child,
            EphemeralNode {
                parent: Some(self.thread),
                ..EphemeralNode::default()
            },
        );
        Ok(Self {
            thread: child,
            tree: Arc::clone(&self.tree),
        })
    }

    async fn register_durable_child(&self, state: &StateDbHandle, child: ThreadId) -> Result<()> {
        let _writer = self.tree.writer.acquire().await?;
        let (mut skills, uplink) = {
            let tree = self.tree.lock();
            if let Some(existing) = &tree.branches_state {
                check_same_state(state, existing)?;
            }
            (tree.local_skills(self.thread)?, tree.uplink.clone())
        };
        let anchor = if let Some(uplink) = uplink {
            check_same_state(state, uplink.state())?;
            let anchor = state
                .get_thread(uplink.thread())
                .await?
                .map(|_| uplink.thread());
            skills.extend(uplink.skills().await?);
            anchor
        } else {
            None
        };
        state
            .register_tool_gate_child(anchor, child, &skills)
            .await?;
        let mut tree = self.tree.lock();
        tree.branches_state.get_or_insert_with(|| Arc::clone(state));
        tree.nodes
            .get_mut(&self.thread)
            .context("missing ephemeral tool gate parent")?
            .durable_children
            .push(child);
        Ok(())
    }

    async fn activate(&self, skills: &BTreeSet<String>) -> Result<()> {
        let _writer = self.tree.writer.acquire().await?;
        let (durable_children, state) = {
            let tree = self.tree.lock();
            let state = tree
                .uplink
                .as_deref()
                .map(ToolGateSkillReceipt::state)
                .or(tree.branches_state.as_ref())
                .cloned();
            (tree.durable_children(self.thread)?, state)
        };
        if !durable_children.is_empty() {
            state
                .context("durable grants are unavailable")?
                .activate_tool_gate_skills_in_branches(&durable_children, skills)
                .await?;
        }
        self.tree
            .lock()
            .nodes
            .get_mut(&self.thread)
            .context("missing ephemeral tool gate node")?
            .skills
            .extend(skills.iter().cloned());
        Ok(())
    }

    async fn skills(&self) -> Result<BTreeSet<String>> {
        let (mut skills, uplink) = {
            let tree = self.tree.lock();
            (tree.local_skills(self.thread)?, tree.uplink.clone())
        };
        if let Some(uplink) = uplink {
            skills.extend(uplink.skills().await?);
        }
        Ok(skills)
    }
}

impl EphemeralTree {
    fn lock(&self) -> MutexGuard<'_, EphemeralTreeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl EphemeralTreeState {
    fn durable_children(&self, thread: ThreadId) -> Result<Vec<ThreadId>> {
        let mut durable_children = Vec::new();
        let mut pending = vec![thread];
        while let Some(thread) = pending.pop() {
            let node = self
                .nodes
                .get(&thread)
                .context("missing ephemeral tool gate node")?;
            durable_children.extend(node.durable_children.iter().copied());
            pending.extend(node.ephemeral_children.iter().copied());
        }
        Ok(durable_children)
    }

    fn local_skills(&self, thread: ThreadId) -> Result<BTreeSet<String>> {
        let mut skills = BTreeSet::new();
        let mut cursor = Some(thread);
        while let Some(thread) = cursor {
            let node = self
                .nodes
                .get(&thread)
                .context("missing ephemeral tool gate node")?;
            skills.extend(node.skills.iter().cloned());
            cursor = node.parent;
        }
        Ok(skills)
    }
}

fn check_same_state(left: &StateDbHandle, right: &StateDbHandle) -> Result<()> {
    ensure!(
        left.sqlite().state_db_path() == right.sqlite().state_db_path(),
        "tool gate lineage crosses distinct state databases",
    );
    Ok(())
}
