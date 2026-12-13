import hashlib
import json
import re
import secrets
import sqlite3
import time
from contextlib import closing, contextmanager
from html import escape

from mcp.server.auth.provider import (
    AccessToken,
    AuthorizationCode,
    AuthorizeError,
    RefreshToken,
    RegistrationError,
    TokenError,
    construct_redirect_uri,
)
from mcp.shared.auth import OAuthClientInformationFull, OAuthToken
from starlette.responses import HTMLResponse, RedirectResponse, Response

SCOPES = ["read", "send"]
PRIVATE = {
    "Cache-Control": "no-store",
    "Referrer-Policy": "same-origin",
    "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
}


@contextmanager
def storage(path):
    with closing(sqlite3.connect(path / "oauth.sqlite")) as db, db:
        db.execute(
            "CREATE TABLE IF NOT EXISTS grants(kind TEXT, digest TEXT PRIMARY KEY, expires REAL, data TEXT)"
        )
        yield db


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def save(db, kind, expires, **data):
    value = secrets.token_urlsafe(32)
    db.execute(
        "INSERT INTO grants VALUES (?,?,?,?)",
        (kind, digest(value), expires, json.dumps(data)),
    )
    return value


def lookup(db, kind, value, consume=False):
    query = "DELETE FROM grants" if consume else "SELECT data FROM grants"
    query += " WHERE kind=? AND digest=? AND expires>?"
    if consume:
        query += " RETURNING data"
    row = db.execute(query, (kind, digest(value), time.time())).fetchone()
    return json.loads(row[0]) if row else None


def pair(path, send=False):
    with storage(path) as db:
        db.execute("DELETE FROM grants WHERE kind='pair'")
        return save(db, "pair", time.time() + 300, send=send)


def revoke(path):
    with storage(path) as db:
        db.execute("DELETE FROM grants")


