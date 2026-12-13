import json
import shutil
import subprocess
from pathlib import Path
from uuid import UUID


def conversation(info):
    kind = info.get("agent")
    session = info.get("agent_session")
    if (
        not isinstance(session, dict)
        or session.get("kind") != "id"
        or session.get("source") != f"herdr:{kind}"
        or session.get("agent") != kind
    ):
        return None
    return thread_id(session.get("value"))


def thread_id(value):
    if not isinstance(value, str):
        return None
    try:
        return value if str(UUID(value)) == value else None
    except ValueError:
        return None


def prepare_queue(thread, message):
    executable = shutil.which("codex")
    if not executable:
        raise RuntimeError("Codex is unavailable")

    def submit():
        subprocess.run(
            [executable, "queue", "--thread", thread, "--message", message],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=True,
            timeout=10,
        )
        return "queued"

    return submit


def foreground_agent(process, kind):
    group = process.get("foreground_process_group_id")
    children = process["foreground_processes"]
    candidates = [p for p in children if p["name"] in (kind, kind + ".exe")]
    if len(candidates) != 1:
        raise ValueError("Expected one agent process")
    agent = candidates[0]
    if agent["pid"] != group and not any(
        p["pid"] == group
        and (
            (p["name"] == "volta-shim" and p.get("argv0") == kind)
            or (
                p["name"] == "node"
                and len(p.get("argv") or []) >= 2
                and Path(p["argv"][1]).stem == kind
            )
        )
        for p in children
    ):
        raise ValueError("Agent is not in the foreground")
    if any(p["pid"] != group and p != agent and p["name"] != "node" for p in children):
        raise ValueError("Ambiguous foreground processes")
    return agent


def verified_claude(process, thread):
    agent = foreground_agent(process, "claude")
    file = Path.home() / ".claude" / "sessions" / f"{int(agent['pid'])}.json"
    try:
        session = json.loads(file.read_text())
    except (OSError, ValueError):
        raise ValueError("No live Claude session") from None
    if session.get("pid") != agent["pid"] or session.get("sessionId") != thread:
        raise ValueError("Claude session changed")
    return agent
