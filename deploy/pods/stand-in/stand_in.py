"""Plays Silicon Accounts, Organizations, Contacts and Ting for tests of Calc's backend. Only Python's standard library.

    python stand_in.py serve [PORT]                    all four services on one port (default 9000)
    python stand_in.py forward PORT=HOST:PORT [...]    passes 127.0.0.1:PORT on to another container
    python stand_in.py check                           starts it on a free port and tries every call

Everything lives in memory and the signing key is made at start: nothing here is, or looks like, a real account.
The calls under /test/ exist only here; README.md lists them. Never put this next to a real service.
"""

import asyncio
import base64
import hashlib
import itertools
import json
import os
import queue
import re
import secrets
import signal
import socket
import struct
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

APP = os.environ.get("STAND_IN_APP_ID", "calc")
SECRET = os.environ.get("STAND_IN_APP_SECRET", "sa_app_stand_in")
# What Accounts calls itself in its tokens. Not its address, as with the real one.
ISSUER = "https://accounts.stand-in.example"
BACKEND = "https://backend.accounts.stand-in.example"
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
)


# ---- Ed25519 (RFC 8032), which signs the tokens. Slow and not hardened: for keys that live as long as a test. ----

P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, -1, P) % P
BASE_Y = 4 * pow(5, -1, P) % P
BASE_X = 15112221349535400772501151409588531511454012693041857206046113283949847762202
BASE = (BASE_X, BASE_Y, 1, BASE_X * BASE_Y % P)


def _add(a, b):
    e1, e2 = (a[1] - a[0]) * (b[1] - b[0]) % P, (a[1] + a[0]) * (b[1] + b[0]) % P
    c, d = 2 * a[3] * b[3] * D % P, 2 * a[2] * b[2] % P
    e, f, g, h = e2 - e1, d - c, d + c, e2 + e1
    return e * f % P, g * h % P, f * g % P, e * h % P


def _times(n, point):
    total = (0, 1, 1, 0)
    while n:
        if n & 1:
            total = _add(total, point)
        point = _add(point, point)
        n >>= 1
    return total


def _pack(point):
    inverse = pow(point[2], -1, P)
    x, y = point[0] * inverse % P, point[1] * inverse % P
    return (y | (x & 1) << 255).to_bytes(32, "little")


class SigningKey:
    def __init__(self):
        digest = hashlib.sha512(secrets.token_bytes(32)).digest()
        self.scalar = int.from_bytes(digest[:32], "little") & ((1 << 254) - 8) | (1 << 254)
        self.prefix = digest[32:]
        self.public = _pack(_times(self.scalar, BASE))
        self.kid = "stand-in-" + secrets.token_hex(4)

    def sign(self, message):
        def number(*parts):
            return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little") % L

        r = number(self.prefix, message)
        start = _pack(_times(r, BASE))
        return start + ((r + number(start, self.public, message) * self.scalar) % L).to_bytes(32, "little")


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


# ---- What the services know. ----


class Refused(Exception):
    def __init__(self, status, code, message="The stand-in refused this."):
        super().__init__(message)
        self.status, self.body = status, {"error": {"code": code, "message": message, "hint": ""}}


