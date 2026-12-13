import asyncio
import json
import os
import secrets
import shlex
import shutil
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
def test_허용한_세션이_없으면_맥별로_빈_목록을_반환한다(config, machine):
    async def check():
        async with connect(dict(config, machine=machine)) as client:
            assert machine + "_send" not in {
                t.name for t in (await client.list_tools()).tools
            }
            result = await client.call_tool(machine + "_status")
            assert result.structuredContent == {"machine": machine, "agents": {}}

    asyncio.run(check())


def test_허용한_호스트와_올바른_비밀_경로로만_도구를_조회한다(config):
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


@pytest.mark.parametrize("token", ["", "changeme", "a" * 43 + "{anything:path}"])
def test_안전하지_않은_비밀키로는_시작할_수_없다(config, token):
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


def test_상태에는_허용한_별칭과_상태만_표시된다(isolated):
    async def check():
        async with connect(isolated) as client:
            result = await client.call_tool("home_status")
            assert result.structuredContent == {
                "machine": "home",
                "agents": {"wiki": "idle"},
            }

    asyncio.run(check())


def test_허용한_세션의_화면만_읽을_수_있다(isolated):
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


def test_등록한_터미널이라도_셸_화면은_읽을_수_없다(isolated):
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


async def expect_reply(client, machine, reply):
    for _ in range(40):
        result = await client.call_tool(machine + "_read", {"agent": "wiki"})
        if reply in result.structuredContent["screen"].replace("\n", ""):
            return
        await asyncio.sleep(0.05)
    pytest.fail(f"Missing {reply!r} on screen: {result.structuredContent!r}")


@pytest.mark.parametrize("machine", ["home", "work"])
def test_지정한_에이전트에게_메시지를_보내고_답변을_읽는다(writable, machine):
    async def check():
        async with connect(dict(writable, machine=machine)) as client:
            result = await client.call_tool(
                machine + "_send",
                {"agent": "wiki", "message": "안녕", "request_id": "trip-1"},
            )
            assert result.structuredContent == {
                "receipt": "trip-1",
                "delivery": "submitted",
            }
            await expect_reply(client, machine, "reply 1: 안녕")

    asyncio.run(check())


async def expect_next_message_is_second(client):
    result = await client.call_tool(
        "home_send", {"agent": "wiki", "message": "next", "request_id": "next"}
    )
    assert not result.isError
    await expect_reply(client, "home", "reply 2: next")


def test_읽기_전용이거나_승인_대기_중인_에이전트에게는_입력할_수_없다(writable):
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

    writable["agents"]["other"] = "term_absent"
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


def test_빈_입력과_여러_줄_명령문_제어문자_천자_초과_메시지를_거절한다(writable):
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


def test_재시작_후_재시도해도_최초_영수증을_반환하고_한_번만_입력한다(writable):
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
            await expect_next_message_is_second(client)

    asyncio.run(check())


def test_동시에_재시도해도_영수증과_실제_입력은_하나다(writable):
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
            await expect_next_message_is_second(client)

    asyncio.run(check())


def test_전송_도중_연결이_끊기면_첫_응답부터_전달_여부가_불확실하다(
    writable, tmp_path, monkeypatch
):
    cli = tmp_path / "herdr"
    cli.write_text(f"""#!/bin/sh
if [ "$3 $4" = 'pane run' ]; then exit 1; fi
exec {shlex.quote(shutil.which("herdr"))} "$@"
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])

    async def check():
        async with connect(writable) as client:
            for _ in range(2):
                result = await client.call_tool(
                    "home_send",
                    {"agent": "wiki", "message": "test", "request_id": "retry"},
                )
                assert result.structuredContent == {
                    "receipt": "retry",
                    "delivery": "uncertain",
                }

    asyncio.run(check())


def test_전송이_지연되어도_상태를_조회할_수_있다(writable, tmp_path, monkeypatch):
    cli = tmp_path / "herdr"
    marker = tmp_path / "waiting"
    cli.write_text(f"""#!/bin/sh
if [ "$3 $4" = 'pane run' ]; then
    touch {shlex.quote(str(marker))}
    for i in 1 2 3 4 5 6 7 8 9 10; do
        if [ ! -e {shlex.quote(str(marker))} ]; then break; fi
        sleep 0.1
    done
fi
exec {shlex.quote(shutil.which("herdr"))} "$@"
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])

    async def check():
        async with connect(writable) as client:
            pending = asyncio.create_task(
                client.call_tool(
                    "home_send",
                    {"agent": "wiki", "message": "test", "request_id": "delayed"},
                )
            )
            for _ in range(100):
                if marker.exists():
                    break
                await asyncio.sleep(0.02)
            result = await client.call_tool("home_status")
            assert result.structuredContent["machine"] == "home"
            marker.unlink()
            assert not pending.done()
            assert not (await pending).isError

    asyncio.run(check())


