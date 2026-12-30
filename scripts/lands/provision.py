"""Desktop installation adapter for the managed Linux layout. Install separately as root."""

from __future__ import annotations

import fcntl
import grp
import hashlib
import json
import os
import pwd
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import tomllib
from collections.abc import Callable
from contextlib import ExitStack
from dataclasses import dataclass
from pathlib import Path

SOURCE = Path(__file__).resolve()
BASE = SOURCE.parent
SITE = BASE / "site.json"
CHANNEL = Path("/var/lib/codex-lands/channels/production")
STATE = Path("/var/lib/codex-lands/installations")
UNITS = Path("/etc/systemd/system")
POLICY = Path("/etc/codex-lands-production")
GRANTS = Path("/run/codex-land-grants")
SOCKETS = Path("/run/codex-lands")
QUEUE = Path("/etc/slurm-llnl/land-users")
PROVIDERS = ("chatgpt", "claude", "openrouter")


class Refused(Exception):
    """Only fixed messages from the adapter cross back to the controller."""


def need(ok: object, reason: str) -> None:
    if not ok:
        raise Refused(reason)


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def encoded(data: object) -> bytes:
    return (json.dumps(data, indent=2) + "\n").encode()


def run(*args: str | Path, data: bytes | None = None, timeout: int = 90) -> bytes:
    return subprocess.run(
        args,
        input=data if data is not None else b"",
        check=True,
        capture_output=True,
        timeout=timeout,
    ).stdout


def system(*args: str) -> None:
    run("systemctl", *args, timeout=140)


@dataclass(frozen=True, slots=True)
class Site:
    operator: str
    control: str
    git_name: str
    git_email: str
    github: str
    rustic: str
    firewall: str
    guard_service: str
    offline: str

    @property
    def home(self) -> Path:
        return Path(pwd.getpwnam(self.operator).pw_dir)

    @property
    def config(self) -> Path:
        return self.home / ".config/codex-lands"

    @property
    def roster(self) -> Path:
        return self.config / "controller.json"

    @property
    def state(self) -> Path:
        return self.home / ".local/state/codex-lands"


@dataclass(frozen=True, slots=True)
class Plan:
    label: str
    identity: str
    providers: str
    depot: str
    git: str
    roster: str
    release: str
    factory: str

    def __post_init__(self) -> None:
        need(
            re.fullmatch("[a-zA-Z][a-zA-Z0-9]*(?:-[a-zA-Z0-9]+)*", self.label)
            and len(self.label) <= 24
            and self.label.lower() != "host",
            "Invalid land name.",
        )
        need(
            re.fullmatch("[a-f0-9]{24}", self.identity)
            and all(
                re.fullmatch("[a-f0-9]{64}", s)
                for s in (self.roster, self.release, self.factory)
            ),
            "Invalid installation identity.",
        )
        need(self.git in {"developer", "none"}, "Unknown Git choice.")
        providers = self.providers.split(",")
        need(
            set(providers) <= set(PROVIDERS) and len(set(providers)) == len(providers),
            "Choose at least one provider.",
        )
        need(
            len(self.workers) == len(set(self.workers))
            and all(
                re.fullmatch("[a-zA-Z0-9_-]{1,48}", w) and w != "depot"
                for w in self.workers
            ),
            "Invalid Depot selection.",
        )

    @property
    def workers(self) -> list[str]:
        return [] if self.depot == "-" else self.depot.split(",")

    @property
    def user(self) -> str:
        return "codex-" + self.label.lower()

    @property
    def home(self) -> Path:
        return Path("/home") / self.user

    @property
    def data(self) -> Path:
        return Path("/data") / self.user

    @property
    def backup(self) -> Path:
        return Path("/srv/lands") / self.user

    @property
    def scope(self) -> dict[str, bool]:
        return {k: k in self.providers.split(",") for k in PROVIDERS}

    @property
    def access(self) -> bytes:
        return encoded(
            {
                "id": self.identity,
                "label": self.label,
                "providers": self.scope,
                "tools": "full-access",
                "depot": self.workers,
            }
        )

    def append_choices(self, before: bytes) -> bytes:
        """Keep the human's spelling, layout and comments outside the new table."""
        existing = tomllib.loads(before.decode())
        need(
            all(key.lower() != self.label.lower() for key in existing)
            and not any(
                isinstance(row, dict) and row.get("id") == self.identity
                for row in existing.values()
            ),
            "Check the existing sections in lands.toml.",
        )
        scope = ", ".join(
            f"{key} = {str(value).lower()}" for key, value in self.scope.items()
        )
        updated = (
            before
            + f"""
[{self.label}]
id = "{self.identity}"
providers = {{ {scope} }}
tools = "full-access"
depot = {json.dumps(self.workers)}
skills = []
""".encode()
        )
        need(
            len(updated) <= 1024 * 1024
            and self.label in tomllib.loads(updated.decode()),
            "Check lands.toml.",
        )
        return updated

    @property
    def route(self) -> dict[str, str]:
        return {
            "id": self.identity,
            "label": self.label,
            "address": "local",
            "directory": str(self.home / "programming"),
        }

    def view(self, site: Site) -> Path:
        return site.home / "programming/lands" / self.label

    def roster_after(self, before: bytes) -> bytes:
        need(sha(before) == self.roster, "Land list changed. Reopen Codex.")
        routes = json.loads(before)
        need(
            all(
                r["id"] != self.identity and r["label"].lower() != self.label.lower()
                for r in routes
            ),
            "Land already exists.",
        )
        return encoded([*routes, self.route])


