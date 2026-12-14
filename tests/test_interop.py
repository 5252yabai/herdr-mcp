import asyncio
import json
import os
import secrets
import select
import subprocess
from pathlib import Path

import httpx
import pytest
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

BIN = Path(
    os.environ.get(
        "HERDR_TEST_BIN", Path(__file__).resolve().parents[1] / "target/debug/herdr-mcp"
    )
)


@pytest.mark.parametrize("prefix", ["", "lab_"])
def test_python_client_negotiates_and_calls_rust_tools(tmp_path, prefix):
    key = secrets.token_urlsafe(32)
    (tmp_path / "secret").write_text(key)
    (tmp_path / "config.json").write_text(
        json.dumps(
            {"machine": "작업실", "tool_prefix": prefix.rstrip("_"), "agents": {}}
        )
    )

    async def check(port):
        url = f"http://127.0.0.1:{port}/{key}/mcp"
        async with (
            httpx.AsyncClient(trust_env=False) as http,
            streamable_http_client(url, http_client=http) as (reader, writer, _),
            ClientSession(reader, writer) as client,
        ):
            assert (await client.initialize()).serverInfo.name == "작업실"
            assert {t.name for t in (await client.list_tools()).tools} == {
                prefix + "overview",
                prefix + "read",
                prefix + "status",
            }
            status = await client.call_tool(prefix + "status")
            assert status.structuredContent == {"machine": "작업실", "agents": {}}
            assert (
                await client.call_tool(prefix + "read", {"agent": "unknown"})
            ).isError

    with subprocess.Popen(
        [BIN, "--config-dir", tmp_path, "serve", "--port", "0"],
        stdout=subprocess.PIPE,
        text=True,
    ) as proc:
        try:
            assert select.select([proc.stdout], [], [], 10)[0]
            asyncio.run(check(int(proc.stdout.readline())))
        finally:
            proc.terminate()
            proc.wait(timeout=5)
