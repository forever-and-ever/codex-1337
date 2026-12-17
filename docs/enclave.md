# Offline workspace

Run `codex --enclave` on a provisioned X11 desktop. Sign in with the
offline account, then unlock the vault with its own passphrase. The normal
Codex daemon, account and home stay outside. Use Ctrl+C to interrupt a
reply and `/compact` to summarize with the same local model.

The model can read, change and delete anything in `/work` without further
approval. Its `workspace` tool starts a fresh Bash process there with
Python 3, ripgrep and core utilities. Each command gets 60 seconds and
32 KiB of output. Cancellation stops execution; it doesn't undo writes.
There's no web access, MCP or mounted desktop folder.

Quit, close the window or let the keyboard idle timer expire to lock
the vault. The timer runs even during inference. The work files, private
prompt, client settings and chat history survive. Only one login or
external mount can use the vault at a time.

## Working outside Codex

Close the enclave window. From an ordinary local terminal:

```sh
sudo cryptsetup open /var/lib/codex-vault/volume.luks codex-vault
sudo mount -t ext4 -o nodev,nosuid,noexec /dev/mapper/codex-vault /var/lib/codex-vault/mnt
```

Under `/var/lib/codex-vault/mnt`:

- `work/` contains the model's files. Treat them as untrusted.
- `home/.codex/` contains your settings and history.
- `prompt/prompt.md` supplies the system prompt at login. Use nonempty
  UTF-8 text without NULs, up to 64 KiB. Keep mode 0600.

Edit as the desktop user who created the vault. Keep all three directories
private (0700). Don't link files between them. **While mounted externally,
ordinary desktop programs can access these files.** Copies, editor backups
and index entries outside the mount aren't protected by the vault.

Close files and leave the mount before locking it:

```sh
sudo umount /var/lib/codex-vault/mnt && sudo cryptsetup close codex-vault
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
admits only the private command socket. The local Responses adapter checks
the complete stream before forwarding a call. The command runs under a
separate user, filesystem root, network and PID namespace. The client has
no shell; its ordinary file picker doesn't browse the runner's files.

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
cryptsetup, ext4 and util-linux mount with ID mappings.
Check the shared library lists in [login.py](../scripts/enclave/login.py)
against the host. The worker must support the pinned Responses dialect,
including `/health`, `/v1/responses/input_tokens` and streamed function calls.

Choose an unused account name. Confirm that the local PAM policy requires
its own password for every ordinary `su --login`, that restricted shells
cannot be overridden and that remote login to this account is denied.
Do not add the login program to `/etc/shells`. Provisioning does not change
PAM, SSH or the shell list. Activation adds a single sudoers entry for the
fixed unlock helper.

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

Run `python3 -m unittest discover -s scripts/enclave` to check the text and
terminal boundaries. Build a fresh private directory as the ordinary user. Pass the reviewed
Codex executable, not the shell launcher. Inspect the package and manifest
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
after activation. Substitute the configured account name. The installation
is independent of ordinary Codex upgrades. Lock the account to prevent new
logins; closing the active window is a separate action.