def proposals(site: Site, label: str, user: str, key: str) -> dict[str, str]:
    """A proposal socket never delegates channel release authority."""
    op = site.operator
    base = site.home
    uid = pwd.getpwnam(op).pw_uid
    stem = "codex-install-" + key
    return {
        stem + ".socket": f"""[Unit]
Description=Install proposals from {label}
[Socket]
ListenStream=/run/codex-lands/install-{key}.sock
SocketUser={user}
SocketMode=0600
DirectoryMode=0755
Accept=yes
MaxConnections=1
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
""",
        stem + "@.service": f"""[Unit]
Description=Review one install from {label}
[Service]
Type=exec
User={op}
Group={op}
Environment=HOME={base}
Environment=PATH={base}/.local/bin:{base}/bin:/usr/local/bin:/usr/bin:/bin
Environment=XDG_RUNTIME_DIR=/run/user/{uid}
ExecStart=/usr/bin/python3 -ISB {site.control}/install.py serve {label} {user} {key}
StandardInput=socket
StandardOutput=null
StandardError=journal
NoNewPrivileges=yes
CapabilityBoundingSet=
UMask=0077
RuntimeMaxSec=360s
LimitCORE=0
ProtectSystem=strict
ReadWritePaths={base}/.local/libexec/land-products {base}/.local/state/land-deploy
""",
    }


def mount_name(path: Path) -> str:
    return run("systemd-escape", "--path", "--suffix=mount", path).decode().strip()


