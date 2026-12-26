"""What the API test is made of: the routes in Calc's source, requests, live streams, checks and the totals.

The tests themselves are in api_test.py.
"""
import http.client
import json
import queue
import re
import select
import socket
import threading
import time
import traceback
from urllib.parse import urlsplit

WORKS, SIGNED_OUT, OTHER, WRONG = "works", "signed out", "somebody else", "wrong input"
CASES = (WORKS, SIGNED_OUT, OTHER, WRONG)  # each route needs a test for each of them
AWAY = "a service is away"


def shown(value):
    return value if isinstance(value, str) else json.dumps(value, ensure_ascii=False, default=repr)


# -- The routes in the source


def balanced(text, start):
    """What is between the bracket at `start` and the one that closes it. Brackets in strings don't count."""
    depth, i = 0, start
    while i < len(text):
        if text[i] == '"':
            i += 1
            while text[i] != '"':
                i += 2 if text[i] == "\\" else 1
        elif text[i] in "([{":
            depth += 1
        elif text[i] in ")]}":
            depth -= 1
            if depth == 0:
                return text[start + 1 : i]
        i += 1
    raise SystemExit("The routes can't be read: a bracket is never closed.")


def arguments(text):
    """The arguments of a call, split at its own commas."""
    parts, depth, begin, quoted = [], 0, 0, False
    for i, c in enumerate(text):
        if c == '"' and text[i - 1 : i] != "\\":
            quoted = not quoted
        elif not quoted and c in "([{":
            depth += 1
        elif not quoted and c in ")]}":
            depth -= 1
        elif not quoted and c == "," and depth == 0:
            parts.append(text[begin:i].strip())
            begin = i + 1
    return [p for p in [*parts, text[begin:].strip()] if p]


def routes(source):
    """Every `METHOD /path` that Calc's source registers. A route it can't read stops the test, so none is missed."""
    found = set()
    for file in sorted(source.rglob("*.rs")):
        text = re.sub(r"^\s*//.*$", "", file.read_text(), flags=re.M).split("#[cfg(test)]\nmod ")[0]
        # `both` registers a route for a sheet and for its copies; its own body holds no route of its own.
        helper = re.search(r"\bfn both\b", text)
        if helper:
            body = text.index("{", text.index("->", helper.start()))
            text = text[: helper.start()] + text[body + len(balanced(text, body)) + 2 :]
        prefix = "" if file == source / "lib.rs" else "/v1"
        for call in re.finditer(r"(\.route|\bboth)\s*\(", text):
            args = arguments(balanced(text, call.end() - 1))
            args = args[1:] if call[1] == "both" else args
            path = re.fullmatch(r'"([^"]*)"', args[0])
            methods = re.findall(r"\b(get|post|put|patch|delete)\(", args[1])
            if not path or not methods:
                raise SystemExit(f"{file.name}: this route can't be read: {call[0]}{args[0]}")
            paths = [path[1]] if call[1] == ".route" else ["/sheets/{sheet}" + path[1], "/sheets/{sheet}/copies/{copy}" + path[1]]
            found |= {f"{m.upper()} {prefix}{p}" for m in methods for p in paths}
    if len(found) < 100:
        raise SystemExit(f"Only {len(found)} routes were found in {source}. Is this Calc's source?")
    return found


# -- Requests


class Answer:
    def __init__(self, asked, status, headers, body):
        self.asked, self.status, self.headers, self.body = asked, status, headers, body

    @property
    def text(self):
        return self.body.decode("utf-8", "replace")

    @property
    def json(self):
        try:
            return json.loads(self.body)
        except ValueError:
            return None

    def __getitem__(self, key):
        return self.json[key]

    def short(self):
        error = self.json.get("error") if isinstance(self.json, dict) else None
        if isinstance(error, dict):
            return f"{self.status} {error.get('code')} \"{error.get('message')}\""
        return f"{self.status} {self.headers.get('content-type', '')} {self.text[:160]!r}"


