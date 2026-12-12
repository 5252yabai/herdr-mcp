import asyncio
import json
import secrets
import subprocess
import time
from contextlib import asynccontextmanager

import httpx
import pytest
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

from voice import create_app


@pytest.fixture
def config():
    return {"machine": "home", "token": secrets.token_urlsafe(32), "agents": {}}


@asynccontextmanager
async def connect(config):
    app = create_app(**config)
    async with (
        app.router.lifespan_context(app),
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app)) as http,
        streamable_http_client(
            f"http://127.0.0.1:8040/{config['token']}/mcp", http_client=http
        ) as (reader, writer, _),
        ClientSession(reader, writer) as client,
    ):
        await client.initialize()
        yield client


@pytest.mark.parametrize("machine", ["home", "work"])
def test_each_mac_offers_its_own_status_without_exposing_other_sessions(
    config, machine
):
    async def check():
        async with connect(dict(config, machine=machine)) as client:
            result = await client.call_tool(machine + "_status")
            assert result.structuredContent == {"machine": machine, "agents": {}}

    asyncio.run(check())


def test_only_the_configured_proxy_and_private_url_reach_mcp(config):
    async def check():
        app = create_app(**config, public_host="home.example.org")
        async with (
            app.router.lifespan_context(app),
            httpx.AsyncClient(transport=httpx.ASGITransport(app=app)) as http,
        ):

            async def probe(host, token):
                return await http.post(
                    f"https://{host}/{token}/mcp",
                    headers={"Accept": "application/json, text/event-stream"},
                    json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                )

            assert (await probe("home.example.org", "wrong")).status_code == 404
            assert (await probe("evil.example.org", config["token"])).status_code >= 400
            assert (await probe("home.example.org", config["token"])).status_code == 200

    asyncio.run(check())


@pytest.mark.parametrize("token", ["", "changeme", "{anything:path}"])
def test_reject_unsafe_connector_secrets(config, token):
    with pytest.raises(ValueError):
        create_app(**dict(config, token=token))


@pytest.fixture
def isolated(config, tmp_path):
    name = "voice-" + secrets.token_hex(6)
    command = ["herdr", "--session", name]

    def run(*args):
        return subprocess.check_output(
            [*command, *args], text=True, stderr=subprocess.DEVNULL
        )

    program = tmp_path / "codex"
    subprocess.run(
        ["cc", "-x", "c", "-", "-o", program],
        check=True,
        text=True,
        input=r"""
#include <stdio.h>
int main(void) {
    char line[4096];
    int count=0;
    setbuf(stdout, NULL); puts("agent online");
    while (fgets(line,sizeof line,stdin)) printf("reply %d: %s",++count,line);
}
""",
    )
    process = subprocess.Popen([*command, "server"], stderr=subprocess.DEVNULL)
    try:
        for _ in range(60):
            try:
                run("agent", "list")
                break
            except subprocess.CalledProcessError:
                time.sleep(0.05)

        def start(alias, executable):
            return json.loads(
                run("agent", "start", alias, "--no-focus", "--", executable)
            )["result"]["agent"]

        agent = start("safe", program)
        run(
            "pane",
            "report-agent",
            agent["pane_id"],
            "--source",
            "fixture",
            "--agent",
            "codex",
            "--state",
            "idle",
        )
        start("hidden", "/bin/zsh")
        config.update(session=name, agents={"wiki": agent["terminal_id"]})
        for _ in range(40):
            if "agent online" in run("agent", "read", "safe", "--source", "visible"):
                break
            time.sleep(0.025)
        yield config
    finally:
        subprocess.run(["herdr", "session", "stop", name], check=True)
        process.wait(timeout=5)
        subprocess.run(["herdr", "session", "delete", name], check=True)


def test_status_shows_only_permitted_aliases_and_no_working_directories(isolated):
    async def check():
        async with connect(isolated) as client:
            result = await client.call_tool("home_status")
            assert result.structuredContent == {
                "machine": "home",
                "agents": {"wiki": "idle"},
            }

    asyncio.run(check())


def test_read_visible_reply_and_reject_unlisted_session(isolated):
    async def check():
        async with connect(isolated) as client:
            denied = await client.call_tool("home_read", {"agent": "hidden"})
            assert denied.isError
            result = await client.call_tool("home_read", {"agent": "wiki"})
            assert result.structuredContent == {
                "agent": "wiki",
                "screen": "agent online",
            }

    asyncio.run(check())


def test_a_shell_cannot_be_read_even_if_its_terminal_is_configured(isolated):
    command = ["herdr", "--session", isolated["session"]]
    hidden = json.loads(subprocess.check_output(command + ["agent", "get", "hidden"]))[
        "result"
    ]["agent"]
    isolated["agents"]["wiki"] = hidden["terminal_id"]

    async def check():
        async with connect(isolated) as client:
            assert (await client.call_tool("home_read", {"agent": "wiki"})).isError

    asyncio.run(check())
