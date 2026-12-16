//! Rewind branches use immutable paginated rollout prefixes, not logical thread forks.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;

use codex_protocol::ThreadId;
use codex_protocol::protocol::HistoryPosition;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_rollout::StateDbHandle;
use codex_state::ThreadMetadata;
use codex_state::thread_rewind::RewindBranch;
use codex_state::thread_rewind::RewindBranchRecord;
use codex_state::thread_rewind::RewindCatalog;
use codex_state::thread_rewind::RewindCutover;
use codex_state::thread_rewind::RewindCutoverResult;
use codex_state::thread_rewind::RewindPending;
use codex_state::thread_rewind::RewindPrompt;
use codex_state::thread_rewind::RewindRollout;

use super::LocalThreadStore;
use super::history_revision;
use super::paginated_fork;
use super::revert_thread::create_replacement_recorder;
use super::rollout_lineage::RolloutLineage;
use super::rollout_lineage::managed_rollout_path;
use super::thread_history;
use crate::ForkBoundary;
use crate::ItemPage;
use crate::ListItemsParams;
use crate::ListTurnsParams;
use crate::RewindAlternative;
use crate::RewindBranchId;
use crate::RewindEditParams;
use crate::RewindHead;
use crate::RewindSelection;
use crate::RewindSplit;
use crate::RewindTree;
use crate::ThreadStoreError;
use crate::ThreadStoreResult;
use crate::TurnPage;

mod admission;
pub(super) use admission::RewindWatch;
pub(super) use admission::is_opening_user_boundary;
pub(super) use admission::observe_user_prompt;
pub(super) use admission::recover_before_resume;

struct Snapshot {
    db: StateDbHandle,
    metadata: ThreadMetadata,
    catalog: RewindCatalog,
    active: RewindHead,
}

struct EditBoundary {
    original: RewindPrompt,
    base: Option<HistoryPosition>,
}

impl Snapshot {
    async fn read(store: &LocalThreadStore, thread_id: ThreadId) -> ThreadStoreResult<Self> {
        let db = state(store).await?;
        let metadata = metadata(&db, thread_id).await?;
        let catalog = db.read_rewind_catalog(thread_id).await.map_err(internal)?;
        let active = current_head(&metadata, catalog.generation).await?;
        let known_head = if let Some(pending) = &catalog.pending {
            pending.rollout.id == active.leaf.0
        } else {
            catalog.branches.is_empty()
                || catalog
                    .branches
                    .iter()
                    .any(|entry| entry.branch.rollout().id == active.leaf.0)
        };
        if !known_head {
            return Err(conflict(thread_id));
        }
        Ok(Self {
            db,
            metadata,
            catalog,
            active,
        })
    }

    fn check_head(&self, expected: &RewindHead) -> ThreadStoreResult<()> {
        if &self.active != expected {
            return Err(conflict(self.metadata.id));
        }
        Ok(())
    }

    async fn path(
        &self,
        store: &LocalThreadStore,
        leaf: RewindBranchId,
    ) -> ThreadStoreResult<PathBuf> {
        if leaf == self.active.leaf {
            return branch_path(store, self.metadata.id, leaf.0, &self.metadata.rollout_path).await;
        }
        let branch = self
            .catalog
            .branches
            .iter()
            .find(|record| record.branch.rollout().id == leaf.0)
            .ok_or_else(|| unknown_branch(self.metadata.id, leaf))?;
        branch_path(
            store,
            self.metadata.id,
            leaf.0,
            &branch.branch.rollout().path,
        )
        .await
    }

    async fn move_head(&self, action: RewindCutover<'_>) -> ThreadStoreResult<()> {
        match self
            .db
            .cutover_rewind_head(
                self.metadata.id,
                &self.metadata.rollout_path,
                self.catalog.generation,
                action,
            )
            .await
            .map_err(internal)?
        {
            RewindCutoverResult::Changed => Ok(()),
            RewindCutoverResult::Stale => Err(conflict(self.metadata.id)),
            RewindCutoverResult::Queued => Err(queued(self.metadata.id)),
        }
    }

    async fn ensure_no_pending_input(&self) -> ThreadStoreResult<()> {
        if self
            .db
            .has_pending_rewind_input(self.metadata.id)
            .await
            .map_err(internal)?
        {
            return Err(queued(self.metadata.id));
        }
        Ok(())
    }