def units(site: Site, plan: Plan, uid: int, gid: int) -> dict[str, str]:
    op = pwd.getpwnam(site.operator)
    user, key = plan.user, plan.identity
    service = f"codex-land-{key}"
    queue = f"land-queue-{user}"
    install = f"codex-install-{key}.socket"
    git = (
        f"BindReadOnlyPaths={site.home}/.config/gh/lands/enrolled:/etc/codex-github\n"
        if plan.git == "developer"
        else ""
    )
    result = proposals(site, plan.label, user, key)
    result[service + ".socket"] = f"""[Unit]
Description=Operator socket for {plan.label}
[Socket]
ListenStream=/run/codex-lands/gate-{key}.sock
SocketUser={site.operator}
SocketMode=0600
DirectoryMode=0755
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
"""
    result[service + ".service"] = f"""[Unit]
Description=Codex Lands worker ({plan.label})
ConditionPathExists=!{site.offline}
Requires={service}.socket {install} {queue}.socket {site.guard_service}
Wants=codex-land-grants.service
After={service}.socket {install} {queue}.socket codex-land-grants.service {site.guard_service}
PartOf={service}.socket
RequiresMountsFor={plan.home} {plan.data}
AssertPathIsMountPoint=/data
[Service]
Type=exec
User={user}
Group={user}
ExecStart=/usr/bin/python3 -ISB {site.control}/deploy.py launch production worker {plan.home}
StandardInput=socket
StandardOutput=null
StandardError=journal
LimitCORE=0
UMask=0077
NoNewPrivileges=yes
CapabilityBoundingSet=
PrivateTmp=yes
PrivateDevices=yes
ProtectHome=tmpfs
BindPaths={plan.home}
TemporaryFileSystem=/etc/ssl/certs:ro
BindReadOnlyPaths=/etc/ca-certificates/extracted/tls-ca-bundle.pem:/etc/ssl/certs/ca-certificates.crt
BindReadOnlyPaths=/run/codex-land-grants/{key}:/etc/codex-grants
BindReadOnlyPaths={POLICY}/{user}.json:/etc/codex-land-scope.json
BindReadOnlyPaths={site.state}/defaults:/etc/codex-land-defaults
BindReadOnlyPaths=/run/codex-lands/install-{key}.sock:/run/codex-land-install
BindReadOnlyPaths=/run/land-queue/{user}:/run/codex-land-queue
{git}ReadWritePaths={plan.home} {plan.data}
ProtectSystem=strict
ProtectKernelModules=yes
ProtectControlGroups=yes
KeyringMode=private
RestrictRealtime=yes
LockPersonality=yes
KillMode=control-group
OOMPolicy=continue
TimeoutStopSec=30s
"""
    result[queue + ".socket"] = f"""[Unit]
Description=Submit {user} measurements
[Socket]
ListenStream=/run/land-queue/{user}/submit.sock
SocketUser={user}
SocketMode=0600
DirectoryMode=0755
Accept=yes
MaxConnections=128
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
"""
    result[queue + "@.service"] = f"""[Unit]
Description=Slurm client for {user}
After=munge.service slurmctld.service
[Service]
User={user}
ExecStart=/usr/local/libexec/land-queue serve
StandardInput=socket
StandardOutput=journal
StandardError=journal
WorkingDirectory=/
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=tmpfs
InaccessiblePaths=-/data -/srv
PrivateDevices=yes
PrivateTmp=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
IPAddressDeny=any
IPAddressAllow=localhost
UMask=0077
LimitCORE=0
RuntimeMaxSec=2d
"""
    for src, dst, mode in [
        (plan.home, plan.backup, "ro"),
        (plan.home / "programming", plan.view(site), "rw"),
    ]:
        result[mount_name(dst)] = f"""[Unit]
Description=Operator {mode} view of {plan.label}
RequiresMountsFor={src}
[Mount]
What={src}
Where={dst}
Type=none
Options=bind,{mode},nosuid,nodev,noexec,nosymfollow,X-mount.idmap="u:{uid}:{op.pw_uid}:1 g:{gid}:{op.pw_gid}:1"
[Install]
WantedBy=multi-user.target
"""
    return result


def guard(before: bytes, uid: int) -> bytes:
    # Preserve every other rule. A changed firewall layout needs operator review.
    matches = list(
        re.finditer(
            rb"meta skuid \{ ([0-9, ]+) \} reject with tcp reset",
            before,
        )
    )
    need(len(matches) == 1, "Check the private service firewall rule.")
    match = matches[0]
    existing = [int(i) for i in match[1].split(b",")]
    need(uid not in existing, "Reserved account number.")
    return before[: match.end(1)] + f", {uid}".encode() + before[match.end(1) :]


def snapshots(site: Site, plan: Plan, before: bytes) -> bytes:
    glob = site.home / ".config/rustic/lands.glob"
    entries = tomllib.loads(before.decode())["backup"]["snapshots"]
    need(
        all(
            item.get("name") != plan.user and str(plan.backup) not in item["sources"]
            for item in entries
        ),
        "Backup name already in use.",
    )
    after = (
        before
        + f"""
[[backup.snapshots]]
name = "{plan.user}"
sources = ["{plan.backup}"]
as-path = "{plan.home}"
glob-files = ["{glob}"]
hooks = {{ run-before = ["/usr/bin/mountpoint -q {plan.backup}"] }}
""".encode()
    )
    tomllib.loads(after.decode())
    return after


