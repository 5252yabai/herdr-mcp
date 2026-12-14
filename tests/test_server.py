import asyncio
import json
import os
import secrets
import shlex
import shutil
import socket
import subprocess
import time
from contextlib import asynccontextmanager
from uuid import uuid4

import httpx
import pytest
from harness import BIN, server
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client


@pytest.fixture
def config():
    return {
        "machine": "studio",
        "tool_prefix": "",
        "token": secrets.token_urlsafe(32),
        "agents": {},
    }


@asynccontextmanager
async def connect(config):
    with server(config) as transport:
        async with (
            httpx.AsyncClient(transport=transport) as http,
            streamable_http_client(
                f"http://127.0.0.1:8040/{config['token']}/mcp", http_client=http
            ) as (reader, writer, _),
            ClientSession(reader, writer) as client,
        ):
            assert (await client.initialize()).serverInfo.name == config["machine"]
            yield client


@pytest.mark.parametrize("machine", ["studio-01", "작업실"])
def test_머신_별칭과_관계없이_같은_도구로_상태를_조회한다(config, machine):
    async def check():
        async with connect(dict(config, machine=machine)) as client:
            assert {t.name for t in (await client.list_tools()).tools} == {
                "status",
                "read",
            }
            result = await client.call_tool("status")
            assert result.structuredContent == {"machine": machine, "agents": {}}

    asyncio.run(check())


@pytest.mark.parametrize("machine", ["home", "work"])
def test_접두사_항목이_없는_기존_설정은_이전_도구_이름을_유지한다(tmp_path, machine):
    settings = tmp_path / "config.json"
    settings.write_text(json.dumps({"machine": machine, "agents": {}, "writable": []}))

    async def check():
        async with connect(
            dict(json.loads(settings.read_text()), token=secrets.token_urlsafe(32))
        ) as client:
            assert {t.name for t in (await client.list_tools()).tools} == {
                machine + "_status",
                machine + "_read",
            }
            result = await client.call_tool(machine + "_status")
            assert result.structuredContent == {"machine": machine, "agents": {}}

    asyncio.run(check())


@pytest.mark.parametrize(
    ("options", "machine", "status"),
    [
        ([], socket.gethostname().split(".")[0], "status"),
        (["작업실", "--prefix", "lab"], "작업실", "lab_status"),
    ],
)
def test_새_설치에서_호스트명_또는_별칭으로_상태를_조회한다(
    tmp_path, options, machine, status
):
    subprocess.run(
        [BIN, "init", *options],
        env=dict(os.environ, HOME=str(tmp_path)),
        check=True,
    )
    directory = tmp_path / ".config" / "herdr-mcp"
    config = json.loads((directory / "config.json").read_text())

    async def check():
        async with connect(
            dict(config, token=(directory / "secret").read_text().strip())
        ) as client:
            result = await client.call_tool(status)
            assert result.structuredContent == {"machine": machine, "agents": {}}

    asyncio.run(check())


@pytest.mark.parametrize(
    "invalid",
    [
        {"machine": "  "},
        {"machine": "a\nb"},
        {"tool_prefix": "a b"},
        {"tool_prefix": None},
        {"tool_prefix": "a" * 58},
    ],
)
def test_잘못된_머신_별칭이나_도구_접두사를_거부한다(config, invalid):
    with pytest.raises(ValueError), server(config | invalid):
        pytest.fail("Invalid configuration accepted")


def test_허용한_호스트와_올바른_비밀_경로로만_도구를_조회한다(config):
    async def check():
        app = dict(config, public_host="home.example.org")
        with server(app) as transport:
            async with httpx.AsyncClient(transport=transport) as http:

                async def probe(host, token):
                    return await http.post(
                        f"https://{host}/{token}/mcp",
                        headers={"Accept": "application/json, text/event-stream"},
                        json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                    )

                http.headers["Origin"] = "https://evil.example.org"
                assert (
                    await probe("home.example.org", config["token"])
                ).status_code >= 400
                del http.headers["Origin"]
                assert (await probe("home.example.org", "wrong")).status_code == 404
                assert (
                    await probe("evil.example.org", config["token"])
                ).status_code >= 400
                assert (
                    await probe("home.example.org", config["token"])
                ).status_code == 200

    asyncio.run(check())


@pytest.mark.parametrize("token", ["", "changeme", "a" * 43 + "{anything:path}"])
def test_안전하지_않은_비밀키로는_시작할_수_없다(config, token):
    with pytest.raises(ValueError), server(dict(config, token=token)):
        pytest.fail("Invalid configuration accepted")


@pytest.fixture
def isolated(config, tmp_path, request):
    name = "mcp-" + secrets.token_hex(6)
    command = ["herdr", "--session", name]

    def run(*args):
        return subprocess.check_output(
            [*command, *args], text=True, stderr=subprocess.DEVNULL
        )

    label, binary = getattr(request, "param", ("codex", "codex"))
    program = tmp_path / binary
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
            label,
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
            result = await client.call_tool("status")
            assert result.structuredContent == {
                "machine": "studio",
                "agents": {"wiki": "idle"},
            }

    asyncio.run(check())


