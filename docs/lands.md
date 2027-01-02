# Lands

A land is a set of work that can share a Linux account. Treat its repos,
chats, tools, credentials and configuration as visible to every process in
it. Use separate lands for work that must not mix.

## Daily use

On a managed desktop, `codex` starts in the default land. From a mapped
project in `~/programming/lands/NAME` it starts in that project instead.
Run `codex list-lands` for names, default first. Use `codex agents` for
all lands or `codex --land NAME` to stay in one.
Model shortcuts are shared. Logins and routes are subject to the selected
land's policy. Commands have ordinary network access in Full Access. The Agents
filter stays in the terminal. Rename chats by hand; recaps are unavailable.
For an unnamed farm, only the task text goes to the namer. Both farm
naming and **Approve for me** prefer ChatGPT, then Claude, within the
land's grants. Without a model, naming is local and approval is manual
where permitted.

Standalone `web.run` uses ChatGPT, including from Claude and OpenRouter.
It sends the operations, search settings (including configured location),
session and turn metadata, up to two user text messages and about 1,000
tokens of assistant and agent text. There is no separate user-text limit.

If the installation excludes ChatGPT, enable live web
access to use `web_open`. It fetches up to four public URLs without
prompting. Each site sees the URL, including the query string. The
reader adds no cookies or chat history. It doesn't follow redirects.
`web_read` finds text and pages through the last eight results in memory.
This reader opens known URLs; it has no search engine. An expired ChatGPT
login doesn't turn it on.

For Full Access **inside that land** and path-addressed farms:

~~~toml
approval_policy = "never"
sandbox_mode = "danger-full-access"

[features]
multi_agent_v2 = true
~~~

If your operator has connected a Slurm queue, `land-queue run -- ./check`
follows a job and `land-queue submit -- ./check` returns a job ID. The
job sees the land's home and scratch disk, not its provider grants or
network. Use `land-queue --help` for resource options and job control.

Use `/permissions` to change action review from the next model step.
**Approve for me** routes reviewable actions to Guardian; **Ask me**
sends them to you. Both keep network restrictions. **Full Access** skips
routine review. All three use the land's files. A change doesn't answer
an outstanding prompt. On resume, old Workspace and Read Only selections
keep their reviewer and use land-wide files. Managed limits still apply.

Use [`/lands`](land-access.md) to create a land or set providers, instructions,
personal skills, Depot workers and new-chat permissions. Host and Operator
have their own instruction and skill columns.

Paste images or copy text in the terminal. A click can open a web URL
or show a read-only snapshot of a project text file in a separate terminal.
Every managed land can propose an install. To request a single
executable, run `land-install FILE [--name NAME]` in the land. The operator
sees the origin, destination and digest before deciding. Approval replaces
one file under `~/.local/libexec/land-products/LAND/`; it doesn't run it.
Use [land-deploy](land-deploy.md) for a command on PATH or a user service.
Only the release land can propose a Codex channel update.

