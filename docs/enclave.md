# Encrypted workspace

Run `codex --enclave` on the provisioned host. On a local X11 desktop it
opens a dedicated window. If you SSH in as your ordinary user, it runs in
that terminal. For a one-shot SSH command, use `ssh -t HOST codex --enclave`.

Sign in with the offline account, then unlock the vault with its own
passphrase. The normal Codex daemon, account and home stay outside.
Use Ctrl+C to interrupt a reply and `/compact` to summarize with the
same local model.

The model can read, change and delete anything in `/work` without further
approval. Its `workspace` tool starts a fresh Bash process there with
Python 3, ripgrep and core utilities. Each command gets 60 seconds and
32 KiB of output. Cancellation stops execution; it doesn't undo writes.
There are no MCP servers or mounted desktop folders.

Quit, close the terminal or let the keyboard idle timer expire to lock
the vault. A dropped connection may take time to register. Quit before
detaching a terminal multiplexer. The timer starts at unlock and runs
through model loading and inference. Ctrl+C also cancels startup.

Work files, the private prompt, client settings and chat history survive.
Only one login or external mount can use the vault at a time.

## Reading the web

The default profile stays offline. If your installation offers web access
at login, press Enter to stay offline or type `y` to enable it for this session.

Ask the model to read a URL or follow a link. The terminal shows the exact
GETs before any lookup. Type the four digits and press Enter to send the
checked requests once. Esc declines. To toggle a row, enter its number.
To change the first URL, enter `e1`, use Ctrl+U to clear it, type the new
URL and press Enter. Review the changed list before sending.

The review marks each GET `Direct` or `Tor`. Only v3 `.onion` addresses
use Tor. A failed onion request never falls back to a direct connection.

**Read the path and query, not just the hostname.** The model can put
private text there. An approved request discloses the URL to the destination
and direct connections expose the host's IP. Plain HTTP is visible in transit.
Even a GET can cause side effects. The local focus text stays inside.
Page text can manipulate the model, which can still change files in `/work`.

`web_open` requests up to four static pages. Redirects need another approval.
There are no cookies, scripts, automatic resource loads or search provider.
`web_read` pages through a saved result, searches for literal text or ranks
passages by keywords. None of these local reads contacts the site. The
bounded page cache expires on eviction or logout. Quoted text in chat
history persists like other tool results.

## Working outside Codex

End the enclave session. From an ordinary terminal on the host:

```sh
sudo /usr/local/libexec/codex-enclave/admin.py mount
```

Under `/var/lib/codex-vault/mnt`:

- `work/` is the model’s separate 12 GiB filesystem. Treat its files as untrusted.
- `home/.codex/` contains your settings and history.
- `prompt/prompt.md` supplies the system prompt at login. Use nonempty
  UTF-8 text without NULs, up to 64 KiB. Keep mode 0600.

Edit as the desktop user who created the vault. Keep all three directories
private (0700). Leave the hidden workspace image alone. **While mounted externally,
ordinary desktop programs can access these files.** Copies, editor backups
and index entries outside the mount aren't protected by the vault.

Close files and leave the mount before locking it:

```sh
sudo /usr/local/libexec/codex-enclave/admin.py unmount
```

## Boundary

Linux `su` handles account authentication. The restricted login can run
one administrator program with no arguments. It uses cryptsetup on a
fixed root-owned LUKS2 image, mounts privately, schedules removal on last
close and drops privileges before starting Bubblewrap. The kernel maps the
owner to different IDs for the prompt reader, client and command runner.
The worker sees only its own root, weights and inference socket. Only
the read-only login snapshot supplies the system prompt.

The embedded server starts with `CODEX_OFFLINE_WORKSPACE`. Its tool policy
admits the private command socket and, for a reading session only, a local
reader. The reader has no network or vault mount. The terminal relay sends
only approved GETs to a separate transfer process, which has no terminal
or chat files. It validates DNS answers and dials a single public address.
The local Responses adapter checks the complete stream before forwarding
a call. The command runs under a
separate user, filesystem root, network and PID namespace. The client has
no shell; its ordinary file picker doesn't browse the runner's files.