def test_허용한_세션의_화면만_읽을_수_있다(isolated):
    async def check():
        async with connect(isolated) as client:
            denied = await client.call_tool("read", {"agent": "hidden"})
            assert denied.isError
            result = await client.call_tool("read", {"agent": "wiki"})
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
            assert (await client.call_tool("read", {"agent": "wiki"})).isError

    asyncio.run(check())


@pytest.fixture
def writable(isolated, tmp_path):
    return dict(isolated, writable=["wiki"], receipts=tmp_path / "requests.sqlite")


async def expect_reply(client, reply, read="read"):
    for _ in range(40):
        result = await client.call_tool(read, {"agent": "wiki"})
        if reply in result.structuredContent["screen"].replace("\n", ""):
            return
        await asyncio.sleep(0.05)
    pytest.fail(f"Missing {reply!r} on screen: {result.structuredContent!r}")


@pytest.mark.parametrize(
    ("tool_prefix", "send", "read"),
    [("", "send", "read"), ("lab", "lab_send", "lab_read")],
)
def test_선택한_접두사로_메시지를_보내고_답변을_읽는다(
    writable, tool_prefix, send, read
):
    async def check():
        async with connect(dict(writable, tool_prefix=tool_prefix)) as client:
            result = await client.call_tool(
                send,
                {"agent": "wiki", "message": "안녕", "request_id": "trip-1"},
            )
            assert result.structuredContent == {
                "receipt": "trip-1",
                "delivery": "submitted",
            }
            await expect_reply(client, "reply 1: 안녕", read)

    asyncio.run(check())


async def expect_next_message_is_second(client):
    result = await client.call_tool(
        "send", {"agent": "wiki", "message": "next", "request_id": "next"}
    )
    assert not result.isError
    await expect_reply(client, "reply 2: next")


def test_읽기_전용이거나_승인_대기_중인_에이전트에게는_입력할_수_없다(writable):
    async def check():
        async with connect(writable) as client:
            response = await client.call_tool(
                "send", {"agent": "wiki", "message": "yes", "request_id": "drive"}
            )
            assert response.isError
            assert (
                "yes"
                not in (
                    await client.call_tool("read", {"agent": "wiki"})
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
                    "send",
                    {"agent": "wiki", "message": message, "request_id": "one"},
                )
                assert result.isError, message

    asyncio.run(check())


def test_재시작_후_재시도해도_최초_영수증을_반환하고_한_번만_입력한다(writable):
    async def check():
        task = {"agent": "wiki", "message": "check", "request_id": "run-1"}
        async with connect(writable) as client:
            assert not (await client.call_tool("send", task)).isError
        async with connect(writable) as client:
            for rid in ["run-1", "run-2"]:
                reply = await client.call_tool("send", dict(task, request_id=rid))
                assert reply.structuredContent == {
                    "receipt": "run-1",
                    "delivery": "submitted",
                }
            assert (await client.call_tool("send", dict(task, message="other"))).isError
            await expect_next_message_is_second(client)

    asyncio.run(check())


def test_동시에_재시도해도_영수증과_실제_입력은_하나다(writable):
    async def deliver(client, i):
        result = await client.call_tool(
            "send",
            {"agent": "wiki", "message": "동시 요청", "request_id": f"id-{i}"},
        )
        return result.structuredContent["receipt"]

    async def check():
        async with connect(writable) as client:
            ids = await asyncio.gather(*(deliver(client, i) for i in range(3)))
            assert len(set(ids)) == 1
            conflict = await client.call_tool(
                "send",
                {"agent": "wiki", "message": "다른 작업", "request_id": "id-1"},
            )
            assert conflict.isError
            await expect_next_message_is_second(client)

    asyncio.run(check())


def test_전송_도중_연결이_끊기면_첫_응답부터_전달_여부가_불확실하다(
    writable, tmp_path, monkeypatch
):
    cli = tmp_path / "herdr"
    attempts = tmp_path / "attempts"
    cli.write_text(f"""#!/bin/sh
if [ "$3 $4" = 'pane run' ]; then echo attempt >> {shlex.quote(str(attempts))}; exit 1; fi
exec {shlex.quote(shutil.which("herdr"))} "$@"
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])

    async def check():
        async with connect(writable) as client:
            for _ in range(2):
                result = await client.call_tool(
                    "send",
                    {"agent": "wiki", "message": "test", "request_id": "retry"},
                )
                assert result.structuredContent == {
                    "receipt": "retry",
                    "delivery": "uncertain",
                }

    asyncio.run(check())
    assert attempts.read_text().splitlines() == ["attempt"]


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
                    "send",
                    {"agent": "wiki", "message": "test", "request_id": "delayed"},
                )
            )
            for _ in range(100):
                if marker.exists():
                    break
                await asyncio.sleep(0.02)
            result = await client.call_tool("status")
            assert result.structuredContent["machine"] == "studio"
            marker.unlink()
            assert not pending.done()
            assert not (await pending).isError

    asyncio.run(check())


def test_같은_문장도_오분이_지나면_새_요청으로_보낼_수_있다(
    writable, monkeypatch, tmp_path
):
    clock = tmp_path / "clock"
    monkeypatch.setenv("HERDR_TEST_CLOCK", str(clock))

    async def check():
        async with connect(writable) as client:

            async def submit(key, now):
                clock.write_text(str(now))
                result = await client.call_tool(
                    "send",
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
                    "send",
                    {"agent": "wiki", "message": "test", "request_id": invalid},
                )
                assert response.isError
            valid = "a" * 64
            result = await client.call_tool(
                "send", {"agent": "wiki", "message": "test", "request_id": valid}
            )
            assert result.structuredContent["receipt"] == valid
            await expect_reply(client, "reply 1: test")

    asyncio.run(check())


@pytest.fixture
def shared_shell(writable, tmp_path, monkeypatch):
    cli = tmp_path / "herdr"
    process = {
        "shell_pid": 120,
        "foreground_processes": [{"name": "codex", "pid": 456}],
    }
    screen = "older" + "x" * 1999 + "끝"
    cli.write_text(f"""#!/bin/sh
case "$3 $4" in
    "pane process-info") echo '{json.dumps({"result": {"process_info": process}})}';;
    "agent read") exit 1;;
    "pane read") echo '{screen}';;
    *) exec {shlex.quote(shutil.which("herdr"))} "$@";;