def acting(user: str | None, call: Callable[[], bytes]) -> bytes:
    """Only the operator updates desktop files, talks to GitHub or opens a gate."""
    if user is None:
        return call()
    account = pwd.getpwnam(user)
    need(account.pw_uid > 0 and account.pw_gid > 0, "Unexpected account.")
    reader, writer = os.pipe()
    pid = os.fork()
    if not pid:
        status = 1
        try:
            os.close(reader)
            # Do not inherit administrative files, sockets, groups or the caller's cwd.
            os.dup2(writer, 3)
            os.closerange(4, os.sysconf("SC_OPEN_MAX"))
            os.setgroups([])
            os.setgid(account.pw_gid)
            os.setuid(account.pw_uid)
            os.environ.clear()
            os.environ.update(
                HOME=account.pw_dir,
                USER=user,
                LOGNAME=user,
                PATH="/usr/bin",
                LANG="C.UTF-8",
                XDG_RUNTIME_DIR=f"/run/user/{account.pw_uid}",
            )
            os.chdir(account.pw_dir)
            with os.fdopen(3, "wb") as reply:
                reply.write(call())
            status = 0
        finally:
            os._exit(status)
    os.close(writer)
    with os.fdopen(reader, "rb") as reply:
        data = reply.read(1 << 20)
    need(
        os.waitpid(pid, 0)[1] == 0 and len(data) < 1 << 20, "Account operation failed."
    )
    return data


def replace(path: Path, expected: bytes | None, new: bytes | None, mode: int) -> bytes:
    """Create without clobbering; replace or undo only our expected version."""
    if expected is not None:
        need(
            stat.S_ISREG(path.lstat().st_mode) and path.read_bytes() == expected,
            "File changed.",
        )
    if new is None:
        need(expected is not None, "Missing original.")
        path.unlink()
        return b""
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
        tmp = Path(out.name)
        try:
            out.write(new)
            out.flush()
            os.fchmod(out.fileno(), mode)
            os.fsync(out.fileno())
            if expected is None:
                os.link(tmp, path)
            else:
                os.replace(tmp, path)
        finally:
            tmp.unlink(missing_ok=True)
    return b""


def stage(
    undo: ExitStack,
    path: Path,
    data: bytes,
    *,
    before: bytes | None = None,
    owner: str | None = None,
    mode: int = 0o644,
) -> None:
    acting(owner, lambda: replace(path, before, data, mode))
    undo.callback(acting, owner, lambda: replace(path, data, before, mode))


def configure(plan: Plan) -> bytes:
    home = plan.home
    providers = {
        "chatgpt": "openai",
        "claude": "claude_subscription",
        "openrouter": "openrouter",
    }
    allowed = next(p for p in PROVIDERS if plan.scope[p])
    models = json.loads((BASE / "models.json").read_bytes())
    body = f"""model_provider = "{providers[allowed]}"
model = "{models[allowed]}"
model_reasoning_effort = "medium"
check_for_update_on_startup = false
approval_policy = "on-request"
approvals_reviewer = "user"
sandbox_mode = "workspace-write"
cli_auth_credentials_store = "file"
mcp_oauth_credentials_store = "file"
daybreak = false
model_instructions_file = "{home}/.codex/model-instructions.md"

[features]
multi_agent_v2 = true
apps = false

[projects."{home}/programming"]
trust_level = "trusted"

[mcp_servers.depot]
command = "{home}/.local/bin/mcp-depot"
args = ["mcp", "serve"]
enabled = true
startup_timeout_sec = 45.0
tool_timeout_sec = 7260.0
default_tools_approval_mode = "approve"

[mcp_servers.depot.env]
MCP_DEPOT_SUBSCRIPTION = "/etc/codex-grants/current"
"""
    if plan.scope["openrouter"]:
        body += (BASE / "router.toml").read_text()
    tomllib.loads(body)
    return body.encode()


def seed(site: Site, plan: Plan) -> bytes:
    """Runs as the new UID, before its worker is reachable."""
    for part in ("tmp", "cache", "cargo-target", "cargo-git", "cargo-registry"):
        (plan.data / part).mkdir()
    home = plan.home
    for part in ("programming", ".codex", ".local/bin", ".cargo/bin"):
        (home / part).mkdir(parents=True)
    source = BASE / "seed"
    for path in source.rglob("*"):
        if path.is_file():
            target = home / path.relative_to(source)
            target.parent.mkdir(exist_ok=True, parents=True)
            with target.open("xb") as out:
                out.write(
                    path.read_bytes()
                    .replace(b"@HOME@", os.fsencode(home))
                    .replace(b"@DATA@", os.fsencode(plan.data))
                )
                os.fchmod(out.fileno(), 0o700 if path.stat().st_mode & 0o111 else 0o600)
    for tool in (
        "cargo",
        "cargo-clippy",
        "cargo-fmt",
        "rustc",
        "rustfmt",
        "rustdoc",
        "clippy-driver",
    ):
        binary = Path("/usr/bin") / tool
        if binary.is_file():
            (home / ".cargo/bin" / tool).symlink_to(binary)
    for part in ("git", "registry"):
        (home / ".cargo" / part).symlink_to(plan.data / ("cargo-" + part))
    for binary in ("mcp-depot", "mcp-run"):
        shutil.copy(Path(site.control) / "bin" / binary, home / ".local/bin" / binary)
    (home / ".codex/config.toml").write_bytes(configure(plan))
    return b""