def test_같은_문장도_오분이_지나면_새_요청으로_보낼_수_있다(writable, monkeypatch):
    async def check():
        async with connect(writable) as client:

            async def submit(key, now):
                with monkeypatch.context() as clock:
                    clock.setattr(time, "time", lambda: now)
                    result = await client.call_tool(
                        "home_send",
                        {"agent": "wiki", "message": "check", "request_id": key},
                    )
                    return result.structuredContent["receipt"]

            assert await submit("initial", 1000) == "initial"
            assert await submit("before", 1299) == "initial"
            assert await submit("after", 1300) == "after"
            assert await submit("initial", 1601) == "initial"

    asyncio.run(check())


def test_잘못된_요청_번호로는_입력하지_않는다(writable):
    async def check():
        async with connect(writable) as client:
            for invalid in ["", "id/1", "a" * 65]:
                response = await client.call_tool(
                    "home_send",
                    {"agent": "wiki", "message": "test", "request_id": invalid},
                )
                assert response.isError
            valid = "a" * 64
            result = await client.call_tool(
                "home_send", {"agent": "wiki", "message": "test", "request_id": valid}
            )
            assert result.structuredContent["receipt"] == valid
            await expect_reply(client, "home", "reply 1: test")

    asyncio.run(check())


@pytest.fixture
def shared_shell(writable, tmp_path, monkeypatch):
    cli = tmp_path / "herdr"
    process = {
        "shell_pid": 120,
        "foreground_processes": [{"name": "codex", "pid": 456}],
    }
    screen = {"text": "older" + "x" * 1999 + "끝"}
    cli.write_text(f"""#!/bin/sh
case "$3 $4" in
    "pane process-info") echo '{json.dumps({"result": {"process_info": process}})}';;
    "agent read") echo '{json.dumps({"result": {"read": screen}}, ensure_ascii=False)}';;
    *) exec {shlex.quote(shutil.which("herdr"))} "$@";;
esac
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])
    return writable


def test_화면은_마지막_이천_글자까지만_공유한다(shared_shell):
    async def check():
        async with connect(shared_shell) as client:
            result = await client.call_tool("home_read", {"agent": "wiki"})
            assert result.structuredContent["screen"] == "x" * 1999 + "끝"

    asyncio.run(check())


def test_셸에서_실행한_에이전트는_쓰기_허용_목록에_있어도_입력을_받지_않는다(
    shared_shell,
):
    async def check():
        async with connect(shared_shell) as client:
            result = await client.call_tool(
                "home_send",
                {"agent": "wiki", "message": "test", "request_id": "unsafe"},
            )
            assert result.isError

    asyncio.run(check())


def test_상태_자동_검색은_코딩_에이전트의_별칭과_상태만_제공한다(isolated):
    async def check():
        async with connect(dict(isolated, agents={}, discovery="status")) as client:
            result = await client.call_tool("home_status")
            ((alias, state),) = result.structuredContent["agents"].items()
            assert alias.startswith("codex-") and state == "idle"
            assert (await client.call_tool("home_read", {"agent": alias})).isError

    asyncio.run(check())


def test_자동_검색한_화면은_읽어도_명시적으로_등록한_전용_세션만_쓸_수_있다(writable):
    async def check():
        config = dict(
            writable,
            agents={"manual": "term_unavailable"},
            writable=["manual"],
            discovery="read",
        )
        async with connect(config) as client:
            status = await client.call_tool("home_status")
            (alias,) = status.structuredContent["agents"]
            result = await client.call_tool("home_read", {"agent": alias})
            assert result.structuredContent == {
                "agent": alias,
                "screen": "agent online",
            }
            denied = await client.call_tool(
                "home_send", {"agent": alias, "message": "test", "request_id": "denied"}
            )
            assert denied.isError

    asyncio.run(check())


def test_자동_검색은_셸로_돌아간_세션을_에이전트로_잘못_표시하지_않는다(isolated):
    def command(*args):
        return subprocess.check_output(
            ["herdr", "--session", isolated["session"], *args]
        )

    shell = json.loads(command("agent", "get", "hidden"))["result"]["agent"]
    command(
        "pane",
        "report-agent",
        shell["pane_id"],
        "--source",
        "fixture",
        "--agent",
        "codex",
        "--state",
        "idle",
    )

    async def check():
        async with connect(dict(isolated, discovery="read")) as client:
            result = await client.call_tool("home_status")
            assert result.structuredContent["agents"] == {"wiki": "idle"}

    asyncio.run(check())


def test_잘못된_자동_검색_설정은_서버_시작_전에_거절한다(config):
    with pytest.raises(ValueError):
        create_app(**config, discovery="true")
