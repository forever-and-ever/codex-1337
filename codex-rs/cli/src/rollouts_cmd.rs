//! `codex rollouts compress`: converts every plain and single-frame rollout to the framed encoding.
//!
//! Each conversion holds its thread's writer lock: a live thread is skipped for a later run, and a
//! thread resumed during its own conversion briefly reports an active writer. Stored rollout paths
//! name the logical `.jsonl` file whatever its encoding, so no stored row changes.

use clap::Parser;
use clap::Subcommand;
use codex_core::config::ConfigBuilder;
use codex_protocol::ThreadId;
use codex_protocol::protocol::EventMsg;
use codex_rollout::RolloutCensus;
use codex_rollout::RolloutItem;
use codex_utils_cli::CliConfigOverrides;
use std::io::BufRead;

#[derive(Debug, Parser)]
pub(crate) struct RolloutsCommand {
    #[command(subcommand)]
    action: RolloutsAction,
}

#[derive(Debug, Subcommand)]
enum RolloutsAction {
    /// Validate a transferred chat's binding with the resume decoder.
    #[command(hide = true)]
    CheckBinding,
    /// Convert plain and single-frame rollouts to the framed encoding.
    Compress {
        /// Only count rollouts per encoding.
        #[arg(long)]
        check: bool,
    },
}

pub(crate) async fn run(
    command: RolloutsCommand,
    config_overrides: CliConfigOverrides,
) -> anyhow::Result<()> {
    let RolloutsAction::Compress { check } = command.action else {
        return check_binding();
    };
    let overrides = config_overrides
        .parse_overrides()
        .map_err(anyhow::Error::msg)?;
    let config = ConfigBuilder::default()
        .cli_overrides(overrides)
        .build()
        .await?;
    let codex_home = config.codex_home.to_path_buf();
    let rollouts = {
        let codex_home = codex_home.clone();
        tokio::task::spawn_blocking(move || codex_rollout::local_rollouts(codex_home.as_path()))
            .await??
    };
    let census = RolloutCensus::of(&rollouts);
    println!(
        "{} plain, {} single-frame, {} framed rollouts",
        census.plain, census.single_frame, census.framed
    );
    if check || census.unconverted() == 0 {
        return Ok(());
    }

    let tally = tokio::task::spawn_blocking(move || {
        codex_rollout::convert_rollouts(codex_home.as_path(), rollouts)
    })
    .await?;
    for (path, err) in &tally.failed {
        eprintln!("{}: {err}", path.display());
    }
    println!(
        "converted {} rollouts: {} MiB -> {} MiB",
        tally.converted,
        tally.bytes_before >> 20,
        tally.bytes_after >> 20
    );
    if tally.busy > 0 {
        println!(
            "{} rollouts have live writers; rerun once those threads are idle",
            tally.busy
        );
    }
    anyhow::ensure!(
        tally.failed.is_empty(),
        "{} rollouts failed to convert",
        tally.failed.len()
    );
    Ok(())
}

/// The transfer tool supplies its expected binding, then the exact header and
/// newest owned settings after the last checkpoint. Never print their contents.
fn check_binding() -> anyhow::Result<()> {
    let mut input = std::io::stdin().lock().lines();
    let mut next = || input.next().and_then(Result::ok);
    let Some((owner, provider, account)) =
        next().and_then(|line| serde_json::from_str::<(ThreadId, String, String)>(&line).ok())
    else {
        anyhow::bail!("Missing transfer binding.");
    };
    let mut record = || {
        let line = next()?;
        Some(codex_rollout::parse_rollout_line(&line).ok()?.item)
    };
    let Some(RolloutItem::SessionMeta(header)) = record() else {
        anyhow::bail!("Invalid transfer header.");
    };
    let Some(RolloutItem::EventMsg {
        event: EventMsg::ThreadSettingsApplied(event),
        ..
    }) = record()
    else {
        anyhow::bail!("Invalid transfer settings.");
    };
    anyhow::ensure!(
        input.next().is_none()
            && !provider.is_empty()
            && !account.is_empty()
            && header.meta.id == owner
            && header.meta.model_provider.as_deref() == Some(provider.as_str())
            && event.thread_id == Some(owner)
            && event.thread_settings.model_provider_id == provider
            && event.thread_settings.account_id.as_ref() == Some(&account),
        "Transfer binding mismatch."
    );
    Ok(())
}
