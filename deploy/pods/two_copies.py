"""What two-copies.sh checks, one step per call. Runs in a container next to the copies. Only Python's standard library."""

import hashlib
import http.client
import json
import os
import pathlib
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid

PREFIX = os.environ.get("PREFIX", "")
STAND_IN = f"http://{PREFIX}-stand-in:9000"
S3 = f"http://{PREFIX}-s3:9090"
STATE = json.loads(os.environ.get("STATE") or "{}")


def host(copy):
    return f"{PREFIX}-near-{copy}:8080"


def request(method, url, body=None, token=None, headers=None, raw=False, timeout=60):
    data = body if isinstance(body, bytes) else None if body is None else json.dumps(body).encode()
    head = dict(headers or {})
    if data is not None and not isinstance(body, bytes):
        head["content-type"] = "application/json"
    if token:
        head["authorization"] = f"Bearer {token}"
    try:
        with urllib.request.urlopen(urllib.request.Request(url, data, head, method=method), timeout=timeout) as r:
            status, answer = r.status, r.read()
    except urllib.error.HTTPError as e:
        status, answer = e.code, e.read()
    return status, answer if raw else (json.loads(answer) if answer else None)


def calc(copy, method, path, body=None, who="ada", want=(200, 201, 204), **more):
    status, answer = request(method, f"http://{host(copy)}/v1{path}", body, STATE[who]["token"], **more)
    assert status in want, f"{method} {path} on copy {copy}: {status} {answer}"
    return answer


def wait(what, check, seconds=90):
    until = time.time() + seconds
    while True:
        try:
            if check():
                return
        except OSError:
            pass
        assert time.time() < until, f"{what} took longer than {seconds} s"
        time.sleep(0.2)


def ready(copy):
    try:
        return request("GET", f"http://{host(copy)}/readyz", raw=True, timeout=3)[0] == 200
    except OSError:
        return False


def set_cell(copy, sheet, a1, value, who="ada", **more):
    edit = {"edits": [{"type": "set", "tab": 1, "cells": [{"a": a1, "input": str(value)}]}]}
    return calc(copy, "POST", f"/sheets/{sheet}/edits", edit, who, **more)["version"]


def cells(copy, sheet, area, who="ada"):
    return calc(copy, "GET", f"/sheets/{sheet}/tabs/1/cells?range={area}&format=values", who=who)["values"]


def new_sheet(copy, title):
    return calc(copy, "POST", "/sheets", {"title": title})["id"]


class Viewer(threading.Thread):
    """Watches a sheet as a page does: when its stream ends it opens a new one from the last version it saw."""

    def __init__(self, sheet, copies, since=0, who="ada"):
        super().__init__(daemon=True)
        self.sheet, self.copies, self.last, self.who = sheet, copies, since, who
        self.events, self.opened, self.over = [], 0, False

    def run(self):
        while not self.over:
            pause = 0.5
            try:
                pick = next((c for c in self.copies if ready(c)), None)
                if pick is None:
                    raise OSError("no copy is ready")
                url = f"http://{host(pick)}/v1/sheets/{self.sheet}/events?since={self.last}"
                req = urllib.request.Request(url, headers={"authorization": f"Bearer {STATE[self.who]['token']}"})
                with urllib.request.urlopen(req, timeout=40) as stream:
                    self.opened += 1
                    name = None
                    for line in stream:
                        line = line.decode().rstrip("\n")
                        if line.startswith("event:"):
                            name = line[6:].strip()
                        elif line.startswith("data:"):
                            data = json.loads(line[5:])
                            self.events.append((name, data))
                            if name == "change":
                                self.last = data["version"]
                            if name == "closing":
                                pause = data["retry_ms"] / 1000
                        if self.over:
                            return
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(pause)

    def versions(self):
        return [d["version"] for n, d in self.events if n == "change"]

    def seen(self, name):
        return [d for n, d in self.events if n == name]


# ---- the steps ----


def wait_for_services():
    wait("the stand-in", lambda: request("GET", f"{STAND_IN}/test/health", raw=True)[0] == 200)
    wait("S3", lambda: request("PUT", f"{S3}/calc-files", b"", raw=True)[0] in (200, 409))
    time.sleep(2)


def wait_for_copies(*copies):
    for copy in copies:
        wait(f"copy {copy}", lambda: ready(copy))


