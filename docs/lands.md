# Offline lands

A land is a set of work that can share a Linux account. Treat its repos,
chats, tools, credentials and configuration as visible to every process in
it. Use separate lands for work that must not mix.

## Try it

The rehearsal runs two real app servers and a terminal controller. It
creates temporary SSH keys and chat histories. A scripted Responses peer
answers on each land's private loopback. No sign-in, sudo or running Codex
service is needed. Quitting deletes both synthetic lands.

Use Linux with unprivileged user namespaces, Bubblewrap, OpenSSH including
`sshd`, Ncat, Git, a C compiler, Python 3.12+, `uv`, `mcp-depot`,
`mcp-run` and `vauban`. The scripts use the Arch Linux system layout.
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
a backend or select an updater. Restart the controller to change releases.
Ordinary Codex and explicit Host sessions remain separate.

## Local staging

Use separate locked Linux accounts. For example, give `codex-demo` a
mode-0700 home at `/home/codex-demo` for projects and the `.codex-staging`
profile, plus an equally private `/data/codex-demo` for `tmp`, `cache` and
build output. Keep the same absolute paths inside the worker. Back up the
home, not scratch. A read-only, UID- and GID-mapped view lets the operator
back up even private files. Any process running as that operator can read
them too. Require the view to be mounted before taking a snapshot.

The operator runs `enter controller` alongside `bin/codex-land`. Put the
roster in `~/.config/codex-lands/controller.json`, default first:

~~~json
[{"id":"12abcdef1234567890abcdef","label":"demo","address":"local","directory":"/home/codex-demo/programming"}]
~~~

`local` selects only `/run/codex-lands/gate-ID.sock`. Have systemd own the
listener, mode 0600 for the operator, and pass it to the service on stdin.
Start `enter staging /home/codex-demo` as the locked user. Keep the launcher
and its sibling `releases/current` outside the worker's writes. The payload:

- `backend`: the compiled `codex-land-server`, alongside `codex-code-mode-host`.
- `codex-land-server`: the executable `scripts/lands/offline.py`, alongside
  `model.py` and the `websockets` package.

Use a private network, no capabilities, no new privileges and a private
device tree. Expose only the worker's home under `ProtectHome=tmpfs` and
make just home and scratch writable on the host. Check the complete service:
filtering set-ID operations can break Bubblewrap at startup, and masking
parts of the outer procfs can prevent mounting a fresh one. The staging
launcher mounts the worker's private procfs read-only and omits sysfs.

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

This pilot has no release-pair admission, restore quarantine or provider
egress. Keep personal accounts, production data and the scheduler out.