    fn ensure_mutable(&self) -> ThreadStoreResult<()> {
        if self.metadata.archived_at.is_some() {
            return Err(ThreadStoreError::InvalidRequest {
                message: format!("thread {} is archived", self.metadata.id),
            });
        }
        Ok(())
    }
}

pub(crate) async fn read(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    leaf: Option<RewindBranchId>,
) -> ThreadStoreResult<RewindTree> {
    let _writer = store.live_writer_locks.lock(thread_id).await;
    let snapshot = Snapshot::read(store, thread_id).await?;
    let leaf = leaf.unwrap_or(snapshot.active.leaf);
    let path = snapshot.path(store, leaf).await?;
    let latest = latest_leaf(&snapshot);
    let splits = split_projection(store, &snapshot, path).await?;
    Ok(RewindTree {
        selection: RewindSelection {
            leaf,
            head: snapshot.active,
        },
        latest,
        splits,
    })
}

pub(super) async fn selected_path(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    leaf: RewindBranchId,
) -> ThreadStoreResult<PathBuf> {
    let db = state(store).await?;
    let metadata = metadata(&db, thread_id).await?;
    let stored_path = if codex_rollout::rollout_id_from_path(&metadata.rollout_path) == Some(leaf.0)
    {
        metadata.rollout_path
    } else {
        db.rewind_branch_path(thread_id, leaf.0)
            .await
            .map_err(internal)?
            .ok_or_else(|| unknown_branch(thread_id, leaf))?
    };
    branch_path(store, thread_id, leaf.0, &stored_path).await
}

pub(crate) async fn list_turns(
    store: &LocalThreadStore,
    params: ListTurnsParams,
    leaf: RewindBranchId,
    anchor_turn_id: Option<String>,
) -> ThreadStoreResult<TurnPage> {
    thread_history::list_branch_turns(store, params, leaf, anchor_turn_id.as_deref()).await
}

pub(crate) async fn list_items(
    store: &LocalThreadStore,
    params: ListItemsParams,
    leaf: RewindBranchId,
) -> ThreadStoreResult<ItemPage> {
    thread_history::list_branch_items(store, params, leaf).await
}

pub(crate) async fn validate_checkout(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    selection: RewindSelection,
) -> ThreadStoreResult<()> {
    let _writer = store.live_writer_locks.lock(thread_id).await;
    refresh_admission(store, thread_id).await?;
    let snapshot = Snapshot::read(store, thread_id).await?;
    snapshot.ensure_mutable()?;
    snapshot.check_head(&selection.head)?;
    if selection.leaf != snapshot.active.leaf {
        snapshot.ensure_no_pending_input().await?;
    }
    snapshot.path(store, selection.leaf).await?;
    Ok(())
}

pub(crate) async fn checkout(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    selection: RewindSelection,
) -> ThreadStoreResult<()> {
    let _lifecycle = store.live_writer_locks.lock_lifecycle(thread_id).await;
    let _writer = store.live_writer_locks.lock(thread_id).await;
    store.ensure_live_recorder_absent(thread_id).await?;
    let _writer_lock = store.acquire_writer_lock(thread_id)?;
    refresh_admission(store, thread_id).await?;
    let snapshot = Snapshot::read(store, thread_id).await?;
    snapshot.ensure_mutable()?;
    snapshot.check_head(&selection.head)?;
    if selection.leaf == snapshot.active.leaf {
        return Ok(());
    }
    let target = snapshot.path(store, selection.leaf).await?;
    checkout_path(&snapshot, selection.leaf, target).await
}

fn latest_leaf(snapshot: &Snapshot) -> RewindBranchId {
    snapshot
        .catalog
        .branches
        .iter()
        .max_by_key(|record| record.last_used)
        .map_or(snapshot.active.leaf, |record| {
            RewindBranchId(record.branch.rollout().id)
        })
}

async fn checkout_path(
    snapshot: &Snapshot,
    leaf: RewindBranchId,
    target: PathBuf,
) -> ThreadStoreResult<()> {
    let watch_offset = if leaf == latest_leaf(snapshot) {
        None
    } else {
        let path = target.clone();
        Some(
            tokio::task::spawn_blocking(move || codex_rollout::rollout_logical_len(&path))
                .await
                .map_err(internal)?
                .map_err(internal)?,
        )
    };
    snapshot
        .move_head(RewindCutover::Checkout {
            path: &target,
            watch_offset,
        })
        .await
}

