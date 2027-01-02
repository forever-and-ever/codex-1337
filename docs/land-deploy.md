# Desktop deployment

From a land, send one executable, one systemd user service or both:

~~~sh
land-deploy target/release/example
land-deploy ./worker --name example --unit example.service --enable-now
land-deploy --unit example.service --restart
~~~

The desktop asks for a password for each deployment. The dialog shows the
origin, targets, digests, unit text and action. Read the unit as a program:
it can run **any command as your desktop user**. Decline live references
to land code, including scripts, imports and working directories. Use
installed snapshots.

Commands go in `~/.local/bin`, units in `~/.config/systemd/user`.
Choose a free name. Updates require an unchanged installation by the same
land. A file edited on the desktop belongs to the operator. Choose a
service name without inherited systemd overrides.

If publication was interrupted, run the installed `deploy.py recover`
on the desktop. It restores the previous files, never starts a service,
and stops on competing edits. In that case inspect
`~/.local/state/land-deploy/pending` before trying again.

By default the broker only publishes files. `--enable-now` adds a new
service to `default.target` and starts it, ignoring `[Install]`. Use
`--restart` only for a service this land already installed. A failed start
does not undo an install or remove the startup link. Check
`systemctl --user status example.service` on the desktop.

## Codex updates

Prepare a clean commit with `scripts/install-local --land-bundle`.
Append `--staging` for a separate staging channel. A review covers one
channel and one build. Ask a fresh DeepSeek reviewer to assess security
only: authority, data flows, credentials and release integrity. Report
incidental nonsecurity bugs separately. After a pass, write the full
commit, the digest of `SHA256SUMS` and the review ID:

~~~text
production COMMIT SHA256
DeepSeek PASS UUID
~~~

~~~sh
land-deploy --codex production --reviews receipt /path/to/bundle
~~~

Compare the dialog to the independent review report. The submitting
land supplies the reference; it does not authenticate the verdict. Approval
selects the controller, grant publisher and all workers on that channel.
New launches resolve the selected snapshot once. Existing workers drain
at idle. Open Lands windows replace their UI at a safe pause; Host and Operator
windows and the desktop helpers keep their launch build until reopened. A selection
receipt does not mean every worker switched.
A lost connection does not undo approval: check `switch/current` before
retrying.

## Desktop setup

Install approved copies of `install.py` and `deploy.py` together, **outside**
the release tree. Use the desktop approval helper with multiline desktop
reasons. Keep this broker, its sockets and the helper independent of Codex
updates. Python 3.14, regular files with user xattrs and one filesystem
for the desktop targets, release directory and `~/.local/state/land-deploy`
are required. Put `~/.local/bin` on PATH and give the broker the same
command search path as the desktop.

1. Configure the [per-land socket](lands.md#managed) with
   `install.py serve LABEL LINUX_USER ID`. Supply the registered 24-hex
   installation ID. Append `--releases` only on the designated release
   land's socket. Without an ID only private `land-install` copies work.
   Keep the operator's live service configuration out of all lands.
2. For each enabled channel create
   `/var/lib/codex-lands/channels/CHANNEL/switch`. The operator owns the
   channel and switch directories; workers can traverse and read them,
   never write them. Keep staging profiles, grants, sockets and services
   separate from production.
3. Before changing any entry point, install the first reviewed release
   through that socket. For the first submission install `deploy.py` as
   `land-deploy` in the submitting land. Retain the old launchers for
   rollback. Check the selected release on disposable data under the real
   service settings.
4. Point entry points at the fixed broker below. Keep existing systemd
   restrictions, socket activation and login renewal. Replace the first
   worker launcher only when idle. Workers started before this setup do
   not observe the switch.

~~~text
deploy.py launch CHANNEL desktop [ARG ...]
deploy.py launch CHANNEL publisher POLICY
deploy.py launch CHANNEL worker /home/<land>
~~~

The desktop operator can run `deploy.py rollback CHANNEL` to reselect
the preceding snapshot. Keep both releases and any older one still in
use. A rollback does not undo changes to stored data. Before rolling back
to a release without Land action review, change any `ask` or `guardian`
defaults to `workspace` in `lands.toml`. Older workers do not recognize
the saved `:land-review` preset. Publishers predating skill inheritance
ignore `[__skills]`, including exclusions. Check the explicit `skills`
lists before rolling back.

Run `python3 -ISB scripts/lands/deploy_trial.py` for an isolated install,
activation and rollback rehearsal with a recording service manager and
synthetic approvals.
