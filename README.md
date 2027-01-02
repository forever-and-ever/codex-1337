has pretty colors too in the working bar (try `/shimmer`)

oh and supports Claude lmao

## Beyond [stock Codex 0.180.0](https://github.com/openai/codex/tree/rust-v0.180.0)

- Claude subscriptions and OpenRouter, including endpoint selection and batch inference
- [Per-chat accounts and model presets](docs/fork.md#new-chats-and-model-slots), [quota reserves](docs/fork.md#weekly-chatgpt-reserve) and [automatic resets](docs/fork.md#usage-resets)
- [One browser](docs/fork.md#agents-and-saved-conversations) for running and stopped chats across [local and SSH backends](docs/fork.md#laptop-access-over-ssh), with a folder tree for new chats and automatic reconnect
- Direct delegation across providers, persistent agent teams and live subagent transcripts
- [Branching prompt history](docs/fork.md#prompt-versions) (`Alt+Z`), dialogue-only navigation (`Alt+W`) and `/btw` chats you can reopen or fork
- Foldable tool calls with [image previews](docs/fork.md#pasted-images), inline token counts, cache indicators and [inspectable model input](docs/fork.md#model-input)
- [Plan diffs](docs/fork.md#review-a-proposed-plan) and passage annotations on plans and [responses](docs/fork.md#copy-or-annotate-a-response)
- [Pinned Markdown notes](docs/fork.md#pinned-notes) and [questionnaires](docs/fork.md#collaboration-prompts) that leave the composer free
- Python and Bash tools, reusable JavaScript functions and ordered tool batches
- [Skill-gated tools](docs/fork.md#skill-gated-mcp-tools), compact tool output, [clone-local instructions](docs/agents_md.md#clone-local-instructions) and incremental instruction updates
- [Lands](docs/lands.md): isolated Linux accounts and [one matrix](docs/land-access.md) for providers, instructions, skills, Depot workers and action review
- [Desktop access](docs/fork.md#desktop-access): share files with Host or [one job](docs/lands.md#daily-use), review root edits, or administer the machine in [Operator](docs/fork.md#operator)
- [Live UI reloads and idle server updates](docs/fork.md#local-tui-releases)

[Build and install on Linux](docs/install.md)

**Removed:** thread goals, cloud tasks, managed worktrees, IDE capture, external-agent imports, automatic Git attribution, [product analytics](docs/fork.md#outgoing-data) and feedback uploads.
