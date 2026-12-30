# Land access

Open `/lands` on the desktop and choose a land. Select a provider to
toggle it, or **New chats** to cycle through Full Access, Read Only and
Workspace. **Save access** saves both choices. Esc discards the edit.
This menu does not switch chats.

- **Providers** may receive data from existing chats. A switch permits
  a service, even if you have no login for it yet. It neither signs you
  in nor chooses a payer. Changes apply at grant publication. A saved
  switch does not confirm publication or recall earlier disclosures.
- **New chats** start with Full Access inside the land unless restricted.
  Workspace limits writes to the workspace; Read Only requires approval
  for edits. Execution policy still applies. A chat's explicit choice wins.

**Add land** saves a request for the operator. Choose a name such as
`CAD`, the providers and whether to request developer Git credentials.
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
{"id":"12abcdef1234567890abcdef","providers":{"chatgpt":true,"claude":false,"openrouter":true},"tools":"full-access"}
~~~

Tool values are `read-only`, `workspace` and `full-access`. The installed
limit caps the default; enforce hard constraints in the worker. Keep the
provider limit within the worker's fixed scope and the publisher policy.
Install the limits **only after** wiring grant publication.

For each enrolled non-Host ID, the publisher must restrict its own scope
before selecting credentials:

~~~rust
use codex_http_client::land_access::LandAccess;

let scope = LandAccess::read(ceilings, choices, id)?.providers(&policy_scope);
~~~

Enrollment belongs to the operator policy. Missing or invalid records
must never restore a broader scope. A publisher that reads only its
static policy does not enforce desktop edits. Verify removal and renewal
with synthetic logins before enabling the editor. Without any eligible
login a worker may refuse startup. To recover, restore an authorized
login or correct the choice offline, then republish.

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
