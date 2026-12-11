//! CLI login commands and their direct-user observability surfaces.
//!
//! The TUI path already installs a broader tracing stack with feedback, OpenTelemetry, and other
//! interactive-session layers. Direct `codex login` intentionally does less: it preserves the
//! existing stderr/browser UX and adds only a small file-backed tracing layer for login-specific
//! targets. Keeping that setup local avoids pulling the TUI's session-oriented logging machinery
//! into a one-shot CLI command while still producing a durable `codex-login.log` artifact that
//! support can request from users.

use codex_cloud_config::ConfigServerLoginMethod;
use codex_cloud_config::config_server_device_code_message;
use codex_config::types::AuthCredentialsStoreMode;
use codex_core::config::Config;
use codex_login::AuthKeyringBackendKind;
use codex_login::AuthRouteConfig;
use codex_login::CLIENT_ID;
use codex_login::CodexAuth;
use codex_login::ServerOptions;
use codex_login::login_with_access_token;
use codex_login::login_with_api_key;
use codex_login::logout_with_revoke;
use codex_login::run_device_code_login;
use codex_login::run_login_server;
use codex_mcp::ema_auth_scope;
use codex_protocol::config_types::ForcedLoginMethod;
use codex_rmcp_client::EnterpriseOAuthCredentialGuard;
use codex_utils_cli::CliConfigOverrides;
use std::fs::OpenOptions;
use std::io::IsTerminal;
use std::io::Read;
use std::path::PathBuf;
use tracing_appender::non_blocking;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const CHATGPT_LOGIN_DISABLED_MESSAGE: &str =
    "ChatGPT login is disabled. Use API key login instead.";
const API_KEY_LOGIN_DISABLED_MESSAGE: &str =
    "API key login is disabled. Use ChatGPT login instead.";
const ACCESS_TOKEN_LOGIN_DISABLED_MESSAGE: &str =
    "Access token login is disabled. Use API key login instead.";
const LOGIN_SUCCESS_MESSAGE: &str = "Successfully logged in";
const API_KEY_AUTHENTICATION_NOTICE: &str = "Authentication is checked when you send a request.";
const DEFAULT_LOGIN_LOG_FILTER: &str =
    "codex_cli=info,codex_core=info,codex_login=info,codex_otel::auth_storage=warn";

/// Installs a small file-backed tracing layer for direct `codex login` flows.
///
/// This deliberately duplicates a narrow slice of the TUI logging setup instead of reusing it
/// wholesale. The TUI stack includes session-oriented layers that are valuable for interactive
/// runs but unnecessary for a one-shot login command. Keeping the direct CLI path local lets this
/// command produce a durable `codex-login.log` artifact without coupling it to the TUI's broader
/// telemetry and feedback initialization.
fn init_login_file_logging(config: &Config) -> Option<WorkerGuard> {
    let log_dir = match codex_core::config::log_dir(config) {
        Ok(log_dir) => log_dir,
        Err(err) => {
            eprintln!("Warning: failed to resolve login log directory: {err}");
            return None;
        }
    };

    if let Err(err) = std::fs::create_dir_all(&log_dir) {
        eprintln!(
            "Warning: failed to create login log directory {}: {err}",
            log_dir.display()
        );
        return None;
    }

    let mut log_file_opts = OpenOptions::new();
    log_file_opts.create(true).append(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        log_file_opts.mode(0o600);
    }

    let log_path = log_dir.join("codex-login.log");
    let log_file = match log_file_opts.open(&log_path) {
        Ok(log_file) => log_file,
        Err(err) => {
            eprintln!(
                "Warning: failed to open login log file {}: {err}",
                log_path.display()
            );
            return None;
        }
    };

    let (non_blocking, guard) = non_blocking(log_file);
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOGIN_LOG_FILTER));
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(non_blocking)
        .with_target(true)
        .with_ansi(false)
        .with_filter(env_filter);

    // Direct `codex login` otherwise relies on ephemeral stderr and browser output.
    // Persist the same login targets to a file so support can inspect auth failures
    // without reproducing them through TUI or app-server.
    if let Err(err) = tracing_subscriber::registry().with(file_layer).try_init() {
        eprintln!(
            "Warning: failed to initialize login log file {}: {err}",
            log_path.display()
        );
        return None;
    }

    Some(guard)
}