pub(crate) async fn validate_edit(
    store: &LocalThreadStore,
    params: RewindEditParams,
) -> ThreadStoreResult<()> {
    let thread_id = params.thread_id;
    let _writer = store.live_writer_locks.lock(thread_id).await;
    refresh_admission(store, thread_id).await?;
    let snapshot = Snapshot::read(store, thread_id).await?;
    snapshot.ensure_mutable()?;
    snapshot.check_head(&params.selection.head)?;
    snapshot.ensure_no_pending_input().await?;
    edit_boundary(store, &snapshot, &params).await?;
    Ok(())
}

pub(crate) async fn begin_edit(
    store: &LocalThreadStore,
    params: RewindEditParams,
) -> ThreadStoreResult<()> {
    let thread_id = params.thread_id;
    let _lifecycle = store.live_writer_locks.lock_lifecycle(thread_id).await;
    let _writer = store.live_writer_locks.lock(thread_id).await;
    store.ensure_live_recorder_absent(thread_id).await?;
    let writer_lock = store.acquire_writer_lock(thread_id)?;
    refresh_admission(store, thread_id).await?;
    let snapshot = Snapshot::read(store, thread_id).await?;
    snapshot.ensure_mutable()?;
    snapshot.check_head(&params.selection.head)?;
    snapshot.ensure_no_pending_input().await?;
    let EditBoundary { original, base } = edit_boundary(store, &snapshot, &params).await?;
    let source_path = snapshot.path(store, params.selection.leaf).await?;
    let mut meta = codex_rollout::read_session_meta_line(&source_path)
        .await
        .map_err(internal)?
        .meta;
    let root = snapshot.catalog.branches.is_empty().then(|| RewindRollout {
        id: snapshot.active.leaf.0,
        path: snapshot.metadata.rollout_path.clone(),
        history_base: meta.history_base,
    });
    meta.creator_user_id = meta
        .creator_user_id
        .or(snapshot.metadata.creator_user_id.clone());
    meta.creator_account_id = meta
        .creator_account_id
        .or(snapshot.metadata.creator_account_id.clone());
    meta.multi_agent_version = params.multi_agent_version.or(meta.multi_agent_version);
    let cutoff = codex_rollout::forked_from_ordinal_exclusive(&meta, Some(&source_path))
        .map(|end| end.min(base.map_or(0, |pos| pos.end_ordinal_exclusive)));
    let rollout_id = ThreadId::new();
    // Keep the interprocess writer lock until after the pointer transaction.
    let recorder =
        create_replacement_recorder(store, meta, rollout_id, base, cutoff, writer_lock.clone())
            .await?;
    let path = recorder.rollout_path().to_path_buf();
    recorder.persist().await.map_err(internal)?;
    recorder.shutdown().await.map_err(internal)?;
    sync_candidate(&path, thread_id).await?;
    let pending = RewindPending {
        rollout: RewindRollout {
            id: rollout_id,
            path,
            history_base: base,
        },
        original,
    };
    let result = snapshot
        .move_head(RewindCutover::Begin {
            root: root.as_ref(),
            pending: &pending,
        })
        .await;
    if matches!(result, Err(ThreadStoreError::Conflict { .. })) {
        remove_candidate(store, &pending.rollout.path).await?;
    }
    result
}

pub(super) async fn guard_legacy_revert(
    db: &StateDbHandle,
    thread_id: ThreadId,
) -> ThreadStoreResult<()> {
    if db.has_rewind_catalog(thread_id).await.map_err(internal)? {
        return Err(ThreadStoreError::InvalidRequest {
            message: format!(
                "thread {thread_id} has rewind branches; use thread/branches/checkout"
            ),
        });
    }
    Ok(())
}

pub(crate) async fn guard_legacy(
    store: &LocalThreadStore,
    thread_id: ThreadId,
) -> ThreadStoreResult<()> {
    guard_legacy_revert(&state(store).await?, thread_id).await
}

