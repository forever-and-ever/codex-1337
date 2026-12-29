use chrono::DateTime;
use chrono::Utc;
use codex_otel::auth_storage::Operation;
use codex_otel::auth_storage::Store;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;
use std::collections::HashMap;
use std::fmt::Debug;
use std::fs::File;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use tracing::warn;

use super::accounts::AuthDocument;
#[path = "storage_error.rs"]
mod storage_error;

#[path = "storage_file.rs"]
mod storage_file;

#[path = "storage_commit.rs"]
mod storage_commit;

#[path = "storage_telemetry.rs"]
mod storage_telemetry;
use crate::token_data::TokenData;
use codex_agent_identity::AgentIdentityJwtClaims;
use codex_agent_identity::decode_agent_identity_jwt;
use codex_config::types::AuthCredentialsStoreMode;
pub use codex_config::types::AuthKeyringBackendKind;
use codex_keyring_store::DefaultKeyringStore;
use codex_keyring_store::KeyringStore;
use codex_protocol::account::PlanType as AccountPlanType;
use codex_protocol::auth::AuthMode;
use codex_secrets::LocalSecretsNamespace;
use codex_secrets::SecretName;
use codex_secrets::SecretScope;
use codex_secrets::SecretsBackendKind;
use codex_secrets::SecretsManager;
use once_cell::sync::Lazy;

/// Expected structure for $CODEX_HOME/auth.json.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct AuthDotJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_mode: Option<AuthMode>,

    #[serde(rename = "OPENAI_API_KEY")]
    pub openai_api_key: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenData>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh: Option<DateTime<Utc>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_identity: Option<AgentIdentityStorage>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_access_token: Option<String>,
}

impl<'de> Deserialize<'de> for AuthDotJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Retired credentials must fail closed even when an old document omitted auth_mode.
        #[derive(Deserialize)]
        struct StoredAuth {
            auth_mode: Option<AuthMode>,
            #[serde(rename = "OPENAI_API_KEY")]
            openai_api_key: Option<String>,
            tokens: Option<TokenData>,
            last_refresh: Option<DateTime<Utc>>,
            agent_identity: Option<AgentIdentityStorage>,
            personal_access_token: Option<String>,
            bedrock_api_key: Option<serde::de::IgnoredAny>,
            bedrock_access_keys: Option<serde::de::IgnoredAny>,
        }
        let stored = StoredAuth::deserialize(deserializer)?;
        if stored.bedrock_api_key.is_some() || stored.bedrock_access_keys.is_some() {
            return Err(serde::de::Error::custom(
                "Amazon Bedrock credentials are no longer supported; log in with a supported provider",
            ));
        }
        Ok(Self {
            auth_mode: stored.auth_mode,
            openai_api_key: stored.openai_api_key,
            tokens: stored.tokens,
            last_refresh: stored.last_refresh,
            agent_identity: stored.agent_identity,
            personal_access_token: stored.personal_access_token,
        })
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum AgentIdentityStorage {
    Jwt(String),
    Record(AgentIdentityAuthRecord),
}

impl AgentIdentityStorage {
    pub fn has_auth_material(&self) -> bool {
        match self {
            Self::Jwt(jwt) => !jwt.trim().is_empty(),
            Self::Record(record) => {
                !record.agent_runtime_id.trim().is_empty()
                    && !record.agent_private_key.trim().is_empty()
            }
        }
    }