def send(base, method, path, headers, data, timeout=90):
    at = urlsplit(base)
    connection = http.client.HTTPConnection(at.hostname, at.port, timeout=timeout)
    try:
        if data is None or len(data) < 1_000_000:
            connection.request(method, path, data, headers)
        else:  # a server may refuse a large body before it has read all of it, and then nobody reads the rest
            connection.putrequest(method, path)
            for name, value in {**headers, "Content-Length": len(data)}.items():
                connection.putheader(name, value)
            connection.endheaders()
            for i in range(0, len(data), 65536):
                if select.select([connection.sock], [], [], 0 if i else 0.3)[0]:
                    break
                connection.sock.sendall(data[i : i + 65536])
        got = connection.getresponse()
        return got.status, {k.lower(): v for k, v in got.getheaders()}, got.read()
    finally:
        connection.close()


class Person:
    """An account of the stand-in, with its sign-in for Calc."""

    def __init__(self, made):
        self.__dict__.update(made)


class Stream:
    """A live connection. Its events are read in the background and kept, so none is missed."""

    def __init__(self, base, path, headers):
        at = urlsplit(base)
        connection = http.client.HTTPConnection(at.hostname, at.port, timeout=60)
        connection.request("GET", path, headers={"Accept": "text/event-stream", **headers})
        self.socket = connection.sock
        got = connection.getresponse()
        self.status, self.headers = got.status, {k.lower(): v for k, v in got.getheaders()}
        self.body = b"" if got.status == 200 else got.read()
        self.events, self.seen, self.ended = queue.Queue(), [], False
        if got.status == 200:
            threading.Thread(target=self.read, args=(got,), daemon=True).start()

    def read(self, got):
        event = {}
        try:
            while line := got.readline():
                line = line.decode().rstrip("\r\n")
                if not line and event:
                    self.events.put((event.get("event"), json.loads(event.get("data") or "null"), event.get("id")))
                    event = {}
                elif ":" in line[1:]:
                    key, value = line.split(":", 1)
                    event[key] = value.removeprefix(" ")
        except (OSError, ValueError, http.client.HTTPException):
            pass
        self.events.put(None)

    def wait(self, name, fits=lambda data: True, seconds=15):
        """The data of the next event `name` that fits, or None when none came in time. Others are kept in `seen`."""
        until = time.monotonic() + seconds
        while (left := until - time.monotonic()) > 0 and not self.ended:
            try:
                event = self.events.get(timeout=left)
            except queue.Empty:
                break
            if event is None:
                self.ended = True
                break
            self.seen.append(event)
            if event[0] == name and fits(event[1]):
                return event[1]
        return None

    def close(self):
        try:
            self.socket.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


# -- Checks