async fn edit_boundary(
    store: &LocalThreadStore,
    snapshot: &Snapshot,
    params: &RewindEditParams,
) -> ThreadStoreResult<EditBoundary> {
    let path = snapshot.path(store, params.selection.leaf).await?;
    let lineage = store
        .resolve_rollout_lineage(params.thread_id, Some(path))
        .await?;
    lineage
        .read_with_fallback(store, |lineage| async move {
            for part in lineage.segments() {
                super::thread_history_materialization::materialize_to_sqlite_with_reads(
                    store,
                    part.rollout_id(),
                    &part.rollout_path,
                    &lineage.reads,
                )
                .await?;
            }
            let visible = lineage.for_history_page().await?;
            let pool = store.thread_history_db().await?;
            let turn =
                thread_history::find_source_turn(pool, &visible, &params.before_turn_id).await?;
            let item_id =
                turn.first_user_item_id
                    .ok_or_else(|| ThreadStoreError::InvalidRequest {
                        message: format!(
                            "turn {} has no opening user prompt",
                            params.before_turn_id
                        ),
                    })?;
            if item_id != params.before_item_id {
                return Err(not_opening_prompt(params));
            }
            let part = visible
                .segments()
                .iter()
                .find(|part| part.rollout_id() == turn.rollout_id)
                .ok_or_else(|| not_opening_prompt(params))?;
            let until = part
                .end_ordinal()
                .map(i64::try_from)
                .transpose()
                .map_err(internal)?;
            let contains_item = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM thread_items WHERE thread_id = ?1
                    AND turn_id = ?2 AND item_id = ?3 AND rollout_ordinal >= ?4
                    AND (?5 IS NULL OR updated_at_ordinal < ?5)
                    AND (item_type = 'userMessage' OR
                        (item_type = '' AND json_extract(item_json, '$.type') = 'userMessage')))",
            )
            .bind(turn.rollout_id.to_string())
            .bind(&params.before_turn_id)
            .bind(&item_id)
            .bind(i64::try_from(part.start_ordinal()).map_err(internal)?)
            .bind(until)
            .fetch_one(pool)
            .await
            .map_err(internal)?;
            if !contains_item {
                return Err(not_opening_prompt(params));
            }
            let offset = turn
                .rollout_byte_offset
                .and_then(|offset| u64::try_from(offset).ok())
                .ok_or_else(|| not_opening_prompt(params))?;
            let path = part.rollout_path.clone();
            let turn_id = params.before_turn_id.clone();
            let matches = tokio::task::spawn_blocking(move || {
                let reader = codex_rollout::open_rollout_seekable_reader(&path, || false)
                    .map_err(internal)?;
                is_opening_user_boundary(&mut std::io::BufReader::new(reader), offset, &turn_id)
            })
            .await
            .map_err(internal)??;
            if !matches {
                return Err(not_opening_prompt(params));
            }
            let original = snapshot
                .catalog
                .branches
                .iter()
                .find_map(|record| {
                    let RewindBranch::Alternative { fork, .. } = &record.branch else {
                        return None;
                    };
                    (fork.replacement.rollout_id == turn.rollout_id
                        && fork.replacement.turn_id == params.before_turn_id
                        && fork.replacement.item_id == item_id)
                        .then(|| fork.original.clone())
                })
                .map_or_else(
                    || {
                        Ok::<_, ThreadStoreError>(RewindPrompt {
                            rollout_id: turn.rollout_id,
                            turn_id: params.before_turn_id.clone(),
                            item_id,
                            ordinal: u64::try_from(turn.rollout_ordinal).map_err(internal)?,
                        })
                    },
                    Ok,
                )?;
            let base = paginated_fork::history_base_at_boundary(
                store,
                params.thread_id,
                &ForkBoundary::BeforeTurn(params.before_turn_id.clone()),
                &lineage,
            )
            .await?;
            Ok(EditBoundary { original, base })
        })
        .await
}