esac
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])
    return writable


def test_화면은_마지막_이천_글자까지만_공유한다(shared_shell):
    async def check():
        async with connect(shared_shell) as client:
            result = await client.call_tool("read", {"agent": "wiki"})
            assert result.structuredContent["screen"] == "x" * 1999 + "끝"

    asyncio.run(check())


def test_셸에서_실행한_에이전트는_쓰기_허용_목록에_있어도_입력을_받지_않는다(
    shared_shell,
):
    async def check():
        async with connect(shared_shell) as client:
            result = await client.call_tool(
                "send",
                {"agent": "wiki", "message": "test", "request_id": "unsafe"},
            )
            assert result.isError

    asyncio.run(check())


def test_상태_자동_검색은_코딩_에이전트의_별칭과_상태만_제공한다(isolated):
    async def check():
        async with connect(dict(isolated, agents={}, discovery="status")) as client:
            result = await client.call_tool("status")
            ((alias, state),) = result.structuredContent["agents"].items()
            assert alias.startswith("codex-") and state == "idle"
            assert result.structuredContent == {
                "machine": "studio",
                "agents": {alias: "idle"},
            }
            assert (await client.call_tool("read", {"agent": alias})).isError

    asyncio.run(check())


def test_자동_전송을_끄면_검색한_세션은_읽기만_가능하다(writable):
    async def check():
        config = dict(
            writable,
            agents={"manual": "term_unavailable"},
            writable=["manual"],
            discovery="read",
        )
        async with connect(config) as client:
            status = await client.call_tool("status")
            (alias,) = status.structuredContent["agents"]
            result = await client.call_tool("read", {"agent": alias})
            assert result.structuredContent == {
                "agent": alias,
                "screen": "agent online",
            }
            denied = await client.call_tool(
                "send", {"agent": alias, "message": "test", "request_id": "denied"}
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
            result = await client.call_tool("status")
            assert result.structuredContent["agents"] == {"wiki": "idle"}

    asyncio.run(check())


def test_잘못된_자동_검색_설정은_서버_시작_전에_거절한다(config):
    with pytest.raises(ValueError), server(dict(config, discovery="true")):
        pytest.fail("Invalid configuration accepted")


def simulate_herdr(tmp_path, monkeypatch, actions):
    real = shlex.quote(shutil.which("herdr"))
    cli = tmp_path / "herdr"
    cli.write_text(f"""#!/bin/sh
case "$3 $4" in
{actions}
esac
exec {real} "$@"
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])


def test_전경_확인에_실패하면_빈_목록으로_응답하지_않는다(
    isolated, tmp_path, monkeypatch
):
    simulate_herdr(tmp_path, monkeypatch, '"pane process-info") exit 1;;')

    async def check():
        async with connect(dict(isolated, discovery="read")) as client:
            assert (await client.call_tool("status")).isError

    asyncio.run(check())


def test_화면을_읽는_동안_전경_프로세스가_바뀌면_내용을_반환하지_않는다(
    isolated, tmp_path, monkeypatch
):
    marker = shlex.quote(str(tmp_path / "changed"))
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"pane read") touch {marker};;
"pane process-info")
    if test -e {marker}; then
        echo '{{"result":{{"process_info":{{"foreground_processes":[{{"pid":-1,"name":"codex"}}]}}}}}}'
        exit 0
    fi;;
""",
    )

    async def check():
        async with connect(dict(isolated, discovery="read")) as client:
            result = await client.call_tool("read", {"agent": "wiki"})
            assert result.isError and "agent online" not in result.content[0].text

    asyncio.run(check())


def test_자동_별칭이_충돌하면_임의로_화면을_선택하지_않는다(
    isolated, tmp_path, monkeypatch
):
    agents = [
        {
            "terminal_id": tid,
            "agent": "codex",
            "agent_status": "idle",
            "pane_id": f"w1:p{i}",
        }
        for i, tid in enumerate(["term_10f2b", "term_2155e"], 1)
    ]
    listing = json.dumps({"result": {"agents": agents}})
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") echo '{listing}'; exit 0;;
"pane process-info") echo '{{"result":{{"process_info":{{"foreground_processes":[{{"pid":123,"name":"codex"}}]}}}}}}'; exit 0;;
"pane read") echo sensitive; exit 0;;
""",
    )

    async def check():
        async with connect(dict(isolated, agents={}, discovery="read")) as client:
            assert (await client.call_tool("read", {"agent": "codex-57d3eac7"})).isError

    asyncio.run(check())


def test_자동_검색은_재시작_없이_새_Claude와_종료를_반영하고_등록한_Codex에_전송할_수_있다(
    writable, tmp_path
):
    command = ["herdr", "--session", writable["session"]]

    def change(*args):
        return subprocess.check_output(command + list(args))

    async def check():
        async with connect(dict(writable, discovery="read")) as client:

            async def states():
                return (await client.call_tool("status")).structuredContent["agents"]

            assert await states() == {"wiki": "idle"}
            program = tmp_path / "claude"
            shutil.copy2(tmp_path / "codex", program)
            new = json.loads(
                await asyncio.to_thread(
                    change, "agent", "start", "new", "--no-focus", "--", str(program)
                )
            )["result"]["agent"]
            await asyncio.to_thread(
                change,
                "pane",
                "report-agent",
                new["pane_id"],
                "--source",
                "fixture",
                "--agent",
                "claude",
                "--state",
                "idle",
            )
            for _ in range(40):
                active = await states()
                if len(active) == 2:
                    break
                await asyncio.sleep(0.025)
            (alias,) = set(active) - {"wiki"}
            assert alias.startswith("claude-") and active == await states()
            await asyncio.to_thread(change, "pane", "close", new["pane_id"])
            assert await states() == {"wiki": "idle"}
            assert (await client.call_tool("read", {"agent": alias})).isError
            result = await client.call_tool(
                "send", {"agent": "wiki", "message": "ok", "request_id": "job1"}
            )
            assert not result.isError
            await expect_reply(client, "reply 1: ok")

    asyncio.run(check())


def test_수동_별칭과_자동_별칭이_충돌하면_수동_등록이_우선한다(isolated):
    async def check():
        async with connect(dict(isolated, agents={}, discovery="read")) as client:
            (alias,) = (await client.call_tool("status")).structuredContent["agents"]
        cmd = ["herdr", "--session", isolated["session"], "agent", "get", "hidden"]
        hidden = json.loads(await asyncio.to_thread(subprocess.check_output, cmd))[
            "result"
        ]["agent"]
        async with connect(
            dict(isolated, agents={alias: hidden["terminal_id"]}, discovery="read")
        ) as client:
            assert (await client.call_tool("status")).structuredContent == {
                "machine": "studio",
                "agents": {},
            }
            assert (await client.call_tool("read", {"agent": alias})).isError

    asyncio.run(check())


@pytest.mark.parametrize("isolated", [("gemini", "gemini")], indirect=True)
def test_종류를_따로_설정하지_않아도_Herdr_에이전트를_찾고_읽을_수_있다(isolated):
    async def check():
        async with connect(dict(isolated, agents={}, discovery="read")) as client:
            result = await client.call_tool("status")
            (alias,) = result.structuredContent["agents"]
            assert alias.startswith("gemini-")
            screen = await client.call_tool("read", {"agent": alias})
            assert screen.structuredContent == {
                "agent": alias,
                "screen": "agent online",
            }

    asyncio.run(check())


@pytest.mark.parametrize("mode", ["off", "status", "read"])
def test_등록된_셸도_목록에서_숨기고_읽기와_전송을_차단한다(
    writable, tmp_path, monkeypatch, mode
):
    info = {
        "agent": "zsh",
        "terminal_id": writable["agents"]["wiki"],
        "pane_id": "fake",
        "agent_status": "idle",
    }
    proc = {"shell_pid": 2, "foreground_processes": [{"pid": 2, "name": "zsh"}]}
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent explain") echo '{{"agent":"zsh","manifest_source":"local"}}'; exit 0;;
"agent list") echo '{json.dumps({"result": {"agents": [info]}})}'; exit 0;;
"pane process-info") echo '{json.dumps({"result": {"process_info": proc}})}'; exit 0;;
"pane read") echo private; exit 0;;
"pane run") exit 0;;
""",
    )

    async def check():
        async with connect(dict(writable, discovery=mode)) as client:
            assert (await client.call_tool("status")).structuredContent["agents"] == {}
            assert (await client.call_tool("read", {"agent": "wiki"})).isError
            assert (
                await client.call_tool(
                    "send",
                    {"agent": "wiki", "message": "test", "request_id": "fake"},
                )
            ).isError

    asyncio.run(check())