class World:
    def __init__(self):
        self.lock = threading.RLock()
        self.key = SigningKey()
        self.stranger = SigningKey()  # signs the tokens that must be refused
        self.accounts = {}  # uuid: account
        self.tokens = {}  # token: {"uuid", "exp", "aud", "revoked", "type"}
        self.proofs = {}  # proof: {"app", "scopes", "user"}
        self.organizations = {}  # name: {"org", "name", "members": {uuid: admin}, "teams": [...]}
        self.actions = {}  # Idempotency-Key: (body, answer)
        self.books = {}  # uuid: [contact]
        self.grants = {}  # id: Ting subscription
        self.refused = {}  # account that turned the app off: how many tings for it were refused
        self.tings = []  # every ting that was accepted, with how often it came
        self.receivers = {}  # session: WebSocket
        self.feeds = []  # a queue for each service that hears of sign-outs
        self.events = itertools.count(1)
        self.down = set()  # services that answer 503
        self.calls = {}  # "METHOD /path": how often

    # -- Accounts

    def add_account(self, body):
        public_id = body["id"].lower()
        if any(a["id"] == public_id for a in self.accounts.values()):
            raise Refused(409, "taken", "This id exists already.")
        who = str(uuid.uuid4())
        self.accounts[who] = {
            "uuid": who,
            "id": public_id,
            "kind": "silicon" if public_id.startswith("si:") else "carbon",
            "display_name": body.get("display_name", public_id.split(":", 1)[-1].title()),
            "email": body.get("email"),
            "email_verified": body.get("email_verified", True),
        }
        return {**self.accounts[who], "token": self.token({"uuid": who})}

    def token(self, body):
        account = self.accounts.get(body["uuid"])
        if account is None:
            raise Refused(404, "not_found")
        now = int(time.time())
        aud, exp = body.get("aud", APP), now + int(body.get("expires_in", 1800))
        claims = {"iss": body.get("iss", ISSUER), "sub": account["uuid"], "aud": aud, "exp": exp, "iat": now - 1}
        if body.get("type", "access") == "access":
            claims |= {
                "nbf": now - 1,
                "jti": secrets.token_hex(8),
                "mid": f"{aud}:{account['uuid']}",
                "fid": str(uuid.uuid4()),
                "kind": account["kind"],
                "id": account["id"],
                "scope": "profile email",
            }
        head = {"alg": "EdDSA", "typ": "JWT", "kid": self.key.kid}
        text = ".".join(b64(json.dumps(part).encode()) for part in (head, claims))
        signer = self.stranger if body.get("bad_signature") else self.key
        token = f"{text}.{b64(signer.sign(text.encode()))}"
        self.tokens[token] = {"uuid": account["uuid"], "exp": exp, "aud": aud, "revoked": False, "type": body.get("type", "access")}
        return token

    def bearer(self, headers):
        """The account behind an access token that is still good, or None."""
        scheme, _, token = (headers.get("Authorization") or "").partition(" ")
        return self.active(token.strip()) if scheme.lower() == "bearer" else None

    def active(self, token):
        known = self.tokens.get(token)
        if known is None or known["revoked"] or known["exp"] <= time.time() or known["aud"] != APP or known["type"] != "access":
            return None
        return self.accounts.get(known["uuid"])

    def summary(self, account):
        shown = {k: account[k] for k in ("uuid", "id", "kind", "display_name")}
        return {**shown, "pfp_url": f"https://photos.stand-in.example/{account['uuid']}", "status": "active"}

    def named(self, public_id):
        return next((a for a in self.accounts.values() if a["id"] == public_id.lower()), None)

    def issue_proof(self, kind, body):
        app, scopes = body.get("receiving_app"), body.get("scopes") or []
        if not app or not scopes:
            raise Refused(422, "invalid_field")
        user = None
        if kind == "user-verification":
            account = self.active(body.get("subject_token", ""))
            if account is None:
                raise Refused(401, "invalid_token")
            user = {"uuid": account["uuid"], "id": account["id"], "kind": account["kind"]}
        proof = "sap_" + secrets.token_hex(16)
        self.proofs[proof] = {"app": app, "scopes": scopes, "user": user}
        ends = int(time.time()) + int(body.get("access_ttl_seconds") or 1800)
        return {
            "proof_id": str(uuid.uuid4()),
            "kind": kind.replace("-", "_"),
            "proof_token": proof,
            "expires_at": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(ends)),
            "issuing_app": APP,
            "receiving_app": app,
            "user": user,
            "scopes": scopes,
        }

    def proven(self, proof, app, scope):
        known = self.proofs.get(proof)
        if known is None or known["app"] != app or scope not in known["scopes"]:
            raise Refused(403, "invalid_proof", f"This needs a proof for {app} with {scope}.")
        return known["user"]

    # -- Organizations

    def organization(self, name, who):
        found = self.organizations.get(name)
        if found is None or who["uuid"] not in found["members"]:
            raise Refused(404, "not_found")
        return found

    def context(self, who):
        mine = [o for o in self.organizations.values() if who["uuid"] in o["members"]]
        groups, targets = [], []
        for o in mine:
            groups.append(f"organization:{o['org']}")
            targets.append({"type": "organization", "id": o["org"], "org_id": o["org"], "name": o["name"]})
            for team in o["teams"]:
                targets.append({"type": "team", "id": f"{o['org']}/{team['id']}", "org_id": o["org"], "name": team["name"]})
                if who["uuid"] in team["members"]:
                    groups.append(f"team:{o['org']}/{team['id']}")
        return {
            "account_uuid": who["uuid"],
            "organizations": [
                {"org_id": o["org"], "name": o["name"], "capabilities": {"admin": o["members"][who["uuid"]]}} for o in mine
            ],
            "groups": groups,
            "share_targets": targets,
        }

    def organization_detail(self, name, who):
        o = self.organization(name, who)
        return {
            "org": {"org_id": o["org"], "name": o["name"]},
            "members": [{**self.summary(self.accounts[m]), "removed_at": None} for m in o["members"]],
            "teams": o["teams"],
            "capabilities": {"admin": o["members"][who["uuid"]]},
        }

    def organization_action(self, name, who, key, body):
        o = self.organization(name, who)
        if not o["members"][who["uuid"]]:
            raise Refused(403, "not_allowed", "Only an administrator can do this.")
        if not key:
            raise Refused(400, "invalid_request", "Idempotency-Key is missing.")
        if key in self.actions:
            seen, answer = self.actions[key]
            if seen != body:
                raise Refused(409, "conflict", "This key was used for something else.")
            return answer
        kind = body.get("action")
        if kind == "team_create" and body.get("name"):
            team = {"id": secrets.token_hex(4), "name": body["name"], "members": []}
            o["teams"].append(team)
            answer = {"team": dict(team)}
        elif kind in ("team_member_add", "team_member_remove"):
            team = next((t for t in o["teams"] if t["id"] == body.get("team")), None)
            if team is None or body.get("member") not in o["members"]:
                raise Refused(404, "not_found")
            team["members"] = [m for m in team["members"] if m != body["member"]]
            team["members"] += [body["member"]] if kind == "team_member_add" else []
            answer = {"team": dict(team)}
        else:
            raise Refused(422, "invalid_field", "The stand-in doesn't know this action.")
        self.actions[key] = (body, answer)
        return answer

    # -- Contacts

    def save_contact(self, owner, body):
        account = self.accounts.get(body.get("id") or body.get("uuid") or "")
        if account is None:
            raise Refused(404, "not_found")
        book = self.books.setdefault(owner, [])
        if any(c["account"]["uuid"] == account["uuid"] for c in book):
            raise Refused(409, "conflict", "This contact exists already.")
        contact = {
            "account": self.summary(account),
            "name": body["name"],
            "trust": body.get("trust", 1),
            "blocked": body.get("blocked", False),
            "email": body.get("email"),
            "photo_id": str(uuid.uuid4()) if body.get("photo") else None,
        }
        book.append(contact)
        return contact

    # -- Ting

    def take_ting(self, proof, text):
        self.proven(proof, "ting", "tings.send")
        body = json.loads(text)
        target = body.get("for") or body.get("session_id")
        if not target or not body.get("key") or ("for" in body and target not in self.accounts):
            raise Refused(422, "unknown_recipient" if target else "invalid_ting")
        if any(g["for"] == target and not g["active"] for g in self.grants.values()):
            self.refused[target] = self.refused.get(target, 0) + 1
            raise Refused(403, "recipient_not_registered", "This account turned the app off.")
        same = next((t for t in self.tings if t["body"]["key"] == body["key"]), None)
        if same:
            same["times"] += 1
            if same["body"] != body:
                raise Refused(409, "idempotency_conflict")
        else:
            same = {"id": "ting_" + secrets.token_hex(8), "times": 1, "body": body}
            self.tings.append(same)
        if "session_id" in body:
            receiver = self.receivers.get(body["session_id"])
            if receiver is None:
                raise Refused(410, "session_gone")
            receiver.send({"op": "tings", "session_id": body["session_id"], "tings": [{**body, "id": same["id"]}]})
        return {
            "op": "accepted",
            "id": same["id"],
            "created_at": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime()),
            "status": "accepted",
            "key": body["key"],
            "silent": False,
        }


