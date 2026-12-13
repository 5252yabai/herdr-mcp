import shutil
import subprocess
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
    value = session.get("value")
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
