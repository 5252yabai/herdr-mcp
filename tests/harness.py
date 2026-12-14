import json
import os
import select
import subprocess
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

import httpx

BIN = Path(
    os.environ.get(
        "HERDR_TEST_BIN", Path(__file__).resolve().parents[1] / "target/debug/herdr-mcp"
    )
)


def run(path, *args):
    return subprocess.check_output(
        [BIN, "--config-dir", path, *args], text=True
    ).strip()


class LocalTransport(httpx.AsyncHTTPTransport):
    def __init__(self, port):
        super().__init__(trust_env=False)
        self.port = port

    async def handle_async_request(self, request):
        original = request.url
        request.url = original.copy_with(
            scheme="http", host="127.0.0.1", port=self.port
        )
        try:
            return await super().handle_async_request(request)
        finally:
            request.url = original


@contextmanager
def server(config, path=None, remote=None):
    with TemporaryDirectory() as tmp:
        config = config.copy()
        receipts = config.pop("receipts", None)
        path = path or (receipts.parent if receipts else Path(tmp))
        token = config.pop("token", None)
        args = [BIN, "--config-dir", path]
        if "threads" in config:
            args.append("queue")
            (path / "local-threads.json").write_text(json.dumps(config["threads"]))
            (path / "local-queue.secret").write_text(token)
        else:
            (path / "config.json").write_text(json.dumps(config))
            if remote:
                args.append("remote")
                (path / "remote.json").write_text(json.dumps(remote))
            else:
                (path / "secret").write_text(token)
        with subprocess.Popen(
            [*args, "serve", "--port", "0"], stdout=subprocess.PIPE, text=True
        ) as proc:
            try:
                if not select.select([proc.stdout], [], [], 10)[0]:
                    raise TimeoutError("MCP server did not report its port")
                line = proc.stdout.readline()
                if not line:
                    if proc.wait(timeout=3) != 1:
                        raise RuntimeError(f"unexpected server exit {proc.returncode}")
                    raise ValueError("configuration rejected")
                yield LocalTransport(int(line.strip()))
            finally:
                proc.terminate()
                proc.wait(timeout=5)
