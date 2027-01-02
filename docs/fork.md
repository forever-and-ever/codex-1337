# Codex-1337 fork reference

Sections routed from `AGENTS.md`.

## Glossary

These terms have several meanings in the code or name fork concepts. Use the
qualified forms.

- Backend: the Codex app server that owns a conversation. Its identity survives
  a transport reconnect. The SSH badge names a configured backend, not a model
  provider or the machine that runs an individual tool.

- [Land](lands.md): work that can share an OS identity and its data. The
  offline controller addresses each installation by ID, not by its displayed
  label.

- Preamble: the initial instructions, tools and managed context of one context
  window. [Injections](#model-input) show additional context. Preamble
  starts collapsed and opens its client-only census before a separate source
  fold. Raw shows the retained capture; Fmt uses the terminal's default background
  for its structural or semantic projection, without changing context inclusion
  or meaning. Unsafe terminal controls are
  visibly escaped with a client notice. Tool Declarations contains submitted
  definitions as client JSON, not raw wire bytes or the provider's unobservable
  internal rendering. Its body is model-bound; its heading is human-only.
  Additional-tools Injections keep their definitions behind an independent,
  initially closed Raw Context fold. Older mixed captures
  retain a legacy label rather than guessed section boundaries. User messages,
  assistant prose, disclosed raw reasoning, inter-agent prose and other incoming
  context lie on the worn pack's prompt, response, reasoning, message and
  environment grounds. Verbatim tool-call source also lies on the environment ground; syntax
  highlighting alone remains Raw. Human-only headings,
  summaries, notices and diagnostic decoration
  use the terminal's default background, never grey or reverse video. Author
  color does not determine context inclusion. `/context` opens a read-only Context
  snapshot of retained special material, including superseded copies and amendments;
  it neither injects text nor wakes an unloaded thread. Older windows without a
  saved inspection prefix become inspectable after their next model request.
- alarm: a thread-owned clock or exec-session watch that sounds once and queues
  a model-visible result. An alarm sounding is its delivered result. Heartbeats
  are upstream user-authored scheduled tasks (`UserInputOrigin::Heartbeat`),
  not alarms. `clock.sleep` blocks its current tool call;
  an alarm leaves the agent free to work. XSync desktop attention
  (`desktop_attention.rs`) watches desktop activity, not thread alarm conditions.
- nested tool, roster: a nested tool is one that a Code Mode cell calls as
  `tools.<member>`. The roster lists, by name and one purpose sentence, the nested
  tools whose contracts wait for `describe_tool`; the model reads it as the
  `<nested_tools>` section. Qualify every other roster: agent roster, skill roster.
- native: never used alone. Native history
  (`codex-rs/tui/src/app/native_history.rs`) is output written to the terminal's own
  scrollback. Provider-native items are a model provider's own wire format and
  state (`NativeToolCall`, `NativeCompaction`), and native Claude is the provider
  that calls the Anthropic Messages API directly. A native execution result is the
  structured result of Codex's own `exec_command` and `write_stdin` tools.
- owned: the owned screen is the fullscreen renderer, which owns the terminal
  screen. A Code Mode owner (`CodeModeOwner`) identifies the Code Mode execution
  that issued a nested item.
- receipt: a record that an operation took place, with its outcome, named after
  the operation (`FileChangeReceipt`, `DeliveryReceipt`). A status that may still be
  pending or may have failed is not a receipt; the TUI's `FarmReceipt` is misnamed.
- family: a root conversation and its subagent descendants.
- farm: the user's direct delegation of a task to a new subagent, started fresh or
  forked with full history, without a turn of the parent agent.
- retire, unload, close: retiring removes an idle subagent subtree from its family
  permanently and keeps its saved history. Unloading drops a thread's in-memory
  runtime and keeps it in its family. `ThreadClosed` reports that a runtime
  stopped, not a change of membership.
- OpenRouter host, endpoint, provider: a host is a company serving OpenRouter
  models, named by its base endpoint slug (`deepseek`); an endpoint is one of its
  serving units, `host[/variant][/region][/tier]` (`deepinfra/turbo`). OpenRouter's
  own documentation calls hosts "providers"; in Codex a provider is only a model
  provider such as `openrouter`. A saved model's endpoint filter admits all
  endpoints, only listed ones, or all but listed ones. An OpenRouter key is a named
  API key whose secret stays in its file; spend is summed `usage.cost` in dollars,
  and balance is credits minus usage.
- reload, idle restart: `/reload` replaces the TUI process through the reload host
  without detaching its server connection. An idle restart replaces it after five
  quiet minutes when a newer installation exists, through the reload host when one
  is present (hosted) and by `exec` otherwise (unhosted).
- dialogue, work: dialogue keeps prompts, question exchanges and final replies.
  An assistant message also stays visible if no final reply follows it before the
  next prompt or question exchange. Work is everything else the transcript shows.
  Dialogue mode (Alt+W, `tui.keymap.global.toggle_dialogue`) skips work when
  loading older messages. Show work, open a detailed or raw view, or search to
  read the full history on demand. Older servers send full pages in both modes.
- rewind, revert: rewind (Alt+Z, `tui.keymap.global.rewind`) opens the dialogue lens
  at a user prompt. A revert starts an edit before that prompt and restores it to the
  composer. Draft undo (F7) and redo (Shift+F7) edit only the unsent prompt.
  See [Prompt versions](#prompt-versions) for branch navigation.
- beat, glint, peripheral: the beat is the clock every TUI animation shares
  (`libshimmer::TICK`, 32 ms), so concurrent motion paints in one frame; it is no
  heartbeat. A glint repaints only the status row over the last full frame and writes the
  cells that changed; a full frame repaints the whole screen. A peripheral window is
  unfocused but not known to be hidden. Its content coalesces and only its status row
  moves, glinting every third beat.
- rest row: the status row's place between turns, kept up so that the composer never jumps.
  It says how the last turn in view ended (Finished, Interrupted or Failed, and Ready before
  one, as on a resumed thread) and carries the engaged shimmer's idle paint, glinting as the
  status row does.

## Model input

Open Preamble for the initial instructions and tools. The local counts
appear before the reply. When available, the provider's input total covers
the whole opening request, including the conversation. Open an Injection for
text added outside the conversation, including the two messages that start
`/btw`. Both have a Raw view. `/context` shows retained material; a provider
adapter can add text for a single request that won't appear there.

An entry means the client prepared that input, not that a provider received
or billed it. Retrying an unchanged request doesn't print the prompt again.
Separate calls for titles, reviews, memory or compaction don't appear as
chat input. Material they put back into the chat does.

## Speaker-reactive shimmers

A random `/shimmer` roll can choose a listening effect only when a media player
reports playback. Selecting one manually works in silence. While its animated
status text is visible, the client samples local speaker output through
`pw-record` and `pactl`. It keeps at most a quarter second in memory and
doesn’t send audio to the server. Set `tui.effects.shimmer = false` to disable it.

## Build inputs

Use [the Linux build instructions](install.md). From `codex-rs`, run
`../.cargo/launch cargo build` with stock Cargo. The launcher opts pinned Cargo
into workspace feature unification and path trimming without changing rustc's
channel. A PATH wrapper that already dispatches through this launcher works too.
Root Cargo config owns clang+mold. A local compiler cache is optional.
Do not set `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, per-call linker/profile
overrides or `RUSTC_BOOTSTRAP`.

Run `scripts/check_crate_graph.py` after changing dependencies or merging upstream.
The full fork lint and Linux package checks run it automatically. It checks
Cargo's resolved paths, including build dependencies, and reports a shortest
path across each broken boundary. Move a shared definition to the lighter
side. Change a boundary only if the responsibility moves with it.

The same check rejects dev-dependencies that change the features of a normal
build unit. Otherwise `cargo test` compiles a second copy of everything above
it. Raise the feature in `codex-rs/feature-floor` unless that would change
shipped behavior.

The launcher uses the packaging resolver for the V8 version in `Cargo.lock`, paired bindings
and trusted checksums. Metadata/configuration probes do not fetch artifacts.
Keep V8 artifact policy in `scripts/codex_package/v8.py`.

For V8 152.2.0 on Linux x86_64 GNU, Cargo uses the repository-owned binding
in `third_party/v8/bindings/152.2.0/`, pinned by SHA-256 in that resolver.
The September Codex release paired a Bazel archive with a pre-generated GN
binding; its CppGC slots and typed-array limits disagree with the archive.
Regenerate only the binding through upstream #57644's bindgen target under
the same `sandbox_release` transition (pointer compression, sandbox, pinned
Chromium libc++), not the source/workspace-runtime profile:

```bash
bazel build -c opt --platforms=@llvm//platforms:linux_x86_64 \
  //third_party/v8:rusty_v8_sandbox_release_binding_x86_64_unknown_linux_gnu
```

Run from the checkout root; copy the reported `binding_generated_152_2_0.rs`
output to the versioned binding path, then format it with the checkout's pinned
Rust toolchain and the same configuration as `scripts/format.py` before hashing:

```bash
binding=third_party/v8/bindings/152.2.0/src_binding_ptrcomp_sandbox_release_x86_64-unknown-linux-gnu.rs
rustfmt --edition 2024 --config-path codex-rs/rustfmt.toml \
  --config imports_granularity=Item,skip_children=true "$binding"
sha256sum "$binding"
```

Pin the formatted output's digest in the resolver. Formatting is part of
regeneration, not a later source change: raw bindgen output has a different hash.
The root `.bazelrc` uses `repo_env=PIP_REQUIRE_VIRTUALENV=false` because host
pip policy otherwise leaks into rules_python's isolated wheel builds, which
install nothing globally.

SHA-256 provenance:
- Published binding before: `3e4d5fecdbe0f98a6017e69d7ca82519a77fb032c5eb5e4cdbecdd3e2ec519d5`.
- Regenerated binding after: `63d6d85dc05dd5c5cdf7e8eb5afe1aa924d09736ef611cbc3ba838553fd4ba90`.
- Published archive unchanged: `b3b490f2aa809eda7f6ac727f851fb00ce8355be72827577cfaac28c7137dbcd`
  (`librusty_v8_ptrcomp_sandbox_release_x86_64-unknown-linux-gnu.a.gz`).
- Published pair manifest unchanged: `1ec730635970ab1c0e8f4764ea113ad29d69d7f8d4c2ae69f3d766434a759350`.

The archive and its published manifest still authenticate against the existing
release pins; only the separately checked binding input changes. Missing or
modified local bindings fail closed, never reverting to the unsafe published
binding.

Use the default dev/test profiles for focused checks and `scripts/install-local`
for installs (`local` profile). Do not alternate ad hoc profiles. Keep `-p`/test
filters narrow: workspace feature unification stabilizes dependencies without
building or running the whole workspace. Run one Cargo build, lint or test at
a time per target directory. Cargo already parallelizes the units; competing
commands wait for the same lock. Shared compiler cache and Cargo targets
are disposable; durable release bundles and evidence belong outside them.

The workspace vendors arboard 3.7.0 for standard X11 `MULTIPLE` clipboard-manager
handoff and advertised UTF-8 aliases. Provenance, local changes, validation and
removal condition live in `codex-rs/vendor/arboard/DOWNSTREAM.md`. Do not replace
this patch with build-time edits to Cargo's shared registry cache.

The workspace vendors zip 9.9.0 for one dependency-feature forwarding fix,
retaining its C bzip2 backend without compiling the unused Rust backend.
Provenance, the exact metadata delta and removal condition live in
`codex-rs/vendor/zip/DOWNSTREAM.md`; the library has no functional changes.

## Laptop access over SSH

If you SSH into a host and run Codex there, the working row is static by
default. Turn on **/config → Appearance → Effects → SSH status animation**
(`tui.effects.ssh_status = true`) to animate it while focused. A local TUI
connected to an SSH backend uses its usual animation settings.

### Install the client

Choose an OpenSSH alias for a host you trust to supply executables. The
examples use `builder`. The host must have a production build installed
by `scripts/install-local`. Both machines need Linux, the same CPU
architecture, compatible system libraries and rsync. The laptop needs
Python 3.11 or later, but no Git checkout or Rust toolchain.

To install or replace the updater, copy it from the publisher and run it:

```sh
export CODEX_PULL_HOST=builder
mkdir -p ~/.cache/codex-1337 &&
  scp "$CODEX_PULL_HOST:.local/share/codex-1337/distributions/current/bin/codex-pull" ~/.cache/codex-1337/bootstrap &&
  python3 ~/.cache/codex-1337/bootstrap
```

Adjust the `scp` path if the publisher uses a custom `XDG_DATA_HOME`.
Keep `~/.local/bin` ahead of any other Codex installation on `PATH`.
Save the export in your shell profile for one-command updates with
`codex-pull`, or pass an alias directly: `codex-pull builder`. The argument
takes precedence. Without either, the updater stops before connecting.

The updater verifies the release before switching, preserves its TUI
revision and keeps partial transfers for retry. It updates only the client,
not accounts, configuration or services. `codex app-server daemon update
--from-cli` requires a complete package with `codex-package.json` and an
idle daemon.

### Connect to a backend

Configure chat hosts separately. Listing a backend does not authorize it
to supply updates. In the laptop’s base user config (`$CODEX_HOME/config.toml`,
normally `~/.codex/config.toml`):

```toml
[tui]
ssh_backends = ["worker"]
```

Replace `worker` with your OpenSSH alias. The laptop must trust the server's
host key and authenticate without an interactive prompt. The remote
user needs a running Codex daemon and a matching `codex` on the noninteractive
SSH command path. No public daemon port, agent forwarding, or second login
system is required. Only the laptop's base user file authorizes connections;
project and profile settings cannot add a destination.

`codex agents` lists local and remote conversations together. The host badge
(`@worker` here) appears in the list and at the left of the chat’s status line.
Selecting a remote row attaches to its daemon. Closing the laptop does not stop
its work. Stop acts on the selected task's backend. Open the task before
renaming or pinning it. For just one backend, use `codex agents --remote ssh://worker`.

While disconnected, you can still edit your draft. The transcript stays at
the last received message. Codex reattaches to the same backend and thread;
it does not resend an unacknowledged turn or open a local replacement.

SSH resumes use the conversation's saved directory on the server unless you
explicitly pass a remote `--cd`. You can keep `tui.resume_cwd = "current"` on
the laptop for local conversations; its launch directory is never sent over SSH
as an implicit override.

In Agents, a row's directory is the task's working directory on its host.
The status line shows this same directory. When the primary executor uses a
different path or filesystem, it adds `exec: <environment>:<path>`; `/pwd`
prints both full paths. An SSH connection does not by itself select
a separate executor. A command's own `workdir` changes neither display.

`Ctrl+N` in Agents or Resume opens the active host's folder tree. To create
a task on another host, open a conversation there first. Highlighting its
row does not switch connections.

Use `↑` and `↓` to move. `→` opens a folder in place or moves to its first
child. `←` folds it or moves to its parent. You can also click the triangles.
`Tab` browses from the highlighted folder. `Backspace` at an empty filter
goes up a directory. `Alt+.` toggles hidden entries.

Type to filter the open branches or paste an absolute path. `Enter` chooses
the folder after the host checks it. `Esc` clears the filter or cancels.

A draft in an existing conversation stays with that conversation. Send or clear
a draft that has no thread yet before switching backends; there would otherwise
be no row to return to. If an older TUI reload host reports that it cannot attach
over SSH, exit and launch the new laptop client rather than reloading that host.

## Agents and saved conversations

`codex agents`, interactive `codex resume`, and `/resume` open the same list.
Interactive `codex fork` uses it to pick a source.

Conversations waiting for your decision come first, then running and
letter-marked conversations, then the five most recent remaining stopped
conversations in this directory on this host.
The rest follow in order of last activity. Starting, finishing or interrupting
a turn counts as activity. Search and filters apply before the five are chosen.

**Tab** filters by status. **Ctrl+O** switches between this directory and all
directories. **Ctrl+S** changes grouping. Project groups the remaining conversations
by directory, newest directory first. **Ctrl+T** previews the transcript.
**Ctrl+U** opens the archive. Press **?** for all shortcuts.

`b` shows or hides a conversation’s saved `/btw` chats. Select an
indented chat and press **Enter** to reopen it.

**Alt+M**, then a letter **a–z**, marks the open chat or the selected row.
**Alt+J** lists marked chats by letter. Press the letter to jump to a chat.
Repeat the mark to clear it.
Reusing a letter or giving a chat a different one replaces the old mark.
Marks are shared by windows using the same local Codex home. A mark
on an SSH chat follows its configured host alias.

Opening the browser leaves the current chat and its draft in place until a
selection succeeds. Selecting by ID, name or `--last` bypasses the browser.

## Weekly ChatGPT reserve

`/reserve 10` keeps the last 10% of this ChatGPT login’s weekly allowance
for use outside Codex. `/reserve` shows the setting. `/reserve off` removes
it. The setting applies across chats on this server and survives restarts.
The composer tray shows **10% reserved** in chats on that login.

At 11% left, Codex asks agents using that login to finish. A root on another
provider can keep working; it gets a reminder to wind down ChatGPT subagents.
At 10% or less, Codex refuses new model requests on that login. Usage reports
can lag, and requests already admitted can still spend quota. If Codex cannot
verify the balance, it refuses new requests until it can, or you disable the
reserve. This does not change when reset credits are redeemed.

## Usage resets

`/auto-reset` arms one reset on this chat’s saved ChatGPT account. It picks
the available credit that expires first, with non-expiring credits last. If
the server can't identify a usable credit, the command reports an error.

To choose the credit yourself, open `/status` → Overview → Redeem reset or
`/usage` → Redeem reset. Choose **Auto-redeem once** for weekly exhaustion
or use the credit immediately. The composer tray shows **↻ weekly reset**
in chats on the armed account. Reopen Redeem reset to cancel the weekly arm.

The managed server checks armed accounts about once a minute. Only 100%
weekly Codex usage triggers the arm, not five-hour exhaustion alone. The
selection survives restarts. The server disarms before sending the request.

**Expiry protection is independent.** Set `reset_safe_expiry = true` under
`[wrangler]` in `~/.codex/config.toml` to have the production daemon check
**all saved ChatGPT accounts** every two minutes. It attempts each available
reset with less than five minutes left, even without an arm, an open chat
or an exhausted quota. Spending a different credit leaves a named arm intact.
Only the user config at daemon startup controls this, not project settings.

The server never retries an uncertain automatic spend. An offline server,
missing expiry details or a provider refusal can still let a credit expire.

## New chats and model slots

`codex`, `/new [name]`, `/clear [name]` and **Ctrl+N** in Agents open a draft.
Agents asks for a directory first. The chat and its name appear on the
server only when you send. Use `/model` to choose across providers and
`/account` to choose the login that pays. After you send, the provider is fixed.

Opening `/model` checks the Claude subscription catalogue and rechecks it
every 30 seconds while the list is open. You can also name a new Claude
model directly in a Claude chat or when spawning an agent. A missing ID
triggers a fresh lookup before Codex rejects it.

Each backend remembers the model setup from your last new chat and one
login per provider. Choosing a login or sending the first message makes
that login the default for future drafts on that backend, including over
SSH. Opening an old chat doesn't change the defaults. Other windows can't
change a draft you've already opened.

**Alt+Shift+1–5** saves the applied provider, model, effort, speed and
batch setting, never the login. **Alt+1–5** recalls a slot. Slots are shared
by TUIs using the same local Codex home, including SSH clients. The
[Lands controller](lands.md#preferences) shares the operator's slots;
a slot never authorizes a provider.

## Pinned notes

Ask the model to pin text in the current chat. Up to four notes stay visible
above the transcript or beside it in a wide terminal. Select **+N pins** or
type `/pins` to read the whole board. Each note can use 40 lines of 48 terminal
columns, measured after rendering. Use `**bold**`, `*italic*`, inline code, or
`[label](https://example.org)`; click a web link in either view to open it.
Only HTTP(S) destinations are active. The 4 KiB source limit includes URLs and markup.
A model can replace or remove a note by key.

Pins belong to the chat, not to a version of its history. Rewinding keeps them;
forks start empty. Reconnecting restores them. They are not added to model
prompts: the model can read them explicitly with `list_pins`.

## Collaboration prompts

Default and Plan each have one built-in prompt, shared by all stock models:
[`default.md`](../codex-rs/collaboration-mode-templates/templates/default.md) and
[`plan.md`](../codex-rs/collaboration-mode-templates/templates/plan.md). A provider
catalog refresh cannot change them. A custom catalog or explicitly supplied
mode instructions can. Starting in ordinary Default adds no mode reminder;
switching back from Plan does.

Use `/persistent` to toggle Persistent reasoning on supported models.
Plan mode is independent. The
[Persistent prompt](../codex-rs/prompts/templates/persistent_mode.md) ties
completion to the user's objective. Stock catalogs cannot impose a deadline.
Custom catalogs can supply their own instructions and a renewable deadline
for root turns.

By default, Persistent includes the current time at the start of a context
window and on the next model request after 15 minutes have elapsed since
the last reminder. The model can check the clock sooner with `clock.curr_time`.

Questions sit in a horizontal strip above the prompt. Both drafts stay
visible. Click the strip or press **Shift+←** or **Alt+↑** to answer.
Press **Esc** or click the prompt to ask a follow-up without sending your
answer. **Shift+→** or **Alt+↓** steps back through pending questions and
returns to the prompt from the first one. **Waiting for you** means the
model cannot continue until you respond.

In Plan mode, questions posted together are answered together. **Save & next**
holds a response locally; answering or explicitly skipping the last question
delivers one reply. Skipped questions contribute no text. Leaving the editor
preserves the bank; it does not submit it. Separate question calls do not wait
on each other.

## Copy or annotate a response

Use `/copy` and **↑/↓** to choose a response or a passage. **Enter** copies
the selected text. **r** copies the address of the containing message instead:
backend, thread, turn, item and any recorded timestamp. It includes no prose
and grants no access. If the client cannot verify the address, it won't copy
one.

On a completed response, press **a** to annotate. Select text with Shift+arrow
and press Enter, or drag and right-click the selection. Enter keeps a comment
in the open review. **Ctrl+Enter** appends the quotations and comments to your
ordinary draft. Edit or send it as usual. Unlike plan annotations, comments
not yet added to the draft live only in the open review.

## Review a proposed plan

Inline, the first plan shows its full body. Later plans open on whichever takes
fewer logical lines: **[raw]** for the full proposal or **[diff]** against the
previous complete plan. Diff headings and context count; ties open on the diff.
Both tabs remain available. Switching one entry never changes another
entry’s baseline. If older history hasn’t loaded yet, the first visible plan
shows its body rather than guessing what came before it.

Choose **Annotate this plan**, or use `/plan-review` to reopen a saved plan.
Review uses the same shorter-view default. **Changes** shows changed passages
with a little context.
Use **[** and **]** to move between changes, **Enter** to jump to the changed
passage in the current plan, or **d** to switch between Changes and the full
plan. Deleted passages belong to the previous plan and cannot receive a new
annotation. The first version opens directly on the full plan.

Select words in the formatted plan, or press **v** for Markdown source.
Drag across a passage and right-click the selection to start a note. Click
an existing note to edit it; click overlapping highlights to choose between
them. Enter saves the note, Shift+Enter inserts a newline, and Esc cancels
the edit. Shift+arrow selects text without a mouse.

Saved notes stay in this client's Codex home, keyed to the backend, conversation
and exact plan item. Neither switching views nor reopening notes contacts the
model. Ctrl+S sends the comments as one follow-up in Plan mode and asks for a
complete revised plan that preserves unaffected wording. A new plan has its own
notes; neither closing the review nor restarting the TUI sends anything.

## Prompt versions

`User (1/2)` means the displayed prompt is the first of two versions. Those
versions belong to the same conversation, not to separate entries in Agents.
Prompts without siblings have no number.

For a separate conversation, use `/fork`. The child sees where the histories
split. Add a reason with `/fork compare the two designs`; it appears under
**Injection · Fork** when the model reads it. To name the chat instead, use
`/fork --name Alternatives`.

`/btw` switches to a side chat. `/btw <question>` starts a fresh one.
Closing the view keeps the chat under its parent in [Agents](#agents-and-saved-conversations).
Temporary chats are labelled and aren’t saved.

Inside a side chat, `/fork` opens an independent chat. It keeps the
discussion and the history you branched from, not later messages in the
parent or the side chat’s restrictions. `/delete` asks for confirmation,
then deletes just the side chat and returns to its parent.

**Alt+Z** opens dialogue mode and temporarily folds Response blocks so the
prompts are easy to scan. When you keep a branch or select a prompt to edit,
replies reopen unless you had folded them yourself. ↑/↓ choose a prompt.
At a numbered prompt, ←/→ show a sibling and the conversation that followed it.
Move down to explore another split.
**End** shows the leaf where you last actually sent a prompt; browsing or
switching branches doesn't change it. **Esc** leaves the displayed branch
selected for your next message. If the server can't switch safely, it
doesn't silently continue on another branch.

**Enter** edits the highlighted prompt. Submitting its replacement gives the
old and new prompts separate continuations; opening a draft alone doesn't
give it a version number. Branch navigation never replays commands, restores
files, or sends a prompt to the model. A steer remains in the conversation,
but not in the picker: only the turn’s opening prompt can be edited.

This tracks edits made with branch-aware rewind in a saved, paginated chat.
It doesn't guess at alternate prompts discarded by older builds. Servers without
branch support use their original rewind. If a branch-aware server predates
verified prompt selection, update it rather than guessing at editable prompts.
If a connection drops before checkout is confirmed, reopen the chat from
Agents to see which branch the server kept. It won't send your draft to a
guessed destination.

Back up the state database together with the rollouts: rollouts hold the
dialogue, while the database remembers which prompts are siblings and which
leaf is selected. Copying the rollout files alone doesn't restore the tree.

## Saved-thread links

Clicking a `codex://threads/<uuid>` link asks the transcript's app server for
that saved thread. On an i3/Alacritty desktop, Codex focuses a window already
displaying it or starts another Alacritty on the same backend. The originating
chat, overlay and draft stay put. A missing thread or an endpoint that cannot
be safely reopened produces an error, not a local fallback. The URL remains
copyable and is never sent to a web browser.

## Pasted images

On a terminal that answers the Kitty graphics probe, the transcript shows
previews of submitted images and generated pictures. Open a tool’s `[out]`
to see the images it returned. Each entry can show up to four previews.
Terminals behind a multiplexer use text labels. Links never trigger downloads.

Pasting an image file pins the local source immediately and copies it in the
background. You can continue editing while it copies; a draft with that image
can be sent only after the copy finishes. Under SSH, the terminal client keeps
the copy and sends image bytes, not its local file path.

Completed file copies live under `clipboard/pasted/` in the frontend Codex
home. Drafts, undo, and local conversation history may still refer to them
after you remove an image from the composer. They are not pruned automatically:
a discarded draft can leave a copy, and terminating the client abruptly during
a paste can leave a hidden `.stage-*` file. This storage is separate from the
X11 clipboard keeper.

## Current X11 clipboard keeper

The optional desktop-wide keeper retains only the current CLIPBOARD offer in
memory: no history, disk archive, PRIMARY monitoring or clipboard synchronization.
It hosts the installed `Libxfce4ui.ClipboardManager` API, not a Codex protocol
implementation. Requirements are system Python/PyGObject, GTK 3 and libxfce4ui
4.20 with the `Libxfce4ui-2.0` typelib. The unit requires `findmnt` and a tmpfs user runtime directory.
GTK decodes images in private scratch there. Memory may still be swapped out.

Setup is separate from `install-local` and does not activate itself:

```sh
python3 scripts/local_integration.py install-clipboard-keeper "$HOME/.local"
systemctl --user daemon-reload
systemctl --user import-environment DISPLAY XAUTHORITY
systemctl --user enable --now codex-clipboard-keeper.service
```

Run activation from the intended X11 session. On desktops that don’t start
`graphical-session.target`, import the display environment and run
`systemctl --user start codex-clipboard-keeper.service` at session startup.
The keeper refuses to replace another clipboard manager. Diagnose an unavailable
display or competing owner before explicitly starting it again.

Arboard's generic text/HTML handoff is cooperative on orderly application exit;
SIGKILL and arbitrary crashes are not covered. Offers from other desktop apps
also use this keeper, subject to their supported handoff/target formats. The
current contents disappear when the keeper/session exits. To stop and remove it:

```sh
systemctl --user disable --now codex-clipboard-keeper.service
```

Then remove only the installed `libexec/codex-clipboard-keeper` under the selected
prefix and the `codex-clipboard-keeper.service` user unit, and reload user units.
Codex daemon installation/uninstallation never changes this desktop-wide opt-in.

## Snapshots

For snapshot changes, iterate with the relevant snapshot test or a narrow filter,
such as `just test -p codex-tui <filter>`. Of the `cargo insta`
subcommands, only `test` accepts `-p`; the others select the crate with
`--manifest-path`. From `codex-rs`:

- `cargo insta pending-snapshots --manifest-path tui/Cargo.toml` lists pending snapshots.
- `cargo insta show path/to/file.snap.new` previews one.
- `cargo insta accept --manifest-path tui/Cargo.toml --snapshot <snapshot-file-name>`
  accepts one reviewed snapshot; without `--snapshot` it accepts every pending
  snapshot in the crate.

## Local TUI releases

Run `scripts/ui-reload-report` on the machine that owns the terminal to see completed
reload attempts. A fallback that opens the previous UI counts separately from a clean
update; a recovery screen counts even if a manual retry succeeds. The host writes one
content-free receipt per completed attempt under `$CODEX_HOME/log/ui-reload/` (two
256 KiB segments, no uploads). Connect means the worker requested a backend connection,
not that the backend finished resuming. A fresh terminal host is required after install.

Install through `scripts/install-local`. Each new installed binary receives the next
`tui-N`, starting at zero; builds and tests do not increment it. Reinstalling identical
binary bytes reuses the number. A Lands revision identifies the controller
and worker pair. The allocator is durable XDG state at
`codex-1337/tui-builds.sqlite`, never Cargo scratch. Do not reset it during cleanup.
When changing builders without the database, put the next unused number
in `tui-revision-floor` beside it.
The immutable bundle's `distribution` manifest carries `tui_revision`; preserve that
manifest when copying a release. The status line and `/status` show the running
builds: `daemon-41/tui-42` means the UI has updated while the daemon is still on
build 41. A connection without a reported build shows `daemon-?`. Host runs
its server in the same process, so its default footer shows one build
beside the HOST badge. Other embedded sessions also show only the UI build.
Uninstalled development binaries display `tui-dev`.
The Server row in `/status` also shows the upstream version. In a managed install,
`check_for_update_on_startup` controls the upstream Codex release reminder.
It links to upstream's release notes; it neither offers an upstream installer
nor controls this fork's idle rollover.

The production and staging managed app servers start with `--managed-daemon`
for restart recovery and channel-owned alarms. Systemd supervision alone does
not enable these facilities.

When a server update is pending, `/rollover_call` asks running top-level
chats on that server to wind down at their next model step. It does nothing
otherwise. Tools keep running. Repeating the command skips turns already
notified. A chat can leave a checkpoint and end its final answer with
`Paused for server rollover.` Only those pauses get a continuation after
the update. Starting a new turn cancels the pending continuation.

The units start inside [headless execution](#desktop-access). Their
`--linux-sandbox-pid-namespace inherit` shares the server's private process
view with local tools. Remote executors choose their own policy.
Production adopts unit changes at idle; staging adopts them on restart.

For [Lands](lands.md), build a candidate with `scripts/install-local --land-bundle`.
Do not run the shared-state staging installer on a Lands deployment.

`scripts/install-local --staging` installs a trial build beside production: a bundle
under `codex-1337/staging/distributions` whose `distribution` manifest carries
`channel=staging`, the `codex-staging` launcher, and `codex-app-server-staging.service`,
which every staging install restarts. Each channel publishes into and collects only its
own root, so no production install touches staging, even from a checkout that predates
it. The executable reads its channel only from that manifest. Staging keeps its daemon's
socket, startup lock and recovery record under `~/.codex/staging`, runs without remote
control, and refuses daemon and remote-control subcommands.
Configuration, credentials, sessions and SQLite state stay shared, so either
installation opens any thread, omitting stored history items its build cannot read.
Continue a thread only in a build at least as new as the last one that wrote it: an
older build also drops model input it cannot parse. `scripts/uninstall-local
--staging` removes staging alone.

To move a saved chat between channels, use `/unload` in its current window
or press `u` on the idle chat in Agents, then resume it on the other channel.
This releases the writer without archiving the chat or stopping its family.
Otherwise an idle chat unloads after the last view and work have both been
gone for `thread_unload_delay_secs` (default 60).

After a user-requested staging trial reaches production, disable the staging service:
`systemctl --user disable --now codex-app-server-staging.service`.

## Desktop access

The installed server and local `codex exec` run without the login desktop,
even in Full Access. Clipboard and window actions stay with the terminal UI.
Use a private Xvfb for graphical tests. Files under the executor's `/tmp`
disappear with it; put shared results in the project.

For desktop administration, start a private session from your terminal:

```sh
codex --host
codex --host resume example
```

Approve the graphical password prompt. Over SSH, enable X11 forwarding.
**HOST 0 paths** means no desktop files are shared. The password opens
the controller, not your home. The start directory is a picker hint.
Use `/access` to share files. The [instructions and skills](land-access.md#instructions)
you select for Host appear separately under `/instructions`.

**New Files Request** lists the desktop paths the agent wants. If it
doesn't know the location, it asks in chat. **A** approves the edited
list; **D** denies it. **F** adds a note to either answer. If you're typing
or another menu is open, the request waits until the prompt is free.
**Esc** leaves a reminder by the prompt; use `/access` to reopen it.

- **Enter** replaces a path. Type or paste it, or press **Tab** to browse
  desktop files and folders. **→** opens a folder in place. **←** folds it
  or selects its parent. **Enter** picks the path for review. Choose the
  real location, not a symlink.
- **Space** switches between read-only `[r]` and read/write `[rw]`.
  Requests start read/write unless the agent asks for less. **Del** drops
  a request row; **U** undoes it. Dropping a row never revokes access.
- **L** shares only a folder's immediate names and types (`[ls]`).
- **R** switches between your user and root. Root shares a listing or a
  copy of one UTF-8 file (64 KiB max). **N** stages a new root file at a
  missing path. The parent directory must exist.
- **A** skips rows marked **!** and sends the agent each error with the
  path it requested. Use **Del** to omit a row without reporting the error.
  **?** shows the full path and exclusions.

After the first message, use `/access` without a pending request to manage
the shared table. **+** takes a desktop path, **Del** revokes it and **A**
applies the edits.

**Root changes.** Authenticate to share a batch. The agent edits working
copies and calls `apply_system_changes` to show one diff. Or press **I** in
`/access`. **Tab** jumps between files. New files start at `root:root 0600`;
**M** toggles the first visible mode to `0644` or back. **A** and a fresh
password install the reviewed changes. **D** declines without discarding
the edits. If any original changed, get new copies. Writes across files are
not atomic; check the targets after an interrupted install.

Listings and working copies expire when you close the window. Tool results
and copies already made can remain in history or scratch.

The agent sees each approved path under `/files`, including paths you
supply or substitute. Sharing `/home/alice/notes/todo` gives it
`/files/home/alice/notes/todo`, not the rest of `notes`. Old named
grants keep their private names until you reselect or approve them again.
Browsing, failed lookups and denials don't disclose new locations.

Live grants follow your Unix permissions, including for installed
software. Selecting `/` shares the root filesystem, not a desktop shell.
The active Host profile stays outside its own view. Fixed desktop
[jobs](lands.md#daily-use) keep their separate policy and named paths.

- Forks, asides and workers share access. Resume and rewind keep live
  grants. Unrelated Host chats start empty. Older Host transcripts without
  a table stay on disk but cannot resume.
- A file grant follows its name on the same mount, including saves by
  replacement. A folder grant stays with the original folder and covers
  future files, not nested mounts. Neither follows symlinks.
- A missing or unavailable path doesn't block the others. In `/access`,
  select a **!** row to see why. **Enter** reselects a replaced folder
  or changed mount. The agent can also request that path again.
- The table controls reads and writes. Host doesn't consult Guardian.
- Removing access stops new actions. Stop running commands in the window
  where they started. Revocation cannot erase text or copies already made.
- Actions run in private family scratch at `/work`, with Bash, Python 3
  and basic Unix tools. File reads, saves and commands use the same
  Bubblewrap view. No desktop shell, service manager, MCP or network inside
  the command. A write to a shared file can affect applications that use it.

Host has separate history. Reopening a land chat cannot promote it.
Shared queued work stays with the shared server.

Interactive Host sessions require the optional `codex-sudo` helper with fresh
`--authenticate-host` support at `~/.local/bin/codex-sudo`. Its separate
approval socket can authorize a single command instead of a whole session.

The launcher uses private process, device, runtime and temporary views plus
Landlock's abstract socket scope. It assumes a local Unix X server. It keeps
the network, development files and signing agents available. A filtered
D-Bus connection exposes Secret Service for saved logins. This guards
against accidental screen capture, not a hostile process with your UID.

### Operator

Run `codex --operator` or `codex --operator resume` on the production
desktop. Check for **OPERATOR** in the password dialog and along the
bottom of the terminal. It has its own history and grants. It uses
the same enrolled providers as Host.

**Trust this mode with your entire login account.** Ordinary file tools
and `host_exec` still use `/access`. For administration, a user chat can
explicitly run a command outside that view without another prompt.
The command can use your files, network, SSH and devices. Its output
goes to the chat. An unshared file is not protected from Operator.

- `operator_exec` runs as you. Use noninteractive commands.
- `operator_sudo` requests a fresh desktop password for one exact local
  command. Check the arguments in the dialog. Remote permissions are
  the destination's decision.

Both take an argument vector and a reason. Commands start in `/`, have
no stdin and return up to 64 KiB. Check the result before retrying an
interrupted command. Asides and workers get neither tool.

## UI latency recorder

Each TUI worker keeps content-free, fixed-capacity wall-time counters. Inspect it
directly, without its dispatcher, Tokio runtime, reload host or app server:

```sh
codex debug ui list
codex debug ui dump --pid PID
codex debug ui dump --pid PID --json
codex debug ui reset --pid PID --json
```

`list --json` includes responsive worker identities, unresponsive PIDs and a
`partial` flag. Discovery stops after two seconds, 1024 directory entries or
64 worker candidates; use an exact PID when discovery is incomplete. Identity
includes PID, Linux process-start ticks, build commit, installed channel,
terminal device and reload generation. PID/start and same-UID peer credentials
are checked on each request, so PID reuse cannot silently select another worker.

JSON has `schema_version: 1`, fixed stage names, nanosecond durations and
`histogram_upper_ns` bucket bounds. `timing: wall_inclusive` means parent and
child totals overlap: never sum them as disjoint CPU work. `IdleSelect` is
select polling and waiting, normally idle rather than a handler. A slow
synchronous select poll cannot be distinguished from ordinary waiting here. Other stages identify coarse dispatcher
occupancy, key routing, server and delivery completions, frame
preparation/painting, status-row glints (`GlintPaint`), invocation materialization, and terminal
diff/write/flush. The output writer thread measures the terminal stages; the UI
records them when it drains that frame's completion. Retired stage ids
(`PreKeyPaint`, `RpcWait`) stay reserved and never record.
A long handler does not prove CPU work or rendering is responsible. The slow
ring retains the latest 128 completed non-idle spans of at least 8 ms; human
reports mark 50 ms or more prominently. Ring sequence numbers reveal overwritten
history. All completed spans, including faster ones and idle waits, enter fixed
histograms. Input reports the gate reason, three queue sizes and the latest
consumed-input timestamp; it cannot measure physical key-to-consumption latency
while input is gated.

`ReactionLatency` measures the interval from app-side input consumption to
completion of the first frame flush whose painting began after its handler
returned. Key, paste, mouse-button and wheel events count; motion, focus and
resize do not. Inputs eligible for the same frame share one sample, measured
from the earliest input, including time queued behind admission gates. Every
sample enters the fixed histogram; only reactions of at least 16.7 ms enter the
slow ring, while stages retain the 8 ms threshold. JSON includes reactions in
`stages` and `recent_slow`. Human dumps show p50 and p99 upper bounds from the
histogram, capped by the observed maximum. Reset
discards inputs still waiting for a frame. Empty-diff frames still complete a
sample; no frame means no completed sample. This measures neither physical input arrival nor
terminal presentation.

Current top/parent stages are published before work. Last-committed progress
remains separate; a suspended publisher never makes snapshots wait for it.
Each accepted atomic record is consistent, but records are not one simultaneous
cut. `incomplete_records` marks interrupted publications; `suppressed_scopes`
marks nesting beyond the recorder's fixed capacity. An unavailable current
record is not evidence that the UI is idle.

Reset immediately selects a new logical reporting epoch, not a physical memory
clear or remote cancellation. `reset_pending` stays true until the UI next
crosses a boundary. Counters and slow records from older epochs disappear from
the report immediately; spans entered before reset never count toward the new
epoch. Current and last-committed markers deliberately remain visible with their
original epoch, including a handler that never resumes.

The dedicated OS thread sleeps when unused and serves one bounded request at a
time, with a 200 ms total client deadline and fixed-size binary response.
Endpoints are worker-owned `ui-latency-PID-START.sock` files (0600) in the
validated private `codex-uds` user runtime directory. Normal shutdown removes
only that worker's endpoint. SIGKILL may leave a stale socket until runtime
directory expiry; discovery ignores dead process identities and never sweeps
others' files. Listener startup failure logs one warning and does not prevent
the UI from starting.

Normal collection allocates no heap memory, acquires no locks, formats no
strings, logs nothing and writes no files. Recorder state has a compile-time
64 KiB bound, excluding its 128 KiB listener stack and socket buffers. Clocks and
atomic stores still cost time; see measured evidence before claiming numerical
overhead. Dumps default to stdout; redirect JSON explicitly to retain it. There
is no automatic disk stream, saved-report directory or built-in retention policy.

The listener can answer while the UI is synchronously blocked, awaiting a
server response or blocked on terminal output, provided its own OS thread can
run. It is not a crash debugger: SIGSTOP, death, process-wide corruption, severe
resource exhaustion and total CPU starvation can prevent a reply.

## Skill-gated MCP tools

The model sees each advertised skill's name, description and file location.
For personal skills, the [matrix](land-access.md) determines which
packages are installed. Selection alone never activates a tool gate.
Repeated path prefixes can be shown once as named roots; this shortens the
catalog without dropping the description that tells the model when to use a skill.

A fresh conversation normally receives every otherwise-enabled MCP method. To keep a specialist family out of unrelated conversations, put a gate in operator configuration (for example, the backend's `$CODEX_HOME/config.toml`):

```toml
[[tool_gates]]
server = "catalog"
method_prefix = "shopping."
any_explicit_skill = ["shopping", "find-best-seller"]

[[tool_gates]]
server = "catalog"
method_prefix = "papers."
any_explicit_skill = ["papers"]
```

Use the MCP server's **raw method name**, before provider or JavaScript aliasing. Use `method` for one exact name or `method_prefix` ending in a dot for a family. Rules accumulate across trusted layers and must not overlap. A project or session layer that sets `tool_gates`, even to an empty array, is rejected. An empty policy leaves existing tool exposure unchanged.

Pick the skill or mention it as unquoted prose in your prompt (for example, “please use $papers for this comparison”). A matching skill must be enabled, explicitly invoked, and installed at `$CODEX_HOME/skills/<name>/SKILL.md` with `policy.allow_implicit_invocation: false` in `agents/openai.yaml`. Code examples, marked pastes and messages from other agents cannot activate it. Plain text from a client without paste markers is indistinguishable from typing. Implicit skill selection does not open gated tools.

The grant flows **downward** to existing and future subagents, farms and ordinary forks, never upward or sideways. Rewinding before the invocation does not remove it. Starting an unrelated thread starts clean. The server does not reconstruct grants or parentage from copied transcript text. Ephemeral threads keep grants in memory; the owning backend preserves them when it deletes a durable parent, but an independent process deleting that parent cannot notify an in-memory child. The grant controls which MCP methods the harness exposes and executes; it does not override ordinary tool disables, approval rules or sandboxing.

## Outgoing data

Product analytics and feedback uploads are absent, even with old opt-ins.
Codex doesn't report edit counts or repository hashes, look up Git
attribution preferences, or add a commit trailer instruction. Token
accounting, activity charts and reload diagnostics stay local.

- **Inference.** The provider receives instructions, conversation input,
  attachments, tool definitions and results. That can include the working
  directory, file contents and diffs. Requests can identify the client and
  version, session, turn, parent thread and permission mode. Codex omits
  the installation ID, automatic Git survey, extra tool inventory and
  duplicate tool-call records from inference.
- **Other model calls.** Summaries, workers, reviews and searches can send
  context separately. See [Provider data](#provider-data) for routing.
- **Accounts.** Login, token refresh, model lists, quota and billing reads
  contact the relevant service. Per-chat billing reads send thread IDs,
  including when Agents refreshes costs. Reset checks and redemption
  use the enrolled account.
- **Other destinations.** Standalone update checks contact GitHub unless
  `check_for_update_on_startup` is off. Configured MCP servers, plugins,
  hooks and commands can contact their own services. Direct page reads
  contact the site.

## Provider data

For untrusted text that needs public research, use
`codex exec run --web-search-only --output-schema verdict.json -`.
This ephemeral run ignores user and project configuration and treats skill
mentions as text. Its only tool, `public_search`, accepts one query at a time,
not a command or URL to open. Queries may leave the provider; do not include
secrets. Supply the model and other trusted settings explicitly. A missing
policy receipt or unavailable search tool stops the run. The flag limits tool access, not the accuracy of
the verdict or whether the model actually consulted a source.

A [land](lands.md) admits only enrolled credentials at their assigned
service. A managed worker can use ChatGPT, Claude subscriptions and
OpenRouter, subject to its installation's ceiling. Host admits ChatGPT and
OpenRouter where enrolled. The offline profile admits only a local recorder.
With **Approve for me**,
an action and its review context go to ChatGPT first, then Claude if
ChatGPT is unavailable, even when the chat uses another model. Only
reviewers admitted in that land qualify. Without one, Codex asks you
unless policy requires automatic review. Standalone `web.run` sends the
search, settings, session metadata and recent context to ChatGPT, even
from Claude and OpenRouter. It requires a ChatGPT grant. Where the
operator excludes ChatGPT, live access instead offers a [direct page
reader](lands.md#daily-use). No background scoring, automatic chat
titles, hosted Apps or provider-side batch. [Desktop jobs](lands.md#daily-use)
use live ChatGPT requests.

Ordinary Codex treats OpenAI, Anthropic and OpenRouter as equally trusted
with conversation data. A privacy or data-locality rule either permits all
three or forbids all three.
Moving a conversation's data between them, for example to an approval reviewer,
a subagent or a summary, needs no separate privacy decision. OpenRouter forwards
each request to an endpoint the model's filter admits. Forgetting a model removes
it from the picker but retains its endpoint filter. Re-saving restores the picker
entry with that filter; changing the route explicitly replaces it.

OpenRouter shares a context window between input and output. Codex
reserves an eighth for output (less if a host caps it), and sends that
limit explicitly. A lower input cap on any allowed endpoint also applies.
A definitive live overflow before output can trigger one summary and
retry. No uncertain batch submission is retried.

OpenRouter bills per token. Codex sends it only requests for models the user
chose, as a conversation's model or a subagent's. Work Codex starts on its own
(approval review, web search, memories, titles, scoring) never runs on
OpenRouter: it runs on the ChatGPT login, natively on the Claude subscription
where Codex has that path, or not at all.

For a custom provider with a configured `usage_url`, opening `/status`
requests spend from that provider. Periodic refreshes and reconnects do not.
If that endpoint is unavailable, Codex does not substitute another account's
usage.

Selecting a Daybreak-only model is not consent to use OpenAI's Daybreak
access program. Enable it explicitly with `/daybreak` on an eligible main
chat, or choose a model with Standard access. If the requested program is
unavailable, Codex does not silently send the turn under different terms.

A new durable TUI chat asks its owning server to name it from the first
committed user text, even if the client disconnects. The title request contains
only a bounded portion of that text, not the transcript or attachments. OpenAI
and capable Claude subscriptions can generate it natively. Other routes,
including OpenRouter batch, may borrow a personal ChatGPT login on that server
for the upstream-pinned title model. Without an eligible route or a usable
result, the server saves a first-message excerpt. An existing name wins; resume
and fork do not schedule a title.

For an unnamed farm, the server gives the pinned title model up to two
seconds to name the task from its opening text, without history or attachments.
It converts the result to lowercase words joined by underscores. If that fails,
it uses a local excerpt, then the request ID if the excerpt yields no valid
name. Explicit names skip inference. The first reservation fixes the path,
including any collision suffix, for every replay.

The experimental `thread/sample` RPC asks for one response against a snapshot
of a saved root thread. It does not switch the parent model or launch a
persistent worker. Omitting `model` inherits the source; an explicit alternate
must be admitted on its pinned provider and account and be compatible with
the captured history. An incompatible selector is an error, not permission
to change payer or translate private provider state. The extra question has
no sampler-specific byte cap; context limits and ordinary inference charges
still apply. For a review on another provider today, give a fresh subagent
the material to review rather than forking the full history.

In chat, Ctrl+Up and Ctrl+Down step through available processing speeds:
Slow (OpenRouter batch), Standard, Fast, and Ultra Fast. Codex skips
unsupported speeds and applies only the final selection after 500 ms
without another speed keypress.

On an OpenRouter thread, `/slow` selects batch inference for subsequent model
steps; `/slow off` restores live inference. A batch picker entry uses the
ordinary model and key. Codex requires a verified live/batch pair and a host
allowlist that does not widen the saved route. A forgotten model cannot submit
a batch step or deliver its result, even when its live route is retained.
Batch runs on OpenRouter's
global infrastructure, retains requests and results, and cannot satisfy ZDR.
Each step, including a tool continuation or summary, is a separate paid row.
Vertex batch rejects tools with different parameter schemas in the same row.
For batches eligible for that host, Codex sends each distinct argument contract
in its tool description and accepts ordinary JSON object arguments. The tool
names, dispatch and permission checks do not change.
Cache hints survive the queue; a cache hit is not guaranteed. Compaction
containing an inline PNG or JPEG can use the same admitted vision model live
if every admitted host is Together or Fireworks: their batch routes cannot
take inline images. Codex never uploads an attachment to make a URL. A slow
queue or a rejected batch never justifies
buying a live request.

Interrupting a batch stops local delivery, not remote billing. Codex journals
the job before admitting its answer, and does not resubmit an uncertain POST
or repeat a tool whose effects are uncertain. Batch samples use
`thread/sample/start`, then `thread/sample/read` with the returned handle;
reading the handle cannot start another inference. Key status distinguishes
unsettled batches from invoiced spend.

A memory startup job is an independently admitted operation. It captures its
conversation's committed credential authority before any worker is queued and
pins it through extraction (including dual-write) and consolidation. A later
conversation account switch affects future jobs, not admitted jobs. The captured
source may refresh its own credentials; removal or principal replacement fails
closed, never falling back to the server's active login. Noncredential settings
such as the live service tier remain live.

## Warpaint

`[tui] theme` names a warpaint pack, which paints chrome, syntax and tool output alike.
Each conversation follows its family root's saved override, or configuration when that
choice is null. A fixed config pack applies directly; `"random"` derives one stable pack
from the root thread ID using rendezvous hashing, so a family wears one colour across
switches, restarts and machines. Adding a pack only moves families that it wins.
`/theme` previews transiently; cancel restores the prior pack and confirm saves the
family's override through app-server thread metadata. “Follow config” clears it.
Conversations without an override reskin when configuration reloads. Configuration is
reloaded on existing folder/session/config-refresh paths, not watched continuously.
Without an active conversation, fixed config applies and `"random"` wears the default,
`slag`. An unknown pack warns and falls back to `slag`. `docs/warpaint.md` describes the engine.

Speed-tier commands such as `/fast` and their keybindings change the conversation,
not the saved `service_tier` default. Edit configuration explicitly to change defaults.

Removed: foreign `.tmTheme` selection, the embedded `two_face` theme list,
`$CODEX_HOME/themes/*.tmTheme` loading, model themes, adaptive light/dark theme choice,
contrast-corrected colors (upstream's correction still decides whether a color is painted;
the pack decides which), the `codex.accent` scope convention, and unsmelted packs from
`$CODEX_HOME`. `two_face` remains solely for its extended syntax grammars.