class WebSocket:
    """As much of RFC 6455 as Ting's protocol needs: whole text messages, pings and closing."""

    def __init__(self, handler):
        key = handler.headers.get("Sec-WebSocket-Key", "")
        accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        handler.wfile.write(
            f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode()
        )
        handler.wfile.flush()
        self.input, self.output, self.lock = handler.rfile, handler.wfile, threading.Lock()

    def frame(self, kind, data):
        size = len(data)
        length = bytes([size]) if size < 126 else b"\x7e" + struct.pack(">H", size) if size < 65536 else b"\x7f" + struct.pack(">Q", size)
        with self.lock:
            self.output.write(bytes([0x80 | kind]) + length + data)
            self.output.flush()

    def send(self, value):
        try:
            self.frame(1, json.dumps(value).encode())
        except OSError:
            pass  # it left; its own thread notices

    def receive(self):
        """The next message, or None when the other side is gone."""
        whole = b""
        while True:
            head = self.input.read(2)
            if len(head) < 2:
                return None
            size = head[1] & 127
            if size > 125:
                size = struct.unpack(*((">H", self.input.read(2)) if size == 126 else (">Q", self.input.read(8))))[0]
            mask = self.input.read(4) if head[1] & 128 else b"\0\0\0\0"
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(self.input.read(size)))
            kind = head[0] & 15
            if kind == 8:
                self.frame(8, data[:2])
                return None
            if kind == 9:
                self.frame(10, data)
            elif kind in (0, 1):
                whole += data
                if head[0] & 128:
                    return json.loads(whole)