@pytest.mark.parametrize("isolated", [("cursor", "cursor-agent")], indirect=True)
def test_표시명과_실행_파일명이_달라도_Herdr가_같은_에이전트로_확인하면_전송한다(
    writable,
):
    async def check():
        async with connect(writable) as client:
            response = await client.call_tool(
                "send",
                {"agent": "wiki", "message": "hello", "request_id": "alias"},
            )
            assert response.structuredContent == {
                "receipt": "alias",
                "delivery": "submitted",
            }
            await expect_reply(client, "reply 1: hello")

    asyncio.run(check())


def test_실행한_스크립트가_Herdr의_판별과_일치할_때만_목록에_표시한다(
    isolated, tmp_path, monkeypatch
):
    info = {
        "agent": "gemini",
        "terminal_id": "term_one",
        "pane_id": "p1",
        "agent_status": "idle",
    }
    proc = {
        "shell_pid": 1,
        "foreground_processes": [
            {"pid": 3, "name": "node", "argv": ["node", "/opt/bin/gemini.js"]}
        ],
    }
    procfile = tmp_path / "process.json"

    def update():
        procfile.write_text(json.dumps({"result": {"process_info": proc}}))

    update()
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") echo '{json.dumps({"result": {"agents": [info]}})}'; exit 0;;
"pane process-info") cat {shlex.quote(str(procfile))}; exit 0;;
""",
    )

    async def check():
        async with connect(dict(isolated, agents={}, discovery="read")) as client:
            result = await client.call_tool("status")
            (alias,) = result.structuredContent["agents"]
            assert alias.startswith("gemini-")
            proc["foreground_processes"][0]["argv"] = ["node", "other.js", "gemini"]
            update()
            assert (await client.call_tool("status")).structuredContent["agents"] == {}

    asyncio.run(check())


@pytest.mark.parametrize(
    "changes",
    [
        {},
        {"visible_blocker": True},
        {"state": "blocked"},
        {"visible_idle": False},
        {"visible_working": True},
    ],
)
def test_완료된_세션은_다시_입력을_기다릴_때만_전송할_수_있다(
    writable, tmp_path, monkeypatch, changes
):
    command = ["herdr", "--session", writable["session"], "agent", "list"]
    listing = json.loads(subprocess.check_output(command))
    agent = next(
        a
        for a in listing["result"]["agents"]
        if a["terminal_id"] == writable["agents"]["wiki"]
    )
    agent["agent_status"] = "done"
    state = {
        "state": "idle",
        "visible_idle": True,
        "visible_blocker": False,
        "visible_working": False,
        **changes,
    }
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") echo '{json.dumps(listing)}'; exit 0;;
"agent explain") if test "$5" = "{agent["pane_id"]}"; then echo '{json.dumps(state)}'; exit 0; fi;;
""",
    )

    async def check():
        async with connect(writable) as client:
            result = await client.call_tool(
                "send", {"agent": "wiki", "message": "next", "request_id": "after"}
            )
            assert result.isError == bool(changes)
            if not changes:
                await expect_reply(client, "reply 1: next")

    asyncio.run(check())