    pub(crate) fn as_record(&self) -> Option<&AgentIdentityAuthRecord> {
        match self {
            Self::Jwt(_) => None,
            Self::Record(record) => Some(record),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct AgentIdentityAuthRecord {
    pub agent_runtime_id: String,
    pub agent_private_key: String,
    pub account_id: String,
    pub chatgpt_user_id: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_non_empty_string",
        serialize_with = "serialize_optional_string_as_empty"
    )]
    pub email: Option<String>,
    pub plan_type: AccountPlanType,
    pub chatgpt_account_is_fedramp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

fn deserialize_optional_non_empty_string<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(|value| value.filter(|value| !value.is_empty()))
}

fn serialize_optional_string_as_empty<S>(
    value: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    value.as_deref().unwrap_or_default().serialize(serializer)
}

impl AgentIdentityAuthRecord {
    pub(crate) fn from_agent_identity_jwt(jwt: &str) -> std::io::Result<Self> {
        let claims = decode_agent_identity_jwt(jwt, /*jwks*/ None).map_err(|error| {
            storage_error::with_context("failed to decode agent identity JWT", error)
        })?;

        Ok(claims.into())
    }
}

impl From<AgentIdentityJwtClaims> for AgentIdentityAuthRecord {
    fn from(claims: AgentIdentityJwtClaims) -> Self {
        Self {
            agent_runtime_id: claims.agent_runtime_id,
            agent_private_key: claims.agent_private_key,
            account_id: claims.account_id,
            chatgpt_user_id: claims.chatgpt_user_id,
            email: claims.email,
            plan_type: claims.plan_type.into(),
            chatgpt_account_is_fedramp: claims.chatgpt_account_is_fedramp,
            task_id: None,
        }
    }
}

pub(super) fn get_auth_file(codex_home: &Path) -> PathBuf {
    codex_http_client::disclosure::grant_directory()
        .unwrap_or(codex_home)
        .join("auth.json")
}

pub(super) fn delete_file_if_exists(codex_home: &Path) -> std::io::Result<bool> {
    let auth_file = get_auth_file(codex_home);
    match std::fs::remove_file(&auth_file) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

// Protect in-process read-modify-write commits, never network requests.
static AUTH_STORAGE_COMMIT: Mutex<()> = Mutex::new(());

pub(super) fn auth_storage_commit_guard() -> std::io::Result<std::sync::MutexGuard<'static, ()>> {
    AUTH_STORAGE_COMMIT
        .lock()
        .map_err(|_| std::io::Error::other("Auth storage commit lock is unavailable."))
}

pub(super) trait AuthStorageBackend: Debug + Send + Sync {
    fn is_ephemeral(&self) -> bool {
        false
    }
    fn home(&self) -> &Path;
    fn read(&self) -> std::io::Result<Option<AuthDocument>>;
    fn write(&self, document: &AuthDocument) -> std::io::Result<()>;
    fn load(&self) -> std::io::Result<Option<AuthDotJson>> {
        Ok(self.read()?.map(|document| document.active))
    }
    fn load_account(&self, id: &str) -> std::io::Result<Option<AuthDotJson>> {
        Ok(self.read()?.and_then(|document| document.select(id)))
    }
    fn validate_write(&self) -> std::io::Result<()> {
        Ok(())
    }
    fn save(&self, auth: &AuthDotJson) -> std::io::Result<()> {
        self.validate_write()?;
        let _guard = credential_lock(self.home())?;
        let mut document = self
            .read()?
            .unwrap_or_else(|| AuthDocument::new(auth.clone()));
        document.install(auth.clone());
        self.write(&document)
    }
    /// A delayed refresh must not overwrite a newer login or resurrect a removed account.
    fn compare_exchange(
        &self,
        previous: &AuthDotJson,
        updated: &AuthDotJson,
    ) -> std::io::Result<bool> {
        let _guard = credential_lock(self.home())?;
        exchange_document(self, self.read()?, previous, updated)
    }

    /// Strict grant checks must never authorize a stale fallback after secure-store failure.
    fn read_account_grant(&self) -> std::io::Result<Option<AuthDocument>> {
        self.read()
    }
    fn load_account_grant(&self) -> std::io::Result<Option<AuthDotJson>> {
        Ok(self.read_account_grant()?.map(|document| document.active))
    }
    #[cfg(test)]
    fn compare_and_save(
        &self,
        previous: &AuthDotJson,
        updated: &AuthDotJson,
    ) -> std::io::Result<()> {
        if self.compare_exchange(previous, updated)? {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "Credentials changed before refresh commit.",
            ))
        }
    }
    fn delete_unlocked(&self) -> std::io::Result<bool>;
    fn delete(&self) -> std::io::Result<bool> {
        if self.is_ephemeral() {
            return self.delete_unlocked();
        }
        if !self.home().try_exists()? && self.read()?.is_none() {
            return Ok(false);
        }
        let _guard = credential_lock(self.home())?;
        self.delete_unlocked()
    }
}