def signing(site: Site, plan: Plan) -> bytes:
    """Generate and check the key under its permanent owner. Return only the public half."""
    (plan.home / ".gnupg").mkdir(0o700)
    gpg = ("gpg", "--batch", "--pinentry-mode", "loopback", "--passphrase", "")
    try:
        run(
            *gpg,
            "--quick-generate-key",
            f"{site.git_name} <{site.git_email}>",
            "ed25519",
            "sign",
            "0",
        )
        listing = run(*gpg, "--with-colons", "--list-secret-keys").decode()
        (fpr,) = [s.split(":")[9] for s in listing.splitlines() if s.startswith("fpr:")]
        need(re.fullmatch("[A-F0-9]{40}", fpr), "Invalid signing key.")
        with (plan.home / ".gitconfig").open("x") as profile:
            profile.write(f"""[user]
    name = {site.git_name}
    email = {site.git_email}
    signingkey = {fpr}!
[commit]
    gpgsign = true
[tag]
    gpgsign = true
[gpg]
    format = openpgp
    program = /usr/bin/gpg
[init]
    defaultBranch = main
[pull]
    ff = only
[url "https://github.com/"]
    insteadOf = gha:
    insteadOf = git@github.com:
    insteadOf = ssh://git@github.com/
[credential "https://github.com"]
    helper =
    helper = !/usr/bin/gh auth git-credential
""")
        with tempfile.TemporaryDirectory(dir=plan.home) as tmp:
            git = ("git", "-C", tmp)
            run(*git, "init", "-q")
            run(*git, "commit", "-q", "--allow-empty", "-m", "Check signing")
            need(
                run(*git, "log", "-1", "--format=%G? %GF").decode().strip()
                == "G " + fpr,
                "Signing check failed.",
            )
        return encoded([fpr, run(*gpg, "--armor", "--export", fpr).decode("ascii")])
    finally:
        run("gpgconf", "--kill", "all")


def enroll(site: Site, public: bytes, undo: ExitStack) -> None:
    fpr, armor = json.loads(public)
    need(
        re.fullmatch("[A-F0-9]{40}", fpr)
        and armor.startswith("-----BEGIN PGP PUBLIC KEY BLOCK-----"),
        "Missing public signing key.",
    )
    payload = encoded({"armored_public_key": armor})
    entry = json.loads(
        acting(
            site.operator,
            lambda: run(
                "gh",
                "api",
                "-X",
                "POST",
                "user/gpg_keys",
                "--input",
                "-",
                data=payload,
                timeout=30,
            ),
        )
    )
    need(
        type(entry["id"]) is int and entry["key_id"].upper() == fpr[-16:],
        "Check the new signing key on GitHub.",
    )
    path = f"user/gpg_keys/{entry['id']}"
    undo.callback(
        acting,
        site.operator,
        lambda: run("gh", "api", "-X", "DELETE", path, timeout=30),
    )