[Host](fork.md#desktop-access) has separate history and a private file view.
After a fresh password challenge, `codex --host` starts with no desktop
files shared. [Approve desktop paths](fork.md#desktop-access) in place or use
`/access` to manage grants. Approved paths appear under `/files`.
Host can use ChatGPT and OpenRouter where enrolled. It never appears in
the shared roster.

For [Operator](fork.md#operator), use `codex --operator`. Give this mode
only work you trust with your entire desktop account. It can run commands
outside `/access`, including SSH, and request local sudo.

For a one-shot desktop job, use `codex exec run`. It uses Host's ChatGPT
login without opening a chat or choosing a land. Text and
[public search](fork.md#provider-data) jobs need no password. Both can
spend quota. Neither has local tools.

~~~sh
codex exec run 'Summarize this log' < build.log
codex exec run --web-search-only --output-schema schema.json --json -o verdict.json - < review.txt
codex exec run --read src=./src --write out=./reports 'Write /files/out/summary.md'
~~~

For files, choose up to 16 disjoint roots. Approve the paths and modes
together each run. The job gets only those handles and disposable
scratch, with the same offline commands and mount exclusions as interactive
Host. It cannot ask for more or combine files with search.

Use `codex-land-move NAME LAND` on the desktop for a named, unloaded
legacy chat. Substitute the full ID for an ambiguous name. Use
`--cd /absolute/land/project` to choose another destination folder.
This copies the visible lineage, not other branches or pending work.
It neither sends a prompt nor removes the original. The target land
can read the imported conversation, including tool results and history.

## Try it

The rehearsal runs a terminal controller and two real app servers, one
local and one over SSH. It tests automatic UI updates and recovery with
temporary SSH keys and chat histories. A scripted Responses peer
answers on each land's private loopback. No sign-in, sudo or running Codex
service is needed. Quitting deletes both synthetic lands.

Use Linux with unprivileged user namespaces, Bubblewrap, OpenSSH including
`sshd`, Ncat, Git, a C compiler, Python 3.12+, `uv`, `mcp-depot`,
`mcp-run` and Vauban (Depot grant or `vauban` on PATH). The scripts use
the Arch Linux system layout.
From the repository root:

~~~sh
cd codex-rs
cargo build --locked --profile local --bin codex-land \
  --bin codex-land-server --bin codex-code-mode-host
target=$(cargo metadata --locked --no-deps --format-version 1 |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
cd ..
scripts/lands/trial.py --bin-dir "$target/local"
scripts/lands/trial.py --bin-dir "$target/local" --interactive
~~~

`uv` may need network access to prepare Python dependencies. The exercise
itself runs in a disconnected namespace.

- Send `isolation-trial` on `@dev`. Inspect the tool result: Code Mode
  changes a library, links an app against it and asks a nested Depot worker
  for its status. Other ordinary prompts get a receipt, not inference.
- Paste text or the literal path `/inbox/sample.png`. Enter sends the
  selected attachment as bytes.
- Open Agents. `twin-dev` and `twin-peer` have the same thread ID. Check
  the badge before typing. `/quit` ends the demo.

The automated run also cuts SSH mid-turn, reassigns a label with a draft
open, and declines an approval. It tests real transport and UI behavior
under **one mapped UID**. Test the separate service accounts in a disposable
Linux guest before trusting a machine installation.

## Roles

~~~text
controller ─┬─ operator socket ──────────────────┐
            └─ pinned SSH login → forced relay ─┴→ land server → tools
~~~

The controller starts with a remote primary, never a local daemon. `agents`
and `resume` show all configured installations. `--land NAME` restricts the
entire roster to one. A blank chat starts in the installation's `directory`
unless given `--cd /absolute/path`. Both paths refer to the land. Bookmarks
persist the installation ID. Connection loss never authorizes replay or
a fallback to another backend.

The controller trusts its desktop, terminal and installed software. It
does not trust server text to launch a browser, run a local shell, enroll
a backend or select an updater. An installed window picks up the desktop's
selected UI after a pause in typing. Use `/reload` to request it immediately.
The window keeps its original land roster. Reopen it to pick up new lands.
Ordinary Codex and explicit Host sessions remain separate.

## Preferences

Run `scripts/lands/share-preferences` once as the operator. It keeps
`~/.codex/config.toml` as the ordinary edit path, a symlink to
`preferences/config.toml` in the same home. Both clients save to that
target. Use an editor that follows symlinks. The dedicated directory lets
the controller replace the file atomically without mounting the rest of
your Codex home. Keep unrelated files out of it.

The controller uses presentation settings, notices, audio, themes and
model slots across lands. Slots are read on each recall. Other windows
pick up saved settings on their next config load. A conversation's theme
override still wins. The roster, not a UI preference, chooses the server.

Each controller launch derives one read-only system layer for local
workers: context and compaction limits, verbosity, reasoning summaries,
Plan effort, personality, tool and project instruction budgets, farm
runtime and delegation defaults. In each connected service, mount the directory,
not its current file, so atomic edits reach the next config load:

~~~ini
[Service]
BindReadOnlyPaths=/home/alice/.local/state/codex-lands/defaults:/etc/codex-land-defaults
~~~

Create the directory before starting the service (0755 inside the
operator's private state directory). The worker reads the result as
`/etc/codex/config.toml`. Edit the operator file, not this output.
Land-local `~/.codex/config.toml` takes precedence for these settings.
Keep the last model, provider routing, permissions, trusted paths,
project instructions, hooks and tools in the land. The desktop publishes
[selected instructions and skills](land-access.md#instructions) read-only
under `/instructions`. No profile goes over SSH.

Use `/account` to choose a shared ChatGPT or Claude login. The selected
chat switches as usual. Other local lands pick up the default on the next
grant refresh (normally within a minute), only if they have that provider.
Existing chats and open drafts keep their logins. Switching providers or
sending an old draft doesn't change anyone's default.

Before the first choice, Codex uses the operator's active ChatGPT login
and configured or sole Claude login. If a chosen login disappears, select
another. The controller stores a fingerprint per subscription in its
preferences directory. Only the grant publisher matches it to a login.
OpenRouter has one operator-provisioned key.

## Local deployment

Use separate locked Linux accounts. Substitute the worker's login (for
example, `codex-demo`) for `<land>` below. Give it a mode-0700 home at
`/home/<land>` for projects and profiles and an equally private
`/data/<land>` for temporary files, caches and build output. Use the same
absolute paths inside the worker. Back up the home, not scratch.
Managed workers keep `TMPDIR` and `/var/tmp` on that disk. A literal
`/tmp` is private to one worker invocation. Use the workspace for output
that has to survive a restart.

A read-only, UID- and GID-mapped view lets the operator back up even
private files. Any process running as that operator can read them too.
Require the view to be mounted before taking a snapshot.

The operator runs `enter controller` alongside `bin/codex-land`. Put the
roster in `~/.config/codex-lands/controller.json`, default first:

~~~json
[{"id":"12abcdef1234567890abcdef","label":"demo","address":"local","directory":"/home/<land>/programming"}]
~~~

Desktop views default to `~/programming/lands/LABEL`. For a standalone
workspace, set `"view":"home"` for `~/LABEL` instead. Match `directory` to
the worker's home plus `LAND_WORKSPACE` (one directory name, default
`programming`). The launcher maps project paths only on explicit clicks
and when starting from a view. Mount only the workspace, never the profile.

`local` selects only `/run/codex-lands/gate-ID.sock`. Have systemd own the
listener, mode 0600 for the operator, and pass it to the service on stdin.
Run the worker as the locked user. Keep the launcher, enrollment and
`releases/current` outside the worker's writes. In both profiles, install
the compiled `codex-land-server` as `releases/current/backend` alongside
`codex-code-mode-host`. The executable named `codex-land-server` in that
directory selects the startup procedure described below.

Drop all capabilities, set `NoNewPrivileges=yes` and use a private device
tree. Expose only the worker's home under `ProtectHome=tmpfs`. Only home
and scratch should be writable on the host. Check the complete service:
filtering set-ID operations can break Bubblewrap at startup, and masking
parts of the outer procfs can prevent mounting a fresh one. Both launchers
omit sysfs. Leave the private procfs intact: the worker lacks host
privileges to change kernel settings, and nested sandboxes need both
their own procfs and writable UID and GID maps. Before activation, run
this probe as the worker **inside** the service's actual mount view:

~~~sh
bwrap --unshare-pid --die-with-parent --dev-bind / / --proc /proc -- /usr/bin/true
~~~

Check a real Depot worker call as well. A tool listing alone can come
from a snapshot even when no worker can start.

Networked workers share the host's loopback interface. Protect private
listeners with authentication or filter connections by worker UID.

### Managed

To connect a land to a local Slurm broker, bind only its socket directory
read-only at `/run/codex-land-queue` in the worker service. The launcher
then mounts the operator's `/usr/local/libexec/land-queue` as a client.
Never mount the scheduler's authentication socket in a land.

`scripts/install-local --land-bundle` prepares a versioned bundle and
checksums without changing a running installation. Promote a fixed copy,
not a symlink into a checkout. Install `libexec/desktop.py` as the desktop
entry point, keeping the relative layout of the package. Run
`libexec/move.py` with Python 3.14 and websockets 15 or 16, from an
operator-owned environment. Install `receive.py` and the executable
`install.py` (as `land-install`) in the worker payload.

Run `libexec/enter managed /home/<land>` from the pinned bundle (with its
`distribution` manifest) with `connected.py` as the
worker entry point, beside `backend` and `headless-exec`. Bind the fixed
provider ceiling at `/etc/codex-land-scope.json`. Example:

~~~json
{"chatgpt":true,"claude":false,"openrouter":true}
~~~

Seed the [access records](land-access.md#operator-setup) for every
managed land first. Run `bin/codex-land-grants POLICY` as the operator once a minute. Give
it a persistent, private runtime directory at `/run/codex-land-grants`
(mode 0700, kept between runs). POLICY is an operator-owned JSON file:

~~~json
{
  "codex_home": "/home/alice/.codex",
  "router_key": "/home/alice/.config/router/key",
  "installations": {
    "12abcdef1234567890abcdef": {"chatgpt":true,"claude":false,"openrouter":true},
    "host": {"chatgpt":false,"claude":false,"openrouter":true}
  }
}
~~~

The example keeps Host on OpenRouter. To admit ChatGPT too, set
`installations.host.chatgpt` to `true` after updating the Host client
and publisher. This also applies to existing Host conversations.
Old Host clients reject the expanded grant.
Host and land sessions reject the memories feature: its background pass
would read other conversations regardless of their provider.

Bind only that installation's subdirectory read-only at
`/etc/codex-grants`. Bind the directory rather than its `current` link so
that atomic replacements reach the worker. When permitted, set the
OpenRouter key path to `/etc/codex-grants/current/router`. Subscriptions
read the same projection. The operator retains refresh credentials.
Missing, overbroad or more than five-minute-old enrollment fails closed.
Remove retired mounts before reassigning any resource.

For optional desktop installs, expose one private, per-land Unix stream
socket at `/run/codex-land-install`. A socket-activated operator service
runs `install.py serve LABEL LINUX_USER` with the connection on stdin.
It checks the peer UID and uses the operator's installed approval helper.
Never forward the general desktop approval socket to a worker.
For broader installs, [enable deployment](land-deploy.md#desktop-setup)
on that socket.

### Fixed enrollment for a rehearsal

Run `enter connected /home/<land>` with normal networking. Install
`scripts/lands/connected.py` as `codex-land-server` and include
`scripts/headless-exec` beside it. The worker uses its own `~/.codex`.
Disable Apps in its config. Automatic plugin sync and Guardian scoring
are off in both profiles. Give it a login for this land, not a shared
writable copy of another daemon's token store.

Put `enrollment.json` beside `enter`. For each bearer, hash just the token
bytes with SHA-256 (lowercase hex, no newline or `Bearer ` prefix). Include
the workspace ID for ChatGPT. Set `expires_at` to the bearer’s expiry in
Unix seconds for ChatGPT and for expiring Claude grants. For example:

~~~json
{"credentials":[
  {"kind":"chatgpt","account_id":"demo","sha256":"<digest>","expires_at":1234567890},
  {"kind":"openrouter","sha256":"<digest>"}
]}
~~~

For OpenRouter, set retention at the provider. Put the key in a private
file in the land and register its absolute path in the worker's
`[wrangler.openrouter.key_files]` table. The file and enrollment must match.
Remove unused entries. Replacing a token requires updating enrollment and
restarting the worker. Enrollment is fixed for the worker's lifetime.

The provider check covers the harness. Tools have normal network access
and can read the land's data. Run only work you trust with both.

### Offline

Run `enter staging /home/<land>` on a private network. Install
`scripts/lands/offline.py` as `codex-land-server` alongside `model.py`
and the `websockets` package. This profile uses `~/.codex-staging`.

The peer answers with a receipt, not inference. The backend installs an
offline policy before startup. It rejects HTTP and admits only the receipt
WebSocket on its private loopback. No provider credentials are needed.
Keep the network isolated: the verified admission rule does not prove
that every library or shell command uses the application transports.

## Disposable SSH guest

Use only synthetic data. Provision the two roles from the same reviewed
build. Keep release inputs, service definitions and SSH authorizations
outside all land writes.

1. Assign each installation a new ID: 24 lowercase hexadecimal digits.
   Give `land-ID` and `gate-ID` separate private groups and no other
   memberships. The worker has no login or user manager. The relay needs
   `/bin/sh` to execute its forced command, an administrator-owned home,
   and no other login route. Block both identities from general SSH.
2. Mount a dedicated size-limited volume at `/var/lib/codex-lands/ID`,
   owned by `land-ID`, mode 0700. Mount presence and ownership are checked;
   quota is the administrator's responsibility. No host mounts inside it.
   Put only `enter` and `bin/{codex-land-server,codex-code-mode-host}`
   plus reviewed worker executables under `/opt/codex-lands`. Audit the
   exported system directories listed in `enter`. The worker sees its
   volume as `/land`, private runtime and scratch, and loopback only.
3. Use the `codex-land@.socket` and `codex-land@.service` templates.
   Start the socket instance, not a second daemon. The gate group alone
   can connect to the root-owned listener. The worker receives the open
   descriptor as stdin; it never opens or owns the listening path.
4. Use a **dedicated** sshd with a loopback listener, an Ed25519 host key,
   a private PID file, and administrator-owned `AuthorizedKeysFile` entries
   indexed by `%u`. Include `relay.conf`, never in the normal login
   service. Enroll a distinct restricted public key per controller and
   installation. The client requests `/usr/bin/false`; only the forced
   command connects it to the socket for its login.
5. On the operator side use a separate directory containing `enter` and
   `bin/codex-land`. Under `~/.config/codex-lands/` put `controller.json`,
   `ID.key` (private, mode 0600) and `ID.hosts` (a known-hosts line keyed
   by ID, checked out of band). The first entry is the default:

   ~~~json
   [{"id":"12abcdef1234567890abcdef","label":"dev","address":"127.0.0.1:18321","directory":"/land/work"}]
   ~~~

   Run `./enter controller`. Its profile and read-only inbox are separate
   directories under `~/.local/state/codex-lands/`. Only regular images
   pasted directly from the inbox become uploads.
6. Verify the service refuses a missing volume. Check socket denial as
   the worker, another land and an unrelated user. From inside a tool,
   check credentials, host files, processes, IPC, network, devices and
   resource ceilings. Repeat after service restart. Stop the socket and
   confirm the service and listener are gone.

To retire an installation, revoke new access and terminate open relays
and sessions before reusing its label. Revoking a key does not close a
live SSH connection. Never reuse the ID or key, even after a restore.

Keep the offline rehearsal on synthetic accounts and projects.
