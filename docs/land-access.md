# Land access

Open `/lands` on the desktop and choose a land. Select a provider or
Depot worker to toggle it, or **New chats** to cycle through Full Access,
Read Only and Workspace. Choose **Save access** or Esc to discard.
This menu does not switch chats.

- **Providers** may receive data from existing chats. A switch permits
  a service, even if you have no login for it yet. It neither signs you
  in nor chooses a payer. Changes apply at grant publication. A saved
  switch does not confirm publication or recall earlier disclosures.
- **New chats** start with Full Access inside the land unless restricted.
  Workspace limits writes to the workspace; Read Only requires approval
  for edits. Execution policy still applies. A chat's explicit choice wins.
- **Depot** installs workers from approved snapshots. Each land keeps
  its own credentials and data. Removing a worker stops new calls after
  publication and broker refresh. It does not erase the worker's data.
  Any enabled model in this land may see a worker's results.

**Add land** saves a request for the operator. Choose a name such as
`CAD`, the providers, Depot workers and whether to request developer Git
credentials. Jira, Papercuts, Vauban and LSP start selected where available.
The land appears after installation in a new controller.

## Operator setup

Use a [managed local installation](lands.md#managed). Keep these two
directories private to the operator, outside all worker mounts:

| Directory | Contents |
| --- | --- |
| `~/.config/codex-lands/access` | Installed limits, read-only in the controller |
| `~/.local/state/codex-lands/profile/land-access` | Desktop choices |

For each enrolled ID install `ID.json` in both directories. Set the
initial choices explicitly, preserving any existing restrictions. Make
later administrative changes offline or hold an exclusive lock on the
choices directory and replace records atomically.
Example for `12abcdef1234567890abcdef.json`:

~~~json
{"id":"12abcdef1234567890abcdef","providers":{"chatgpt":true,"claude":false,"openrouter":true},"tools":"full-access","depot":["jira_at_home","papercuts","vauban","lsp"]}
~~~

Tool values are `read-only`, `workspace` and `full-access`. The installed
limit caps the default; enforce hard constraints in the worker. Keep the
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

On the desktop, pass the request to the reviewed bundle's planner:

~~~sh
bin/codex-land --plan ~/.config/codex-lands/controller.json \
  < ~/.local/state/codex-lands/profile/land-requests/cad.json
~~~

The planner prints a proposal with a fresh ID. It cannot install it.
Review the exact plan, release, resource limits and Git grants together.
A local installer must carry out the following steps only after approval:

1. Reserve the ID permanently. Reject collisions with current or retired
   IDs, existing names, accounts, groups, paths, mounts and listeners.
   Create a locked, unprivileged user with a private group, empty private
   home, workspace and scratch. Apply the [service isolation](lands.md#local-deployment)
   and bind only this installation's grants. Use the shared defaults.
2. Use `initial_access` to seed the limits and choices. Bind the approved
   provider ceiling separately and enroll the ID with the grant publisher.
3. For `none`, provide no Git credentials. For `developer`, the operator's
   Git adapter creates a signing key inside the land and a separate
   transport identity for it. Register only public signing material;
   scope transport to approved repositories. Several lands may access
   the same private repository. Never import a desktop key, forward an
   agent or share a token. The operator selects the forge and transport.
4. Check isolation, peer identity, grant filtering, tool policy and Git
   scope. Recheck the roster under the installer's write lock. Append
   only `append_after_checks` without changing prior entries. On failure,
   keep the installation out of the roster and revoke staged access.
   Retire the request after review; a second request never overwrites it.
