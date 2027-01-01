# Land access

Open `/lands` on the desktop and choose a land. Enter toggles a provider,
Depot worker or personal skill. **New chats** cycles through Full Access,
Ask me and Approve for me. End, Enter saves. Esc discards.

Or edit `~/.config/codex-lands/settings/lands.toml`. Both interfaces use
this file. Leave section names and IDs alone. Save by atomic rename; a
syntax error stops publication for every managed land. A bad selection in
one valid table affects only that land.

- **Providers** may receive data from existing chats. A switch permits
  a service, even if you have no login for it yet. It neither signs you
  in nor chooses a payer. Changes apply at grant publication. A saved
  switch does not confirm publication or recall earlier disclosures.
- **New chats** start with Full Access inside the land unless restricted.
  Ask me and Approve for me restrict networking and select who reviews
  actions. All three use the land's filesystem. A chat's explicit choice wins.
- **Depot** installs workers from approved snapshots. Each land keeps
  its own credentials and data. Removing a worker stops new calls after
  publication and broker refresh. It does not erase the worker's data.
  Any enabled model in this land may see a worker's results.
- **Skills** selects which personal skills a land receives. New lands start
  empty, even with Git. Enable them after creation. Bundled skills and skills
  in the current project keep their own discovery rules. Removing a skill
  does not erase it from previous prompts.

**Add land** → enter a name → select providers, Depot workers and Git.
Enter toggles the selected row. Press End, then Enter on **Create land…**.
Review the desktop prompt. Approval creates an empty workspace, not a
copy of the current chat. Choose **Open** to work there in a new window.
Other windows pick up the land next time they start.

If one desktop view is mounted inside another, running `codex` in the
inner view opens its own land. The outer land sees no nested mount.

Developer Git shares the approved repository login, including its private
repositories. Each land signs with its own key. With or without Git, a
land can propose a desktop installation. Each install needs its own approval.

## Operator setup

Use a [managed local installation](lands.md#managed). Keep these two
directories private to the operator, outside all worker mounts:

| Directory | Contents |
| --- | --- |
| `~/.config/codex-lands/access` | Installed limits, read-only in the controller |
| `~/.config/codex-lands/settings` | Editable `lands.toml` |

An installed limit in `access/12abcdef1234567890abcdef.json`:

~~~json
{"label":"design","id":"12abcdef1234567890abcdef","providers":{"chatgpt":true,"claude":false,"openrouter":true},"tools":"full-access","depot":["jira_at_home","papercuts","vauban","lsp"]}
~~~

The corresponding section in `settings/lands.toml`:

~~~toml
[design]
id = "12abcdef1234567890abcdef"
providers = { chatgpt = true, claude = false, openrouter = false }
tools = "ask"
depot = ["papercuts"]
skills = ["cad"]
~~~

Install only reviewed skill directories at `access/skills/NAME`. Use
regular files, including `SKILL.md`, not links back to a checkout.
Publication delivers only the selected snapshots. Host keeps its own
skills. For programmatic writes, lock the settings directory and replace
the file atomically. Keep both directories private to the operator.

Use `ask`, `guardian` or `full-access` for the default. An old `read-only`
or `workspace` choice becomes Ask me on a full installation. The installed
limit still caps the default; enforce hard constraints in the worker. Keep the
provider limit within the worker's fixed scope and the publisher policy.
Install both records for every managed land **before** upgrading the
publisher. It selects credentials and workers only within both records
and its own policy. A missing or invalid record withdraws that land's
grants. To recover, correct the records and republish. Host uses its
own fixed policy.

### Depot

Use `mcp-depot snapshot NAME DEST` on the operator's admitted workers.
Review each snapshot before installing it at
`~/.config/codex-lands/access/depot/NAME`. Only include namespaces
approved for that land in its installed limit. Omitting `depot` selects
no workers.

Install matching subscription-aware `mcp-depot` and `mcp-run` binaries
in the land. Set this on the land's Depot server, not on the desktop:

~~~toml
[mcp_servers.depot.env]
MCP_DEPOT_SUBSCRIPTION = "/etc/codex-grants/current"
~~~

Confirm the selected workers with `depot.health` and a read-only call
to each. Test withdrawal before enabling sensitive connectors.

## Installation recipe: managed-land-v1

The desktop runs the bundle's `bin/codex-land --plan ROSTER`
with the choices on stdin. The plan is not permission to install.
The desktop asks for a fresh password for the exact identity, choices,
release, installer and roster. Only the controller has the setup socket.

The Linux adapter in `scripts/lands/provision.py` is a separate operator
install under `/opt/codex-lands/create`. Install reviewed, root-owned
copies outside all worktrees:

- `provision.py` and `site.json` (operator login, control directory, Git
  author name and email, GitHub login, Rustic profile filename, firewall
  rules file, guard service and maintenance flag; see the `Site` record)
- `seed/` (credential-free home templates; `@HOME@` and `@DATA@` expand to
  private roots), `models.json` (one default model ID per provider) and
  `router.toml` (OpenRouter settings referring to the published key by path)
- `lib/websockets` for the operator's worker check

This adapter assumes the managed channel layout, systemd, ID-mapped
mounts, nftables, a shared GitHub repository login for Developer Git,
Depot snapshots, a land queue and a Rustic profile. Adapt it at install
time for a different host. Never execute it from a land mount.

A new land joins the roster only after the worker responds, the selected
grants and tools check out, and the views and backup are in place. A
rejected dialog creates nothing. After an allocation failure, check for
a retained locked account before trying again. Do not recycle an ID or
delete a home to force a retry.