fn print_login_server_start(actual_port: u16, auth_url: &str) {
    eprintln!(
        "Starting local login server on http://localhost:{actual_port}.\nIf your browser did not open, navigate to this URL to authenticate:\n\n{auth_url}\n\nOn a remote or headless machine? Use `codex login --device-auth` instead."
    );
}

pub async fn login_with_chatgpt(
    codex_home: PathBuf,
    forced_chatgpt_workspace_id: Option<Vec<String>>,
    cli_auth_credentials_store_mode: AuthCredentialsStoreMode,
    auth_keyring_backend_kind: AuthKeyringBackendKind,
    auth_route_config: AuthRouteConfig,
) -> std::io::Result<()> {
    // Login adds/replaces one account; only explicit logout revokes credentials.
    let opts = ServerOptions::new(
        codex_home,
        CLIENT_ID.to_string(),
        forced_chatgpt_workspace_id,
        cli_auth_credentials_store_mode,
        auth_keyring_backend_kind,
        auth_route_config,
    );
    let server = run_login_server(opts)?;

    print_login_server_start(server.actual_port, &server.auth_url);

    server.block_until_done().await
}

async fn finish_login(config: &Config, result: std::io::Result<()>) -> ! {
    match result {
        Ok(_) => {
            finish_auth_change(config, LOGIN_SUCCESS_MESSAGE).await;
        }
        Err(e) => {
            eprintln!("Error logging in: {e}");
            std::process::exit(1);
        }
    }
}

async fn ensure_config_server_resolution_current(
    cli_config_overrides: &CliConfigOverrides,
    resolution: &codex_config::ConfigServerResolution,
) -> std::io::Result<()> {
    let overrides = cli_config_overrides
        .parse_overrides()
        .map_err(std::io::Error::other)?;
    let current = Config::load_with_cli_overrides(overrides).await?;
    let routes = current.auth_route_config();
    let factory = routes.bootstrap_http_client_factory();
    if current
        .config_layer_stack
        .requirements_toml()
        .config_server
        .as_ref()
        != Some(&resolution.configured)
        || factory.outbound_proxy_policy() != resolution.outbound_proxy_policy
        || factory.allows_system_proxy_fallback() != resolution.system_proxy_fallback
    {
        return Err(std::io::Error::other(
            "Config server settings changed during sign-in. Run codex login again.",
        ));
    }
    Ok(())
}

