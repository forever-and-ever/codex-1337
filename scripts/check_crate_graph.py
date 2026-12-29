#!/usr/bin/env python3
"""Check production dependency paths and build/test feature parity without compiling."""

import sys
from collections import deque
from collections.abc import Iterator

from check_feature_parity import Unit, check_feature_parity, unit_graph

# Wire types must not require persistence, credentials or an execution backend.
BACKEND = {
    "codex-app-server-transport",
    "codex-core",
    "codex-rollout",
    "codex-state",
    "codex-secrets",
    "codex-login",
    "codex-exec-server",
    "codex-config",
    "libsqlite3-sys",
    "keyring",
    "age",
    "gix",
    "v8",
}

# Keep the command, server and terminal parallel. Only the Code Mode host embeds V8.
BOUNDARIES = {
    "codex-cli": {"v8"},
    "codex-code-mode-host": {"codex-app-server-protocol", "codex-core", "codex-tui"},
    "codex-exec": {"codex-tui"},
    "codex-app-server": {"codex-tui", "codex-exec"},
    "codex-tui": {"codex-app-server", "codex-exec", "codex-core"},
    "codex-app-server-client": {"codex-app-server", "codex-exec"},
    "codex-app-server-daemon": {"codex-core"},
    "codex-app-server-transport": {"codex-core"},
    "codex-protocol": BACKEND,
    "codex-app-server-protocol": BACKEND,
    "codex-app-server-remote-client": BACKEND,
    "codex-utils-plugins": {"codex-exec-server-protocol", "codex-protocol"},
    "codex-config": {"codex-git-utils", "gix", "codex-state", "codex-login"},
}


# Direct access to a second client can bypass the request constructor. Review
# additions in the worker's actual build, not every user's dev-dependencies.
CLIENTS = {
    "reqwest": {"codex-http-client", "codex-code-mode", "codex-otel"},
    "tokio_tungstenite": {
        "codex-api",
        "codex-app-server-daemon",
        "codex-app-server-remote-client",
        "codex-app-server-transport",
        "codex-exec-server",
        "codex-websocket-client",
    },
    "tungstenite": {"codex-api"},
    "hyper": {"codex-exec-server"},
    "hyper_util": {"codex-core", "codex-exec-server"},
    "tonic": {
        "codex-code-mode",
        "codex-code-mode-protocol",
        "codex-config",
        "codex-core",
        "codex-workload-identity",
    },
    "ureq": set(),
    "isahc": set(),
    "surf": set(),
    "awc": set(),
    "async_tungstenite": set(),
    "curl": set(),
}


def worker_clients(units: list[Unit], names: list[str]) -> Iterator[str]:
    pending = [
        i
        for i, unit in enumerate(units)
        if unit["target"]["name"] == "codex-land-server"
    ]
    if not pending:
        yield "missing controlled worker"
    seen: set[int] = set()
    while pending:
        i = pending.pop()
        if i in seen:
            continue
        seen.add(i)
        unit = units[i]
        if unit["platform"] is None:
            continue
        for dep in unit["dependencies"]:
            j = dep["index"]
            pending.append(j)
            if not unit["pkg_id"].startswith("path+file:"):
                continue
            # Cargo target names survive aliases and git source substitutions.
            target = units[j]["target"]["name"]
            if target in CLIENTS and names[i] not in CLIENTS[target]:
                yield f"unreviewed worker transport: {names[i]} -> {target}"


def package_name(package_id: str) -> str:
    # Cargo omits the name in path IDs when it matches the directory name.
    source, _, spec = package_id.rpartition("#")
    return spec.split("@", 1)[0] if "@" in spec else source.rsplit("/", 1)[-1]


def violations(units: list[Unit]) -> Iterator[str]:
    # Traverse unit indices, not a union of package names. Features, build
    # scripts and host/target variants can have different outgoing edges.
    names = [package_name(unit["pkg_id"]) for unit in units]
    yield from worker_clients(units, names)
    for root, forbidden in BOUNDARIES.items():
        queue: deque[tuple[int, tuple[str, ...]]] = deque(
            (i, (root,)) for i, name in enumerate(names) if name == root
        )
        if not queue:
            yield f"missing protected package: {root}"
        seen: set[int] = set()
        while queue:
            i, path = queue.popleft()
            if i in seen:
                continue
            seen.add(i)
            if names[i] in forbidden:
                yield "forbidden dependency: " + " -> ".join(path)
                break
            # Only the existing client facade may carry core into the TUI.
            # Its own boundary still excludes the server implementation.
            if root == "codex-tui" and names[i] == "codex-app-server-client":
                continue
            for dep in units[i]["dependencies"]:
                j = dep["index"]
                queue.append((j, path if names[i] == names[j] else (*path, names[j])))


def check_crate_graph() -> int:
    normal = unit_graph("build")
    errors = sorted(violations(normal))
    if errors:
        print(*errors, sep="\n", file=sys.stderr)
        return 1
    return check_feature_parity(normal)


if __name__ == "__main__":
    sys.exit(check_crate_graph())