def start(*copies):
    wait_for_copies(*copies)
    for name in ("ada", "bob"):
        account = request("POST", f"{STAND_IN}/test/accounts", {"id": f"c:{name}", "display_name": name.title(), "email": f"{name}@example.com"})[1]
        STATE[name] = {"uuid": account["uuid"], "token": account["token"]}
    calc(copies[-1], "GET", "/me", who="bob")
    STATE["sheet"] = new_sheet(1, "Shared")
    calc(1, "POST", f"/sheets/{STATE['sheet']}/sharing", {"invite": ["c:bob"], "role": "editor"})
    print(json.dumps(STATE))


def save():
    sheet, rounds = STATE["sheet"], 200
    slowest = []
    for n in range(rounds):
        writer, reader = (1, 2) if n % 2 == 0 else (2, 1)
        set_cell(writer, sheet, "A1", n)
        began = time.time()
        found = cells(reader, sheet, "A1", who="bob")
        slowest.append(time.time() - began)
        assert found == [[n]], f"copy {reader} read {found} after copy {writer} saved {n}"
    slowest.sort()
    print(f"{rounds} of {rounds} changes were read at once on the other copy, half within {slowest[rounds // 2] * 1000:.0f} ms, the slowest {slowest[-1] * 1000:.0f} ms")

    # Eight people write into one sheet at the same time, four on each copy.
    busy, each = new_sheet(1, "Busy"), 50
    versions, errors = [], []

    def write(column):
        try:
            for row in range(1, each + 1):
                versions.append(set_cell(1 + column % 2, busy, f"{chr(65 + column)}{row}", row))
        except Exception as e:
            errors.append(repr(e))

    began = time.time()
    people = [threading.Thread(target=write, args=(c,)) for c in range(8)]
    [t.start() for t in people]
    [t.join() for t in people]
    took = time.time() - began
    assert not errors, errors
    assert sorted(versions) == list(range(1, 8 * each + 1)), "a change is lost or doubled"
    for copy in (1, 2):
        assert cells(copy, busy, f"A1:H{each}") == [[r] * 8 for r in range(1, each + 1)], f"copy {copy} has other cells"
    print(f"{8 * each} changes by 8 writers on both copies: none lost, none doubled, no gap, in {took:.1f} s")

    # Sign-in: a pass from one copy opens one stream, on the other copy.
    passes = 20
    for n in range(passes):
        a, b = (1, 2) if n % 2 == 0 else (2, 1)
        ticket = calc(a, "POST", f"/sheets/{sheet}/events/pass", {})["pass"]
        url = f"http://{host(b)}/v1/sheets/{sheet}/events?pass={ticket}"
        page = {"origin": "https://calc.example.com"}
        with urllib.request.urlopen(urllib.request.Request(url, headers=page), timeout=10) as stream:
            assert stream.status == 200 and stream.readline().startswith(b"event:")
        for copy in (1, 2):
            assert request("GET", url.replace(host(b), host(copy)), headers=page)[0] == 401, "a pass worked twice"
    print(f"{passes} of {passes} passes from one copy opened a stream on the other, none worked twice")

    # Signing out ends the sign-in on every copy.
    gone = request("POST", f"{STAND_IN}/test/accounts", {"id": "c:gone", "email": "gone@example.com"})[1]
    for copy in (1, 2):
        assert request("GET", f"http://{host(copy)}/v1/me", token=gone["token"])[0] == 200
    print("The same sign-in works on both copies")


def live():
    sheet = new_sheet(1, "Watched")
    viewers = {copy: Viewer(sheet, [copy]) for copy in (1, 2)}
    [v.start() for v in viewers.values()]
    wait("the streams", lambda: all(v.seen("presence") for v in viewers.values()), 15)
    changes = 100
    for n in range(changes):
        set_cell(1 + n % 2, sheet, "A1", n)
    calc(2, "POST", f"/sheets/{sheet}/presence", {"tab": 1, "range": "B2", "client_id": "page"})
    thread = calc(1, "POST", f"/sheets/{sheet}/comments", {"tab": 1, "range": "A1", "body": "Hello"})
    wait("the events", lambda: all(len(v.versions()) >= changes and v.seen("comment") for v in viewers.values()), 30)
    wait("who is here", lambda: all(any(p["viewers"] for p in v.seen("presence")) for v in viewers.values()), 15)
    time.sleep(1)
    for copy, v in viewers.items():
        assert v.versions() == list(range(1, changes + 1)), f"copy {copy}: {v.versions()}"
        assert [c["thread"]["id"] for c in v.seen("comment")] == [thread["id"]]
        v.over = True
    print(f"{changes} changes, half saved on each copy, reached the viewers on both copies once and in order; so did a comment and who is here")