The 16 GiB LUKS2 vault reserves 12 GiB for work. The remaining space
(roughly 4 GiB before overhead) holds the home and prompt. Filling the
workspace cannot consume the home's free blocks or inodes. Encryption
protects the closed vault's confidentiality, not its integrity against
offline modification. Use the helper for both mounts; opening the same
image separately under another name can corrupt it.

**Use a trusted SSH client.** The terminal's usual scrollback, logging
and clipboard settings apply. The offline account itself stays closed to SSH.

**Trust the desktop.** The terminal relay filters title and clipboard
commands, but X11 clients can observe input and pixels. Mouse selection
can publish text to X11 PRIMARY. See the
[session contract](../semantics.md#offline-workspace).

## Installation

The ordinary `scripts/install-local` installs the launcher switch, not an
account, model or service. The distribution binary alone does not implement
the switch. Provision separately on a trusted host. The reference package
targets x86-64 Linux, Python 3.14, util-linux with `su --pty` and subordinate
ID mapping, Bubblewrap with descriptor binds, libseccomp, Alacritty, sudo,
cryptsetup, ext4, loop devices, util-linux mount with ID mappings,
GNU mv with atomic exchange, and systemd with cgroup v2 memory and task
limits. The session runs in one scope with swap disabled.
Check the shared library lists in [login.py](../scripts/enclave/login.py)
against the host. The worker must support the pinned Responses dialect,
including `/health`, `/v1/responses/input_tokens` and streamed function calls.

Choose an unused account name. Confirm that the local PAM policy requires
its own password for every ordinary `su --login`, that restricted shells
cannot be overridden and that remote login to this account is denied.
Do not add the login program to `/etc/shells`. Provisioning does not change
PAM, SSH or the shell list. Activation adds a single sudoers entry for the
fixed unlock helper. The installer checks the supported local policy:
`su-l` authenticates with pam_rootok then pam_unix; where sshd is present,
its global rules must explicitly exclude the login. Review any conditional
SSH rules separately. The account needs one disjoint high range of at least
1,005 subordinate UIDs and GIDs each.

Outside the checkout, create a private TOML file. Supply the reviewed paths
and SHA-256 digests. List every weight shard in order, starting with the
file the worker opens. The weights must be regular root-owned files, mode
0444. They are hashed during preparation. Each login checks file identity
and metadata and passes the open descriptors to Bubblewrap.

```toml
[chat]
account = "offline-chat"
model = "local-chat"
idle_minutes = 30
threads = 8
context = 32768
reply = 4096
memory_gib = 72
tasks = 256
web = false

[server]
path = "/srv/model/llama-server"
sha256 = "..."

[template]
path = "/srv/model/chat.jinja"
sha256 = "..."

[[weights]]
path = "/srv/model/model.gguf"
sha256 = "..."
```

To offer reviewed GETs, set `web = true`. The transfer process needs the
system resolver and CA bundle. To accept onion addresses, also set `tor`
under `[chat]` to one local Tor SOCKS5 listener:

- `tor = "tor.sock"` for a socket named `/run/tor.sock`. The restricted
  account needs permission to connect. Only the transfer process gets
  the socket, pinned at login. Log in again if the socket is replaced.
- `tor = 9050` for TCP on `127.0.0.1:9050`.

Run `python3 -m unittest discover -s scripts/enclave` to check the text and
terminal boundaries. Run `scripts/enclave/check_reader.py /path/to/bin/codex-web-reader`
to exercise the reader with a local fixture. Build a fresh private directory as the ordinary user.
Pass the reviewed
Codex executable, not the shell launcher, with the matching
`codex-web-reader` binary beside it. Inspect the package and manifest
before administrator installation.

```sh
python3 scripts/enclave/prepare.py /path/to/host.toml /path/to/bin/codex /path/to/bundle
sudo /usr/bin/python3 -ISB scripts/enclave/provision.py /path/to/bundle MANIFEST_SHA256
sudo /usr/local/libexec/codex-enclave.pending/activate.py
```

For a migration from disposable chat, append the previous installed
manifest's reviewed SHA-256 to the provisioning command. Provisioning
stages the package without changing the existing login. Close the old
chat before activation. The activator creates a fresh 16 GiB vault. It
asks for the new passphrase and then asks you to unlock the image. **Keep
the passphrase safe. There is no recovery key.** The existing prompt moves
after copy verification. This does not erase older snapshots. Check the
prompt if it describes the old tool restrictions.

On a first install, set the account password with `sudo passwd offline-chat`
after activation. Substitute the configured account name. Lock the account
to prevent new logins; closing the active window is a separate action.

## Following local Codex releases

By default the administrator updates the entire package. To follow local
production builds, keep the profile at
`$XDG_STATE_HOME/codex-enclave/host.toml` (normally
`~/.local/state/codex-enclave/host.toml`) and add:

```toml
[updates]
distributions = "/home/example/.local/share/codex-1337/distributions"
signer = "/usr/bin/gpg"
fingerprint = "FULL_40_HEX_SIGNING_KEY_FINGERPRINT"
```

Use absolute paths and the exact signing key or subkey. The signer must
support GnuPG batch signing and public-key export. **Anyone able to use
that key can supply code that runs inside the enclave with access to chat
history.** Pin a key you trust with that access.

Publish a fresh build with `scripts/install-local`. Prepare the administrator
package from that checkout and `distributions/current/bin/codex`. Review
the exported public key, `updates.json` and manifest. The restricted
account needs `gpgv` and read access to the published binaries and signed
record, not to the profile or signing key.

At login, before vault unlock, the restricted account verifies and freezes
the signed client, reader and build label together. The reader runs only
in a web session. An open session keeps its build. Staging is never signed.
The installed revision is the lower bound, not a high-water mark: switching
production back to a compatible signed release also rolls the client back.

A missing, invalid or incompatible release prints a warning and falls back
to the installed pair. Changes to the login, supervisor or transfer scripts
require the package procedure below. Updating a model, host settings or
the pinned key also requires that procedure. To stop following releases,
remove `[updates]` and install a package prepared without it.

## Updating an existing vault installation

Build a fresh bundle as above. Keep the reviewed old and new manifest
SHA-256 values. Stage it with the new digest first. Close the enclave and
any external mount before switching. Neither step unlocks the vault.

```sh
sudo /usr/bin/python3 -ISB scripts/enclave/provision.py /path/to/bundle NEW_SHA256 OLD_SHA256
sudo /usr/local/libexec/codex-enclave.pending/admin.py update OLD_SHA256 NEW_SHA256
```

To replace a pending package, append its reviewed digest to the provisioning
command. The displaced package stays in `codex-enclave.superseded`. An
existing backup there blocks replacement.

With the vault closed, run `sudo /usr/local/libexec/codex-enclave/admin.py status`
to check storage, package digests and signed client selection without
unlocking. Use the pending package's `admin.py` if the live version predates
this command.

If interrupted after the exchange, finish with the same `update` arguments
using the live `/usr/local/libexec/codex-enclave/admin.py`. To switch back
to the retained package, provided it supports the current layout:

```sh
sudo /usr/local/libexec/codex-enclave/admin.py rollback NEW_SHA256 OLD_SHA256
```

### One-time migration from a shared filesystem

Before updating, make sure the vault has 12 GiB plus 64 MiB free.
Back up anything irreplaceable. After the package switch, run:

```sh
sudo /usr/local/libexec/codex-enclave/admin.py migrate
```

Enter your existing vault passphrase. Migration checks the prompt byte for
byte, leaves the home in place and moves the old work directory to
`previous-work/` inside the vault. The model starts with an empty `work/`.
Mount externally to retrieve or discard the old files; they count against
the private allocation. If interrupted, rerun `migrate`. Once the split
starts you cannot roll back to a package that expects a shared filesystem.
