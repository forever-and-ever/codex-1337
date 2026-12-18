has pretty colors too in the working bar (try `/shimmer`)

oh and supports Claude lmao

## Beyond [stock Codex 0.177.4](https://github.com/openai/codex/tree/rust-v0.177.4)

### Models and spend

- Claude subscriptions with configurable prompt caching
- OpenRouter with endpoint filters, spend tracking and `/slow` batch mode
- [Switch providers before sending](docs/fork.md#new-chats-and-model-slots). `/account` sets the login per chat and remembers it per provider.
- Five model, effort and speed presets (`Alt+1–5`), speed shortcuts (`Ctrl+↑/↓`) and `/effort`
- Per-account quotas (`codex quota`), [ChatGPT reserves](docs/fork.md#weekly-chatgpt-reserve) and [automatic resets](docs/fork.md#usage-resets) at the weekly limit or just before a credit expires
- Interactive turns wait out provider overload without spending retries

### Agents

- [One list](docs/fork.md#agents-and-saved-conversations) for Agents, Resume and Fork across [local and SSH sessions](docs/fork.md#laptop-access-over-ssh), with automatic reconnect
- Direct delegation with history (`/farm`) or from scratch (`/farm_fresh`), including fresh agents on another provider
- Inline subagent transcripts, process lists for the whole agent tree (`/ps`) and alarms for deadlines or command completion (`/alarms`)
- Persistent agent families and inboxes, chat roles (`/contextrole`) and message controls (`/comms`)
- Goal deadlines and quota floors (`/goal timebox`, `/goal quotabox`)
- Browse, edit, triage and delegate local project issues (`/jira`)

### Terminal

- [Branching prompt history](docs/fork.md#prompt-versions) (`Alt+Z`) and dialogue-only paging (`Alt+W`)
- Foldable raw and formatted tool calls, inline token counts, cache indicators and prompt inspection (`/context`)
- [Markdown pins](docs/fork.md#pinned-notes), a [separate answer box](docs/fork.md#collaboration-prompts) and one reply per batch of Plan questions
- [Plan diffs](docs/fork.md#review-a-proposed-plan), annotations on plans and [responses](docs/fork.md#copy-or-annotate-a-response), copyable message addresses
- Chat-local prompt recall, editable pending steers and `Ctrl+C` that keeps the draft
- Local `!!` commands outside the conversation; `/yolo` for immediate session-wide Full Access
- [Themes for the whole agent family](docs/fork.md#warpaint) and [thread links that focus or open Alacritty windows](docs/fork.md#saved-thread-links) on i3
- [Nonblocking image pastes](docs/fork.md#pasted-images) and an optional [X11 clipboard keeper](docs/fork.md#current-x11-clipboard-keeper)

### Tools and runtime

- Direct Python and Bash tools, reusable JavaScript functions, Code Mode file I/O and ordered tool batches (`fence`)
- Compact tool output with recoverable clipped text
- [Shorter mode prompts](docs/fork.md#collaboration-prompts) and instruction updates that use the cheaper of a diff and a replacement
- One-line tool descriptions, per-chat MCP processes by default, [skill-gated tools](docs/fork.md#skill-gated-mcp-tools) and [typed hook selectors](docs/config.md#hook-selectors)
- [Structured web searches](docs/fork.md#provider-data) without local tools (`codex exec run --web-search-only`)
- [Encrypted offline workspace](docs/enclave.md) for local models (`codex --enclave`)
- `/reload` keeps drafts and connections. Server updates wait for idle. `codex-pull` installs the build from SSH host `main`.
- Seekable zstd history from the first message, automatic pruning of unused history indexes
- In-memory logs (`codex logs`), [UI latency diagnostics](docs/fork.md#ui-latency-recorder) and reduced repainting in unfocused windows

**Removed:** cloud tasks, Bedrock, Vertex AI, managed worktrees, IDE capture, external-agent imports, inline mode, terminal pets, feedback uploads, Statsig and OpenTelemetry exporters.