# ---- HTTP. ----

UUID = r"([0-9a-f-]{36})"
ROUTES = []


def route(service, method, path):
    def add(function):
        ROUTES.append((service, method, re.compile(path + r"\Z"), function))
        return function

    return add


@route("accounts", "GET", r"/\.well-known/jwks\.json")
def jwks(w, r):
    return {"keys": [{"kty": "OKP", "crv": "Ed25519", "x": b64(w.key.public), "kid": w.key.kid, "use": "sig", "alg": "EdDSA"}]}


@route("accounts", "GET", r"/\.well-known/openid-configuration")
def discovery(w, r):
    return {
        "issuer": ISSUER,
        "authorization_endpoint": f"{ISSUER}/authorize",
        "token_endpoint": f"{BACKEND}/v1/oauth/token",
        "userinfo_endpoint": f"{BACKEND}/v1/userinfo",
        "introspection_endpoint": f"{BACKEND}/v1/oauth/introspect",
        "revocation_endpoint": f"{BACKEND}/v1/oauth/revoke",
        "jwks_uri": f"{BACKEND}/.well-known/jwks.json",
    }


@route("accounts", "POST", r"/v1/oauth/introspect")
def introspect(w, r):
    r.app()
    token = (parse_qs(r.body.decode()).get("token") or [""])[0]
    account = w.active(token)
    if account is None:
        return {"active": False}
    known = w.tokens[token]
    return {
        "active": True,
        "sub": account["uuid"],
        "aud": APP,
        "client_id": APP,
        "token_type": "access_token",
        "exp": known["exp"],
        "iss": ISSUER,
        "kind": account["kind"],
        "id": account["id"],
    }


@route("accounts", "POST", r"/v1/events/ack")
def acknowledge(w, r):
    r.app()
    return {}


@route("accounts", "POST", r"/v1/oauth/revoke")
def revoke(w, r):
    r.app()
    known = w.tokens.get((parse_qs(r.body.decode()).get("token") or [""])[0])
    if known:
        known["revoked"] = True
    return {}


@route("accounts", "GET", r"/v1/userinfo")
def userinfo(w, r):
    account = r.someone()
    return {
        **w.summary(account),
        "sub": account["uuid"],
        "membership_id": f"{APP}:{account['uuid']}",
        "email": account["email"],
        "email_verified": bool(account["email"] and account["email_verified"]),
    }


@route("accounts", "GET", r"/v1/accounts/by-id/([^/]+)")
def by_id(w, r, public_id):
    r.app()
    account = w.named(public_id)
    if account is None:
        raise Refused(404, "not_found", "No such account.")
    return w.summary(account)


@route("accounts", "GET", r"/v1/accounts/([^/]+)")
def by_uuid(w, r, who):
    r.app()
    if who not in w.accounts:
        raise Refused(404, "not_found", "No such account.")
    return w.summary(w.accounts[who])


@route("accounts", "POST", r"/v1/proofs/(user-verification|app-verification)")
def proofs(w, r, kind):
    r.app()
    return w.issue_proof(kind, r.json())


@route("organizations", "GET", rf"/v1/integrations/{APP}/me")
def org_me(w, r):
    return w.context(r.someone())


@route("organizations", "GET", rf"/v1/integrations/{APP}/orgs/([^/]+)")
def org_detail(w, r, name):
    return w.organization_detail(name, r.someone())


@route("organizations", "POST", rf"/v1/integrations/{APP}/orgs/([^/]+)/actions")
def org_action(w, r, name):
    return w.organization_action(name, r.someone(), r.headers.get("Idempotency-Key"), r.json())


@route("contacts", "GET", r"/v1/contacts")
def contacts(w, r):
    book = w.books.get(r.proof("silicon-contacts", "contacts.read")["uuid"], [])
    offset, limit = int(r.query.get("offset", 0)), int(r.query.get("limit", 25))
    return {"items": book[offset : offset + limit], "total": len(book), "offset": offset, "limit": limit}