def test_로컬에서_등록한_대화에만_한_번_예약하고_외부에는_도구를_노출하지_않는다(
    config, tmp_path, monkeypatch
):

    thread = "01901234-5678-789a-abcd-000000000123"
    record = tmp_path / "calls"
    cli = tmp_path / "codex"
    cli.write_text(f"""#!/bin/sh
printf '%s\\n' "$@" >> {shlex.quote(str(record))}
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(tmp_path) + ":" + os.environ["PATH"])
    local = {
        "machine": "local-codex",
        "token": secrets.token_urlsafe(32),
        "threads": {"wiki": thread},
        "receipts": tmp_path / "local.sqlite",
    }

    async def check():
        async with connect(config) as external:
            assert "codex_queue" not in {
                t.name for t in (await external.list_tools()).tools
            }
        monkeypatch.setenv("PATH", str(tmp_path))
        async with connect(local) as client:
            assert (await client.call_tool("codex_threads")).structuredContent == {
                "threads": ["wiki"]
            }
            task = {"agent": "wiki", "message": "다음 작업 시작", "request_id": "job-1"}
            assert (
                await client.call_tool("codex_queue", dict(task, agent=thread))
            ).isError
            for attempt in range(2):
                if attempt:
                    cli.unlink()
                response = await client.call_tool("codex_queue", task)
                assert response.structuredContent == {
                    "receipt": "job-1",
                    "delivery": "queued",
                }
            assert (
                await client.call_tool("codex_queue", dict(task, message="other"))
            ).isError
            assert record.read_text().splitlines() == [
                "queue",
                "--thread",
                thread,
                "--message",
                "다음 작업 시작",
            ]

    asyncio.run(check())


def test_로컬_예약은_외부_호스트와_기본_서버의_인증키를_거절한다(config, tmp_path):

    key = secrets.token_urlsafe(32)
    app = {
        "machine": "local-codex",
        "token": key,
        "threads": {},
        "receipts": tmp_path / "receipts",
    }

    async def check():
        with server(app) as transport:
            async with httpx.AsyncClient(transport=transport) as http:

                async def probe(host, token):
                    return await http.post(
                        f"http://{host}/{token}/mcp",
                        headers={"Accept": "application/json, text/event-stream"},
                        json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                    )

                assert (await probe("external.example.org", key)).status_code >= 400
                assert (
                    await probe("127.0.0.1:8041", config["token"])
                ).status_code == 404
                assert (await probe("127.0.0.1:8041", key)).status_code == 200

    asyncio.run(check())


def test_Codex가_없어_시작하지_못한_예약은_설치_후_같은_번호로_재시도할_수_있다(
    tmp_path, monkeypatch
):

    monkeypatch.setenv("PATH", str(tmp_path))
    local = {
        "machine": "local-codex",
        "token": secrets.token_urlsafe(32),
        "threads": {"wiki": "01901234-5678-789a-abcd-000000000123"},
        "receipts": tmp_path / "local.sqlite",
    }

    async def check():
        async with connect(local) as client:
            task = {"agent": "wiki", "message": "요약해 줘", "request_id": "retry"}
            assert (await client.call_tool("codex_queue", task)).isError
            cli = tmp_path / "codex"
            cli.write_text("#!/bin/sh\nexit 0\n")
            cli.chmod(0o700)
            assert (await client.call_tool("codex_queue", task)).structuredContent == {
                "receipt": "retry",
                "delivery": "queued",
            }

    asyncio.run(check())


def test_기존_Codex_대화가_바뀌면_새_별칭에만_예약하고_터미널에_입력하지_않는다(
    isolated, tmp_path, monkeypatch
):
    command = ["herdr", "--session", isolated["session"]]
    agent = json.loads(subprocess.check_output([*command, "agent", "get", "safe"]))[
        "result"
    ]["agent"]

    def report(thread):
        subprocess.run(
            [
                *command,
                "pane",
                "report-agent-session",
                agent["pane_id"],
                "--source",
                "herdr:codex",
                "--agent",
                "codex",
                "--seq",
                str(time.time_ns()),
                "--session-start-source",
                "resume",
                "--agent-session-id",
                thread,
            ],
            check=True,
        )

    record = tmp_path / "queue"
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cli = bin_dir / "codex"
    cli.write_text(f"""#!/bin/sh
printf '%s\\n' "$@" >> {shlex.quote(str(record))}
""")
    cli.chmod(0o700)
    monkeypatch.setenv("PATH", str(bin_dir) + ":" + os.environ["PATH"])
    settings = dict(
        isolated,
        agents={},
        discovery="read",
        session_send=["codex"],
        receipts=tmp_path / "requests.sqlite",
    )

    async def check():
        async with connect(settings) as client:

            async def status():
                return (await client.call_tool("status")).structuredContent

            assert (await status())["sendable"] == []
            first = str(uuid4())
            report(first)
            (old,) = (await status())["sendable"]
            task = {"agent": old, "message": "이어서 해줘", "request_id": "first"}
            assert (await client.call_tool("send", task)).structuredContent == {
                "receipt": "first",
                "delivery": "queued",
            }
            second = str(uuid4())
            report(second)
            (new,) = (await status())["sendable"]
            assert new != old
            assert (
                await client.call_tool("send", dict(task, request_id="stale"))
            ).isError
            assert (
                await client.call_tool(
                    "send", dict(task, agent=new, request_id="second")
                )
            ).structuredContent["delivery"] == "queued"
            assert record.read_text().splitlines() == [
                "queue",
                "--thread",
                first,
                "--message",
                "이어서 해줘",
                "queue",
                "--thread",
                second,
                "--message",
                "이어서 해줘",
            ]
            assert (await client.call_tool("read", {"agent": new})).structuredContent[
                "screen"
            ] == "agent online"

    asyncio.run(check())


def test_로컬_Claude는_프로세스와_대화가_일치할_때만_Herdr에_전송한다(
    config, tmp_path, monkeypatch
):
    monkeypatch.setenv("HOME", str(tmp_path))
    thread = str(uuid4())
    session_dir = tmp_path / ".claude/sessions"
    session_dir.mkdir(parents=True)
    state = session_dir / "12.json"
    state.write_text(json.dumps({"pid": 12, "sessionId": thread}))
    info = {
        "agent": "claude",
        "agent_session": {
            "agent": "claude",
            "kind": "id",
            "source": "herdr:claude",
            "value": thread,
        },
        "agent_status": "done",
        "pane_id": "w4:p3",
        "terminal_id": "term_abc",
    }
    process = {
        "shell_pid": 1,
        "foreground_process_group_id": 11,
        "foreground_processes": [
            {"pid": 13, "name": "node"},
            {"pid": 12, "name": "claude.exe", "argv0": "claude"},
            {"pid": 11, "name": "volta-shim", "argv0": "claude"},
        ],
    }
    output = tmp_path / "submitted"
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") echo '{json.dumps({"result": {"agents": [info]}})}'; exit 0;;
"agent get") echo '{json.dumps({"result": {"agent": info}})}'; exit 0;;
"pane process-info") echo '{json.dumps({"result": {"process_info": process}})}'; exit 0;;
"agent explain") echo '{{"agent":"claude","state":"idle","visible_idle":true,"visible_blocker":false,"visible_working":false,"manifest_source":"local"}}'; exit 0;;
"agent prompt") printf '%s\\n' "$5" "$6" >> {shlex.quote(str(output))}; echo '{{"result":{{"type":"agent_prompted"}}}}'; exit 0;;
"pane run") echo unsafe >> {shlex.quote(str(output))}; exit 1;;
""",
    )
    settings = dict(
        config,
        session_send=["claude"],
        discovery="read",
        receipts=tmp_path / "requests.sqlite",
    )

    async def check():
        async with connect(settings) as client:
            (alias,) = (await client.call_tool("status")).structuredContent["sendable"]
            task = {"agent": alias, "message": "계속 진행해 줘", "request_id": "abc"}
            reply = await client.call_tool("send", task)
            assert reply.structuredContent == {
                "receipt": "abc",
                "delivery": "submitted",
            }
            state.write_text(json.dumps({"pid": 12, "sessionId": str(uuid4())}))
            assert (
                await client.call_tool(
                    "send", dict(task, request_id="new", message="멈춰")
                )
            ).isError
            assert output.read_text().splitlines() == ["w4:p3", "계속 진행해 줘"]

    asyncio.run(check())