class Test:
    def __init__(self, calc, stand_in, source):
        self.copies, self.stand_in = calc, stand_in
        self.routes = routes(source)
        self.shapes = [(r, re.compile(re.sub(r"\\\{\w+\\\}", "[^/]+", re.escape(r)))) for r in sorted(self.routes, key=lambda r: r.count("{"))]
        self.covered = {}  # (route, case) -> how many requests
        self.failures, self.checks, self.calls, self.left_out = [], 0, 0, []
        self.lock, self.now = threading.Lock(), ""
        self.origin = None  # where Calc's pages are; read from the first sheet

    def fail(self, line):
        line = " ".join(f"{self.now}: {line}".split())[:700]
        with self.lock:
            if line not in self.failures:
                self.failures.append(line)
                print("FAIL", line, flush=True)

    def that(self, what, true, seen=""):
        """A check of an answer's contents."""
        self.checks += 1
        if not true:
            self.fail(f"{what}. Seen: {shown(seen)}")
        return bool(true)

    def same(self, what, seen, expected):
        return self.that(f"{what} should be {json.dumps(expected, ensure_ascii=False, default=repr)}", seen == expected, seen)

    def has(self, what, seen, **expected):
        """That an object holds these values."""
        for key, value in expected.items():
            self.same(f"{what}: {key}", (seen or {}).get(key), value)

    def route(self, method, path):
        path = f"{method} {path.split('?')[0]}"
        return next((r for r, shape in self.shapes if shape.fullmatch(path)), None)

    def call(self, who, request, status=200, code=None, *, body=None, raw=None, headers=None, copy=None, case=None, quiet=False):
        """One request, to the copies of Calc by turns, and its check: the status, and for errors the code and Calc's own
        shape. `case` says what the request tests; without it, that follows from what is expected."""
        method, path = request.split(" ", 1)
        with self.lock:
            self.calls += 1
            at = self.copies[(self.calls if copy is None else copy) % len(self.copies)]
        given = dict(headers or {})
        if who is not None:
            given["Authorization"] = "Bearer " + (who if isinstance(who, str) else who.token)
        data = raw
        if body is not None:
            data = json.dumps(body).encode()
            given.setdefault("Content-Type", "application/json")
        sent = "" if data is None else f" {data[:120].decode('utf-8', 'replace')}{'…' if len(data) > 120 else ''}"
        asked = f"{method} {path}{sent}"
        try:
            answer = Answer(asked, *send(at, method, path, given, data))
        except (OSError, http.client.HTTPException) as e:
            self.fail(f"{asked} -> no answer ({type(e).__name__}: {e})")
            raise
        if quiet:
            return answer
        case = case or (WORKS if status < 300 else SIGNED_OUT if status == 401 else WRONG)
        route = self.route(method, path)
        with self.lock:
            self.covered[route, case] = self.covered.get((route, case), 0) + 1
        self.checks += 1
        wanted = f"{status} {code or ''}".strip()
        error = answer.json.get("error") if isinstance(answer.json, dict) else None
        if answer.status != status or (code and isinstance(error, dict) and error.get("code") != code):
            self.fail(f"({case}) {asked} -> {answer.short()}, expected {wanted}")
        elif status >= 400 and not (isinstance(error, dict) and all(isinstance(error.get(k), str) for k in ("code", "message", "hint"))):
            self.fail(f"({case}) {route or asked} -> {answer.short()}, which isn't Calc's error shape {{\"error\":{{code,message,hint}}}}; asked: {asked}")
        return answer

    def stream(self, who, path, headers=None, copy=None, status=200, case=None):
        """Opens a live connection. A refusal is checked like any other answer."""
        with self.lock:
            self.calls += 1
            at = self.copies[(self.calls if copy is None else copy) % len(self.copies)]
        given = dict(headers or {})
        if who is not None:
            given["Authorization"] = "Bearer " + who.token
        stream = Stream(at, path, given)
        route, case = self.route("GET", path), case or (WORKS if status == 200 else SIGNED_OUT if status == 401 else WRONG)
        self.covered[route, case] = self.covered.get((route, case), 0) + 1
        self.same(f"({case}) GET {path}: status", stream.status, status)
        if status == 200:
            self.that(f"GET {path} is an event stream", stream.headers.get("content-type", "").startswith("text/event-stream"), stream.headers)
        return stream

    def stand(self, request, body=None):
        method, path = request.split(" ", 1)
        status, _, data = send(self.stand_in, method, path, {"Content-Type": "application/json"}, json.dumps(body).encode() if body is not None else None)
        if status >= 300:
            raise RuntimeError(f"the stand-in answered {status} to {request}: {data[:200]!r}")
        return json.loads(data) if data else None

    def until(self, what, look, seconds=20):
        """Waits for something that happens a moment later, and answers it."""
        end = time.monotonic() + seconds
        while not (found := look()):
            if time.monotonic() > end:
                self.that(f"{what} (waited {seconds} s)", False)
                return None
            time.sleep(0.2)
        self.checks += 1
        return found

    def part(self, name, run, *args):
        """One part of the test. When it can't go on, the others still run."""
        self.now = name
        try:
            run(self, *args)
        except Exception as e:  # noqa: BLE001 - whatever it is, it is one line and the rest goes on
            here = [f for f in traceback.extract_tb(e.__traceback__) if f.filename.endswith("api_test.py")][-1:]
            self.fail(f"the rest of this part did not run: {type(e).__name__} {e} (line {here[0].lineno if here else '?'})")

    def totals(self, needless):
        """Fails for each route without a test, then prints the totals. `needless`: {(route or its end, case): why}."""
        self.now = "routes"
        skipped = {}
        for route in sorted(self.routes, key=lambda r: r.split(" ")[::-1]):
            for case in CASES:
                why = needless.get((route, case))
                if (route, case) in self.covered:
                    if why:
                        self.fail(f"{route} has a test for \"{case}\", so it needs no reason against one")
                elif why:
                    skipped.setdefault(why, []).append(f"{route} ({case})")
                else:
                    self.fail(f"{route} has no test for \"{case}\"")
        for route, case in needless:
            if route not in self.routes:
                self.fail(f"{route} isn't a route any more, but the list of exceptions has it")
        return skipped
