# Build and install on Linux

For a client without a compiler, [copy a build over SSH](fork.md#install-the-client).
For a source build, start with Git, [rustup](https://rustup.rs),
[uv](https://docs.astral.sh/uv/) and Python 3.12 or newer. On Ubuntu 24.04:

```sh
sudo apt-get install bubblewrap build-essential clang cmake libcap-dev libdbus-1-dev libssl-dev mold pkg-config ripgrep rsync xdg-dbus-proxy zsh
git clone https://github.com/forever-and-ever/codex-1337.git
cd codex-1337
(cd codex-rs && rustup show active-toolchain)
```

Put the [pinned Verus release](../proofs/README.md#running-locally) on
`PATH`. The [Linux gate](../.github/workflows/linux-portability.yml) shows
the archive and checksum for x86-64.

```sh
scripts/install-local --check
```

This builds all three programs, runs the proofs, checks the binary inputs
and build paths, and smoke-tests a disposable package. It needs no account,
display or systemd session. The first build downloads [verified V8
artifacts](fork.md#build-inputs).

To install from a clean checkout, run `scripts/install-local` in a Linux
user session with systemd, a private `/run/user/<uid>`, unprivileged
Bubblewrap and Landlock ABI 6 or newer (Linux 6.12+ with Landlock enabled).
The installer checks [headless execution](fork.md#desktop-access) before
switching releases. Put
`~/.local/bin` first on `PATH`. This installs the client and managed server;
[server updates wait for idle](fork.md#local-tui-releases).

## Development

From `codex-rs`, use `../.cargo/launch cargo build --bin codex`.
To run tests, install `just` and `cargo-nextest` with Cargo. Run
`just test -p codex-tui --lib` for the TUI or `just test` for the workspace.
The Linux test harness requires working unprivileged Bubblewrap and
disk-backed scratch space.

For the fork checks, fetch the merged release tag from
`https://github.com/openai/codex.git` if it’s missing. Then run
`python3 scripts/check_portability.py` and `scripts/check_fork_lints.py`
from the repository root.

## Tracing / verbose logging

Codex is written in Rust, so it honors the `RUST_LOG` environment variable to configure its logging behavior.

Each process keeps recent diagnostics in a bounded in-memory flight recorder and writes nothing by default. `codex logs` reads the shared app server's recorder (`--thread`, `--level`, `--since`, `--follow`); SIGUSR1, a panic, or the start of a forced app-server shutdown dumps a process's recorder under `$CODEX_HOME/log/flight-recorder/`. Set `log_dir` explicitly to enable a plaintext TUI log for a run:

```bash
codex -c log_dir=./.codex-log
tail -F ./.codex-log/codex-tui.log
```

Non-interactive commands use an explicit verb: `codex exec run [PROMPT]` starts a new task (`run` without a prompt, or with `-`, reads stdin); `resume`, `fork`, and `review` select the other modes. Unknown verbs are errors, never prompts. These commands default to `RUST_LOG=error`, but messages are printed inline, so there is no need to monitor a separate file.

See the Rust documentation on [`RUST_LOG`](https://docs.rs/env_logger/latest/env_logger/#enabling-logging) for more information on the configuration options.