@route("contacts", "POST", r"/v1/contacts")
def contact_save(w, r):
    return w.save_contact(r.proof("silicon-contacts", "contacts.write")["uuid"], r.json())


@route("contacts", "GET", r"/v1/contacts/([^/]+)")
def contact_one(w, r, who):
    book = w.books.get(r.proof("silicon-contacts", "contacts.read")["uuid"], [])
    found = next((c for c in book if c["account"]["uuid"] == who), None)
    if found is None:
        raise Refused(404, "not_found")
    return found


@route("contacts", "GET", r"/v1/lookup")
def contact_lookup(w, r):
    r.proof("silicon-contacts", "contacts.read")
    account = w.named(r.query.get("q", ""))
    if account is None:
        raise Refused(404, "not_found")
    return w.summary(account)


@route("contacts", "GET", r"/v1/photos/([^/]+)")
def contact_photo(w, r, photo):
    book = w.books.get(r.proof("silicon-contacts", "contacts.read")["uuid"], [])
    if not any(c["photo_id"] == photo for c in book):
        raise Refused(404, "not_found")
    return PNG


def grant_shown(grant):
    return {k: grant[k] for k in ("id", "app_id", "for", "active")}


@route("ting", "POST", r"/v1/subscriptions")
def ting_register(w, r):
    user, body = r.proof("ting", "subscriptions.register", "Bearer"), r.json()
    if user is None or body.get("for") != user["uuid"] or body.get("app_id") != APP:
        raise Refused(403, "not_allowed")
    grant = next((g for g in w.grants.values() if g["for"] == user["uuid"]), None)
    if grant is None:
        grant = {"id": "sub_" + secrets.token_hex(8), "app_id": APP, "for": user["uuid"]}
        w.grants[grant["id"]] = grant
    grant["active"] = True
    return grant_shown(grant)


@route("ting", "POST", r"/v1/subscriptions/query")
def ting_query(w, r):
    r.proof("ting", "subscriptions.read", "Bearer")
    wanted = r.json().get("for")
    return {"items": [grant_shown(g) for g in w.grants.values() if g["for"] == wanted], "next_cursor": None}


@route("ting", "POST", r"/v1/subscriptions/revoke")
def ting_revoke(w, r):
    r.proof("ting", "subscriptions.revoke", "Bearer")
    grant = w.grants.get(r.json().get("id"))
    if grant is None:
        raise Refused(404, "not_found")
    grant["active"] = False
    return grant_shown(grant)


# Only for tests, and only here.


@route("test", "GET", r"/test/health")
def test_health(w, r):
    return {"ok": True}


@route("test", "POST", r"/test/accounts")
def test_account(w, r):
    return w.add_account(r.json())


@route("test", "POST", r"/test/tokens")
def test_token(w, r):
    return {"token": w.token(r.json())}


@route("test", "POST", r"/test/sign-out")
def test_sign_out(w, r):
    body = r.json()
    ended = [t for t, known in w.tokens.items() if t == body.get("token") or known["uuid"] == body.get("uuid")]
    for token in ended:
        w.tokens[token]["revoked"] = True
    for account in {w.tokens[t]["uuid"] for t in ended}:
        for feed in w.feeds:
            feed.put(f'event: signed_out\ndata: {{"account_uuid": "{account}"}}\nid: {next(w.events)}\n\n')
    return {"ended": len(ended)}


@route("test", "POST", r"/test/organizations")
def test_organization(w, r):
    """Members are {uuid: is an administrator}. Sending the same name again replaces it."""
    body = r.json()
    w.organizations[body["org"]] = {
        "org": body["org"],
        "name": body.get("name", body["org"].title()),
        "members": body["members"],
        "teams": body.get("teams", []),
    }
    return {"ok": True}


@route("test", "POST", r"/test/contacts")
def test_contact(w, r):
    body = r.json()
    return w.save_contact(body["owner"], body)


@route("test", "GET", r"/test/tings")
def test_tings(w, r):
    return {"tings": w.tings, "receivers": len(w.receivers), "refused": w.refused}


@route("test", "GET", r"/test/calls")
def test_calls(w, r):
    return w.calls


