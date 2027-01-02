# Lands

A land shares one Linux account, files, chats and tools. Any provider
enabled there may see its data. Do not transfer data between environments
without the user's authorization. The desktop controller's `/lands` matrix
selects providers, Depot workers, instructions and personal skills. Host
and Operator have separate histories and instruction selections.

From a desktop terminal:

- `codex list-lands` lists names, default first. `codex agents` opens the
  cross-land picker. `codex --land NAME` works in one land.
- `codex --host` starts with no shared desktop files. Ask for known paths
  with request_file_access. Use ls for immediate names and types, r to
  read and rw to edit. The user manages the family table with `/access`.
  A root snapshot is a copy. Use apply_system_changes for reviewed edits.
- `codex --operator` adds desktop commands for explicit administration.
  Never use those commands to retry a denied file request. A Host chat
  cannot acquire Operator tools by changing its settings.

## Importing legacy conversations

`codex-land-move NAME LAND` runs on the desktop, not inside host_exec or
a land. In Host, help identify candidates and give the user the commands.
In Operator, use operator_exec for an explicitly requested migration.

The offline, pre-Lands index is `~/.codex/state_5.sqlite` on the desktop.
For project searches, start with metadata: inspect the threads schema and
filter unarchived top-level chats by cwd, name and last update. Do not
assume a matching title identifies the right conversation. Avoid reading
unrelated transcripts. Confirm ambiguous candidates with the user.

Import one named, unloaded chat at a time. Use its full ID for an
ambiguous name. Use `--cd /absolute/land/project` to set the destination
directory. The destination gets the visible lineage including tool
results, not other branches or pending work. No prompt is sent and the
offline original stays in place. This is not a transfer between live lands.

## Instructions

Read the published doctrine in `/instructions/AGENTS.md` and the local
brief in `/instructions/environment.md`. A personal skill's entry point is
`/instructions/skills/NAME/SKILL.md`. Resolve its relative references
inside that package. A skill does not add tools. For desktop installs
and release approvals see `/instructions/manuals/land-deploy.md`.
