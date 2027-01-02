"""Exercise real saved-account loading and grant replacement, without a network."""

import argparse
import base64
import datetime as dt
import hashlib
import io
import json
import os
import subprocess
import tempfile
import time
from contextlib import redirect_stdout
from pathlib import Path

from migrate_instructions import preview


def chat(user: str, revision: int) -> dict[str, object]:
    workspace = "workspace"
    claims = {
        "exp": int(time.time()) + 86400,
        "jti": revision,
        "https://api.openai.com/auth": {
            "chatgpt_user_id": user,
            "chatgpt_account_id": workspace,
            "chatgpt_plan_type": "plus",
        },
    }
    payload = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    return {
        "auth_mode": "chatgpt",
        "last_refresh": dt.datetime.now(dt.UTC).isoformat(),
        "tokens": {
            "access_token": f"e30.{payload}.access",
            "id_token": f"e30.{payload}.private",
            "refresh_token": "private",
            "account_id": workspace,
        },
    }


def trial(binary: Path, root: Path) -> None:
    home = root / "login"
    subscriptions = home / "anthropic/accounts"
    subscriptions.mkdir(parents=True)
    identity = hashlib.sha256(b"person").hexdigest()
    account = subscriptions / f"{identity}.json"
    account.write_text(
        json.dumps(
            {
                "info": {"identity": {"account_uuid": "person"}},
                "grant": {
                    "access_token": "claude-fixture",
                    "refresh_token": "private",
                    "expires_at": int(time.time()) + 86400,
                },
            }
        )
    )
    router = home / "key"
    router.write_text("sk-or-fixture")
    router.chmod(0o600)
    general = "a" * 24
    limited = "b" * 24
    config = root / "policy"
    runtime = root / "runtime"
    runtime.mkdir(0o700)
    scopes = {
        general: {"chatgpt": True, "claude": True, "openrouter": True},
        limited: {"chatgpt": True, "claude": False, "openrouter": True},
        "host": {"chatgpt": False, "claude": False, "openrouter": True},
    }
    ceilings = root / ".config/codex-lands/access"
    choices = root / ".config/codex-lands/settings"
    library = ceilings / "depot/notes"
    for folder in (ceilings, choices, library):
        folder.mkdir(parents=True)
    skill = ceilings / "skills/cad"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text("Curve")
    (skill / "scripts").mkdir()
    (skill / "scripts/run").write_text("true")
    (skill / "scripts/run").chmod(0o700)
    choice = choices / "lands.toml"
    for name in [general, limited]:
        access = {
            "label": name,
            "id": name,
            "tools": "full-access",
            "providers": scopes[name],
            "depot": ["notes"] if name == general else [],
        }
        (ceilings / f"{name}.json").write_text(json.dumps(access))
        with choice.open("a") as out:
            out.write(f"""
[{name}]
id = "{name}"
tools = "full-access"
providers = {{ chatgpt = true, claude = true, openrouter = true }}
depot = ["notes"]
skills = {json.dumps(["cad"] if name == general else [])}
""")
    # Drive the same desktop preview, settings edit and publisher as an upgrade.
    desktop = root / ".codex"
    desktop.mkdir()
    (desktop / "AGENTS.override.md").write_text(
        "## Notes\nShared.\n\nRead $cad.\n\n## Private\nNever distribute."
    )
    (desktop / "model-instructions.md").write_text("Base.")
    roster = []
    for key, user in [(general, "codex"), (limited, "codex-design")]:
        roster.append(
            {
                "id": key,
                "label": key,
                "address": "local",
                "directory": f"/home/{user}/work",
            }
        )
        folder = root / "views" / user / ".codex"
        folder.mkdir(parents=True)
        (folder / "AGENTS.md").write_text(f"## Notes\nOld.\n\n## Private\n{user} only.")
        if key == general:
            (folder / "model-instructions.md").write_text("Previous.")
    (ceilings.parent / "controller.json").write_text(json.dumps(roster))
    output = io.StringIO()
    with redirect_stdout(output):
        plan = preview(root, root / "views", general, "Notes", ["cad", "absent"])
    assert "Never distribute." not in output.getvalue()
    assert "-Old." in output.getvalue() and "+Shared." in output.getvalue()
    assert plan.addition.count('skills = ["cad"]') == 2
    choice.write_text(plan.before + "\n# concurrent edit\n")
    try:
        plan.install(ceilings.parent)
    except ValueError as e:
        assert "Selections changed" in str(e)
    else:
        raise AssertionError("replaced a newer selection")
    assert not (ceilings / "instructions").exists()
    choice.write_text(plan.before)
    plan.install(ceilings.parent)
    (ceilings / "environments/host.md").write_text("Host only.")
    choice.write_text(
        choice.read_text().replace(
            '[__instructions.host]\nskills = ["cad"]',
            "[__instructions.host]\nskills = []",
        )
        + f"""
[__instructions.lands.{limited}]
doctrine = false
[__instructions.operator.instructions]
model-instructions = true
"""
    )
    (library / "catalog.toml").write_text("schema = 1\n")
    (library / "server").write_bytes(b"notes")
    manifest = {"binary_sha256": hashlib.sha256(b"notes").hexdigest()}
    (library / "manifest.json").write_text(json.dumps(manifest))
    (library / "private").write_text("private")
    config.write_text(
        json.dumps(
            {
                "codex_home": str(home),
                "router_key": str(router),
                "installations": scopes,
            }
        )
    )
    unrelated = runtime / general / "generation-unrelated"
    unrelated.mkdir(parents=True)
    before = None
    preferences = home / "preferences"
    preferences.mkdir()
    # One operator selection, two eligible audiences. Losing that login
    # leaves the other available without billing it implicitly.
    (preferences / "chatgpt.choice").write_text(
        hashlib.sha256(b"chatgpt.choice\x00second:workspace").hexdigest()
    )
    for revision in [1, 2]:
        if revision == 2:
            # Neither the name nor the invalid payload of an unselected package
            # should affect even the inode of an unchanged edition.
            ignored = ceilings / "skills/unselected"
            ignored.mkdir()
            (ignored / "SKILL.md").write_text("Never selected")
            (ignored / "link").symlink_to(home / "auth.json")
            scopes["host"]["chatgpt"] = True
            policy = json.loads(config.read_bytes())
            policy["installations"] = scopes
            config.write_text(json.dumps(policy))
        auth = chat("primary", revision)
        if revision == 1:
            auth["wrangler_accounts"] = {"second:workspace": chat("second", revision)}
        else:
            account.unlink()
        original = json.dumps(auth)
        (home / "auth.json").write_text(original)
        result = subprocess.run(
            [binary, config],
            check=True,
            capture_output=True,
            env={
                "HOME": str(root),
                "RUNTIME_DIRECTORY": str(runtime),
                "PATH": "/usr/bin",
            },
        )
        assert result.stdout == b"" and result.stderr == b""
        assert original == (home / "auth.json").read_text()
        assert unrelated.is_dir()
        assert len(list((runtime / general).glob("generation-*"))) == 2
        for name in (*scopes, "operator"):
            edition = runtime / name / "instructions"
            files = [p for p in edition.rglob("*") if p.is_file()]
            assert all(not p.stat().st_mode & 0o222 for p in files)
            assert not (edition / "skills/unselected").exists()
            assert (edition / "skills/cad").exists() == (name in (general, "operator"))
            assert (edition / "model-instructions.md").exists() == (
                name in (general, "operator")
            )
            assert "codex-land-move" in (edition / "manuals/lands.md").read_text()
            assert ("Host only." in (edition / "environment.md").read_text()) == (
                name == "host"
            )
            body = (edition / "AGENTS.md").read_text()
            environment = (edition / "environment.md").read_text()
            assert ("codex only." in environment) == (name == general)
            assert ("codex-design only." in environment) == (name == limited)
            assert "Never distribute." not in body + environment
            assert ("Shared." in body) == (name != limited)
            assert ("$cad" in body) == (name in (general, "operator"))
        for name, scope in scopes.items():
            path = runtime / name / "current"
            worker = path / "depot/notes/server"
            if name == general:
                published = runtime / general / "instructions/skills/cad"
                assert (published / "SKILL.md").read_text() == "Curve"
                assert os.access(published / "scripts/run", os.X_OK)
                if revision == 1:
                    stable = published.stat().st_ino
                else:
                    assert stable == published.stat().st_ino
                assert worker.read_bytes() == b"notes"
                if revision == 1:
                    inode = worker.stat().st_ino
                else:
                    assert worker.stat().st_ino == inode
            else:
                assert not worker.exists()
                assert not (runtime / name / "skills/cad").exists()
            files = [p for p in path.rglob("*") if p.is_file()]
            assert all(
                b"private" not in p.read_bytes() and not p.stat().st_mode & 0o222
                for p in files
            )
            assert (path / "auth.json").exists() == scope["chatgpt"]
            if scope["chatgpt"]:
                document = json.loads((path / "auth.json").read_text())
                assert set(document["wrangler_accounts"]) == {"primary:workspace"}
                if revision == 1:
                    second = json.loads(original)["wrangler_accounts"][
                        "second:workspace"
                    ]
                    assert (
                        document["tokens"]["access_token"]
                        == second["tokens"]["access_token"]
                    )
                else:
                    assert "tokens" not in document
            assert (path / "claude" / account.name).exists() == (
                scope["claude"] and revision == 1
            )
            default = path / "claude/default"
            if scope["claude"] and revision == 1:
                assert default.read_text() == identity
            else:
                assert not default.exists()
            assert not list(path.rglob("*.choice"))
            assert (path / "router").read_text() == "sk-or-fixture"
            grants = json.loads((path / "enrollment.json").read_text())["credentials"]
            for grant in grants:
                if grant["kind"] != "openrouter":
                    assert grant["expires_at"] > time.time()
            assert sorted(g["kind"] for g in grants) == (
                ["chatgpt"] * ((3 - revision) if scope["chatgpt"] else 0)
                + (["claude"] if scope["claude"] and revision == 1 else [])
                + ["openrouter"]
            )
            if name == general:
                changed = {g["sha256"] for g in grants if g["kind"] == "chatgpt"}
                assert before is None or not changed.intersection(before)
                before = changed
    # No remembered provider or worker may survive an explicit withdrawal.
    selected = (
        choice.read_text()
        .replace("chatgpt = true", "chatgpt = false", 1)
        .replace('depot = ["notes"]', "depot = []", 1)
        .replace('skills = ["cad"]', "skills = []")
    )
    choice.write_text(selected)
    env = {"HOME": str(root), "RUNTIME_DIRECTORY": str(runtime)}
    subprocess.run([binary, config], env=env, check=True)
    current = runtime / general / "current"
    assert not (current / "auth.json").exists()
    assert not list((current / "depot").iterdir())
    assert (current / "router").is_file()
    assert not list((runtime / general / "instructions/skills").iterdir())
    assert "$cad" not in (runtime / general / "instructions/AGENTS.md").read_text()
    # A new land has an empty list, not an opt-out. Exclusions take
    # precedence even over a conflicting hand-edited inclusion.
    inherited = selected.replace('skills = []', 'skills = ["cad"]', 1) + f"""
[__skills]
defaults = ["cad"]
[__skills.off]
{general} = ["cad"]
operator = ["cad"]
"""
    choice.write_text(inherited)
    subprocess.run([binary, config], env=env, check=True)
    for name in (*scopes, "operator"):
        edition = runtime / name / "instructions"
        assert (edition / "skills/cad/SKILL.md").is_file() == (name in (limited, "host"))
        assert ("$cad" in (edition / "AGENTS.md").read_text()) == (name == "host")
    choice.write_text(inherited.replace("operator =", "invalid_label ="))
    assert subprocess.run(
        [binary, config], env=env, capture_output=True, check=False
    ).returncode
    assert not (runtime / limited / "instructions").exists()
    assert not (runtime / "host/instructions").exists()
    assert (current / "router").is_file()
    choice.write_text(selected.replace("depot = []", 'depot = [".."]', 1))
    assert subprocess.run(
        [binary, config], env=env, capture_output=True, check=False
    ).returncode
    assert json.loads((current / "enrollment.json").read_text()) == {"credentials": []}
    assert (runtime / limited / "current/auth.json").is_file()
    choice.write_text(selected.replace("skills = []", 'skills = ["../private"]', 1))
    assert subprocess.run(
        [binary, config], env=env, capture_output=True, check=False
    ).returncode
    assert not (runtime / general / "instructions").exists()
    choice.write_text(selected.replace("skills = []", 'skills = ["cad"]', 1))
    (skill / "link").symlink_to(home / "auth.json")
    assert subprocess.run(
        [binary, config], env=env, capture_output=True, check=False
    ).returncode
    assert not (runtime / general / "instructions").exists()
    assert (current / "router").is_file()
    choice.write_text(selected)
    scopes["host"]["claude"] = True
    config.write_text(
        json.dumps(
            {
                "codex_home": str(home),
                "router_key": str(router),
                "installations": scopes,
            }
        )
    )
    assert (
        subprocess.run(
            [binary, config],
            capture_output=True,
            check=False,
            env={"HOME": str(root), "RUNTIME_DIRECTORY": str(runtime)},
        ).returncode
        != 0
    )
    assert (runtime / "host/current/auth.json").exists()
    assert not (runtime / "host/current/claude").exists()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    with tempfile.TemporaryDirectory() as temporary:
        trial(parser.parse_args().binary.resolve(), Path(temporary))
    print(
        "Operator projection: accounts, audiences, rotation, removal and Host refusal passed."
    )