fn exchange_document<S: AuthStorageBackend + ?Sized>(
    storage: &S,
    document: Option<AuthDocument>,
    previous: &AuthDotJson,
    updated: &AuthDotJson,
) -> std::io::Result<bool> {
    let Some(mut document) = document else {
        return Ok(false);
    };
    let id = super::accounts::identity(previous);
    if super::accounts::identity(updated) != id {
        return Err(std::io::Error::other(
            "Token refresh changed account identity.",
        ));
    }
    let target = if document.active == *previous {
        &mut document.active
    } else if let Some(record) = id
        .as_ref()
        .and_then(|id| document.wrangler_accounts.get_mut(id))
        && record == previous
    {
        record
    } else {
        return Ok(false);
    };
    *target = updated.clone();
    storage.write(&document)?;
    Ok(true)
}

pub(super) fn credential_lock(home: &Path) -> std::io::Result<File> {
    storage_commit::lock(home)
}

#[derive(Clone, Debug)]
pub(super) struct FileAuthStorage {
    codex_home: PathBuf,
}

impl FileAuthStorage {
    pub(super) fn new(codex_home: PathBuf) -> Self {
        Self { codex_home }
    }

    #[cfg(test)]
    /// Attempt to read and parse the `auth.json` file in the given `CODEX_HOME` directory.
    /// Returns the full AuthDotJson structure.
    pub(super) fn try_read_auth_json(&self, auth_file: &Path) -> std::io::Result<AuthDotJson> {
        Ok(self.read_document(auth_file)?.active)
    }

    fn read_document(&self, auth_file: &Path) -> std::io::Result<AuthDocument> {
        let mut file = File::open(auth_file)?;
        let mut contents = String::new();
        file.read_to_string(&mut contents)?;
        let auth_dot_json: AuthDocument = serde_json::from_str(&contents).map_err(|err| {
            storage_error::with_context("failed to deserialize CLI auth from file", err)
        })?;

        Ok(auth_dot_json)
    }
}

impl AuthStorageBackend for FileAuthStorage {
    fn home(&self) -> &Path {
        &self.codex_home
    }

