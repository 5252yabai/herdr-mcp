import asyncio
import secrets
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