def probe(plan: Plan, uid: int, revision: int) -> bytes:
    """Initialize through the real controller transport; no prompt, login or model call."""
    sys.path.append(str(BASE / "lib"))
    from websockets.sync.client import unix_connect

    seq = 0
    gate = SOCKETS / f"gate-{plan.identity}.sock"
    with unix_connect(
        str(gate), compression=None, open_timeout=45, max_size=16 << 20
    ) as socket:

        def call(method: str, **params: object) -> dict:
            nonlocal seq
            seq += 1
            socket.send(json.dumps({"id": seq, "method": method, "params": params}))
            end = time.monotonic() + 60
            while True:
                msg = json.loads(socket.recv(timeout=max(0, end - time.monotonic())))
                if msg.get("id") == seq and "method" not in msg:
                    return msg["result"]

        init = call(
            "initialize",
            clientInfo={"name": "codex-tui", "version": "0.1.0"},
            capabilities={"experimentalApi": True},
        )
        need(init["serverBuildRevision"] == revision, "Worker version mismatch.")
        socket.send(json.dumps({"method": "initialized"}))
        script = """
test "$UID" = "$1"
test "$PWD" = "$HOME/programming"
test -w "$PWD"
test -w "$TMPDIR"
test ! -e "$2"
test ! -e /sys
grep -Eq '^NoNewPrivs:[[:space:]]+1$' /proc/self/status
grep -Eq '^CapEff:[[:space:]]+0+$' /proc/self/status
test -S /run/codex-land-install
test -S /run/codex-land-queue/submit.sock
for tool in land-install land-deploy land-queue; do command -v "$tool" >/dev/null; done
"""
        script += (
            "test -r /etc/codex-github/hosts.yml"
            if plan.git == "developer"
            else "test ! -e /etc/codex-github"
        )
        cwd = plan.route["directory"]
        result = call(
            "command/exec",
            command=[
                "/usr/bin/bash",
                "-ec",
                script,
                "check",
                str(uid),
                str(Path.home()),
            ],
            cwd=cwd,
            sandboxPolicy={"type": "dangerFullAccess"},
            timeoutMs=15000,
        )
        need(result["exitCode"] == 0, "Worker isolation check failed.")
        if plan.workers:
            thread = call(
                "thread/start",
                ephemeral=True,
                cwd=cwd,
                approvalPolicy="never",
                sandbox="read-only",
                config={"web_search": "disabled"},
            )["thread"]["id"]
            try:
                # Depot starts subscribed tools lazily. Wake only the known read-only checks.
                for w in plan.workers:
                    health_method = {
                        "lsp": "health_snapshot",
                        "jira_at_home": "system.health",
                        "papercuts": "system.health",
                        "vauban": "system.health",
                    }.get(w)
                    if health_method:
                        result = call(
                            "mcpServer/tool/call",
                            threadId=thread,
                            server="depot",
                            tool=f"{w}.{health_method}",
                            arguments={"render": "json"},
                        )
                        need(not result.get("isError"), "Worker health check failed.")
                health = call(
                    "mcpServer/tool/call",
                    threadId=thread,
                    server="depot",
                    tool="depot.health",
                    arguments={"render": "json"},
                )
                workers = health["structuredContent"]["backends"]
                need(
                    {item["name"] for item in workers} == set(plan.workers)
                    and all(w["state"] in {"ready", "dormant"} for w in workers),
                    "Depot worker not ready.",
                )
            finally:
                call("thread/unsubscribe", threadId=thread)
    return b""


def withdraw(plan: Plan) -> bytes:
    """Only the operator's unpublished, freshly allocated projection may be removed."""
    unused_grants = GRANTS / plan.identity
    if unused_grants.is_dir():
        shutil.rmtree(unused_grants)
    return b""


def grant_check(plan: Plan) -> bytes:
    current = (GRANTS / plan.identity / "current").resolve(strict=True)
    kinds = {
        item["kind"]
        for item in json.loads((current / "enrollment.json").read_bytes())[
            "credentials"
        ]
    }
    need(kinds == set(plan.providers.split(",")), "Check provider logins.")
    need(
        {entry.name for entry in (current / "depot").iterdir()} == set(plan.workers),
        "Check worker selection.",
    )
    return b""


def unused(paths: list[Path]) -> None:
    for path in paths:
        need(not os.path.lexists(path), "Target already exists.")


def preflight(site: Site, plan: Plan) -> bytes:
    """Desktop-only checks precede allocation. No deployment may change this selector."""
    unused(
        [
            plan.view(site),
            site.config / "access" / (plan.identity + ".json"),
            GRANTS / plan.identity,
        ]
    )
    plan.append_choices((site.config / "settings/lands.toml").read_bytes())
    for worker in plan.workers:
        need(
            (site.config / "access/depot" / worker / "manifest.json").is_file(),
            "Missing Depot snapshot.",
        )
    if plan.git == "developer":
        need(
            (site.home / ".config/gh/lands/enrolled/hosts.yml").is_file()
            and run("gh", "api", "user", "--jq", ".login", timeout=25).decode().strip()
            == site.github,
            "Check the GitHub login.",
        )
    need(
        (site.home / ".config/rustic/lands.glob").is_file(),
        "Missing backup exclusions.",
    )
    import importlib.util

    sys.path.append(str(BASE / "lib"))
    need(
        importlib.util.find_spec("websockets.sync.client"),
        "Missing controller transport.",
    )
    return site.roster.read_bytes()


