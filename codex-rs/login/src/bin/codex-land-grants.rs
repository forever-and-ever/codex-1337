//! The operator's timer is the only renewal owner. Workers see a read-only
//! projection in a private mount, never the refresh store or another audience.
use codex_config::loader::land_preferences::Subscription;
use codex_http_client::land_access::LandAccess;
use codex_http_client::land_access::Workers;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use chrono::Utc;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use codex_http_client::disclosure::Scope;
use codex_login::AuthCredentialsStoreMode;
use codex_login::AuthKeyringBackendKind;
use codex_login::AuthManager;
use codex_login::AuthRouteConfig;
use codex_login::anthropic;
use codex_login::token_data::parse_chatgpt_jwt_claims;
use codex_login::token_data::parse_jwt_expiration;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    codex_home: PathBuf,
    router_key: Option<PathBuf>,
    installations: BTreeMap<String, Scope>,
}

#[derive(Default)]
struct Pool {
    chatgpt: Option<Value>,
    workspaces: BTreeMap<String, (String, i64)>,
    claude: BTreeMap<String, Value>,
    default_claude: Option<String>,
    router: Option<String>,
}

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

impl Pool {
    async fn load(home: &Path, policy: &Policy) -> Result<Self> {
        let mut pool = Self::default();
        let factory = HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault)
            .with_sensitive_header_protection();
        if policy.installations.values().any(|scope| scope.chatgpt) {
            let manager = AuthManager::shared(
                home.to_owned(),
                /*enable_codex_api_key_env*/ false,
                AuthCredentialsStoreMode::File,
                None,
                None,
                AuthKeyringBackendKind::default(),
                AuthRouteConfig::from_http_client_factory(factory.clone()),
            )
            .await;
            let active = manager.active_account_id()?;
            let mut logins = BTreeMap::new();
            for account in manager.saved_accounts()? {
                let pinned = manager.for_account(&account.id).await?;
                let Some(auth) = pinned.auth().await else {
                    continue;
                };
                ensure!(auth.personal_account_id().as_ref() == Some(&account.id));
                let token = auth.get_token_data()?.access_token;
                let Some(expires_at) =
                    parse_jwt_expiration(&token)?.filter(|expiry| *expiry > Utc::now())
                else {
                    continue;
                };
                let claims = parse_chatgpt_jwt_claims(&token)?;
                let workspace = claims.chatgpt_account_id.context("Missing workspace")?;
                let user = claims.chatgpt_user_id.unwrap_or_default();
                ensure!(format!("{user}:{workspace}") == account.id);
                ensure!(
                    pool.workspaces
                        .insert(digest(&token), (workspace.clone(), expires_at.timestamp()))
                        .is_none()
                );
                // Only an access grant crosses the boundary, never the login document.
                logins.insert(account.id, json!({
                    "auth_mode":"chatgpt", "last_refresh":Utc::now(),
                    "tokens":{"account_id":workspace,"id_token":token,"access_token":token,"refresh_token":""}
                }));
            }
            if !logins.is_empty() {
                let selected = Subscription::Chatgpt.selected(home, active, logins.keys())?;
                let mut document = selected
                    .and_then(|id| logins.remove(&id))
                    .unwrap_or_else(|| json!({}));
                document["wrangler_accounts"] = serde_json::to_value(logins)?;
                pool.chatgpt = Some(document);
            }
        }
        let mut seen: BTreeSet<_> = pool.workspaces.keys().cloned().collect();
        if policy.installations.values().any(|scope| scope.claude) {
            let store = anthropic::AccountStore::new(home.to_owned());
            let manager = anthropic::AuthManager::new(store.clone(), &factory)?;
            let accounts = store.list()?;
            let ids: Vec<_> = accounts
                .iter()
                .map(|info| info.identity.id().to_string())
                .collect();
            let default = codex_config::read_account_preferences(home)
                .await?
                .and_then(|prefs| prefs.default_claude_account);
            let selected = Subscription::Claude.selected(home, default, ids.iter())?;
            for info in accounts {
                let id = info.identity.id();
                let Ok(grant) = manager.pin(id.clone()).credentials().await else {
                    continue;
                };
                let token = grant.access_token();
                ensure!(grant.account_id() == &id && seen.insert(digest(token)));
                if selected
                    .as_ref()
                    .is_some_and(|account| account == &id.to_string())
                {
                    pool.default_claude.clone_from(&selected);
                }
                pool.claude.insert(
                    format!("{id}.json"),
                    json!({
                        "info":info, "grant":{"access_token":token,"expires_at":grant.expires_at()}
                    }),
                );
            }
        }
        if policy.installations.values().any(|scope| scope.openrouter) {
            let key = policy
                .router_key
                .as_ref()
                .context("Missing Router key path")?;
            let metadata = key.symlink_metadata()?;
            ensure!(
                metadata.is_file()
                    && matches!(metadata.permissions().mode() & 0o777, 0o400 | 0o600)
                    && metadata.len() < 16384
            );
            let token = fs::read_to_string(key)?.trim().to_owned();
            ensure!(
                token.starts_with("sk-or-") && token.bytes().all(|byte| byte.is_ascii_graphic())
            );
            ensure!(seen.insert(digest(&token)));
            pool.router = Some(token);
        }
        Ok(pool)
    }

    fn publish(
        &self,
        directory: &Path,
        scope: &Scope,
        publication: Option<&Publication>,
    ) -> Result<bool> {
        let mut credentials = Vec::new();
        let scratch = tempfile::Builder::new()
            .prefix("generation-")
            .tempdir_in(directory)?;
        let stage = scratch.path();
        let complete = match publication {
            Some(depot) => depot.project(stage, &directory.join("current"))?,
            None => true,
        };
        if scope.chatgpt
            && let Some(auth) = &self.chatgpt
        {
            put(stage, "auth.json", &serde_json::to_vec(auth)?)?;
            for (key, (id, expiry)) in &self.workspaces {
                credentials.push(
                    json!({"kind":"chatgpt","account_id":id,"sha256":key,"expires_at":expiry}),
                );
            }
        }
        if scope.openrouter
            && let Some(token) = &self.router
        {
            put(stage, "router", token.as_bytes())?;
            credentials.push(json!({"kind":"openrouter","sha256":digest(token)}));
        }
        if scope.claude {
            let accounts = stage.join("claude");
            fs::create_dir(&accounts)?;
            for (name, record) in &self.claude {
                let token = record["grant"]["access_token"]
                    .as_str()
                    .context("Missing bearer")?;
                put(&accounts, name, &serde_json::to_vec(record)?)?;
                credentials.push(json!({"kind":"claude","sha256":digest(token),"expires_at":record["grant"]["expires_at"]}));
            }
            if let Some(id) = &self.default_claude {
                put(&accounts, "default", id.as_bytes())?;
            }
            fs::set_permissions(accounts, fs::Permissions::from_mode(0o755))?;
        }
        put(
            stage,
            "enrollment.json",
            &serde_json::to_vec(&json!({"credentials":credentials}))?,
        )?;
        let name = stage.file_name().context("Missing generation")?.to_owned();
        put(stage, ".published", name.as_encoded_bytes())?;
        fs::set_permissions(stage, fs::Permissions::from_mode(0o755))?;
        let current = directory.join("current");
        let previous = match fs::read_link(&current) {
            Ok(target) => {
                ensure!(target.file_name() == Some(target.as_os_str()));
                let old = directory.join(&target);
                ensure!(old.symlink_metadata()?.is_dir());
                ensure!(fs::read(old.join(".published"))? == target.as_os_str().as_encoded_bytes());
                Some(old)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let pending = directory.join("pending");
        if pending.is_symlink() {
            fs::remove_file(&pending)?;
        }
        std::os::unix::fs::symlink(&name, &pending)?;
        fs::rename(&pending, current)?;
        let _published = scratch.keep();
        // Only the generation we replaced belongs to us.
        if let Some(old) = previous {
            fs::remove_dir_all(old)?;
        }
        Ok(complete)
    }
}

/// Only four files belong to a portable Depot release. Never descend
/// into a worker's home, its store or a mutable build directory.
fn project_worker(source: &Path, target: &Path, previous: &Path) -> Result<()> {
    ensure!(source.symlink_metadata()?.is_dir());
    fs::create_dir(target)?;
    for name in ["catalog.toml", "manifest.json", "tools.json"] {
        let input = source.join(name);
        if name == "tools.json" && !input.try_exists()? {
            continue;
        }
        ensure!(input.symlink_metadata()?.is_file());
        put(target, name, &fs::read(input)?)?;
    }
    let manifest = fs::read(target.join("manifest.json"))?;
    let snapshot: Value = serde_json::from_slice(&manifest)?;
    let expected = snapshot["binary_sha256"]
        .as_str()
        .context("Missing digest")?;
    let executable = target.join("server");
    // Published generations are immutable and private to this audience.
    // Do not recopy the worker with every one-minute token renewal.
    if fs::read(previous.join("manifest.json")).is_ok_and(|bytes| bytes == manifest)
        && fs::hard_link(previous.join("server"), &executable).is_ok()
    {
        return Ok(());
    }
    let source = source.join("server");
    ensure!(source.symlink_metadata()?.is_file());
    let mut file = fs::File::open(source)?;
    let mut hash = Sha256::new();
    let mut output = fs::File::create_new(&executable)?;
    std::io::copy(&mut file, &mut output)?;
    std::io::copy(&mut fs::File::open(&executable)?, &mut hash)?;
    ensure!(format!("{:x}", hash.finalize()) == expected);
    output.set_permissions(fs::Permissions::from_mode(0o444))?;
    Ok(())
}

struct Publication {
    workers: Workers,
    library: PathBuf,
}

impl Publication {
    fn project(&self, stage: &Path, previous: &Path) -> Result<bool> {
        let depot = stage.join("depot");
        fs::create_dir(&depot)?;
        let mut complete = true;
        for worker in &self.workers {
            let name = worker.name();
            let target = depot.join(name);
            if project_worker(
                &self.library.join(name),
                &target,
                &previous.join("depot").join(name),
            )
            .is_err()
            {
                if target.try_exists()? {
                    fs::remove_dir_all(target)?;
                }
                complete = false;
                continue;
            }
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
        }
        fs::set_permissions(&depot, fs::Permissions::from_mode(0o755))?;
        Ok(complete)
    }
}

fn put(stage: &Path, name: &str, contents: &[u8]) -> Result<()> {
    let mut file = fs::File::create_new(stage.join(name))?;
    file.write_all(contents)?;
    file.set_permissions(fs::Permissions::from_mode(0o444))?;
    Ok(())
}

async fn publish() -> Result<()> {
    let root =
        PathBuf::from(std::env::var_os("RUNTIME_DIRECTORY").context("Missing runtime directory")?);
    let metadata = root.symlink_metadata()?;
    ensure!(
        root.is_absolute() && metadata.is_dir() && metadata.permissions().mode() & 0o777 == 0o700
    );
    let lock = fs::File::open(&root)?;
    lock.lock()?;
    let config = std::env::args_os().nth(1).context("Missing policy path")?;
    let mut policy: Policy = serde_json::from_slice(&fs::read(config)?)?;
    ensure!(policy.codex_home.is_absolute() && !policy.installations.is_empty());
    let operator = std::env::home_dir().context("Missing operator home")?;
    let ceilings = operator.join(".config/codex-lands/access");
    let choices = operator.join(".local/state/codex-lands/profile/land-access");
    let library = ceilings.join("depot");
    let mut selected = BTreeMap::new();
    let mut complete = true;
    for (id, scope) in &mut policy.installations {
        if id == "host" {
            ensure!(scope.openrouter && !scope.chatgpt && !scope.claude);
        } else {
            ensure!(id.len() == 24 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            let workers = if let Ok(access) = LandAccess::read(&ceilings, &choices, id) {
                *scope = access.providers(scope);
                access.effective().depot
            } else {
                *scope = Scope::default();
                complete = false;
                Workers::new()
            };
            selected.insert(
                id.clone(),
                Publication {
                    workers,
                    library: library.clone(),
                },
            );
        }
    }
    let pool = Pool::load(&policy.codex_home, &policy).await?;
    for (id, scope) in &policy.installations {
        let directory = root.join(id);
        fs::create_dir_all(&directory)?;
        ensure!(directory.symlink_metadata()?.is_dir());
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))?;
        complete &= pool.publish(&directory, scope, selected.get(id))?;
    }
    ensure!(complete, "Incomplete land publication");
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    if publish().await.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        eprintln!(
            "Could not renew land grants. Check policies, worker snapshots and saved logins."
        );
        std::process::ExitCode::FAILURE
    }
}
