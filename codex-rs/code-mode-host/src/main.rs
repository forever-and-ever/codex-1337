use clap::Parser;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[derive(Debug, Parser)]
struct Cli {
    #[arg(
        long,
        hide = true,
        conflicts_with_all = ["listen", "otel_trace_listen", "otel_trace_exporter"]
    )]
    codex_ui_plugin_process: bool,

    /// gRPC endpoint: `grpc+stdio://` (aliases `stdio` and `stdio://`) or `grpc://IP:PORT`.
    #[arg(
        long,
        value_name = "URL",
        default_value = codex_code_mode_host::DEFAULT_LISTEN_URL
    )]
    listen: String,

    /// Optional WebSocket endpoint that streams only raw OTLP trace batches.
    #[arg(long, value_name = "URL")]
    otel_trace_listen: Option<String>,

    /// Optional OTLP/HTTP JSON trace exporter endpoint, analogous to
    /// `otel.trace_exporter` in app-server configuration.
    #[arg(long, value_name = "URL", conflicts_with = "otel_trace_listen")]
    otel_trace_exporter: Option<String>,
}

#[tokio::main(flavor = "current_thread")]
async fn run(cli: Cli) -> anyhow::Result<()> {
    if cli.otel_trace_listen.is_some() || cli.otel_trace_exporter.is_some() {
        anyhow::bail!("OpenTelemetry exporters are not supported by this distribution");
    }
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_filter(tracing_subscriber::filter::LevelFilter::INFO),
        )
        .init();
    codex_code_mode_host::run_main(&cli.listen).await
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if cli.codex_ui_plugin_process {
        return codex_code_mode_runtime::run_ui_sandbox().map_err(Into::into);
    }
    run(cli)
}
