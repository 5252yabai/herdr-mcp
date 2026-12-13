import argparse
import json
import os
import secrets
import shutil
import subprocess
import threading
from uuid import UUID

import uvicorn

from mac import directory, install
from server import deliver_once, mcp_server, offload


def create_queue_app(*, machine, token, threads, receipts):
    for thread in threads.values():
        if str(UUID(thread)) != thread:
            raise ValueError("Use a canonical Codex thread UUID")
    server = mcp_server(machine, token)
    lock = threading.Lock()

    @server.tool()
    def codex_threads() -> dict[str, object]:
        """List locally registered Codex conversation aliases. A conversation may be offline."""
        return {"threads": sorted(threads)}

    @server.tool()
    @offload
    def codex_queue(agent: str, message: str, request_id: str) -> dict[str, object]:
        """Queue an explicitly requested follow-up for one alias. Queued does not mean processed. Reuse request_id for retries."""
        if agent not in threads:
            raise ValueError("Unknown conversation")
        thread = threads[agent]

        def prepare():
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

        return deliver_once(thread, message, request_id, receipts, lock, prepare)

    return server.streamable_http_app()


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["install", "serve", "url"])
    args = parser.parse_args()
    settings = directory / "local-threads.json"
    if not settings.is_file():
        raise SystemExit(f"Register conversation aliases in {settings} first")
    key = directory / "local-queue.secret"
    if args.action == "install":
        subprocess.run(
            ["codex", "queue", "--help"],
            check=True,
            timeout=10,
            stdout=subprocess.DEVNULL,
        )
    if args.action == "install" and not key.exists():
        with key.open("x") as file:
            file.write(secrets.token_urlsafe(32))
    token = key.read_text().strip()
    app = create_queue_app(
        machine="local-codex",
        token=token,
        threads=json.loads(settings.read_text()),
        receipts=directory / "local-queue.sqlite",
    )
    if args.action == "install":
        install(__file__, "local.herdr-mcp.codex-queue", "codex")
    elif args.action == "url":
        print(f"http://127.0.0.1:8041/{token}/mcp")
    else:
        uvicorn.run(
            app, host="127.0.0.1", port=8041, access_log=False, proxy_headers=False
        )


if __name__ == "__main__":
    main()