async fn run_interactive_login(
    cli_config_overrides: CliConfigOverrides,
    config_server_login_method: ConfigServerLoginMethod,
    chatgpt_login: impl AsyncFnOnce(&Config) -> std::io::Result<()>,
) -> ! {
    let config = load_config_or_exit(cli_config_overrides.clone()).await;
    let Some(server) = config
        .config_layer_stack
        .requirements_toml()
        .config_server
        .as_ref()
    else {
        let _login_log_guard = init_login_file_logging(&config);
        let result = chatgpt_login(&config).await;
        finish_login(&config, result).await;
    };

    let network = codex_app_server_embedding::EmbeddedNetworkPolicy::load(
        &codex_config::LoaderOverrides::default(),
    )
    .await;
    let result = codex_cloud_config::login_to_config_server(
        network.bind_bootstrap_auth(config.auth_config()),
        server,
        config_server_login_method,
        async |resolution| {
            ensure_config_server_resolution_current(&cli_config_overrides, resolution).await?;
            network.refresh_local(&Default::default()).await
        },
        async |loader| {
            let resolution = loader.config_server_resolution().cloned().ok_or_else(|| {
                std::io::Error::other("Config server resolution missing during sign-in")
            })?;
            let overrides = cli_config_overrides
                .parse_overrides()
                .map_err(std::io::Error::other)?;
            let loaded = codex_core::config::ConfigBuilder::default()
                .codex_home(config.codex_home.to_path_buf())
                .cli_overrides(overrides)
                .cloud_config_bundle(loader)
                .build_with_validation(|_, _, stack| stack.ensure_config_server_applied())
                .await?;
            loaded.auth_config().validate()?;
            ensure_config_server_resolution_current(&cli_config_overrides, &resolution).await?;
            Ok(loaded)
        },
    )
    .await;
    match result {
        Ok(mut loaded) => {
            network.activate(&mut loaded);
            let _login_log_guard = init_login_file_logging(&loaded);
            finish_auth_change(&loaded, LOGIN_SUCCESS_MESSAGE).await
        }
        Err(error) => {
            let _login_log_guard = init_login_file_logging(&config);
            finish_login(&config, Err(error)).await
        }
    }
}

pub async fn run_login_with_browser(cli_config_overrides: CliConfigOverrides) -> ! {
    let chatgpt_login = async move |config: &Config| {
        tracing::info!("starting browser login flow");

        if !config
            .auth_config()
            .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
        {
            eprintln!("{CHATGPT_LOGIN_DISABLED_MESSAGE}");
            std::process::exit(1);
        }

        let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
        login_with_chatgpt(
            config.codex_home.to_path_buf(),
            effective_chatgpt_workspaces,
            config.cli_auth_credentials_store_mode,
            config.auth_keyring_backend_kind(),
            config.auth_route_config(),
        )
        .await
    };
    run_interactive_login(
        cli_config_overrides,
        ConfigServerLoginMethod::Browser,
        chatgpt_login,
    )
    .await
}

pub async fn run_login_with_api_key(
    cli_config_overrides: CliConfigOverrides,
    api_key: String,
) -> ! {
    let config = load_managed_login_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting api key login flow");

    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Api)
    {
        eprintln!("{API_KEY_LOGIN_DISABLED_MESSAGE}");
        std::process::exit(1);
    }

    match login_with_api_key(
        &config.codex_home,
        &api_key,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
    ) {
        Ok(_) => {
            finish_auth_change(
                &config,
                &format!("API key saved. {API_KEY_AUTHENTICATION_NOTICE}"),
            )
            .await;
        }
        Err(e) => {
            eprintln!("Error logging in: {e}");
            std::process::exit(1);
        }
    }
}

pub async fn run_login_with_access_token(
    cli_config_overrides: CliConfigOverrides,
    access_token: String,
) -> ! {
    let config = load_managed_login_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting access token login flow");

    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
    {
        eprintln!("{ACCESS_TOKEN_LOGIN_DISABLED_MESSAGE}");
        std::process::exit(1);
    }

    let auth_route_config = config.auth_route_config();
    let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
    match login_with_access_token(
        &config.codex_home,
        &access_token,
        config.cli_auth_credentials_store_mode,
        effective_chatgpt_workspaces.as_deref(),
        Some(&config.chatgpt_base_url),
        config.auth_keyring_backend_kind(),
        &auth_route_config,
    )
    .await
    {
        Ok(_) => {
            finish_auth_change(&config, LOGIN_SUCCESS_MESSAGE).await;
        }
        Err(e) => {
            eprintln!("Error logging in with access token: {e}");
            std::process::exit(1);
        }
    }
}

pub fn read_api_key_from_stdin() -> String {
    read_stdin_secret(
        "--with-api-key expects the API key on stdin. Try piping it, e.g. `printenv OPENAI_API_KEY | codex login --with-api-key`.",
        "Reading API key from stdin...",
        "No API key provided via stdin.",
    )
}

