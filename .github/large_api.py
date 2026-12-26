"""Imports and downloads larger and larger sheets, and watches the memory of Calc's container. Only for next/office-server."""

import json
import os
import pathlib
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid

NAME, BASE = sys.argv[1:3]
TOKEN = json.loads(os.environ["STATE"])["ada"]["token"]
GROUP = pathlib.Path(os.environ["GROUP"])


def call(method, path, body=None):
    data = body if isinstance(body, bytes) or body is None else json.dumps(body).encode()
    head = {"authorization": f"Bearer {TOKEN}"}
    if data is not None:
        head["content-type"] = "application/octet-stream" if isinstance(body, bytes) else "application/json"
    try:
        with urllib.request.urlopen(urllib.request.Request(f"{BASE}/v1{path}", data, head, method=method), timeout=300) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except OSError as e:
        return 0, repr(e).encode()


class Memory(threading.Thread):
    """The most memory that can't be given back (programs, shared memory), the most swap, and all of it with the disk's cache."""

    def __init__(self):
        super().__init__(daemon=True)
        self.over, self.used, self.swap, self.all = False, 0, 0, 0
        self.start()

    def run(self):
        while not self.over:
            try:
                stat = dict(line.split() for line in (GROUP / "memory.stat").read_text().splitlines())
                self.used = max(self.used, int(stat["anon"]) + int(stat["shmem"]))
                self.all = max(self.all, int((GROUP / "memory.current").read_text()))
                self.swap = max(self.swap, int((GROUP / "memory.swap.current").read_text()))
            except (OSError, ValueError, KeyError):
                pass
            time.sleep(0.05)

    def end(self):
        self.over = True
        self.join()
        return f"used {self.used >> 20} MB | swap {self.swap >> 20} MB | with cache {self.all >> 20} MB"


def step(what, size, work):
    memory, began = Memory(), time.time()
    ok, said, result = work()
    print(f"RESULT {NAME} | {what} | {size} | {'OK' if ok else 'REFUSED'} | {time.time() - began:.1f} s | {memory.end()} | {said}", flush=True)
    return result if ok else None


def bring_in(filename, content):
    def work():
        job, part = str(uuid.uuid4()), 1 << 20
        status, answer = call("PUT", f"/imports/{job}", {"filename": filename, "size": len(content), "sheet": None})
        if status not in (200, 201):
            return False, f"{status} {answer[:200]}", None
        for n in range(0, len(content), part):
            status, answer = call("POST", f"/imports/{job}/chunks/{n // part}", content[n : n + part])
            if status not in (200, 201, 204):
                return False, f"part {n // part}: {status} {answer[:200]}", None
        call("POST", f"/imports/{job}/start", {})
        until = time.time() + 400
        while time.time() < until:
            status, answer = call("GET", f"/imports/{job}")
            if status == 200:
                state = json.loads(answer)
                if state["state"] == "completed":
                    return True, f"file {len(content) / 1e6:.1f} MB", state["result"]["sheet"]
                if state["state"] == "failed":
                    return False, str(state["error"])[:260], None
            time.sleep(0.3)
        return False, "not done after 400 s", None

    return work


def download(sheet, kind):
    def work():
        status, answer = call("GET", f"/sheets/{sheet}/download?format={kind}")
        return status == 200, f"file {len(answer) / 1e6:.1f} MB" if status == 200 else f"{status} {answer[:260]}", answer

    return work


def rows(count, cols):
    yield ",".join(f"column {c}" for c in range(cols))
    for r in range(1, count):
        yield ",".join(
            (
                f"{r}",
                f"Customer {r} of list {c}",
                ("Delhi", "Mumbai", "Pune", "Chennai")[r % 4],
                f"{r * 7 % 9973}.{r % 100:02}",
                f"2026-{r % 12 + 1:02}-{r % 28 + 1:02}",
                f"{r % 500}",
                f"order-{r * 31 % 999983:06}-{c}",
                f"0.{r * 13 % 9999:04}",
                ("open", "paid", "late")[r % 3],
                f"=D{r + 1}*F{r + 1}",
            )[c % 10]
            for c in range(cols)
        )


stopped = set()
for count, cols in ((10_000, 10), (65_000, 10), (65_000, 20), (65_000, 40), (65_000, 60)):
    size = f"{count * cols} cells"
    sheet = step("open csv", size, bring_in("large.csv", "\n".join(rows(count, cols)).encode()))
    if sheet is None:
        break
    for kind in ("xls", "ods", "pdf"):
        if f"save {kind}" in stopped:
            continue
        content = step(f"save {kind}", size, download(sheet, kind))
        if content is None:
            stopped.add(f"save {kind}")
        elif kind != "pdf" and f"open {kind}" not in stopped:
            if step(f"open {kind}", size, bring_in(f"large.{kind}", content)) is None:
                stopped.add(f"open {kind}")
events = (GROUP / "memory.events").read_text().split() if GROUP.exists() else ["the container is gone"]
print(f"{NAME}: {' '.join(events)}")
