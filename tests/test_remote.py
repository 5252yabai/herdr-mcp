import asyncio
import base64
import hashlib
import secrets
import time
from contextlib import asynccontextmanager
from urllib.parse import parse_qs, urlsplit

import httpx
from harness import run, server
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

HOST = "work.example.org"
BASE = f"https://{HOST}"
RESOURCE = BASE + "/mcp"
CLIENT = "https://client.example.org/client.json"
CALLBACK = "https://client.example.org/callback/"


@asynccontextmanager
async def service(path, **overrides):
    config = {
        "machine": "work",
        "tool_prefix": "work",
        "discovery": "read",
        "session_send": ["codex", "claude"],
        "agents": {},
    } | overrides
    settings = {"host": HOST, "client_id": CLIENT, "callback": CALLBACK}
    with server(config, path, settings) as transport:
        async with httpx.AsyncClient(transport=transport, base_url=BASE) as http:
            yield http


def test_원격_도구는_인증을_요구하고_공개된_주소로만_인증한다(tmp_path):
    async def check():
        async with service(tmp_path) as http:
            for headers in ({}, {"Authorization": "Bearer wrong"}):
                result = await http.post("/mcp", headers=headers)
                assert result.status_code == 401
                assert (
                    BASE + "/.well-known/oauth-protected-resource/mcp"
                    in result.headers["www-authenticate"]
                )
            metadata = await http.get("/.well-known/oauth-protected-resource/mcp")
            assert metadata.headers.get("access-control-allow-origin") == "*"
            assert metadata.json()["resource"] == RESOURCE
            assert metadata.json()["scopes_supported"] == ["read", "send"]
            assert (
                await http.get(
                    "/.well-known/oauth-authorization-server",
                    headers={"Host": "evil.test"},
                )
            ).status_code == 400

    asyncio.run(check())


async def grant(http, path, scope="read", client=CLIENT):
    verifier = secrets.token_urlsafe(48)
    challenge = (
        base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
        .decode()
        .rstrip("=")
    )
    params = {
        "client_id": client,
        "redirect_uri": CALLBACK,
        "code_challenge": challenge,
        "code_challenge_method": "S256",
        "state": "state",
        "scope": scope,
        "resource": RESOURCE,
        "response_type": "code",
    }
    if not scope:
        del params["scope"]
    result = await http.get("/authorize", params=params)
    url = result.headers["location"]
    assert url.startswith(BASE + "/approve/")
    page = await http.get(url)
    assert page.headers["referrer-policy"] == "same-origin"
    headers = {"Origin": BASE}
    assert (
        await http.post(url, data={"key": "bad"}, headers=headers)
    ).status_code == 403
    if "send" in scope:
        reader = run(path, "remote", "pair")
        assert (
            await http.post(url, data={"key": reader}, headers=headers)
        ).status_code == 403
    key = run(path, "remote", "pair", *(["--send"] if "send" in scope else []))
    assert (
        await http.post(url, data={"key": key}, headers={"Origin": "https://evil.test"})
    ).status_code == 403
    redirect = await http.post(url, data={"key": key}, headers=headers)
    assert redirect.status_code == 303
    assert redirect.headers["location"].startswith(CALLBACK + "?")
    query = parse_qs(urlsplit(redirect.headers["location"]).query)
    assert query["state"] == ["state"]
    second = await http.get("/authorize", params=params)
    assert (
        await http.post(second.headers["location"], data={"key": key}, headers=headers)
    ).status_code == 403
    return {
        "client_id": client,
        "redirect_uri": CALLBACK,
        "code": query["code"][0],
        "code_verifier": verifier,
        "resource": RESOURCE,
        "grant_type": "authorization_code",
    }


def test_승인_코드는_지정한_서버에서_PKCE_검증_후_한번만_교환한다(tmp_path):
    async def check():
        async with service(tmp_path) as http:
            data = await grant(http, tmp_path)
            for change in (
                {"code_verifier": "a" * 43},
                {"resource": BASE + "/other"},
            ):
                assert (
                    await http.post("/token", data=data | change)
                ).status_code == 400
            token = (await http.post("/token", data=data)).json()
            assert token["scope"] == "read"
            assert (await http.post("/token", data=data)).status_code == 400

    asyncio.run(check())


def test_등록된_콜백만_허용하고_갱신과_폐기_후_이전_토큰은_거부한다(tmp_path):
    async def check():
        async with service(tmp_path) as http:
            meta = (await http.get("/.well-known/oauth-authorization-server")).json()
            assert "none" in meta["token_endpoint_auth_methods_supported"]
            body = {
                "redirect_uris": [CALLBACK],
                "token_endpoint_auth_method": "none",
            }
            assert (
                await http.post(
                    "/register", json=body | {"redirect_uris": [CALLBACK + "evil"]}
                )
            ).status_code == 400
            registration = await http.post("/register", json=body)
            client = registration.json()["client_id"]
            data = await grant(http, tmp_path, "read send", client)
            tokens = (await http.post("/token", data=data)).json()
            assert tokens["scope"] == "read send"
            refresh = {
                "client_id": client,
                "grant_type": "refresh_token",
                "refresh_token": tokens["refresh_token"],
                "resource": RESOURCE,
            }
        async with service(tmp_path) as http:
            rotated = (await http.post("/token", data=refresh)).json()
            assert rotated["scope"] == "read send"
            assert (await http.post("/token", data=refresh)).status_code == 400
            run(tmp_path, "remote", "revoke")
            assert (
                await http.post(
                    "/token",
                    data=refresh | {"refresh_token": rotated["refresh_token"]},
                )
            ).status_code == 401
            for value in (tokens, rotated):
                assert (
                    await http.post(
                        "/mcp",
                        headers={"Authorization": "Bearer " + value["access_token"]},
                    )
                ).status_code == 401

    asyncio.run(check())