pub fn read_access_token_from_stdin() -> String {
    read_stdin_secret(
        "--with-access-token expects the access token on stdin. Try piping it, e.g. `printenv CODEX_ACCESS_TOKEN | codex login --with-access-token`.",
        "Reading access token from stdin...",
        "No access token provided via stdin.",
    )
}

fn read_stdin_secret(terminal_message: &str, reading_message: &str, empty_message: &str) -> String {
    let mut stdin = std::io::stdin();

    if stdin.is_terminal() {
        eprintln!("{terminal_message}");
        std::process::exit(1);
    }

    eprintln!("{reading_message}");

    let mut buffer = String::new();
    if let Err(err) = stdin.read_to_string(&mut buffer) {
        eprintln!("Failed to read stdin: {err}");
        std::process::exit(1);
    }

    let secret = buffer.trim().to_string();
    if secret.is_empty() {
        eprintln!("{empty_message}");
        std::process::exit(1);
    }

    secret
}

/// Login using the OAuth device code flow.
pub async fn run_login_with_device_code(
    cli_config_overrides: CliConfigOverrides,
    issuer_base_url: Option<String>,
    client_id: Option<String>,
) -> ! {
    let chatgpt_login = async move |config: &Config| {
        tracing::info!("starting device code login flow");
        if !config
            .auth_config()
            .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
        {
            eprintln!("{CHATGPT_LOGIN_DISABLED_MESSAGE}");
            std::process::exit(1);
        }
        let auth_route_config = config.auth_route_config();
        let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
        let mut opts = ServerOptions::new(
            config.codex_home.to_path_buf(),
            client_id.unwrap_or(CLIENT_ID.to_string()),
            effective_chatgpt_workspaces,
            config.cli_auth_credentials_store_mode,
            config.auth_keyring_backend_kind(),
            auth_route_config,
        );
        if let Some(iss) = issuer_base_url {
            opts.issuer = iss;
        }
        run_device_code_login(opts).await
    };
    run_interactive_login(
        cli_config_overrides,
        ConfigServerLoginMethod::DeviceCode {
            browser_fallback: None,
            present: |prompt| eprintln!("{}", config_server_device_code_message(prompt)),
        },
        chatgpt_login,
    )
    .await
}

/// Prefers device-code login (with `open_browser = false`) when headless environment is detected, but keeps
/// `codex login --provider openai` working where device-code may be disabled/feature-gated.
/// If `run_device_code_login` returns `ErrorKind::NotFound` ("device-code unsupported"), this
/// falls back to starting the local browser login server.
pub async fn run_login_with_device_code_fallback_to_browser(
    cli_config_overrides: CliConfigOverrides,
    issuer_base_url: Option<String>,
    client_id: Option<String>,
) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;
    let _login_log_guard = init_login_file_logging(&config);
    tracing::info!("starting login flow with device code fallback");
    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Chatgpt)
    {
        eprintln!("{CHATGPT_LOGIN_DISABLED_MESSAGE}");
        std::process::exit(1);
    }
    let auth_route_config = config.auth_route_config();

    let effective_chatgpt_workspaces = config.auth_config().effective_chatgpt_workspaces();
    let mut opts = ServerOptions::new(
        config.codex_home.to_path_buf(),
        client_id.unwrap_or(CLIENT_ID.to_string()),
        effective_chatgpt_workspaces,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
        auth_route_config,
    );
    if let Some(iss) = issuer_base_url {
        opts.issuer = iss;
    }
    opts.open_browser = false;

    match run_device_code_login(opts.clone()).await {
        Ok(()) => {
            finish_auth_change(&config, LOGIN_SUCCESS_MESSAGE).await;
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                eprintln!("Device code login is not enabled; falling back to browser login.");
                match run_login_server(opts) {
                    Ok(server) => {
                        print_login_server_start(server.actual_port, &server.auth_url);
                        match server.block_until_done().await {
                            Ok(()) => {
                                finish_auth_change(&config, LOGIN_SUCCESS_MESSAGE).await;
                            }
                            Err(e) => {
                                eprintln!("Error logging in: {e}");
                                std::process::exit(1);
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Error logging in: {e}");
                        std::process::exit(1);
                    }
                }
            } else {
                eprintln!("Error logging in with device code: {e}");
                std::process::exit(1);
            }
        }
    }
}