@pytest.mark.parametrize(
    "override",
    [
        {"session_send": ["claude"], "public_host": "public.example.org"},
        {"session_send": ["codex"], "discovery": "status"},
        {"session_send": "codex"},
        {"session_send": ["shell"]},
        {"session_send": ["codex"], "session_aliases": {"wiki": "not-a-uuid"}},
    ],
)
def test_외부_Claude와_잘못된_자동_전송_설정을_거부한다(config, override):
    with pytest.raises(ValueError), server(config | {"discovery": "read"} | override):
        pytest.fail("Invalid configuration accepted")


@pytest.mark.parametrize("failure", ["source", "blocked", "missing", "shell"])
def test_대화가_확인되지_않거나_승인_대기_중이면_예약할_수_없다(
    config, tmp_path, monkeypatch, failure
):
    thread = str(uuid4())
    info = {
        "terminal_id": "term_abcd",
        "agent": "codex",
        "pane_id": "w1:p2",
        "agent_status": "idle",
        "agent_session": {
            "agent": "codex",
            "kind": "id",
            "source": "herdr:codex",
            "value": thread,
        },
    }
    process = {"foreground_processes": [{"name": "codex", "pid": 54}], "shell_pid": 32}
    if failure == "source":
        info["agent_session"]["source"] = "unknown"
    elif failure == "blocked":
        info["agent_status"] = "blocked"
    elif failure == "missing":
        del info["agent_session"]
    else:
        process["foreground_processes"][0]["name"] = "zsh"
    calls = tmp_path / "called"
    cli = tmp_path / "codex"
    cli.write_text(f"#!/bin/sh\ntouch {shlex.quote(str(calls))}\n")
    cli.chmod(0o700)
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") echo '{json.dumps({"result": {"agents": [info]}})}'; exit 0;;
"pane process-info") echo '{json.dumps({"result": {"process_info": process}})}'; exit 0;;
"pane run"|"agent prompt") touch {shlex.quote(str(calls))}; exit 1;;
""",
    )
    settings = dict(
        config,
        discovery="read",
        session_send=["codex"],
        session_aliases={"wiki": thread},
        receipts=tmp_path / "deliveries",
    )

    async def check():
        async with connect(settings) as client:
            status = (await client.call_tool("status")).structuredContent
            assert status["sendable"] == []
            for alias in {"wiki", *status["agents"]}:
                assert (
                    await client.call_tool(
                        "send", {"agent": alias, "message": "next", "request_id": "no"}
                    )
                ).isError
            assert not calls.exists()

    asyncio.run(check())


def test_여러_탭에_열린_대화만_제외하고_읽는_도중_다른_대화로_바뀌면_화면을_버린다(
    config, tmp_path, monkeypatch
):
    def info(index, thread):
        return {
            "agent": "codex",
            "agent_status": "working",
            "terminal_id": f"term_{index}",
            "pane_id": f"w1:p{index}",
            "agent_session": {
                "agent": "codex",
                "source": "herdr:codex",
                "kind": "id",
                "value": thread,
            },
        }

    duplicate, unique = str(uuid4()), str(uuid4())
    listing = tmp_path / "agents.json"
    listing.write_text(
        json.dumps(
            {
                "result": {
                    "agents": [info(1, duplicate), info(2, duplicate), info(3, unique)]
                }
            }
        )
    )
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") cat {shlex.quote(str(listing))}; exit 0;;
"pane process-info") echo '{{"result":{{"process_info":{{"foreground_processes":[{{"name":"codex","pid":4}}],"shell_pid":3}}}}}}'; exit 0;;
"pane read") echo '{json.dumps({"result": {"agents": [info(3, str(uuid4()))]}})}' > {shlex.quote(str(listing))}; echo private; exit 0;;
""",
    )

    async def check():
        async with connect(
            dict(
                config,
                discovery="read",
                session_send=["codex"],
                session_aliases={"one": duplicate, "two": unique},
                public_host="home.example.org",
            )
        ) as client:
            status = (await client.call_tool("status")).structuredContent
            assert status["sendable"] == ["two"]
            assert (await client.call_tool("read", {"agent": "two"})).isError

    asyncio.run(check())