    fn read(&self) -> std::io::Result<Option<AuthDocument>> {
        let auth_file = get_auth_file(&self.codex_home);
        let mut auth_dot_json = match self.read_document(&auth_file) {
            Ok(auth) => auth,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if codex_http_client::disclosure::grant_directory().is_some() {
            match std::fs::read_to_string(self.codex_home.join("land-account")) {
                Ok(id) => {
                    // A stale default never retargets an already pinned conversation.
                    auth_dot_json.activate(&id);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Some(auth_dot_json))
    }

    fn validate_write(&self) -> std::io::Result<()> {
        let path = storage_file::resolve_auth_file(get_auth_file(&self.codex_home))?;
        storage_file::check_replaceable(&path)
    }

    fn write(&self, auth_dot_json: &AuthDocument) -> std::io::Result<()> {
        let auth_file = storage_file::resolve_auth_file(get_auth_file(&self.codex_home))?;
        let parent = auth_file
            .parent()
            .ok_or_else(|| std::io::Error::other("auth file has no parent"))?;
        std::fs::create_dir_all(parent)?;
        let json_data = serde_json::to_string_pretty(auth_dot_json)?;
        storage_file::check_replaceable(&auth_file)?;
        // tempfile creates a private (0600 on Unix) file in the same filesystem.
        // Readers see the complete old or new document, never a truncated auth.json.
        let mut replacement = storage_file::replacement(&auth_file)?;
        replacement.write_all(json_data.as_bytes())?;
        replacement.as_file().sync_all()?;
        // Clear Windows' temporary attribute, then restore cleanup protection.
        // std::fs::rename can replace a file held open by a reader on Windows;
        // tempfile::persist only uses MoveFileExW, which rejects that case.
        let (_file, path) = replacement.keep().map_err(|error| error.error)?;
        let mut path = tempfile::TempPath::try_from_path(path)?;
        std::fs::rename(&path, &auth_file)?;
        path.disable_cleanup(/*disable_cleanup*/ true);
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn delete_unlocked(&self) -> std::io::Result<bool> {
        delete_file_if_exists(&self.codex_home)
    }
}

static CODEX_AUTH_SECRET_NAME: Lazy<SecretName> =
    Lazy::new(|| match SecretName::new("CODEX_AUTH") {
        Ok(name) => name,
        Err(err) => unreachable!("CODEX_AUTH should be a valid secret name: {err}"),
    });
const KEYRING_SERVICE: &str = "Codex Auth";

// turns codex_home path into a stable, short key string
fn compute_store_key(codex_home: &Path) -> std::io::Result<String> {
    let canonical = codex_home
        .canonicalize()
        .unwrap_or_else(|_| codex_home.to_path_buf());
    let path_str = canonical.to_string_lossy();
    let mut hasher = Sha256::new();
    hasher.update(path_str.as_bytes());
    let digest = hasher.finalize();
    let hex = format!("{digest:x}");
    let truncated = hex.get(..16).unwrap_or(&hex);
    Ok(format!("cli|{truncated}"))
}

#[derive(Clone, Debug)]
struct DirectKeyringAuthStorage {
    codex_home: PathBuf,
    mode: AuthCredentialsStoreMode,
    keyring_store: Arc<dyn KeyringStore>,
}

impl DirectKeyringAuthStorage {
    fn new(
        codex_home: PathBuf,
        keyring_store: Arc<dyn KeyringStore>,
        mode: AuthCredentialsStoreMode,
    ) -> Self {
        Self {
            codex_home,
            keyring_store,
            mode,
        }
    }

    fn load_from_keyring(&self, key: &str) -> std::io::Result<Option<AuthDocument>> {
        match self
            .keyring_store
            .load(KEYRING_SERVICE, key)
            .map_err(std::io::Error::from)
            .map_err(|error| {
                storage_error::with_context("failed to load CLI auth from keyring", error)
            })? {
            Some(serialized) => serde_json::from_str(&serialized).map(Some).map_err(|err| {
                storage_error::with_context("failed to deserialize CLI auth from keyring", err)
            }),
            None => Ok(None),
        }
    }

    fn save_to_keyring(&self, key: &str, value: &str) -> std::io::Result<()> {
        self.keyring_store
            .save(KEYRING_SERVICE, key, value)
            .map_err(std::io::Error::from)
            .map_err(|error| {
                let error =
                    storage_error::with_context("failed to write OAuth tokens to keyring", error);
                if self.mode == AuthCredentialsStoreMode::Keyring {
                    warn!("{error}");
                }
                error
            })
    }
}

impl AuthStorageBackend for DirectKeyringAuthStorage {
    fn home(&self) -> &Path {
        &self.codex_home
    }

    fn read(&self) -> std::io::Result<Option<AuthDocument>> {
        let key = compute_store_key(&self.codex_home)?;
        self.load_from_keyring(&key)
    }

    fn write(&self, auth: &AuthDocument) -> std::io::Result<()> {
        let key = compute_store_key(&self.codex_home)?;
        // Simpler error mapping per style: prefer method reference over closure
        let serialized = serde_json::to_string(auth).map_err(std::io::Error::other)?;
        self.save_to_keyring(&key, &serialized)?;
        let mut telemetry = storage_telemetry::telemetry(
            self.mode,
            AuthKeyringBackendKind::Direct,
            Operation::Cleanup,
        );
        let result = delete_file_if_exists(&self.codex_home);
        telemetry.record_delete_attempt(Store::File, &result);
        if let Err(err) = &result {
            warn!("failed to remove CLI auth fallback file: {err}");
        }
        drop(telemetry);
        Ok(())
    }

    fn delete_unlocked(&self) -> std::io::Result<bool> {
        let key = compute_store_key(&self.codex_home)?;
        let keyring_removed = self
            .keyring_store
            .delete(KEYRING_SERVICE, &key)
            .map_err(std::io::Error::from)
            .map_err(|error| {
                storage_error::with_context("failed to delete auth from keyring", error)
            })?;
        let file_removed = delete_file_if_exists(&self.codex_home)?;
        Ok(keyring_removed || file_removed)
    }
}

#[derive(Clone)]
struct SecretsKeyringAuthStorage {
    codex_home: PathBuf,
    mode: AuthCredentialsStoreMode,
    direct_storage: DirectKeyringAuthStorage,
    secrets_manager: SecretsManager,
}

impl Debug for SecretsKeyringAuthStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretsKeyringAuthStorage")
            .field("codex_home", &self.codex_home)
            .finish_non_exhaustive()
    }
}

impl SecretsKeyringAuthStorage {
    fn new(
        codex_home: PathBuf,
        keyring_store: Arc<dyn KeyringStore>,
        mode: AuthCredentialsStoreMode,
    ) -> Self {
        let direct_storage =
            DirectKeyringAuthStorage::new(codex_home.clone(), Arc::clone(&keyring_store), mode);
        let secrets_manager = SecretsManager::new_with_keyring_store_and_namespace(
            codex_home.clone(),
            SecretsBackendKind::Local,
            keyring_store,
            LocalSecretsNamespace::CodexAuth,
        );
        Self {
            codex_home,
            mode,
            direct_storage,
            secrets_manager,
        }
    }
}

impl AuthStorageBackend for SecretsKeyringAuthStorage {
    fn home(&self) -> &Path {
        &self.codex_home
    }

    fn read(&self) -> std::io::Result<Option<AuthDocument>> {
        match self
            .secrets_manager
            .get(&SecretScope::Global, &CODEX_AUTH_SECRET_NAME)
            .map_err(|error| {
                storage_error::with_context(
                    "failed to load CLI auth from encrypted auth storage",
                    error,
                )
            })? {
            Some(serialized) => serde_json::from_str(&serialized).map(Some).map_err(|err| {
                storage_error::with_context(
                    "failed to deserialize CLI auth from encrypted auth storage",
                    err,
                )
            }),
            None => Ok(None),
        }
    }

    fn write(&self, auth: &AuthDocument) -> std::io::Result<()> {
        let serialized = serde_json::to_string(auth).map_err(std::io::Error::other)?;
        self.secrets_manager
            .set(&SecretScope::Global, &CODEX_AUTH_SECRET_NAME, &serialized)
            .map_err(|error| {
                let error = storage_error::with_context(
                    "failed to write OAuth tokens to encrypted auth storage",
                    error,
                );
                if self.mode == AuthCredentialsStoreMode::Keyring {
                    warn!("{error}");
                }
                error
            })?;
        let mut telemetry = storage_telemetry::telemetry(
            self.mode,
            AuthKeyringBackendKind::Secrets,
            Operation::Cleanup,
        );
        let result = delete_file_if_exists(&self.codex_home);
        telemetry.record_delete_attempt(Store::File, &result);
        if let Err(err) = &result {
            warn!("failed to remove CLI auth fallback file: {err}");
        }
        drop(telemetry);
        Ok(())
    }

    fn delete_unlocked(&self) -> std::io::Result<bool> {
        let keyring_removed = self
            .secrets_manager
            .delete(&SecretScope::Global, &CODEX_AUTH_SECRET_NAME)
            .map_err(|error| {
                storage_error::with_context(
                    "failed to delete auth from encrypted auth storage",
                    error,
                )
            })?;
        let file_removed = delete_file_if_exists(&self.codex_home)?;
        let direct_removed = self.direct_storage.delete_unlocked()?;
        Ok(keyring_removed || file_removed || direct_removed)
    }
}

#[derive(Clone, Debug)]
struct AutoAuthStorage {
    keyring_storage: Arc<dyn AuthStorageBackend>,
    file_storage: Arc<FileAuthStorage>,
    keyring_backend_kind: AuthKeyringBackendKind,
}

impl AutoAuthStorage {
    fn new(
        codex_home: PathBuf,
        keyring_store: Arc<dyn KeyringStore>,
        keyring_backend_kind: AuthKeyringBackendKind,
    ) -> Self {
        Self {
            keyring_storage: create_keyring_auth_storage(
                codex_home.clone(),
                keyring_store,
                keyring_backend_kind,
                AuthCredentialsStoreMode::Auto,
            ),
            file_storage: Arc::new(FileAuthStorage::new(codex_home)),
            keyring_backend_kind,
        }
    }
}

impl AuthStorageBackend for AutoAuthStorage {
    fn compare_exchange(
        &self,
        previous: &AuthDotJson,
        updated: &AuthDotJson,
    ) -> std::io::Result<bool> {
        let _guard = credential_lock(self.home())?;
        let secure = self.keyring_storage.read();
        if let Err(error) = &secure {
            let mut telemetry = storage_telemetry::telemetry(
                AuthCredentialsStoreMode::Auto,
                self.keyring_backend_kind,
                Operation::Save,
            );
            telemetry.record_load_attempt(
                storage_telemetry::keyring_store(self.keyring_backend_kind),
                &secure,
            );
            telemetry.record_secure_error(error);
            let result = exchange_document(
                self.file_storage.as_ref(),
                self.file_storage.read()?,
                previous,
                updated,
            );
            telemetry.record_save_attempt(Store::File, &result.as_ref().map(|_| ()));
            return result;
        }
        let document = match secure? {
            Some(document) => Some(document),
            None => self.file_storage.read()?,
        };
        exchange_document(self, document, previous, updated)
    }

    fn read_account_grant(&self) -> std::io::Result<Option<AuthDocument>> {
        match self.keyring_storage.read()? {
            Some(document) => Ok(Some(document)),
            None => self.file_storage.read(),
        }
    }

    fn home(&self) -> &Path {
        &self.file_storage.codex_home
    }

    fn read(&self) -> std::io::Result<Option<AuthDocument>> {
        let mut telemetry = storage_telemetry::telemetry(
            AuthCredentialsStoreMode::Auto,
            self.keyring_backend_kind,
            Operation::Load,
        );
        let result = self.keyring_storage.read();
        telemetry.record_load_attempt(
            storage_telemetry::keyring_store(self.keyring_backend_kind),
            &result,
        );
        match result {
            Ok(Some(auth)) => Ok(Some(auth)),
            Ok(None) => {
                let result = self.file_storage.read();
                telemetry.record_load_attempt(Store::File, &result);
                result
            }
            Err(err) => {
                warn!("failed to load CLI auth from keyring, falling back to file storage: {err}");
                telemetry.record_secure_error(&err);
                let result = self.file_storage.read();
                telemetry.record_load_attempt(Store::File, &result);
                result
            }
        }
    }

    fn load_account(&self, id: &str) -> std::io::Result<Option<AuthDotJson>> {
        match self.keyring_storage.read() {
            Ok(Some(document)) => Ok(document.select(id)),
            Ok(None) => self.file_storage.load_account(id),
            Err(error) => {
                // A fallback can supply this identity, but cannot prove it was
                // removed from a keyring we could not read.
                match self.file_storage.load_account(id)? {
                    Some(auth) => Ok(Some(auth)),
                    None => Err(error),
                }
            }
        }
    }

    fn write(&self, auth: &AuthDocument) -> std::io::Result<()> {
        let mut telemetry = storage_telemetry::telemetry(
            AuthCredentialsStoreMode::Auto,
            self.keyring_backend_kind,
            Operation::Save,
        );
        let result = self.keyring_storage.write(auth);
        telemetry.record_save_attempt(
            storage_telemetry::keyring_store(self.keyring_backend_kind),
            &result,
        );
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                warn!("failed to save auth to keyring, falling back to file storage: {err}");
                telemetry.record_secure_error(&err);
                let result = self.file_storage.write(auth);
                telemetry.record_save_attempt(Store::File, &result);
                result
            }
        }
    }