#[path = "login_status.rs"]
pub(crate) mod provider_status;

pub async fn run_login_status(cli_config_overrides: CliConfigOverrides) -> ! {
    // TELOS(provider-login): keep explicit OpenAI status while sharing the combined report.
    provider_status::run_openai(cli_config_overrides).await
}

async fn logout_config_server(
    config: &Config,
    loader_overrides: &codex_config::LoaderOverrides,
) -> std::io::Result<bool> {
    let network = codex_app_server_embedding::EmbeddedNetworkPolicy::load(loader_overrides).await;
    match codex_cloud_config::managed_config_auth_manager(
        network.bind_bootstrap_auth(config.auth_config()),
        config.config_layer_stack.requirements_toml(),
    )
    .await?
    {
        Some((_, Some(manager))) => {
            let _attempt = manager.try_start_login()?;
            manager.logout().await
        }
        Some((_, None)) | None => Ok(false),
    }
}

pub async fn run_logout(cli_config_overrides: CliConfigOverrides) -> ! {
    let config = load_config_or_exit(cli_config_overrides).await;
    let auth_route_config = config.auth_route_config();
    let config_server_logout = if config
        .config_layer_stack
        .requirements_toml()
        .requires_remote_config()
    {
        logout_config_server(&config, &Default::default()).await
    } else {
        Ok(false)
    };
    if let Err(error) = &config_server_logout
        && error
            .get_ref()
            .and_then(|source| source.downcast_ref::<codex_login::OAuthSessionError>())
            == Some(&codex_login::OAuthSessionError::LoginInProgress)
    {
        eprintln!("Error logging out: {error}");
        std::process::exit(1);
    }

    // Cleanup is independent of the current feature gate. Retain the grant lock
    // through account removal so another process cannot commit a late login.
    let enterprise_guard = async {
        let Some(profile) = &config.mcp_enterprise_managed_auth else {
            return Ok::<_, anyhow::Error>(None);
        };
        let auth = config
            .auth_config()
            .load_auth(/*enable_codex_api_key_env*/ false)
            .await?;
        let Some(scope) = ema_auth_scope(auth.as_ref()) else {
            return Ok(None);
        };
        EnterpriseOAuthCredentialGuard::acquire_for_logout(
            &profile.idp.credential_name(&scope),
            &profile.idp.issuer,
            config.mcp_oauth_credentials_store_mode,
            config.auth_keyring_backend_kind(),
        )
        .await
    }
    .await;
    let cleanup_failed = match &enterprise_guard {
        Ok(Some(guard)) => guard.delete_tokens().is_err(),
        Ok(None) => false,
        Err(_) => true,
    };
    if cleanup_failed {
        eprintln!("Warning: failed to remove enterprise authorization; continuing account logout");
    }

    let logged_out = match logout_with_revoke(
        &config.codex_home,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
        &auth_route_config,
    )
    .await
    {
        Ok(logged_out) => logged_out,
        Err(err) => {
            eprintln!("Error logging out: {err}");
            std::process::exit(1);
        }
    };
    drop(enterprise_guard);

    let config_server_logged_out = match config_server_logout {
        Ok(removed) => removed,
        Err(error) => {
            eprintln!("Error logging out: {error}");
            std::process::exit(1);
        }
    };
    let message = if logged_out || config_server_logged_out {
        "Successfully logged out"
    } else {
        "Not logged in"
    };
    finish_auth_change(&config, message).await;
}

