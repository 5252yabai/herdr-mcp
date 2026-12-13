import argparse
import json
import os
import re
from urllib.parse import urlsplit

import uvicorn
from mcp.server.auth.middleware.auth_context import get_access_token
from mcp.server.auth.routes import build_metadata, create_protected_resource_routes
from mcp.server.auth.settings import (
    AuthSettings,
    ClientRegistrationOptions,
    RevocationOptions,
)
from mcp.server.fastmcp import FastMCP
from mcp.server.transport_security import TransportSecuritySettings
from starlette.middleware.base import BaseHTTPMiddleware
from starlette.middleware.trustedhost import TrustedHostMiddleware
from starlette.responses import JSONResponse
from starlette.routing import Route

import mac
import oauth
from oauth import SCOPES, Provider
from server import register_tools


def application(path, host, client_id, callback, config):
    issuer = f"https://{host}"
    provider = Provider(path, issuer, client_id, callback)
    registration = ClientRegistrationOptions(
        enabled=True, valid_scopes=SCOPES, default_scopes=SCOPES
    )
    server = FastMCP(
        config["machine"],
        stateless_http=True,
        json_response=True,
        transport_security=TransportSecuritySettings(allowed_hosts=[host]),
        auth=AuthSettings(
            issuer_url=issuer,
            resource_server_url=issuer + "/mcp",
            validate_token_resource=True,
            client_registration_options=registration,
            required_scopes=["read"],
        ),
        auth_server_provider=provider,
    )

    def may_send():
        token = get_access_token()
        return token is not None and "send" in token.scopes

    server.custom_route("/approve/{ticket}", methods=["GET", "POST"])(provider.approve)
    register_tools(
        server, **config, receipts=path / "deliveries.sqlite", may_send=may_send
    )
    app = server.streamable_http_app()

    async def metadata(request):
        info = build_metadata(
            server.settings.auth.issuer_url, None, registration, RevocationOptions()
        )
        return JSONResponse(
            info.model_dump(mode="json", exclude_none=True)
            | {
                "token_endpoint_auth_methods_supported": ["none"],
                "client_id_metadata_document_supported": True,
            },
            headers={"Access-Control-Allow-Origin": "*"},
        )

    app.routes.insert(0, Route("/.well-known/oauth-authorization-server", metadata))

    app.routes[:0] = create_protected_resource_routes(
        server.settings.auth.resource_server_url,
        [server.settings.auth.issuer_url],
        SCOPES,
    )

    async def validate(request, call_next):
        if request.method == "POST" and (
            request.url.path == "/token" or request.url.path.startswith("/approve/")
        ):
            if (
                request.headers.get("content-type", "").split(";")[0]
                != "application/x-www-form-urlencoded"
            ):
                return JSONResponse({"error": "invalid_request"}, 400)
            length = request.headers.get("content-length", "")
            if (
                not length.isascii()
                or not length.isdigit()
                or len(length) > 5
                or int(length) > 16384
            ):
                return JSONResponse({"error": "invalid_request"}, 413)
            await request.body()
            if request.url.path == "/token":
                form = await request.form()
                if form.getlist("resource") != [provider.resource]:
                    return JSONResponse({"error": "invalid_target"}, 400)
        return await call_next(request)

    app.add_middleware(BaseHTTPMiddleware, dispatch=validate)
    app.add_middleware(TrustedHostMiddleware, allowed_hosts=[host], www_redirect=False)
    return app


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="action", required=True)
    install = commands.add_parser("install")
    install.add_argument("host")
    install.add_argument("client_id")
    install.add_argument("callback")
    commands.add_parser("serve")
    commands.add_parser("revoke")
    commands.add_parser("pair").add_argument("--send", action="store_true")
    args = parser.parse_args()
    path = mac.directory
    if args.action == "revoke":
        oauth.revoke(path)
        return
    if args.action == "pair":
        print(oauth.pair(path, args.send))
        return
    settings = path / "remote.json"
    config = mac.load_config(mac.settings)
    if config.get("public_host"):
        parser.error("Keep the secret URL local")
    if args.action == "install":
        if not re.fullmatch(r"[a-z0-9-]+(?:\.[a-z0-9-]+)+", args.host):
            parser.error("Expected the public DNS name")
        for url in (args.callback, args.client_id):
            parsed = urlsplit(url)
            if (
                parsed.scheme != "https"
                or not parsed.hostname
                or parsed.username is not None
                or parsed.fragment
                or parsed.query
            ):
                parser.error(
                    "Expected an HTTPS URL without credentials, query or fragment"
                )
        public = {
            "host": args.host,
            "client_id": args.client_id,
            "callback": args.callback,
        }
    else:
        public = json.loads(settings.read_text())
    app = application(path, **public, config=config)
    if args.action == "install":
        if not settings.exists() or json.loads(settings.read_text()) != public:
            oauth.revoke(path)
            settings.write_text(json.dumps(public))
        commands = ["herdr"]
        if "codex" in config.get("session_send", []):
            commands.append("codex")
        mac.install(__file__, "local.herdr-mcp.oauth", *commands)
    else:
        uvicorn.run(
            app,
            host="127.0.0.1",
            port=8042,
            access_log=False,
            proxy_headers=False,
            log_level="warning",
        )


if __name__ == "__main__":
    main()