    fn delete_unlocked(&self) -> std::io::Result<bool> {
        // Keyring storage will delete from disk as well
        let mut telemetry = storage_telemetry::telemetry(
            AuthCredentialsStoreMode::Auto,
            self.keyring_backend_kind,
            Operation::Delete,
        );
        let result = self.keyring_storage.delete_unlocked();
        telemetry.record_delete_attempt(Store::Multiple, &result);
        result
    }
}

// A global in-memory store for mapping codex_home -> AuthDotJson.
static EPHEMERAL_AUTH_STORE: Lazy<Mutex<HashMap<String, AuthDocument>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Debug)]
struct EphemeralAuthStorage {
    codex_home: PathBuf,
}

impl EphemeralAuthStorage {
    fn new(codex_home: PathBuf) -> Self {
        Self { codex_home }
    }

    fn with_store<F, T>(&self, action: F) -> std::io::Result<T>
    where
        F: FnOnce(&mut HashMap<String, AuthDocument>, String) -> std::io::Result<T>,
    {
        let key = compute_store_key(&self.codex_home)?;
        let mut store = EPHEMERAL_AUTH_STORE
            .lock()
            .map_err(|_| std::io::Error::other("failed to lock ephemeral auth storage"))?;
        action(&mut store, key)
    }
}