@pytest.mark.parametrize("isolated", [("claude", "claude")], indirect=True)
def test_외부_호스트에서는_직접_등록된_Claude에도_입력할_수_없다(writable):
    async def check():
        async with connect(dict(writable, public_host="home.example.org")) as client:
            assert (
                await client.call_tool(
                    "send",
                    {"agent": "wiki", "request_id": "blocked", "message": "test"},
                )
            ).isError

    asyncio.run(check())


def test_Volta와_Node가_시작한_Codex는_하나의_대화만_식별한다(
    config, tmp_path, monkeypatch
):
    thread = str(uuid4())
    agent = {
        "agent": "codex",
        "agent_session": {
            "agent": "codex",
            "kind": "id",
            "source": "herdr:codex",
            "value": thread,
        },
        "agent_status": "working",
        "pane_id": "w4:p3",
        "terminal_id": "term_abc",
    }
    processes = [
        {"pid": 13, "name": "codex"},
        {"pid": 12, "name": "node", "argv": ["node", "/bin/codex"]},
        {"pid": 11, "name": "volta-shim", "argv0": "codex"},
    ]
    state = tmp_path / "group"

    def save():
        state.write_text(
            json.dumps(
                {
                    "result": {
                        "process_info": {
                            "shell_pid": 10,
                            "foreground_process_group_id": 11,
                            "foreground_processes": processes,
                        }
                    }
                }
            )
        )

    save()
    simulate_herdr(
        tmp_path,
        monkeypatch,
        f"""
"agent list") echo '{json.dumps({"result": {"agents": [agent]}})}'; exit 0;;
"pane process-info") cat {shlex.quote(str(state))}; exit 0;;
""",
    )

    async def check():
        async with connect(
            dict(config, discovery="read", session_send=["codex", "claude"])
        ) as client:
            assert (
                len((await client.call_tool("status")).structuredContent["sendable"])
                == 1
            )
            processes.append({"pid": 14, "name": "codex"})
            save()
            assert (await client.call_tool("status")).structuredContent[
                "sendable"
            ] == []

    asyncio.run(check())