def once(second=2):
    before = len(calc(1, "GET", "/sheets?limit=100")["sheets"])
    jobs, content = 20, b"a,b\n1,2\n"
    ids = [str(uuid.uuid4()) for _ in range(jobs)]
    for n, job in enumerate(ids):
        copy, other = (1, second) if n % 2 else (second, 1)
        calc(copy, "PUT", f"/imports/{job}", {"filename": f"file {n}.csv", "size": len(content), "sheet": None})
        calc(other, "POST", f"/imports/{job}/chunks/0", content)
        calc(copy, "POST", f"/imports/{job}/start", {})
    state = lambda job: calc(1, "GET", f"/imports/{job}")["state"]
    wait("the imports", lambda: all(state(j) == "completed" for j in ids), 90)
    made = len(calc(second, "GET", "/sheets?limit=100")["sheets"]) - before
    assert made == jobs, f"{jobs} imports made {made} sheets"
    print(f"{jobs} imports made {made} sheets")

    shares = 20
    for n in range(shares):
        copy = second if n % 2 else 1
        sheet = new_sheet(copy, f"For Bob {n}")
        calc(copy, "POST", f"/sheets/{sheet}/sharing", {"invite": ["c:bob"], "role": "viewer"})
    tings = lambda: request("GET", f"{STAND_IN}/test/tings")[1]
    listed = lambda: (lambda t: t["tings"] if isinstance(t, dict) else t)(tings())
    wait("the notifications", lambda: len(listed()) >= shares + 1, 60)
    time.sleep(3)
    sent = listed()
    assert len(sent) == shares + 1 and all(t["times"] == 1 for t in sent), sent
    print(f"{len(sent)} notifications were sent once each")


def load(how, seconds, *copies):
    """Writers and a viewer while the first copy stops or dies. Requests go to copies that are ready, as Kubernetes sends them."""
    copies = copies or (1, 2)
    first, last = copies[0], copies[-1]
    sheet, until = new_sheet(last, "Under load"), time.time() + float(seconds)
    up, gone = {c: True for c in copies}, threading.Event()
    answered, failed, kinds, saved, lock = [], [], {}, {}, threading.Lock()

    def look():
        while time.time() < until:
            for copy in up:
                up[copy] = ready(copy)
                if copy == first and not up[first]:
                    gone.set()
            time.sleep(0.1)

    def write(column, keep):
        row, kept = 0, {}
        while time.time() < until:
            here = [c for c in up if up[c]]
            if not here:
                time.sleep(0.1)
                continue
            copy = here[(row + column) % len(here)]
            row += 1
            line = kept.pop(copy, None) or http.client.HTTPConnection(host(copy), timeout=60)
            body = json.dumps({"edits": [{"type": "set", "tab": 1, "cells": [{"a": f"{chr(65 + column)}{row}", "input": str(row)}]}]})
            head = {"authorization": f"Bearer {STATE['ada']['token']}", "content-type": "application/json"}
            try:
                line.request("POST", f"/v1/sheets/{sheet}/edits", body, head)
                r = line.getresponse()
                answer = json.loads(r.read())
                if r.status != 200:
                    raise OSError(f"{r.status} {answer}")
                with lock:
                    answered.append(answer["version"])
                    saved[(column, row)] = True
                if keep and not r.will_close:
                    kept[copy] = line
                else:
                    line.close()
            except (OSError, http.client.HTTPException) as e:
                # A new copy can be there before `look` looks again. A cut connection says it too; an answer like 500 doesn't.
                # Nobody asks that copy again until `look` finds it ready. A fast Calc is asked many times before `look` sees it.
                if copy == first and isinstance(e, (ConnectionError, http.client.HTTPException)):
                    up[first] = False
                    gone.set()
                kind = "refused" if isinstance(e, ConnectionRefusedError) else (
                    "cut off" if isinstance(e, (ConnectionError, http.client.HTTPException)) else "other")
                with lock:
                    failed.append(f"copy {copy}: {e!r}")
                    kinds.setdefault(kind, []).append(time.time())
                    saved.setdefault((column, row), None)

    viewer = Viewer(sheet, copies)
    viewer.start()
    workers = [threading.Thread(target=look)] + [threading.Thread(target=write, args=(c, c % 2 == 0)) for c in range(6)]
    [t.start() for t in workers]
    [t.join() for t in workers]
    assert gone.is_set(), f"copy {first} was never away"
    wait_for_copies(last)
    head = calc(last, "GET", f"/sheets/{sheet}")["version"]
    wait("the viewer", lambda: viewer.last >= head, 30)
    viewer.over = True
    rows = max(r for _, r in saved)
    found = cells(last, sheet, f"A1:F{rows}")
    lost = [k for k, ok in saved.items() if ok and (len(found) < k[1] or found[k[1] - 1][k[0]] != k[1])]
    assert not lost, f"answered but not there: {lost[:5]}"
    assert len(set(answered)) == len(answered), "one version for two changes"
    assert len(answered) > 50, f"only {len(answered)} requests were answered"
    if how == "stop":
        assert not failed, failed[:5]
        assert sorted(answered) == list(range(1, head + 1)), "a gap in the versions"
    else:
        # What was under way on the copy that died may have failed, and nothing else.
        assert all(f.startswith(f"copy {first}") for f in failed), failed[:5]
        assert len(copies) == 1 or len(failed) <= 12, failed[:5]
        # Only connections that nobody took or that were cut. An answer like 500, or none at all, is a mistake of Calc.
        assert "other" not in kinds, [f for f in failed if "Refused" not in f][:5]
        assert len(answered) <= head <= len(answered) + len(failed), (head, len(answered), len(failed))
    assert viewer.versions() == list(range(1, head + 1)), f"the viewer saw {len(viewer.versions())} of {head}"
    print(f"{len(answered)} requests answered, {len(failed)} failed, none of the answered changes missing")
    for kind, times in sorted(kinds.items()):
        # The writers try again at once, until `look` sees that the copy is gone. So their number says nothing, the time does.
        print(f"  {len(times)} {kind}, within {max(times) - min(times):.2f} s")
    print(f"The viewer opened {viewer.opened} streams and saw all {head} changes once and in order")


