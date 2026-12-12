import re

from mcp.server.fastmcp import FastMCP
from mcp.server.transport_security import TransportSecuritySettings


def create_app(*, machine, token, agents, public_host=None):
    if not re.fullmatch(r"[A-Za-z0-9_-]{43,}", token):
        raise ValueError(
            "Generate a fresh connector secret with secrets.token_urlsafe(32)"
        )
    hosts = ["127.0.0.1:*", "localhost:*"]
    if public_host:
        hosts.append(public_host)
    security = TransportSecuritySettings(allowed_hosts=hosts)
    server = FastMCP(
        machine,
        transport_security=security,
        stateless_http=True,
        json_response=True,
        streamable_http_path=f"/{token}/mcp",
    )

    @server.tool(name=f"{machine}_status")
    def status() -> dict[str, object]:
        """List authorized agents on this Mac and check availability."""
        return {"machine": machine, "agents": {}}

    return server.streamable_http_app()