class Provider:
    def __init__(self, path, issuer, client_id, callback):
        self.path = path
        self.issuer = issuer
        self.resource = issuer + "/mcp"
        self.client = OAuthClientInformationFull(
            client_id=client_id,
            redirect_uris=[callback],
            scope=" ".join(SCOPES),
            token_endpoint_auth_method="none",
        )
        self.pending = {}

    async def get_client(self, client_id):
        if client_id == self.client.client_id:
            return self.client
        with storage(self.path) as db:
            data = lookup(db, "client", client_id)
            if data:
                return self.client.model_copy(
                    update={"client_id": client_id, "scope": data["scope"]}
                )

    async def register_client(self, client_info):
        if client_info.redirect_uris != self.client.redirect_uris:
            raise RegistrationError("invalid_redirect_uri")
        if client_info.token_endpoint_auth_method != "none":
            raise RegistrationError("invalid_client_metadata")
        with storage(self.path) as db:
            db.execute("DELETE FROM grants WHERE expires<=?", (time.time(),))
            if (
                db.execute(
                    "SELECT COUNT(*) FROM grants WHERE kind='client'"
                ).fetchone()[0]
                >= 256
            ):
                raise RegistrationError("invalid_client_metadata")
            db.execute(
                "INSERT INTO grants VALUES ('client',?,?,?)",
                (
                    digest(client_info.client_id),
                    time.time() + 31 * 86400,
                    json.dumps({"scope": client_info.scope}),
                ),
            )

    async def authorize(self, client, params):
        scopes = params.scopes or client.scope.split()
        if (
            params.resource != self.resource
            or not params.state
            or not params.redirect_uri_provided_explicitly
            or "read" not in scopes
            or not re.fullmatch(r"[A-Za-z0-9_-]{43}", params.code_challenge)
        ):
            raise AuthorizeError(
                "invalid_request", "Check resource, state, callback, scope and PKCE"
            )
        now = time.time()
        self.pending = {k: v for k, v in self.pending.items() if v[0] > now}
        if len(self.pending) >= 100:
            raise AuthorizeError("temporarily_unavailable")
        ticket = secrets.token_urlsafe(32)
        self.pending[ticket] = (now + 300, client.client_id, params, scopes)
        return f"{self.issuer}/approve/{ticket}"

    async def approve(self, request):
        ticket = request.path_params["ticket"]
        pending = self.pending.get(ticket)
        if not pending or pending[0] <= time.time():
            return Response(status_code=403)
        _, client_id, params, scopes = pending
        sending = "send" in scopes
        if request.method == "GET":
            rights = (
                "화면 읽기 및 기존 대화에 작업 지시 전송" if sending else "화면 읽기"
            )
            if sending and not params.scopes:
                rights = (
                    "화면 읽기 · 전송용 코드로 승인하면 기존 대화에 작업 지시도 전송"
                )
            return HTMLResponse(
                f"""<!doctype html><html lang="ko"><meta charset="utf-8">
            <title>Herdr MCP</title><h1>Herdr MCP 연결 승인</h1>
            <p>{escape(str(params.redirect_uri))}</p><p>{rights}</p>
            <p>직접 시작한 연결에만 맥에서 발급한 5분짜리 코드를 입력하세요.</p>
            <form method="post"><input type="password" name="key" autocomplete="off" required>
            <button>승인</button></form></html>""",
                headers=PRIVATE,
            )
        if request.headers.get("origin") != self.issuer:
            return Response(status_code=403)
        key = (await request.form()).get("key", "")
        with storage(self.path) as db:
            db.execute("BEGIN IMMEDIATE")
            approval = lookup(db, "pair", key)
            if approval and not approval["send"] and not params.scopes:
                scopes = ["read"]
                sending = False
            if (
                not approval
                or (sending and not approval["send"])
                or not self.pending.pop(ticket, None)
            ):
                return Response(status_code=403)
            db.execute(
                "DELETE FROM grants WHERE kind IN ('pair','code','access','refresh') OR expires<=?",
                (time.time(),),
            )
            expires = time.time() + 60
            code = save(
                db,
                "code",
                expires,
                client_id=client_id,
                code_challenge=params.code_challenge,
                redirect_uri=str(params.redirect_uri),
                redirect_uri_provided_explicitly=True,
                resource=self.resource,
                scopes=scopes,
                expires_at=expires,
            )
        location = construct_redirect_uri(
            str(params.redirect_uri), code=code, state=params.state
        )
        return RedirectResponse(location, status_code=303, headers=PRIVATE)

    async def load_authorization_code(self, client, authorization_code):
        with storage(self.path) as db:
            data = lookup(db, "code", authorization_code)
            if data and data["resource"] == self.resource:
                return AuthorizationCode(code=authorization_code, **data)

    def exchange(self, kind, credential, client, scopes):
        with storage(self.path) as db:
            data = lookup(db, kind, credential, True)
            if (
                not data
                or data["client_id"] != client.client_id
                or data["resource"] != self.resource
                or "read" not in scopes
            ):
                raise TokenError("invalid_grant")
            now = int(time.time())
            expiry = now + 30 * 86400 if kind == "code" else data["expires_at"]
            if kind == "code":
                db.execute(
                    "UPDATE grants SET expires=? WHERE kind='client' AND digest=?",
                    (now + 31 * 86400, digest(client.client_id)),
                )
            db.execute("DELETE FROM grants WHERE expires<=?", (now,))
            info = {
                "client_id": client.client_id,
                "scopes": scopes,
                "resource": self.resource,
            }
            end = min(expiry, now + 900)
            access = save(db, "access", end, **info, expires_at=end)
            refresh = save(db, "refresh", expiry, **info, expires_at=expiry)
            return OAuthToken(
                access_token=access,
                refresh_token=refresh,
                token_type="Bearer",
                expires_in=end - now,
                scope=" ".join(scopes),
            )

    async def exchange_authorization_code(self, client, authorization_code):
        return self.exchange(
            "code", authorization_code.code, client, authorization_code.scopes
        )

    async def load_refresh_token(self, client, refresh_token):
        with storage(self.path) as db:
            data = lookup(db, "refresh", refresh_token)
            if data and data["resource"] == self.resource:
                return RefreshToken(token=refresh_token, **data)

    async def exchange_refresh_token(self, client, refresh_token, scopes):
        return self.exchange("refresh", refresh_token.token, client, scopes)

    async def load_access_token(self, token):
        with storage(self.path) as db:
            data = lookup(db, "access", token)
            if data and data["resource"] == self.resource:
                return AccessToken(token=token, **data)
