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


@pytest.fixture
def writable(isolated, tmp_path):
    return dict(isolated, writable=["wiki"], receipts=tmp_path / "requests.sqlite")


def test_send_and_read_the_response_from_the_designated_agent(writable):
    async def check():
        async with connect(writable) as client:
            result = await client.call_tool(
                "home_send",
                {
                    "agent": "wiki",
                    "message": "진행 상황 알려줘",
                    "request_id": "trip-1",
                },
            )
            assert result.structuredContent == {
                "receipt": "trip-1",
                "delivery": "submitted",
            }
            for _ in range(25):
                screen = (
                    await client.call_tool("home_read", {"agent": "wiki"})
                ).structuredContent["screen"]
                if "reply 1: 진행 상황 알려줘" in screen:
                    return
                await asyncio.sleep(0.05)
            pytest.fail("No reply from agent")

    asyncio.run(check())


def test_no_input_when_agent_is_read_only_or_waiting_for_approval(writable):
    async def check():
        async with connect(writable) as client:
            response = await client.call_tool(
                "home_send", {"agent": "wiki", "message": "yes", "request_id": "drive"}
            )
            assert response.isError
            assert (
                "yes"
                not in (
                    await client.call_tool("home_read", {"agent": "wiki"})
                ).structuredContent["screen"]
            )

    writable["writable"] = ["other"]
    asyncio.run(check())
    writable["writable"] = ["wiki"]
    cmd = ["herdr", "--session", writable["session"]]
    pane = json.loads(subprocess.check_output(cmd + ["agent", "get", "safe"]))[
        "result"
    ]["agent"]["pane_id"]
    subprocess.run(
        cmd
        + [
            "pane",
            "report-agent",
            pane,
            "--source",
            "fixture",
            "--agent",
            "codex",
            "--state",
            "blocked",
        ],
        check=True,
    )
    asyncio.run(check())


def test_only_one_plain_message_can_be_submitted(writable):
    async def check():
        async with connect(writable) as client:
            for message in [
                "  ",
                "yes\nnext",
                " /exit",
                "!command",
                "\x1b[A",
                "-h",
                "a" * 1001,
            ]:
                result = await client.call_tool(
                    "home_send",
                    {"agent": "wiki", "message": message, "request_id": "one"},
                )
                assert result.isError, message

    asyncio.run(check())


def test_retries_after_restart_never_submit_a_second_message(writable):
    async def check():
        task = {"agent": "wiki", "message": "check", "request_id": "run-1"}
        async with connect(writable) as client:
            assert not (await client.call_tool("home_send", task)).isError
        async with connect(writable) as client:
            for rid in ["run-1", "run-2"]:
                reply = await client.call_tool("home_send", dict(task, request_id=rid))
                assert reply.structuredContent == {
                    "receipt": "run-1",
                    "delivery": "submitted",
                }
            assert (
                await client.call_tool("home_send", dict(task, message="other"))
            ).isError
            screen = (
                await client.call_tool("home_read", {"agent": "wiki"})
            ).structuredContent["screen"]
            assert "reply 2:" not in screen

    asyncio.run(check())


def test_concurrent_retries_return_one_receipt(writable):
    async def deliver(client, i):
        result = await client.call_tool(
            "home_send",
            {"agent": "wiki", "message": "동시 요청", "request_id": f"id-{i}"},
        )
        return result.structuredContent["receipt"]

    async def check():
        async with connect(writable) as client:
            ids = await asyncio.gather(*(deliver(client, i) for i in range(3)))
            assert len(set(ids)) == 1
            conflict = await client.call_tool(
                "home_send",
                {"agent": "wiki", "message": "다른 작업", "request_id": "id-1"},
            )
            assert conflict.isError

    asyncio.run(check())