async fn finish_auth_change(config: &Config, message: &str) -> ! {
    let socket = match codex_app_server::app_server_control_socket_path(&config.codex_home) {
        Ok(socket) => socket,
        Err(err) => {
            eprintln!(
                "Authentication changed, but the app-server socket could not be resolved: {err}"
            );
            std::process::exit(1);
        }
    };
    if socket.as_path().exists()
        && let Err(err) = codex_app_server_daemon::reload_auth(socket.as_path()).await
    {
        eprintln!("Authentication changed, but the running app server did not adopt it: {err}");
        std::process::exit(1);
    }
    // Logging in adds an account and logging out may promote another, so name the result.
    match config
        .auth_config()
        .load_auth(/*enable_codex_api_key_env*/ false)
        .await
        .ok()
        .flatten()
        .filter(CodexAuth::is_chatgpt_auth)
        .and_then(|auth| auth.get_account_email())
    {
        Some(email) => {
            eprintln!("{message}. Active account: {email}; choose another with /account.")
        }
        None => eprintln!("{message}"),
    }
    std::process::exit(0);
}

async fn load_managed_login_config_or_exit(cli_config_overrides: CliConfigOverrides) -> Config {
    let config = load_config_or_exit(cli_config_overrides.clone()).await;
    if !config
        .config_layer_stack
        .requirements_toml()
        .requires_remote_config()
    {
        return config;
    }

    // A provider credential change only needs an existing policy grant.
    // Unlike explicit config-server login, it must not replace a valid grant.
    let result = async {
        let loader_overrides = codex_config::LoaderOverrides::default();
        let network =
            codex_app_server_embedding::EmbeddedNetworkPolicy::load(&loader_overrides).await;
        let auth = network.bind_bootstrap_auth(config.auth_config());
        let auth_route_config = auth.auth_route_config.clone();
        let resolution = codex_cloud_config::ensure_config_server_login(
            auth,
            config.config_layer_stack.requirements_toml(),
            async |_| ConfigServerLoginMethod::Browser,
        )
        .await?;
        let mut loaded = crate::cloud_config::load_config_with_resolution(
            &cli_config_overrides,
            loader_overrides,
            resolution.as_ref(),
        )
        .await
        .map_err(|error| std::io::Error::other(format!("{error:#}")))?;
        network.activate(&mut loaded);
        loaded.application_auth_route_config = Some(auth_route_config);
        Ok(loaded)
    }
    .await;
    match result {
        Ok(loaded) => loaded,
        Err(error) => finish_login(&config, Err(error)).await,
    }
}

pub(crate) async fn load_config_or_exit(cli_config_overrides: CliConfigOverrides) -> Config {
    let cli_overrides = match cli_config_overrides.parse_overrides() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Error parsing -c overrides: {e}");
            std::process::exit(1);
        }
    };

    match Config::load_with_cli_overrides(cli_overrides).await {
        Ok(config) => match config.auth_config().validate() {
            Ok(()) => config,
            Err(e) => {
                eprintln!("Error loading configuration: {e}");
                std::process::exit(1);
            }
        },
        Err(e) => {
            eprintln!("Error loading configuration: {e}");
            std::process::exit(1);
        }
    }
}

fn safe_format_key(key: &str) -> String {
    if key.len() <= 13 {
        return "***".to_string();
    }
    let prefix = &key[..8];
    let suffix = &key[key.len() - 5..];
    format!("{prefix}***{suffix}")
}

#[cfg(test)]
#[path = "login_storage_tests.rs"]
mod storage_tests;

#[cfg(test)]
mod tests {
    use super::logout_config_server;
    use super::safe_format_key;
    use codex_config::LoaderOverrides;
    use codex_core::config::ConfigBuilder;
    use pretty_assertions::assert_eq;
    use std::io::ErrorKind;
    use std::net::TcpListener;
    use tempfile::tempdir;