def account(plan: Plan) -> pwd.struct_passwd:
    run(
        "useradd",
        "--system",
        "--user-group",
        "--no-create-home",
        "--home-dir",
        plan.home,
        "--shell",
        "/usr/bin/nologin",
        "--password",
        "!",
        plan.user,
    )
    actor = pwd.getpwnam(plan.user)
    need(
        0 < actor.pw_uid < 1000
        and 0 < actor.pw_gid < 1000
        and grp.getgrgid(actor.pw_gid).gr_name == plan.user
        and actor.pw_dir == str(plan.home)
        and os.getgrouplist(plan.user, actor.pw_gid) == [actor.pw_gid],
        "Unexpected account allocation.",
    )
    return actor


def allocate(path: Path, actor: pwd.struct_passwd) -> None:
    path.mkdir(mode=0o700)
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        need(
            os.fstat(fd).st_uid == 0 and not os.listdir(fd),
            "Unexpected directory owner.",
        )
        os.fchown(fd, actor.pw_uid, actor.pw_gid)
    finally:
        os.close(fd)


def start_units(site: Site, plan: Plan, files: dict[str, str], undo: ExitStack) -> None:
    view = plan.view(site)
    acting(site.operator, lambda: run("mkdir", "-m", "000", view))
    undo.callback(acting, site.operator, lambda: run("rmdir", view))
    plan.backup.mkdir(0)
    undo.callback(plan.backup.rmdir)
    undo.callback(system, "daemon-reload")
    for name, text in files.items():
        stage(undo, UNITS / name, text.encode())
    system("daemon-reload")
    starts = [k for k in files if k.endswith((".socket", ".mount"))]
    undo.callback(system, "disable", "--now", *starts)
    system("enable", "--now", *starts)
    op = pwd.getpwnam(site.operator)
    for source, target, mode in [
        (plan.home / "programming", view, "rw"),
        (plan.home, plan.backup, "ro"),
    ]:
        info = target.stat()
        opts = (
            run("findmnt", "-nro", "VFS-OPTIONS", "--mountpoint", target)
            .decode()
            .strip()
            .split(",")
        )
        need(
            target.samefile(source)
            and (info.st_uid, info.st_gid) == (op.pw_uid, op.pw_gid)
            and {mode, "nosuid", "nodev", "noexec", "nosymfollow"} <= set(opts),
            "Check the desktop mount.",
        )


def lock(path: Path) -> int:
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    need(stat.S_ISREG(os.fstat(fd).st_mode), "Unexpected lock.")
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    return fd