@route("test", "POST", r"/test/down")
def test_down(w, r):
    """Names of services that answer 503 from now on: accounts, organizations, contacts, ting. [] ends it."""
    w.down = set(r.json()["services"])
    return {"down": sorted(w.down)}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True
    wbufsize = -1
    world = None

    def log_message(self, *args):
        pass

    def handle_one(self):
        url = urlsplit(self.path)
        path = unquote(url.path)
        self.query = {k: v[0] for k, v in parse_qs(url.query).items()}
        self.body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        w = self.world
        if path == "/v1/ws":
            return self.ting_socket()
        if path == "/v1/events/stream":
            return self.sign_outs()
        try:
            for service, method, pattern, function in ROUTES:
                found = pattern.match(path)
                if found and method == self.command:
                    with w.lock:
                        if service != "test":
                            name = f"{method} {re.sub(UUID, '{uuid}', path)}"
                            w.calls[name] = w.calls.get(name, 0) + 1
                        if service in w.down:
                            raise Refused(503, "unavailable")
                        answer = function(w, self, *found.groups())
                    return self.answer(200, answer)
            raise Refused(404, "no_such_call", f"The stand-in has no {self.command} {path}.")
        except Refused as e:
            self.answer(e.status, e.body)
        except (KeyError, ValueError, TypeError, AttributeError) as e:
            self.answer(400, {"error": {"code": "invalid_request", "message": f"{type(e).__name__}: {e}", "hint": ""}})

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = handle_one

    def answer(self, status, body):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "image/png" if isinstance(body, bytes) else "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def json(self):
        value = json.loads(self.body or b"{}")
        if not isinstance(value, dict):
            raise ValueError("send a JSON object")
        return value

    def app(self):
        """Calls that only the app itself may make, with its own secret."""
        if self.headers.get("Authorization") != "Basic " + base64.b64encode(f"{APP}:{SECRET}".encode()).decode():
            raise Refused(401, "invalid_client", "The app's id or secret is wrong.")

    def someone(self):
        account = self.world.bearer(self.headers)
        if account is None:
            raise Refused(401, "invalid_token", "This token is not valid.")
        return account

    def proof(self, app, scope, scheme="Proof"):
        given, _, proof = (self.headers.get("Authorization") or "").partition(" ")
        if given != scheme:
            raise Refused(401, "unauthorized", f"Send Authorization: {scheme} …")
        return self.world.proven(proof.strip(), app, scope)

    def sign_outs(self):
        """Accounts' feed of ended sign-ins. It stays open until Accounts is down or the caller goes away."""
        w, mine = self.world, queue.Queue()
        if "accounts" in w.down:
            return self.answer(503, {"error": {"code": "unavailable", "message": "Accounts is down.", "hint": ""}})
        self.close_connection = True
        with w.lock:
            w.feeds.append(mine)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        event = f"event: reset\ndata: {{}}\nid: {next(w.events)}\n\nevent: ready\ndata: {{}}\n\n"
        try:
            while "accounts" not in w.down:
                self.wfile.write(event.encode())
                self.wfile.flush()
                try:
                    event = mine.get(timeout=1)
                except queue.Empty:
                    event = ": heartbeat\n\n"
        except OSError:
            pass
        finally:
            with w.lock:
                w.feeds.remove(mine)

    def ting_socket(self):
        w, session = self.world, "rcv_" + secrets.token_hex(12)
        if "ting" in w.down or self.headers.get("Upgrade", "").lower() != "websocket":
            return self.answer(503, {"error": {"code": "unavailable", "message": "No WebSocket here now.", "hint": ""}})
        self.close_connection = True
        ws = WebSocket(self)
        ws.send({"op": "ready", "protocol": "v1", "receiver_id": session, "session_id": session})
        try:
            while (message := ws.receive()) is not None:
                request = {"request_id": message.get("request_id")}
                if message.get("op") == "register":
                    w.receivers[session] = ws
                    ws.send({"op": "registered", **request, "session_id": session, "for": None, "app_ids": message["app_ids"]})
                elif message.get("op") == "send":
                    try:
                        with w.lock:
                            answer = w.take_ting(message["proof_token"], message["body"])
                        ws.send({**answer, **request})
                    except Refused as e:
                        ws.send({"op": "error", **request, "error": e.body["error"]})
        except (OSError, ValueError, struct.error):
            pass
        finally:
            w.receivers.pop(session, None)


class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 256

    def handle_error(self, request, client_address):
        if not isinstance(sys.exc_info()[1], OSError):  # a closed connection is nothing to report
            super().handle_error(request, client_address)