    use super::config_server_device_code_message;
    use codex_login::OAuthDeviceCodePrompt;

    #[test]
    fn config_server_device_code_prompt_shows_verification_url_and_code() {
        insta::assert_snapshot!(codex_cloud_config::config_server_sign_in_message("https://login.example/authorize"), @"To sign in to the config server, open https://login.example/authorize");
        let prompt = OAuthDeviceCodePrompt {
            verification_uri: "https://login.example/device"
                .parse()
                .expect("valid verification URL"),
            user_code: "ABCD-EFGH".into(),
        };
        insta::assert_snapshot!(config_server_device_code_message(&prompt), @"To sign in to the config server, open https://login.example/device and enter code ABCD-EFGH.");
    }

    #[tokio::test]
    async fn logout_config_server_rejects_an_in_progress_first_login() -> anyhow::Result<()> {
        let home = tempdir()?;
        let requirements_path = home.path().join("requirements.toml");
        std::fs::write(
            &requirements_path,
            r#"
[config_server]
base_url = "https://config.example.test"
[config_server.oauth]
authorization_url = "https://login.example.test/authorize"
token_url = "https://login.example.test/token"
client_id = "cli"
"#,
        )?;
        let overrides = LoaderOverrides {
            system_requirements_path: Some(requirements_path),
            ignore_project_config: true,
            ..LoaderOverrides::without_managed_config_for_tests()
        };
        let config = ConfigBuilder::default()
            .codex_home(home.path().to_path_buf())
            .loader_overrides(overrides.clone())
            .build()
            .await?;
        let network = codex_app_server_embedding::EmbeddedNetworkPolicy::load(&overrides).await;
        let (_, manager) = codex_cloud_config::managed_config_auth_manager(
            network.bind_bootstrap_auth(config.auth_config()),
            config.config_layer_stack.requirements_toml(),
        )
        .await?
        .expect("config server");
        let _attempt = manager.as_ref().unwrap().try_start_login()?;

        let error = logout_config_server(&config, &overrides)
            .await
            .expect_err("first login still owns the grant reservation");
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        Ok(())
    }

    #[tokio::test]
    async fn logout_without_explicit_oauth_does_not_contact_config_server() -> anyhow::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base_url = format!("https://{}", listener.local_addr()?);

        // An allowed destination also stays untouched: the network policy must not
        // be what prevents anonymous discovery on logout.
        for permission in ["allow", "deny"] {
            let home = tempdir()?;
            let requirements_path = home.path().join("requirements.toml");
            std::fs::write(
                &requirements_path,
                format!(
                    r#"
[config_server]
base_url = "{base_url}"

[application.network.domains]
"127.0.0.1" = "{permission}"
"#,
                ),
            )?;
            let overrides = LoaderOverrides {
                system_requirements_path: Some(requirements_path),
                ignore_project_config: true,
                ..LoaderOverrides::without_managed_config_for_tests()
            };
            let config = ConfigBuilder::default()
                .codex_home(home.path().to_path_buf())
                .loader_overrides(overrides.clone())
                .build()
                .await?;
            assert!(
                config
                    .config_layer_stack
                    .requirements_toml()
                    .requires_remote_config()
            );

            assert!(!logout_config_server(&config, &overrides).await?);
            assert_eq!(
                listener
                    .accept()
                    .expect_err("logout contacted the config server without explicit OAuth")
                    .kind(),
                ErrorKind::WouldBlock,
                "{permission}",
            );
        }
        Ok(())
    }

    #[test]
    fn formats_long_key() {
        let key = "sk-proj-1234567890ABCDE";
        assert_eq!(safe_format_key(key), "sk-proj-***ABCDE");
    }

    #[test]
    fn short_key_returns_stars() {
        let key = "sk-proj-12345";
        assert_eq!(safe_format_key(key), "***");
    }
}