def bring_in(copy, title, content):
    """Opens a file as the website does, in parts, and answers the new sheet."""
    job, part = str(uuid.uuid4()), 1 << 20
    calc(copy, "PUT", f"/imports/{job}", {"filename": f"{title}.csv", "size": len(content), "sheet": None})
    for n in range(0, len(content), part):
        calc(copy, "POST", f"/imports/{job}/chunks/{n // part}", content[n : n + part])
    calc(copy, "POST", f"/imports/{job}/start", {})
    wait("the import", lambda: calc(copy, "GET", f"/imports/{job}")["state"] == "completed", 120)
    return calc(copy, "GET", f"/imports/{job}")["result"]["sheet"]


def download(copy, sheet, kind):
    began = time.time()
    status, content = request("GET", f"http://{host(copy)}/v1/sheets/{sheet}/download?format={kind}", token=STATE["ada"]["token"], raw=True, timeout=200)
    assert status == 200, f"{kind} from copy {copy}: {status} {content[:300]}"
    assert kind != "pdf" or content.startswith(b"%PDF"), content[:100]
    return time.time() - began


def convert(*copies):
    """Several people download files from every copy at the same moment. two-copies.sh counts who converts."""
    sheet, took, failed = bring_in(copies[0], "Files", b"\n".join(b"%d,Customer %d,%d.5" % (n, n, n * 7) for n in range(20_000))), [], []

    def one(copy, kind):
        try:
            took.append(download(copy, sheet, kind))
        except (AssertionError, OSError) as e:
            failed.append(repr(e))

    people = [threading.Thread(target=one, args=(copy, kind)) for copy in copies for kind in ("pdf", "ods", "xls")]
    [p.start() for p in people]
    [p.join() for p in people]
    assert not failed, failed
    print(f"{len(took)} files were converted, the first after {min(took):.0f} s, the last after {max(took):.0f} s")


def finish(copy):
    """A long conversion, during which two-copies.sh stops the copy."""
    sheet = bring_in(copy, "Long", b"\n".join(b",".join(b"%d" % (n * c) for c in range(1, 21)) for n in range(65_000)))
    print("The long conversion begins", flush=True)
    print(f"It took {download(copy, sheet, 'pdf'):.0f} s, and the file arrived")


def snapshot(*copies):
    answers = []
    for copy in copies:
        sheets = calc(copy, "GET", "/sheets?limit=100")["sheets"]
        content = [calc(copy, "GET", f"/sheets/{s['id']}/tabs/1/cells?range=A1:H60&format=values")["values"] for s in sheets]
        imports = sorted(i["id"] for i in calc(copy, "GET", "/imports")["imports"])
        answers.append(json.dumps([[s["id"], s["title"], s["version"]] for s in sheets] + content + imports))
    assert len(set(answers)) == 1, "the copies answer differently"
    print(answers[0])