async fn split_projection(
    store: &LocalThreadStore,
    snapshot: &Snapshot,
    selected_path: PathBuf,
) -> ThreadStoreResult<Vec<RewindSplit>> {
    let [root, _second, ..] = snapshot.catalog.branches.as_slice() else {
        return Ok(Vec::new());
    };
    let owner = snapshot.metadata.id;
    let root_path = snapshot
        .path(store, RewindBranchId(root.branch.rollout().id))
        .await?;
    let same_path = selected_path == root_path;
    let selected = store
        .resolve_rollout_lineage(owner, Some(selected_path))
        .await?;
    let separate_root = if same_path {
        None
    } else {
        Some(
            store
                .resolve_rollout_lineage(owner, Some(root_path))
                .await?,
        )
    };
    let page = selected.for_history_page().await?;
    let visible = page
        .segments()
        .iter()
        .map(|segment| (segment.rollout_id(), segment))
        .collect::<HashMap<_, _>>();
    let mut groups: HashMap<&RewindPrompt, Vec<&RewindPrompt>> = HashMap::new();
    for record in &snapshot.catalog.branches {
        if let RewindBranch::Alternative { fork, .. } = &record.branch {
            groups
                .entry(&fork.original)
                .or_insert_with(|| vec![&fork.original])
                .push(&fork.replacement);
        }
    }
    let leaves = default_leaves(
        &snapshot.catalog.branches,
        separate_root.as_ref().unwrap_or(&selected),
        groups.values().flatten().copied(),
    );
    let mut splits = Vec::new();
    for prompts in groups.into_values() {
        // The catalog alone is not authority to show an invisible inherited prefix.
        let Some(current) = prompts.iter().find(|prompt| {
            visible
                .get(&prompt.rollout_id)
                .is_some_and(|segment| segment.contains(prompt.ordinal))
        }) else {
            continue;
        };
        let mut alternatives = Vec::with_capacity(prompts.len());
        for prompt in prompts.iter().copied() {
            let &leaf = leaves.get(prompt).ok_or_else(|| {
                internal(format!(
                    "rewind prompt {} has no admitted branch",
                    prompt.item_id
                ))
            })?;
            alternatives.push(RewindAlternative {
                leaf,
                turn_id: prompt.turn_id.clone(),
                item_id: prompt.item_id.clone(),
            });
        }
        splits.push((
            current.ordinal,
            RewindSplit {
                turn_id: current.turn_id.clone(),
                item_id: current.item_id.clone(),
                alternatives,
            },
        ));
    }
    splits.sort_unstable_by_key(|(ordinal, _)| *ordinal);
    Ok(splits.into_iter().map(|(_, split)| split).collect())
}

/// Process leaves newest first. A prompt's first claimant is its default
/// continuation. A later visit may reach farther into the same rollout,
/// but never changes what *that rollout* inherited. Consume its parent
/// edge on first use: each edge and each prompt is taken at most once.
fn default_leaves<'a>(
    records: &[RewindBranchRecord],
    root: &RolloutLineage,
    prompts: impl Iterator<Item = &'a RewindPrompt>,
) -> HashMap<&'a RewindPrompt, RewindBranchId> {
    let mut pending: HashMap<_, Vec<_>> = HashMap::new();
    for prompt in prompts {
        pending.entry(prompt.rollout_id).or_default().push(prompt);
    }
    for group in pending.values_mut() {
        group.sort_unstable_by_key(|prompt| std::cmp::Reverse(prompt.ordinal));
    }

    // A chat that was itself forked can have prompts in rollouts that
    // predate its branch catalog. They form the root's immutable prefix.
    let mut parents = HashMap::new();
    for [parent, child] in root.segments().array_windows() {
        if let Some(end) = parent.end {
            if let Some(group) = pending.get_mut(&parent.rollout_id()) {
                group.retain(|prompt| parent.contains(prompt.ordinal));
            }
            parents.insert(child.rollout_id(), end);
        }
    }
    let mut leaves = Vec::with_capacity(records.len());
    for record in records {
        let rollout = record.branch.rollout();
        if let Some(base) = rollout.history_base {
            parents.insert(rollout.id, base);
        }
        leaves.push(record);
    }
    leaves.sort_unstable_by_key(|record| std::cmp::Reverse(record.last_used));

    let mut winners = HashMap::new();
    for record in leaves {
        let leaf = RewindBranchId(record.branch.rollout().id);
        let mut id = leaf.0;
        let mut end = None;
        loop {
            if let Some(group) = pending.get_mut(&id) {
                while let Some(prompt) =
                    group.pop_if(|prompt| end.is_none_or(|cut| prompt.ordinal < cut))
                {
                    winners.insert(prompt, leaf);
                }
            }
            let Some(parent) = parents.remove(&id) else {
                break;
            };
            id = parent.thread_id;
            end = Some(parent.end_ordinal_exclusive);
        }
    }
    winners
}

async fn refresh_admission(store: &LocalThreadStore, thread_id: ThreadId) -> ThreadStoreResult<()> {
    let db = state(store).await?;
    if db
        .rewind_watch(thread_id)
        .await
        .map_err(internal)?
        .is_some()
    {
        let metadata = metadata(&db, thread_id).await?;
        let id = codex_rollout::rollout_id_from_path(&metadata.rollout_path)
            .ok_or_else(|| conflict(thread_id))?;
        let path = branch_path(store, thread_id, id, &metadata.rollout_path).await?;
        observe_user_prompt(store, thread_id, &path).await?;
    }
    Ok(())
}