def test_Python에서_이미_예약한_한글_메시지는_다시_입력하지_않는다(
    tmp_path, monkeypatch
):
    import sqlite3
    from contextlib import closing

    monkeypatch.setenv("PATH", str(tmp_path))
    receipts = tmp_path / "local-queue.sqlite"
    with closing(sqlite3.connect(receipts)) as db, db:
        db.execute(
            "CREATE TABLE requests(id TEXT PRIMARY KEY, receipt TEXT, digest TEXT, created REAL, delivery TEXT)"
        )
        db.execute(
            "INSERT INTO requests VALUES (?,?,?,?,?)",
            (
                "one",
                "one",
                "04e156c03a5a834564794900728f818fcd519f4f26f0add11227e74d5e41684b",
                time.time(),
                "queued",
            ),
        )
    local = {
        "machine": "local-codex",
        "token": secrets.token_urlsafe(32),
        "threads": {"wiki": "01901234-5678-789a-abcd-000000000123"},
        "receipts": receipts,
    }

    async def check():
        async with connect(local) as client:
            result = await client.call_tool(
                "codex_queue",
                {"agent": "wiki", "message": "후속 작업 확인 😀", "request_id": "two"},
            )
            assert result.structuredContent == {"receipt": "one", "delivery": "queued"}

    asyncio.run(check())