def still_works(a, b):
    sheet = new_sheet(a, "Still works")
    set_cell(a, sheet, "C3", "after")
    assert cells(b, sheet, "C3") == [["after"]]
    # Files: some are made in the server, the last four by LibreOffice or Python in their box.
    for kind in ("csv", "xlsx", "json", "parquet", "pdf", "ods", "xls", "numbers"):
        assert calc(b, "GET", f"/sheets/{sheet}/download?format={kind}", raw=True), kind
    assert ready(a) and ready(b)
    print("Changes work, and so do CSV, XLSX, JSON, Parquet, PDF, ODS, XLS and Numbers")


def fill(copy):
    """Something of everything Calc keeps: many changes, a copy, a comment, sharing and an import."""
    wait_for_copies(copy)
    calc(copy, "GET", "/me", who="bob")
    sheet = new_sheet(copy, "From the old server")
    for n in range(1, 121):
        set_cell(copy, sheet, f"A{n}", n)
    set_cell(copy, sheet, "B1", "=SUM(A1:A120)")
    calc(copy, "POST", f"/sheets/{sheet}/sharing", {"invite": ["c:bob"], "role": "editor"})
    set_cell(copy, sheet, "B2", "from Bob", who="bob")
    calc(copy, "POST", f"/sheets/{sheet}/comments", {"tab": 1, "range": "A1", "body": "Hello"})
    calc(copy, "POST", f"/sheets/{sheet}/copies", {"name": "Draft"})
    job, content = str(uuid.uuid4()), b"a,b\n1,2\n"
    calc(copy, "PUT", f"/imports/{job}", {"filename": "old.csv", "size": len(content), "sheet": None})
    calc(copy, "POST", f"/imports/{job}/chunks/0", content)
    calc(copy, "POST", f"/imports/{job}/start", {})
    wait("the import", lambda: calc(copy, "GET", f"/imports/{job}")["state"] == "completed", 30)
    assert cells(copy, sheet, "B1:B2") == [[7260], ["from Bob"]]
    print("An old database with sheets, 122 changes, a copy, a comment, sharing and an import")


def without_ting(copy):
    wait_for_copies(copy)
    sheet = new_sheet(copy, "Practice")
    calc(copy, "GET", "/me", who="bob")
    calc(copy, "POST", f"/sheets/{sheet}/sharing", {"invite": ["c:bob"], "role": "editor"})
    set_cell(copy, sheet, "A1", 7, who="bob")
    assert cells(copy, sheet, "A1") == [[7]]
    job, content = str(uuid.uuid4()), b"a,b\n1,2\n"
    calc(copy, "PUT", f"/imports/{job}", {"filename": "practice.csv", "size": len(content), "sheet": None})
    calc(copy, "POST", f"/imports/{job}/chunks/0", content)
    calc(copy, "POST", f"/imports/{job}/start", {})
    wait("the import", lambda: calc(copy, "GET", f"/imports/{job}")["state"] == "completed", 30)
    assert ready(copy)
    print("It is ready, and sheets, sharing and imports work")


OLD = [b"", "Grüße, 表計算 and 🧮".encode(), b"x" * 3_000_000] + [f"file {n}".encode() for n in range(300)]


def old_path(content):
    key = hashlib.sha256(content).hexdigest()
    return pathlib.Path("/old") / key[:2] / key


def make_old_files():
    for content in OLD:
        path = old_path(content)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    (pathlib.Path("/old/ab")).mkdir(exist_ok=True)
    pathlib.Path("/old/ab/.half-written").write_bytes(b"half")
    os.system("chmod -R a+rX /old")
    print(f"An old folder with {len(OLD)} files")


def moved_files():
    for content in OLD:
        key = hashlib.sha256(content).hexdigest()
        status, found = request("GET", f"{S3}/calc-files/blobs/{key[:2]}/{key}", raw=True)
        assert status == 200 and found == content, f"{key}: {status}"
    print(f"All {len(OLD)} files are in the bucket, byte for byte")


def damage_old_file():
    old_path(OLD[1]).write_bytes(b"damaged")


if __name__ == "__main__":
    step, arguments = sys.argv[1], sys.argv[2:]
    globals()[step.replace("-", "_")](*[int(a) if a.isdigit() else a for a in arguments])
