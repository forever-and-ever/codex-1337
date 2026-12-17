# Disposable offline chat

On a provisioned X11 desktop, run `codex --enclave` with no other arguments.
Sign in with the account named in the new Alacritty window. Type the prompt
there. The regular Codex client, daemon and accounts stay out of the session.

The fullscreen TUI talks to one local text model. No tools, web, images or
host files. Use Ctrl+C to interrupt a reply and `/compact` to summarize
with the same model. The ordinary menus are present; actions requiring
another provider, a shell or the desktop cannot work here.

**Closing the window, quitting or reaching the keyboard idle limit discards
the entire session**, including drafts. The timeout runs during inference.
The status line says `offline-disposable`. Each launch needs a fresh login.
A second session cannot share the worker.

## System prompt

Edit `/var/lib/codex-enclave/prompt.md` as the offline account. For example,
with the login below, run this from a trusted terminal:

```sh
sudo -k -H -u offline-chat -- vim -Nu NONE -n -i NONE -Z -X -- /var/lib/codex-enclave/prompt.md
```

Use your own administrator authorization to run the editor, not the chat
password. Avoid `sudoedit`: it copies the file to your ordinary account.
Keep the directory mode 0700 and the file mode 0600, both owned by the
offline account. Use a regular file with nonempty UTF-8 text, no NUL bytes,
at most 64 KiB. The prompt counts toward the model's context limit.

The file supplies the entire system prompt at the next login. It survives
logout. Editing it cannot change a running chat. The model has no access
to the directory, but it receives the text and can repeat it.

## Boundary

Linux `su` handles the password. The account's login program takes no command.
It runs Bubblewrap inside a user namespace with subordinate IDs. The login
mounts the checked prompt file read-only outside both the UI and worker
roots. The UI and worker have distinct IDs, roots and temporary filesystems.
Neither receives a host home, procfs, shell, display socket or a route off
the machine.
The inner Codex may warn that it cannot find Bubblewrap on PATH: the outer
login used it to build the enclosure, not as an in-chat tool.

The embedded server starts with `CODEX_DISABLE_TOOLS` set. This narrows the
tool policy on every thread. It is not a sandbox flag and setting it on an
ordinary frontend cannot change the daemon. A separate loopback adapter
rejects advertised tools, accepts only text turns and reconstructs assistant
text events. It measures the same request it sends to the local inference
socket. A partial stream is not a completed answer.

The terminal relay passes display formatting, not arbitrary string commands
such as titles, hyperlinks or clipboard writes. **Trust the desktop.** X11
clients can observe input and pixels. Mouse selection can publish text to
X11 PRIMARY. This is not a secure display or a guarantee of physical erasure.
See the [session contract](../semantics.md#disposable-offline-chat).

## First installation

The ordinary `scripts/install-local` installs the launcher switch, not an
account, model or service. The distribution binary alone does not implement
the switch. Provision separately on a trusted host. The reference package
targets x86-64 Linux, Python 3.14, util-linux with `su --pty` and subordinate
ID mapping, Bubblewrap with descriptor binds, libseccomp and Alacritty.
Check the shared library lists in [login.py](../scripts/enclave/login.py)
against the host. The worker must support the pinned text Responses dialect,
including `/health`, `/v1/responses/input_tokens` and streaming over a Unix socket.

Choose an unused account name. Confirm that the local PAM policy requires
its own password for every ordinary `su --login`, that restricted shells
cannot be overridden and that remote login to this account is denied.
Do not add the login program to `/etc/shells`. Provisioning does not change
PAM, SSH, sudo or the shell list.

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
```

Provisioning refuses an existing login or installation. It verifies the
copies in administrator custody, creates a locked system account with
subordinate IDs, initializes its private prompt file and checks a blank
login on a disposable PTY. It does not test a password or send a prompt.
If it fails, leave the account locked.
Only after success, set the password yourself with `sudo passwd offline-chat`
(substitute the chosen login). Remove the staging copy when finished.

The administrator-owned installation under `/usr/local/libexec/codex-enclave`
is independent of ordinary Codex upgrades. A changed binary, model or runtime
requires separate review. Lock the account to prevent new logins; closing
the active window is a separate action.