def install(site: Site, plan: Plan, undo: ExitStack) -> None:
    # Immutable names plus a single commit point. No cleanup ever deletes a home:
    # if a host operation fails after allocation retain the locked UID for recovery.
    part = "desktop setup"
    reserved = False
    try:
        current = CHANNEL / "switch/current"
        need(
            os.readlink(current) == "../" + plan.release,
            "Release changed. Reopen Codex.",
        )
        manifest = acting(
            site.operator, lambda: (current / "distribution").read_bytes()
        )
        revision = int(
            dict(line.split("=", 1) for line in manifest.decode().splitlines())[
                "tui_revision"
            ]
        )
        part = "installation targets"
        need(
            os.path.ismount("/data")
            and Path("/data").stat().st_dev != Path("/").stat().st_dev,
            "Scratch disk is not mounted.",
        )
        need(
            not Path(site.offline).exists(),
            "Lands are offline.",
        )
        need(
            plan.user not in {a.pw_name for a in pwd.getpwall()}
            and plan.user not in {a.gr_name for a in grp.getgrall()},
            "Land account exists.",
        )
        policy = POLICY / "policy.json"
        scope = POLICY / (plan.user + ".json")
        before = policy.read_bytes()
        grants = json.loads(before)
        need(plan.identity not in grants["installations"], "Installation ID in use.")
        grants["installations"][plan.identity] = plan.scope
        reservation = STATE / plan.identity
        unused(
            [
                plan.home,
                plan.data,
                plan.backup,
                scope,
                reservation,
                SOCKETS / f"gate-{plan.identity}.sock",
                SOCKETS / f"install-{plan.identity}.sock",
                Path("/run/land-queue") / plan.user,
            ]
        )
        for unit in units(site, plan, 1, 1):
            unused([UNITS / unit, UNITS / (unit + ".d")])
        firewall_path = Path(site.firewall)
        old_guard = firewall_path.read_bytes()
        guard(old_guard, 0)
        part = "desktop checks and sign-in"
        roster = acting(site.operator, lambda: preflight(site, plan))
        updated = plan.roster_after(roster)
        configure(plan)
        backup = site.home / ".config/rustic" / site.rustic
        old_backup = acting(site.operator, backup.read_bytes)
        new_backup = snapshots(site, plan, old_backup)
        part = "account allocation"
        reservation.mkdir()
        actor = account(plan)
        reserved = True
        uid = actor.pw_uid
        part = "private service protection"
        # The firewall must be active before anything runs under this UID.
        firewall = guard(old_guard, uid)
        run("nft", "-c", "-f", "-", data=firewall)
        undo.callback(run, "nft", "-f", firewall_path)
        stage(undo, firewall_path, firewall, before=old_guard)
        run("nft", "-f", firewall_path)
        part = "home and scratch"
        allocate(plan.home, actor)
        allocate(plan.data, actor)
        acting(plan.user, lambda: seed(site, plan))
        public = None
        if plan.git == "developer":
            part = "Git signing"
            public = acting(plan.user, lambda: signing(site, plan))
        part = "access records"
        stage(undo, scope, encoded(plan.scope))
        stage(undo, QUEUE / str(uid), b"")
        choices = site.config / "settings"
        locked = os.open(choices, os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fcntl.flock(locked, fcntl.LOCK_EX | fcntl.LOCK_NB)
            path = choices / "lands.toml"
            previous = acting(site.operator, path.read_bytes)
            stage(
                undo,
                site.config / "access" / (plan.identity + ".json"),
                plan.access,
                owner=site.operator,
                mode=0o600,
            )
            stage(
                undo,
                path,
                plan.append_choices(previous),
                before=previous,
                owner=site.operator,
                mode=0o600,
            )
        finally:
            os.close(locked)
        undo.callback(acting, site.operator, lambda: withdraw(plan))
        stage(undo, policy, encoded(grants), before=before)
        part = "provider and Depot grants"
        for _ in range(2):
            # A timer may already be publishing the previous policy.
            system("start", "codex-land-grants.service")
            if (GRANTS / plan.identity / "current").is_dir():
                break
        acting(site.operator, lambda: grant_check(plan))
        part = "services and mounts"
        start_units(site, plan, units(site, plan, uid, actor.pw_gid), undo)
        part = "worker health"
        acting(site.operator, lambda: probe(plan, uid, revision))
        part = "backup profile"
        stage(
            undo,
            backup,
            new_backup,
            before=old_backup,
            owner=site.operator,
            mode=stat.S_IMODE(backup.stat().st_mode),
        )
        if public:
            part = "GitHub signing key"
            enroll(site, public, undo)
        part = "desktop publication"
        need(os.readlink(current) == "../" + plan.release, "Release changed.")
        acting(site.operator, lambda: replace(site.roster, roster, updated, 0o600))
        undo.pop_all()
    except Exception as error:
        reason = (
            str(error)
            if isinstance(error, Refused) and str(error) != "Account operation failed."
            else f"Check {part}."
        )
        if reserved:
            reason += f" {plan.user} retained for operator recovery."
        raise Refused(reason) from error


def main(argv: list[str]) -> None:
    os.environ.clear()
    os.environ.update(PATH="/usr/bin", LANG="C.UTF-8", HOME="/root")
    os.chdir("/")
    os.umask(0o077)
    need(
        os.geteuid() == 0 and len(argv) == 9 and argv[0] == "create",
        "Expected approved installation.",
    )
    for path in (SOURCE, SITE, *SOURCE.parents):
        info = path.lstat()
        need(info.st_uid == 0 and not (info.st_mode & 0o022), "Untrusted installer.")
    plan = Plan(*argv[1:])
    need(
        sha(SOURCE.read_bytes() + SITE.read_bytes()) == plan.factory,
        "Installer changed.",
    )
    site = Site(**json.loads(SITE.read_bytes()))
    STATE.mkdir(0o700, exist_ok=True)
    with (
        os.fdopen(lock(site.home / ".local/state/land-deploy/lock"), "rb"),
        ExitStack() as undo,
    ):
        install(site, plan, undo)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Refused as exc:
        print("Stopped:", exc)
        sys.exit(1)
    except (OSError, ValueError, subprocess.SubprocessError, TypeError, KeyError):
        print("Stopped: Check installer state before retrying.")
        sys.exit(1)