impl AuthStorageBackend for EphemeralAuthStorage {
    fn is_ephemeral(&self) -> bool {
        true
    }
    fn home(&self) -> &Path {
        &self.codex_home
    }

    fn read(&self) -> std::io::Result<Option<AuthDocument>> {
        self.with_store(|store, key| Ok(store.get(&key).cloned()))
    }

    fn write(&self, auth: &AuthDocument) -> std::io::Result<()> {
        self.with_store(|store, key| {
            store.insert(key, auth.clone());
            Ok(())
        })
    }

    fn save(&self, auth: &AuthDotJson) -> std::io::Result<()> {
        self.write(&AuthDocument::new(auth.clone()))
    }

    fn compare_exchange(
        &self,
        previous: &AuthDotJson,
        updated: &AuthDotJson,
    ) -> std::io::Result<bool> {
        self.with_store(|store, key| {
            let Some(document) = store.get_mut(&key) else {
                return Ok(false);
            };
            if document.active != *previous {
                return Ok(false);
            }
            if super::accounts::identity(previous) != super::accounts::identity(updated) {
                return Err(std::io::Error::other(
                    "Token refresh changed account identity.",
                ));
            }
            document.active = updated.clone();
            Ok(true)
        })
    }

    fn delete_unlocked(&self) -> std::io::Result<bool> {
        self.with_store(|store, key| Ok(store.remove(&key).is_some()))
    }
}