pytest_plugins = ["test_server"]


def test_승인한_연결에서만_격리된_Herdr에_전송하고_읽는다(isolated, tmp_path):
    async def check():
        async with service(
            tmp_path,
            session=isolated["session"],
            agents=isolated["agents"],
            writable=["wiki"],
        ) as http:
            data = await grant(http, tmp_path)
            reader = (await http.post("/token", data=data)).json()
            http.headers["Authorization"] = "Bearer " + reader["access_token"]
            async with (
                streamable_http_client(RESOURCE, http_client=http) as (r, w, _),
                ClientSession(r, w) as client,
            ):
                await client.initialize()
                assert (await client.call_tool("work_status")).structuredContent[
                    "sendable"
                ] == []
                result = await client.call_tool(
                    "work_send",
                    {"agent": "wiki", "message": "blocked", "request_id": "zero"},
                )
                assert result.isError
                screen = (
                    await client.call_tool("work_read", {"agent": "wiki"})
                ).structuredContent["screen"]
                assert "agent online" in screen and "blocked" not in screen
            del http.headers["Authorization"]
            data = await grant(http, tmp_path, "read send")
            tokens = (await http.post("/token", data=data)).json()
            http.headers["Authorization"] = "Bearer " + tokens["access_token"]
            async with (
                streamable_http_client(RESOURCE, http_client=http) as (r, w, _),
                ClientSession(r, w) as client,
            ):
                await client.initialize()
                result = await client.call_tool(
                    "work_send",
                    {"agent": "wiki", "message": "isolated", "request_id": "one"},
                )
                assert result.structuredContent["delivery"] == "submitted"
                from test_server import expect_reply

                await expect_reply(client, "reply 1: isolated", read="work_read")

    asyncio.run(check())


def test_다시_승인하면_이전_토큰과_교환_전_코드_모두_무효화된다(tmp_path):
    async def check():
        async with service(tmp_path) as http:
            data = await grant(http, tmp_path, "read send")
            old = (await http.post("/token", data=data)).json()
            delayed = await grant(http, tmp_path, "read send")
            latest = await grant(http, tmp_path, "")
            assert (await http.post("/token", data=latest)).json()["scope"] == "read"
            assert (
                await http.post(
                    "/mcp", headers={"Authorization": "Bearer " + old["access_token"]}
                )
            ).status_code == 401
            assert (
                await http.post(
                    "/token",
                    data={
                        "grant_type": "refresh_token",
                        "client_id": CLIENT,
                        "resource": RESOURCE,
                        "refresh_token": old["refresh_token"],
                    },
                )
            ).status_code == 400
            assert (await http.post("/token", data=delayed)).status_code == 400

    asyncio.run(check())


def test_갱신해도_최초_30일을_넘기지_않는다(tmp_path, monkeypatch):

    now = int(time.time())
    clock = tmp_path / "clock"
    monkeypatch.setenv("HERDR_TEST_CLOCK", str(clock))
    clock.write_text(str(now))

    async def check():
        nonlocal now
        async with service(tmp_path) as http:
            data = await grant(http, tmp_path)
            tokens = (await http.post("/token", data=data)).json()
            assert tokens["expires_in"] == 900
            now += 900
            clock.write_text(str(now))
            assert (
                await http.post(
                    "/mcp",
                    headers={"Authorization": "Bearer " + tokens["access_token"]},
                )
            ).status_code == 401
            now += 30 * 86400 - 901
            clock.write_text(str(now))
            refresh = {
                "grant_type": "refresh_token",
                "refresh_token": tokens["refresh_token"],
                "client_id": CLIENT,
                "resource": RESOURCE,
            }
            last = (await http.post("/token", data=refresh)).json()
            assert last["expires_in"] == 1
            now += 1
            clock.write_text(str(now))
            assert (
                await http.post(
                    "/token", data=refresh | {"refresh_token": last["refresh_token"]}
                )
            ).status_code == 400

    asyncio.run(check())


def test_Python_서버에서_승인한_클라이언트가_재승인_없이_갱신한다(tmp_path):
    import json
    import sqlite3
    from contextlib import closing

    client = secrets.token_urlsafe(32)
    refresh = secrets.token_urlsafe(32)
    expires = int(time.time()) + 86400
    with closing(sqlite3.connect(tmp_path / "oauth.sqlite")) as db, db:
        db.execute(
            "CREATE TABLE grants(kind TEXT, digest TEXT PRIMARY KEY, expires REAL, data TEXT)"
        )
        for kind, key, data in [
            ("client", client, {"scope": "read send"}),
            (
                "refresh",
                refresh,
                {
                    "client_id": client,
                    "scopes": ["read", "send"],
                    "resource": RESOURCE,
                    "expires_at": expires,
                },
            ),
        ]:
            db.execute(
                "INSERT INTO grants VALUES (?,?,?,?)",
                (
                    kind,
                    hashlib.sha256(key.encode()).hexdigest(),
                    expires,
                    json.dumps(data),
                ),
            )

    async def check():
        async with service(tmp_path) as http:
            result = await http.post(
                "/token",
                data={
                    "grant_type": "refresh_token",
                    "client_id": client,
                    "resource": RESOURCE,
                    "refresh_token": refresh,
                },
            )
            assert result.json()["scope"] == "read send"
            http.headers["Authorization"] = "Bearer " + result.json()["access_token"]
            async with (
                streamable_http_client(RESOURCE, http_client=http) as (r, w, _),
                ClientSession(r, w) as session,
            ):
                await session.initialize()
                assert {t.name for t in (await session.list_tools()).tools} == {
                    "work_status",
                    "work_read",
                    "work_send",
                }

    asyncio.run(check())