async fn state(store: &LocalThreadStore) -> ThreadStoreResult<StateDbHandle> {
    store.state_db().await.ok_or(ThreadStoreError::Unsupported {
        operation: "rewind_tree",
    })
}

async fn metadata(db: &StateDbHandle, thread_id: ThreadId) -> ThreadStoreResult<ThreadMetadata> {
    let metadata = db
        .get_thread(thread_id)
        .await
        .map_err(internal)?
        .ok_or(ThreadStoreError::ThreadNotFound { thread_id })?;
    if metadata.history_mode != ThreadHistoryMode::Paginated {
        return Err(ThreadStoreError::Unsupported {
            operation: "rewind_tree",
        });
    }
    Ok(metadata)
}

async fn current_head(metadata: &ThreadMetadata, generation: i64) -> ThreadStoreResult<RewindHead> {
    let leaf = codex_rollout::rollout_id_from_path(&metadata.rollout_path)
        .ok_or_else(|| conflict(metadata.id))?;
    let revision = history_revision::read(&metadata.rollout_path)
        .await
        .ok_or_else(|| conflict(metadata.id))?;
    Ok(RewindHead {
        leaf: RewindBranchId(leaf),
        revision: format!("{generation}:{revision}"),
    })
}

async fn branch_path(
    store: &LocalThreadStore,
    thread_id: ThreadId,
    id: ThreadId,
    recorded_path: &Path,
) -> ThreadStoreResult<PathBuf> {
    let file_name = recorded_path
        .file_name()
        .ok_or_else(|| conflict(thread_id))?;
    let archived_path = store
        .config
        .codex_home
        .join(codex_rollout::ARCHIVED_SESSIONS_SUBDIR)
        .join(file_name);
    for candidate in [recorded_path, archived_path.as_path()] {
        if let Some(path) = managed_rollout_path(store, candidate).await
            && codex_rollout::rollout_id_from_path(&path) == Some(id)
            && codex_rollout::read_session_meta_line(&path)
                .await
                .is_ok_and(|line| {
                    line.meta.id == thread_id
                        && line.meta.history_mode == ThreadHistoryMode::Paginated
                })
        {
            return Ok(path);
        }
    }
    Err(unknown_branch(thread_id, RewindBranchId(id)))
}

async fn sync_candidate(path: &Path, thread_id: ThreadId) -> ThreadStoreResult<()> {
    let physical = codex_rollout::existing_rollout_path(path)
        .await
        .ok_or_else(|| conflict(thread_id))?;
    // A durable SQLite pointer must not outlive either the header or its directory entry.
    tokio::fs::File::open(&physical)
        .await
        .map_err(internal)?
        .sync_all()
        .await
        .map_err(internal)?;
    let parent = physical.parent().ok_or_else(|| conflict(thread_id))?;
    tokio::fs::File::open(parent)
        .await
        .map_err(internal)?
        .sync_all()
        .await
        .map_err(internal)
}

async fn remove_candidate(store: &LocalThreadStore, path: &Path) -> ThreadStoreResult<()> {
    if let Some(path) = managed_rollout_path(store, path).await {
        match tokio::fs::remove_file(path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(internal(error)),
        }
    }
    Ok(())
}

fn queued(thread_id: ThreadId) -> ThreadStoreError {
    ThreadStoreError::Conflict {
        message: format!("thread {thread_id} has pending input; cannot switch rewind branches"),
    }
}

fn not_opening_prompt(params: &RewindEditParams) -> ThreadStoreError {
    ThreadStoreError::InvalidRequest {
        message: format!(
            "item {} is not the visible opening user prompt of turn {}",
            params.before_item_id, params.before_turn_id,
        ),
    }
}

fn conflict(thread_id: ThreadId) -> ThreadStoreError {
    ThreadStoreError::Conflict {
        message: format!("rewind head of thread {thread_id} changed"),
    }
}

fn unknown_branch(thread_id: ThreadId, leaf: RewindBranchId) -> ThreadStoreError {
    ThreadStoreError::InvalidRequest {
        message: format!("unknown rewind branch {} for thread {thread_id}", leaf.0),
    }
}

fn internal(error: impl std::fmt::Display) -> ThreadStoreError {
    ThreadStoreError::Internal {
        message: error.to_string(),
    }
}
