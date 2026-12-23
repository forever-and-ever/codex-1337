//! Shared SQLite connection configuration.
//! New databases use DELETE on NFS and WAL elsewhere.
//! Writable pools preserve existing settings unless managed policy requires DELETE on NFS.
//! Startup retries SQLITE_BUSY and reports other errors to callers.
//! Schema version checks and migrations share one transaction and retry contention together.
//! The configured logs directory is created and locked only when opening its database.

#![expect(
    clippy::disallowed_methods,
    reason = "this is the centralized SQLite connection shim"
)]

use crate::DbTelemetry;
use crate::migrations::run_migrations;
use crate::runtime::recovery::RuntimeDbInitError;
use crate::telemetry;
use crate::telemetry::DbKind;
use codex_utils_absolute_path::AbsolutePathBuf;
use log::LevelFilter;
use sqlx::ConnectOptions;
use sqlx::Error;
use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::sqlite::SqlitePoolOptions;
use sqlx::sqlite::SqliteSynchronous;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::OnceCell;

mod busy_retry;
mod connection;
mod nfs;
mod queue_integrity;
mod validation;

pub use busy_retry::SqlitePoolWriteExt;
pub(crate) use busy_retry::SqliteWriteQueryExt;
pub use busy_retry::retry_on_busy;
use connection::JournalModePolicy;
use connection::connect_once;
use validation::SqliteQuickCheckManager;

const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const MEMORIES_DB_FILENAME: &str = "memories_1.sqlite";
const QUEUE_DB_FILENAME: &str = "queue_1.sqlite";
const STATE_DB_FILENAME: &str = "state_5.sqlite";
const THREAD_HISTORY_DB_FILENAME: &str = "thread_history_1.sqlite";

#[derive(Clone, Copy, Eq, PartialEq)]
enum RecoveryMode {
    BackupAndRebuild,
    Unavailable,
}

#[derive(Clone, Copy)]
struct RuntimeDbSpec {
    label: &'static str,
    filename: &'static str,
    kind: DbKind,
    open_phase: &'static str,
    migrate_phase: &'static str,
    recovery: RecoveryMode,
}

impl RuntimeDbSpec {
    fn path(self, sqlite: &SqliteConfig) -> PathBuf {
        sqlite.home().join(self.filename)
    }
}

const STATE_DB: RuntimeDbSpec = RuntimeDbSpec {
    label: "state DB",
    filename: STATE_DB_FILENAME,
    kind: DbKind::State,
    open_phase: "open_state",
    migrate_phase: "migrate_state",
    recovery: RecoveryMode::BackupAndRebuild,
};

const MEMORIES_DB: RuntimeDbSpec = RuntimeDbSpec {
    label: "memories DB",
    filename: MEMORIES_DB_FILENAME,
    kind: DbKind::Memories,
    open_phase: "open_memories",
    migrate_phase: "migrate_memories",
    recovery: RecoveryMode::BackupAndRebuild,
};

const MEMORIES_V2_DB: RuntimeDbSpec = RuntimeDbSpec {
    label: "memories v2 DB",
    filename: "memories_v2_1.sqlite",
    ..MEMORIES_DB
};

const QUEUE_DB: RuntimeDbSpec = RuntimeDbSpec {
    label: "queue DB",
    filename: QUEUE_DB_FILENAME,
    kind: DbKind::Queue,
    open_phase: "open_queue",
    migrate_phase: "migrate_queue",
    // TELOS(authoritative-queue-integrity): Accepted mail has no rebuildable canonical copy.
    recovery: RecoveryMode::Unavailable,
};

const THREAD_HISTORY_DB: RuntimeDbSpec = RuntimeDbSpec {
    label: "thread history DB",
    filename: THREAD_HISTORY_DB_FILENAME,
    kind: DbKind::ThreadHistory,
    open_phase: "open_thread_history",
    migrate_phase: "migrate_thread_history",
    recovery: RecoveryMode::Unavailable,
};

