use codex_protocol::ThreadId;
use codex_protocol::protocol::MultiAgentVersion;
use serde::Deserialize;
use serde::Serialize;

use crate::ItemPage;
use crate::ListItemsParams;
use crate::ListTurnsParams;
use crate::LocalThreadStore;
use crate::ThreadStore;
use crate::ThreadStoreError;
use crate::ThreadStoreFuture;
use crate::ThreadStoreResult;
use crate::TurnPage;
use crate::local::rewind_tree;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RewindBranchId(pub ThreadId);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindHead {
    pub leaf: RewindBranchId,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindSelection {
    pub leaf: RewindBranchId,
    pub head: RewindHead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindAlternative {
    pub leaf: RewindBranchId,
    pub turn_id: String,
    pub item_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindSplit {
    pub turn_id: String,
    pub item_id: String,
    pub alternatives: Vec<RewindAlternative>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindTree {
    pub selection: RewindSelection,
    pub latest: RewindBranchId,
    pub splits: Vec<RewindSplit>,
}

#[derive(Clone, Debug)]
pub struct RewindEditParams {
    pub thread_id: ThreadId,
    pub selection: RewindSelection,
    pub before_turn_id: String,
    pub before_item_id: String,
    pub multi_agent_version: Option<MultiAgentVersion>,
}

pub trait RewindThreadStore: ThreadStore {
    fn read_rewind_tree(
        &self,
        thread_id: ThreadId,
        leaf: Option<RewindBranchId>,
    ) -> ThreadStoreFuture<'_, RewindTree> {
        Box::pin(async move { rewind_tree::read(local(self)?, thread_id, leaf).await })
    }

    fn guard_legacy_revert(&self, thread_id: ThreadId) -> ThreadStoreFuture<'_, ()> {
        Box::pin(async move { rewind_tree::guard_legacy(local(self)?, thread_id).await })
    }

    fn list_branch_turns(
        &self,
        params: ListTurnsParams,
        leaf: RewindBranchId,
        anchor_turn_id: Option<String>,
    ) -> ThreadStoreFuture<'_, TurnPage> {
        Box::pin(async move {
            rewind_tree::list_turns(local(self)?, params, leaf, anchor_turn_id).await
        })
    }

    fn list_branch_items(
        &self,
        params: ListItemsParams,
        leaf: RewindBranchId,
    ) -> ThreadStoreFuture<'_, ItemPage> {
        Box::pin(async move { rewind_tree::list_items(local(self)?, params, leaf).await })
    }

    fn validate_rewind_checkout(
        &self,
        thread_id: ThreadId,
        selection: RewindSelection,
    ) -> ThreadStoreFuture<'_, ()> {
        Box::pin(
            async move { rewind_tree::validate_checkout(local(self)?, thread_id, selection).await },
        )
    }

    fn checkout_rewind_branch(
        &self,
        thread_id: ThreadId,
        selection: RewindSelection,
    ) -> ThreadStoreFuture<'_, ()> {
        Box::pin(async move { rewind_tree::checkout(local(self)?, thread_id, selection).await })
    }

    fn validate_rewind_edit(&self, params: RewindEditParams) -> ThreadStoreFuture<'_, ()> {
        Box::pin(async move { rewind_tree::validate_edit(local(self)?, params).await })
    }

    fn begin_rewind_edit(&self, params: RewindEditParams) -> ThreadStoreFuture<'_, ()> {
        Box::pin(async move { rewind_tree::begin_edit(local(self)?, params).await })
    }
}

impl<T: ThreadStore + ?Sized> RewindThreadStore for T {}

fn local(store: &(impl ThreadStore + ?Sized)) -> ThreadStoreResult<&LocalThreadStore> {
    store
        .as_any()
        .downcast_ref()
        .ok_or(ThreadStoreError::Unsupported {
            operation: "rewind_tree",
        })
}