pub(super) fn create_auth_storage(
    codex_home: PathBuf,
    mode: AuthCredentialsStoreMode,
    keyring_backend_kind: AuthKeyringBackendKind,
) -> Arc<dyn AuthStorageBackend> {
    let keyring_store: Arc<dyn KeyringStore> = Arc::new(DefaultKeyringStore);
    create_auth_storage_with_store(codex_home, mode, keyring_store, keyring_backend_kind)
}

fn create_auth_storage_with_store(
    codex_home: PathBuf,
    mode: AuthCredentialsStoreMode,
    keyring_store: Arc<dyn KeyringStore>,
    keyring_backend_kind: AuthKeyringBackendKind,
) -> Arc<dyn AuthStorageBackend> {
    let storage: Arc<dyn AuthStorageBackend> = match mode {
        AuthCredentialsStoreMode::File => Arc::new(FileAuthStorage::new(codex_home)),
        AuthCredentialsStoreMode::Keyring => {
            create_keyring_auth_storage(codex_home, keyring_store, keyring_backend_kind, mode)
        }
        AuthCredentialsStoreMode::Auto => Arc::new(AutoAuthStorage::new(
            codex_home,
            keyring_store,
            keyring_backend_kind,
        )),
        AuthCredentialsStoreMode::Ephemeral => Arc::new(EphemeralAuthStorage::new(codex_home)),
    };
    storage_telemetry::observe(storage, mode, keyring_backend_kind)
}

fn create_keyring_auth_storage(
    codex_home: PathBuf,
    keyring_store: Arc<dyn KeyringStore>,
    keyring_backend_kind: AuthKeyringBackendKind,
    mode: AuthCredentialsStoreMode,
) -> Arc<dyn AuthStorageBackend> {
    match keyring_backend_kind {
        AuthKeyringBackendKind::Direct => Arc::new(DirectKeyringAuthStorage::new(
            codex_home,
            keyring_store,
            mode,
        )),
        AuthKeyringBackendKind::Secrets => Arc::new(SecretsKeyringAuthStorage::new(
            codex_home,
            keyring_store,
            mode,
        )),
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