def start(port, host="0.0.0.0"):
    Handler.world = World()
    server = Server((host, port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# ---- Passing connections on, so that a container finds the stand-in at 127.0.0.1. ----


async def forward(pairs):
    async def copy(reader, writer):
        try:
            while data := await reader.read(65536):
                writer.write(data)
                await writer.drain()
        except OSError:
            pass
        finally:
            writer.close()

    def passing(host, port):
        async def one(reader, writer):
            try:
                there, back = await asyncio.open_connection(host, port)
            except OSError:
                writer.close()
                return
            await asyncio.gather(copy(reader, back), copy(there, writer))

        return one

    servers = []
    for pair in pairs:
        here, target = pair.split("=")
        host, port = target.rsplit(":", 1)
        servers.append(await asyncio.start_server(passing(host, int(port)), "127.0.0.1", int(here), backlog=256))
    print("forwarding " + ", ".join(pairs), flush=True)
    await asyncio.gather(*(s.serve_forever() for s in servers))


# ---- Trying itself. ----


def check():
    import urllib.error
    import urllib.request

    base = f"http://127.0.0.1:{start(0, '127.0.0.1').server_address[1]}"
    app = "Basic " + base64.b64encode(f"{APP}:{SECRET}".encode()).decode()

    def call(method, path, body=None, auth=None, **headers):
        data = body.encode() if isinstance(body, str) else None if body is None else json.dumps(body).encode()
        headers = {k.replace("_", "-"): v for k, v in headers.items()} | ({"Authorization": auth} if auth else {})
        try:
            with urllib.request.urlopen(urllib.request.Request(base + path, data, headers, method=method)) as answer:
                raw = answer.read()
                return answer.status, raw if answer.headers["Content-Type"] == "image/png" else json.loads(raw)
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read())

    def ok(name, true):
        if not true:
            sys.exit(f"FAILED: {name}")

    # RFC 8032, 7.1, test 1: an empty message.
    key = SigningKey()
    digest = hashlib.sha512(bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")).digest()
    key.scalar, key.prefix = int.from_bytes(digest[:32], "little") & ((1 << 254) - 8) | (1 << 254), digest[32:]
    key.public = _pack(_times(key.scalar, BASE))
    ok("the public key", key.public.hex() == "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
    ok("the signature", key.sign(b"").hex().startswith("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"))

    ada = call("POST", "/test/accounts", {"id": "c:ada", "email": "ada@example.test"})[1]
    bot = call("POST", "/test/accounts", {"id": "si:bot"})[1]
    mine = f"Bearer {ada['token']}"
    ok("discovery", call("GET", "/.well-known/openid-configuration")[1]["issuer"] == ISSUER)
    ok("keys", len(call("GET", "/.well-known/jwks.json")[1]["keys"]) == 1)
    ok("introspect", call("POST", "/v1/oauth/introspect", f"token={ada['token']}", app)[1]["sub"] == ada["uuid"])
    ok("introspect needs the app", call("POST", "/v1/oauth/introspect", f"token={ada['token']}")[0] == 401)
    ok("userinfo", call("GET", "/v1/userinfo", auth=mine)[1]["email"] == "ada@example.test")
    ok("by uuid", call("GET", f"/v1/accounts/{bot['uuid']}", auth=app)[1]["kind"] == "silicon")
    ok("by id", call("GET", "/v1/accounts/by-id/c%3Aada", auth=app)[1]["uuid"] == ada["uuid"])
    ok("nobody", call("GET", "/v1/accounts/by-id/c:nobody", auth=app)[0] == 404)

    call("POST", "/test/organizations", {"org": "studio", "members": {ada["uuid"]: True}})
    ok("organizations", call("GET", f"/v1/integrations/{APP}/me", auth=mine)[1]["groups"] == ["organization:studio"])
    action = f"/v1/integrations/{APP}/orgs/studio/actions"
    team = call("POST", action, {"action": "team_create", "name": "Design"}, mine, Idempotency_Key="a")[1]
    ok("the same key", call("POST", action, {"action": "team_create", "name": "Design"}, mine, Idempotency_Key="a")[1] == team)
    ok("one organization", len(call("GET", f"/v1/integrations/{APP}/orgs/studio", auth=mine)[1]["teams"]) == 1)
    ok("not a member", call("GET", f"/v1/integrations/{APP}/orgs/studio", auth=f"Bearer {bot['token']}")[0] == 404)

    def proof(app_id, scope, user=True):
        body = {"receiving_app": app_id, "scopes": [scope]} | ({"subject_token": ada["token"]} if user else {})
        return call("POST", f"/v1/proofs/{'user' if user else 'app'}-verification", body, app)[1]["proof_token"]

    read, write = (f"Proof {proof('silicon-contacts', s)}" for s in ("contacts.read", "contacts.write"))
    ok("a wrong proof", call("POST", "/v1/contacts", {"id": bot["uuid"], "name": "Bot"}, read)[0] == 403)
    ok("a contact", call("POST", "/v1/contacts", {"id": bot["uuid"], "name": "Bot"}, write)[1]["name"] == "Bot")
    ok("contacts", call("GET", "/v1/contacts", auth=read)[1]["total"] == 1)
    ok("one contact", call("GET", f"/v1/contacts/{bot['uuid']}", auth=read)[0] == 200)
    ok("lookup", call("GET", "/v1/lookup?q=si%3Abot", auth=read)[1]["uuid"] == bot["uuid"])
    photo = call("POST", "/test/contacts", {"owner": ada["uuid"], "uuid": ada["uuid"], "name": "Me", "photo": True})[1]["photo_id"]
    ok("a photo", call("GET", f"/v1/photos/{photo}", auth=read)[1] == PNG)

    grant = call("POST", "/v1/subscriptions", {"app_id": APP, "for": ada["uuid"]}, "Bearer " + proof("ting", "subscriptions.register"))[1]
    reading = "Bearer " + proof("ting", "subscriptions.read", False)
    ok("a subscription", call("POST", "/v1/subscriptions/query", {"for": ada["uuid"]}, reading)[1]["items"] == [grant])
    revoking = "Bearer " + proof("ting", "subscriptions.revoke", False)
    ok("its end", call("POST", "/v1/subscriptions/revoke", {"id": grant["id"]}, revoking)[1]["active"] is False)

    class Client(WebSocket):
        def __init__(self):
            self.socket = socket.create_connection(("127.0.0.1", int(base.rsplit(":", 1)[1])))
            self.input, self.output, self.lock = self.socket.makefile("rb"), self.socket.makefile("wb"), threading.Lock()
            self.output.write(b"GET /v1/ws?protocol=v1 HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a\r\n\r\n")
            self.output.flush()
            while self.input.readline().strip():
                pass

    receiver, sender = Client(), Client()
    session = receiver.receive()["session_id"]
    receiver.send({"op": "register", "request_id": "1", "app_ids": [APP]})
    ok("a receiver", receiver.receive()["op"] == "registered")
    sender.receive()
    sending = proof("ting", "tings.send", False)
    ting = json.dumps({"type": "calc.importFinished", "session_id": session, "key": "k", "data": {}, "metadata": {}})
    sender.send({"op": "send", "request_id": "2", "proof_token": sending, "body": ting})
    ok("an accepted ting", sender.receive()["op"] == "accepted")
    ok("it arrives", receiver.receive()["tings"][0]["key"] == "k")
    sender.send({"op": "send", "request_id": "3", "proof_token": "sap_no", "body": ting})
    ok("a ting without proof", sender.receive()["error"]["code"] == "invalid_proof")
    ok("tings are kept", len(call("GET", "/test/tings")[1]["tings"]) == 1)
    sender.send({"op": "send", "request_id": "4", "proof_token": sending, "body": json.dumps({"type": "calc.sheetShared", "for": ada["uuid"], "key": "off", "data": {}})})
    ok("not to someone who turned it off", sender.receive()["error"]["code"] == "recipient_not_registered" and call("GET", "/test/tings")[1]["refused"] == {ada["uuid"]: 1})

    ok("another app's token", call("GET", "/v1/userinfo", auth="Bearer " + call("POST", "/test/tokens", {"uuid": ada["uuid"], "aud": "x"})[1]["token"])[0] == 401)
    call("POST", "/test/sign-out", {"token": ada["token"]})
    ok("signing out", call("POST", "/v1/oauth/introspect", f"token={ada['token']}", app)[1] == {"active": False})
    call("POST", "/test/down", {"services": ["accounts"]})
    ok("a service that is down", call("GET", "/.well-known/jwks.json")[0] == 503)
    print(f"ok: the stand-in answers all its {len(ROUTES) + 1} calls as expected")


def main(args):
    signal.signal(signal.SIGTERM, lambda *_: os._exit(0))  # as a container's first program it would ignore this
    if args[:1] == ["check"]:
        check()
    elif args[:1] == ["forward"] and args[1:]:
        asyncio.run(forward(args[1:]))
    elif args[:1] in ([], ["serve"]):
        port = int(args[1]) if args[1:] else 9000
        start(port)
        print(f"stand-in for Accounts, Organizations, Contacts and Ting on port {port}", flush=True)
        threading.Event().wait()
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