const RUNTIME_DBS: [RuntimeDbSpec; 5] = [
    STATE_DB,
    MEMORIES_DB,
    MEMORIES_V2_DB,
    QUEUE_DB,
    THREAD_HISTORY_DB,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeDbPath {
    pub label: &'static str,
    pub path: PathBuf,
}

/// Resolved configuration shared by all Codex SQLite connections.
/// Clones share directory locks, filesystem probes, and quick-check attempts.
#[derive(Clone, Debug)]
pub struct SqliteConfig {
    sqlite_home: AbsolutePathBuf,
    is_nfs: Arc<OnceCell<bool>>,
    enforce_delete_on_nfs: bool,
    quick_check_manager: SqliteQuickCheckManager,
    queue_integrity: queue_integrity::QueueIntegrity,
}

// Directory locks, cached filesystem information, and validation history are operational state,
// not part of configuration equality.
impl PartialEq for SqliteConfig {
    fn eq(&self, other: &Self) -> bool {
        self.sqlite_home == other.sqlite_home
            && self.enforce_delete_on_nfs == other.enforce_delete_on_nfs
    }
}

impl Eq for SqliteConfig {}

impl SqliteConfig {
    #[deprecated(
        note = "Use SqliteConfig::from_sqlite_home_with_nfs_enforcement with the managed unsafe_enforce_sqlite_journal_mode requirement, or SqliteConfig::new_for_testing in tests"
    )]
    pub fn from_sqlite_home(sqlite_home: AbsolutePathBuf) -> Self {
        Self::from_sqlite_home_with_nfs_enforcement(
            sqlite_home,
            /*enforce_delete_on_nfs*/ false,
        )
    }

    /// Construct the configuration with the resolved `unsafe_enforce_sqlite_journal_mode` requirement.
    pub fn from_sqlite_home_with_nfs_enforcement(
        sqlite_home: AbsolutePathBuf,
        enforce_delete_on_nfs: bool,
    ) -> Self {
        Self {
            sqlite_home,
            is_nfs: Arc::new(OnceCell::new()),
            enforce_delete_on_nfs,
            quick_check_manager: SqliteQuickCheckManager::new(),
            queue_integrity: queue_integrity::QueueIntegrity::default(),
        }
    }

    /// When enforcement is enabled, migrate existing WAL databases on NFS before opening them.
    /// Other clients on all hosts must remain stopped during migration.
    pub fn enable_delete_mode_on_nfs(mut self, enabled: bool) -> Self {
        self.enforce_delete_on_nfs = enabled;
        self
    }

    pub fn new_for_testing(sqlite_home: AbsolutePathBuf) -> Self {
        Self::from_sqlite_home_with_nfs_enforcement(
            sqlite_home,
            /*enforce_delete_on_nfs*/ false,
        )
    }

    /// Exercise NFS journal and metadata policies against a temporary local database.
    pub fn new_for_testing_on_nfs(sqlite_home: AbsolutePathBuf) -> Self {
        Self {
            is_nfs: Arc::new(OnceCell::new_with(Some(true))),
            ..Self::new_for_testing(sqlite_home)
        }
    }

    pub fn home(&self) -> &Path {
        self.sqlite_home.as_path()
    }

    /// Reject directories that would prevent SQLite creating a database or its sidecars.
    pub fn validate_log_dir(&self, log_dir: &Path) -> std::io::Result<()> {
        // Resolve only matching parents. The SQLite home may not exist yet.
        let physical_parent = |path: &Path| {
            let parent = path.parent()?;
            parent.ancestors().find_map(|prefix| {
                Some(
                    std::fs::canonicalize(prefix)
                        .ok()?
                        .join(parent.strip_prefix(prefix).ok()?),
                )
            })
        };
        if let Some(db) = self.runtime_db_paths().into_iter().find(|db| {
            ["", "-wal", "-shm", "-journal"].into_iter().any(|suffix| {
                let mut path = db.path.as_os_str().to_owned();
                path.push(suffix);
                let path = Path::new(&path);
                log_dir.ancestors().any(|ancestor| {
                    ancestor.file_name() == path.file_name()
                        && (ancestor == path || physical_parent(ancestor) == physical_parent(path))
                })
            })
        }) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("log_dir conflicts with database file {}", db.path.display()),
            ));
        }
        Ok(())
    }

    /// Detect the filesystem once per SQLite home.
    pub async fn is_nfs(&self) -> anyhow::Result<bool> {
        probe_nfs(self.home(), &self.is_nfs).await
    }

    pub async fn prefers_rollback_journal(&self) -> bool {
        self.is_nfs()
            .await
            .is_ok_and(|is_nfs| self.journal_mode_policy(is_nfs).prefers_rollback())
    }

    fn journal_mode_policy(&self, is_nfs: bool) -> JournalModePolicy {
        if !is_nfs {
            JournalModePolicy::InitializeWal
        } else if self.enforce_delete_on_nfs {
            JournalModePolicy::RequireDelete
        } else {
            JournalModePolicy::InitializeDelete
        }
    }

    /// Return the path to the primary state database.
    pub fn state_db_path(&self) -> PathBuf {
        STATE_DB.path(self)
    }

    /// Return the path to the memories database.
    pub fn memories_db_path(&self) -> PathBuf {
        MEMORIES_DB.path(self)
    }

    pub(crate) fn memories_v2_db_path(&self) -> PathBuf {
        MEMORIES_V2_DB.path(self)
    }

    pub(crate) async fn open_memories_v2_db(&self) -> anyhow::Result<SqlitePool> {
        self.open_runtime_db(
            MEMORIES_V2_DB,
            &crate::migrations::runtime_memories_migrator(),
            /*telemetry_override*/ None,
        )
        .await
    }

    /// Return the path to the durable user-message queue database.
    pub fn queue_db_path(&self) -> PathBuf {
        QUEUE_DB.path(self)
    }

    /// Return the path to the paginated thread-history database.
    pub fn thread_history_db_path(&self) -> PathBuf {
        THREAD_HISTORY_DB.path(self)
    }

    /// Return the paths to every database managed by the state runtime.
    pub fn runtime_db_paths(&self) -> Vec<RuntimeDbPath> {
        RUNTIME_DBS
            .iter()
            .map(|spec| RuntimeDbPath {
                label: spec.label,
                path: spec.path(self),
            })
            .collect()
    }

    pub(super) async fn open_state_db(
        &self,
        migrator: &Migrator,
        telemetry_override: Option<&dyn DbTelemetry>,
    ) -> anyhow::Result<SqlitePool> {
        // New state DBs should use incremental auto-vacuum, but retrofitting an
        // existing DB requires a full VACUUM. Do not attempt that during process
        // startup: it is maintenance work that can contend with foreground writers.
        self.open_runtime_db(STATE_DB, migrator, telemetry_override)
            .await
    }

    pub(super) async fn open_memories_db(
        &self,
        migrator: &Migrator,
        telemetry_override: Option<&dyn DbTelemetry>,
    ) -> anyhow::Result<SqlitePool> {
        self.open_runtime_db(MEMORIES_DB, migrator, telemetry_override)
            .await
    }

    pub(super) async fn open_queue_db(
        &self,
        migrator: &Migrator,
        telemetry_override: Option<&dyn DbTelemetry>,
    ) -> anyhow::Result<SqlitePool> {
        self.open_runtime_db(QUEUE_DB, migrator, telemetry_override)
            .await
    }

    pub(super) async fn open_thread_history_db(
        &self,
        migrator: &Migrator,
        telemetry_override: Option<&dyn DbTelemetry>,
    ) -> anyhow::Result<SqlitePool> {
        self.open_runtime_db(THREAD_HISTORY_DB, migrator, telemetry_override)
            .await
    }

    async fn open_runtime_db(
        &self,
        spec: RuntimeDbSpec,
        migrator: &Migrator,
        telemetry_override: Option<&dyn DbTelemetry>,
    ) -> anyhow::Result<SqlitePool> {
        let path = spec.path(self);
        let started = Instant::now();
        let pool_result = self
            .open_read_write_pool_with_spec(path.as_path(), Some(spec), telemetry_override)
            .await;
        telemetry::record_init_result(
            telemetry_override,
            spec.kind,
            spec.open_phase,
            started.elapsed(),
            &pool_result,
        );
        let pool = pool_result.map_err(|source| {
            RuntimeDbInitError::new(spec.label, "open", path.as_path(), source)
        })?;
        let started = Instant::now();
        // SQLx's SQLite migration lock is a no-op. Keep version checks and changes in
        // one transaction, retrying from a fresh snapshot after a concurrent migration.
        // A current schema needs only a read lock, including when opened on NFS.
        let migrate_result = retry_on_busy(|| async {
            let mut transaction = pool.begin().await?;
            if let Err(error) = run_migrations(&mut transaction, migrator, spec.kind).await {
                transaction.rollback().await?;
                return Err(error.into());
            }
            transaction.commit().await.map_err(anyhow::Error::from)
        })
        .await;
        telemetry::record_init_result(
            telemetry_override,
            spec.kind,
            spec.migrate_phase,
            started.elapsed(),
            &migrate_result,
        );
        if let Err(source) = migrate_result {
            pool.close().await;
            return Err(
                RuntimeDbInitError::new(spec.label, "migrate", path.as_path(), source).into(),
            );
        }
        Ok(pool)
    }

    /// Open a private database that lasts for the lifetime of this pool.
    pub async fn open_in_memory_pool() -> Result<SqlitePool, Error> {
        // Keep the sole connection alive. Disabling the checkout ping also keeps
        // a cancelled acquire from discarding the connection and its database.
        SqlitePoolOptions::new()
            .max_connections(1)
            .max_lifetime(None)
            .idle_timeout(None)
            .test_before_acquire(false)
            .connect_with(
                SqliteConnectOptions::new()
                    .in_memory(true)
                    .pragma("temp_store", "MEMORY")
                    .log_statements(LevelFilter::Off),
            )
            .await
    }

    /// Open a writable Codex SQLite database, creating it if necessary.
    pub async fn open_read_write_pool(&self, path: &Path) -> anyhow::Result<SqlitePool> {
        self.open_read_write_pool_with_spec(
            path, /*recover_spec*/ None, /*telemetry_override*/ None,
        )
        .await
    }

    // Share SQLite setup and recovery between the runtime and standalone database owners.
    fn open_read_write_pool_with_spec<'a>(
        &'a self,
        path: &'a Path,
        recover_spec: Option<RuntimeDbSpec>,
        telemetry_override: Option<&'a dyn DbTelemetry>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<SqlitePool>> + Send + 'a>> {
        Box::pin(self.open_pool_inner(path, recover_spec, telemetry_override))
    }

    async fn open_pool_inner(
        &self,
        path: &Path,
        recover_spec: Option<RuntimeDbSpec>,
        telemetry_override: Option<&dyn DbTelemetry>,
    ) -> anyhow::Result<SqlitePool> {
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let is_nfs = if directory == self.home() {
            self.is_nfs().await?
        } else {
            probe_nfs(directory, &OnceCell::new()).await?
        };
        // Keep the migration lock through pool initialization so another managed startup
        // cannot open the old inode or initialize a database during cutover.
        let journal_mode_policy = self.journal_mode_policy(is_nfs);
        let _migration = if journal_mode_policy == JournalModePolicy::RequireDelete {
            Some(nfs::prepare_database(self, path).await?)
        } else {
            None
        };
        let recovery = recover_spec.map_or(RecoveryMode::Unavailable, |spec| spec.recovery);
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .synchronous(SqliteSynchronous::Normal)
            .log_statements(LevelFilter::Off);
        // Each failed attempt closes its pool before initialization is retried.
        let connect = || async {
            connect_once(&options, journal_mode_policy)
                .await
                .map_err(anyhow::Error::from)
        };
        let pool = retry_on_busy(connect).await?;
        // TELOS(authoritative-queue-integrity): A cached check attempt cannot admit known corruption.
        let validation_result = self
            .check_runtime_integrity(&pool, path, recover_spec, telemetry_override)
            .await;

        let Ok(result) = validation_result else {
            pool.close().await;
            return validation_result.map(|_| pool);
        };

        if result == validation::QuickCheckOutcome::CorruptedNeedsFixed {
            tracing::error!(database = %path.display(), "SQLite quick check detected corruption");
            telemetry::record_corruption(telemetry_override, recover_spec.map(|spec| spec.kind));
            if recovery == RecoveryMode::BackupAndRebuild {
                pool.close().await;
                let backups = crate::backup_runtime_db_for_fresh_start(path).await?;
                for backup in backups {
                    tracing::warn!(
                        database = %backup.original_path.display(),
                        backup = %backup.backup_path.display(),
                        "Preserved corrupt SQLite database before rebuilding"
                    );
                }

                return retry_on_busy(connect).await;
            }
        }

        Ok(pool)
    }

    /// Open an existing Codex SQLite database without creating or modifying it.
    pub async fn open_read_only_pool(
        &self,
        path: &Path,
        busy_timeout: Option<Duration>,
    ) -> Result<SqlitePool, Error> {
        let mut options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .read_only(true)
            .log_statements(LevelFilter::Off);
        if let Some(busy_timeout) = busy_timeout {
            options = options.busy_timeout(busy_timeout);
        }
        SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
    }
}

async fn probe_nfs(home: &Path, probe: &OnceCell<bool>) -> anyhow::Result<bool> {
    probe
        .get_or_try_init(|| async {
            let home = home.to_path_buf();
            Ok(tokio::task::spawn_blocking(move || codex_file_system::is_nfs(&home)).await??)
        })
        .await
        .copied()
}

#[cfg(test)]
#[path = "sqlite_tests.rs"]
mod tests;
