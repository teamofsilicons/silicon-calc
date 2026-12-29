#!/usr/bin/env python3
"""Calls every method of every path of a running Calc backend and checks the answers. See README.md.

    api_test.py --calc URL [--calc URL]... --stand-in URL [--source DIR] [--conversions refused|work] [--only PART]

Each request goes to the next copy of Calc in turn. The routes are read from the source: one without a test is a failure.
"""
import argparse
import concurrent.futures
import json
import secrets
import sys
import time
import uuid
from pathlib import Path
from urllib.parse import quote, urlsplit

from calls import AWAY, OTHER, SIGNED_OUT, WORKS, WRONG, Person, Test

RUN = secrets.token_hex(3)  # in every id, so that the test can run again with the same database
CHUNK = 1024 * 1024
NOBODY = str(uuid.UUID(int=7 << 64))  # a well-formed id that nothing has
NO_SHEET, NO_FOLDER, NO_COPY, NO_TRANSFER = "zzzzzzzzzzzz", "fzzzzzzzzzzz", "czzzzzzzzzzz", "tzzzzzzzzzzz"


# -- Small helpers


def person(t, name, kind="c", **more):
    handle = f"{name.lower()}-{RUN}-{secrets.token_hex(2)}"
    return Person(t.stand("POST /test/accounts", {"id": f"{kind}:{handle}", "display_name": name, "email": f"{handle}@example.test", **more}))


def new_sheet(t, owner, title="A sheet", **more):
    sheet = t.call(owner, "POST /v1/sheets", 201, body={"title": title, **more}).json
    if t.origin is None:
        at = urlsplit(sheet["url"])
        t.origin = f"{at.scheme}://{at.netloc}"
    return sheet


def new_line(t, owner, kind, title="A sheet"):
    """The path of a sheet, or of a copy of one: every route of a sheet's contents exists for both."""
    path = f"/v1/sheets/{new_sheet(t, owner, title)['id']}"
    if kind == "copy":
        path += "/copies/" + t.call(owner, f"POST {path}/copies", 201, body={"name": "Mine"})["id"]
    return path


def sheet_of(line):
    return line.split("/")[3]


def share(t, owner, item, who, role, **more):
    return t.call(owner, f"POST {item}/sharing", body={"invite": [who.id], "role": role, "notify": False, **more})


def edit(t, who, line, *edits, status=200, code=None, **more):
    copy, case = more.pop("copy", None), more.pop("case", None)
    return t.call(who, f"POST {line}/edits", status, code, body={"edits": list(edits), **more}, copy=copy, case=case)


def put(at, *rows):
    return {"type": "set", "tab": 1, "at": at, "rows": [list(r) for r in rows]}


def values(t, who, line, area, tab=1, **more):
    return t.call(who, f"GET {line}/tabs/{tab}/cells?range={area}&format=values", **more).json.get("values")


def ids(items):
    return [i["id"] for i in items or []]


# -- The service itself, and signing in


def service(t):
    for copy in range(len(t.copies)):
        t.same("/healthz", t.call(None, "GET /healthz", copy=copy).text.strip(), "ok")
        t.same("/readyz", t.call(None, "GET /readyz", 200, copy=copy).text, "")  # the load balancer takes only 200
    docs = t.call(None, "GET /docs/interface-api.md")
    t.that("the API's description is Calc's", "# Silicon Calc interface API" in docs.text, docs.short())
    meta = t.call(None, "GET /v1/meta")
    t.same("app_id", meta["app_id"], "calc")
    limits = meta["limits"]
    t.has("limits", limits, max_rows=10485760, max_cols=16384, max_cells_per_edit=200000, browser_command_timeout_seconds=60)
    t.that("the largest upload is a number", isinstance(limits["max_upload_bytes"], int), limits)
    t.same("answers are not kept by anyone in between", meta.headers.get("cache-control"), "private, no-store")
    asked = {"Origin": "https://elsewhere.example", "Access-Control-Request-Method": "POST", "Access-Control-Request-Headers": "authorization,content-type"}
    allowed = t.call(None, "OPTIONS /v1/sheets", headers=asked, quiet=True)
    t.has("other interfaces may call from a browser", allowed.headers, **{"access-control-allow-origin": "*"})
    for asked, status in (("GET /v1/nothing-here", 404), ("GET /nothing-here", 404), ("DELETE /v1/meta", 405)):
        t.same(asked, t.call(None, asked, quiet=True).status, status)


def signing_in(t):
    ada, bob = person(t, "Ada"), person(t, "Bob", "si")
    for who, kind in ((ada, "carbon"), (bob, "silicon")):
        for copy in range(len(t.copies)):
            t.has("me", t.call(who, "GET /v1/me", copy=copy)["account"], uuid=who.uuid, id=who.id, kind=kind, display_name=who.display_name)
    t.has("lookup", t.call(ada, f"GET /v1/accounts/lookup?id={bob.id}").json, uuid=bob.uuid, id=bob.id, kind="silicon")
    t.call(ada, "GET /v1/accounts/lookup", 422, "invalid_field")
    t.call(ada, "GET /v1/accounts/lookup?id=ada", 422, "invalid_field")
    t.call(ada, "GET /v1/accounts/lookup?id=c:nobody-has-this", 404, "not_found")

    def token(**about):
        return t.stand("POST /test/tokens", {"uuid": ada.uuid, **about})["token"]

    for what, given in {
        "ended": token(expires_in=-120),
        "for another app": token(aud="write"),
        "from another issuer": token(iss="https://accounts.elsewhere.example"),
        "an ID token": token(type="id"),
        "signed by someone else": token(bad_signature=True),
        "not a token": "nonsense",
        "of nobody": "",
    }.items():
        answer = t.call(given, "GET /v1/me", 401, "signed_out", case=SIGNED_OUT)
        t.that(f"a sign-in that is {what} is refused", answer.status == 401, answer.short())
    left = token()
    t.call(left, "GET /v1/me")
    t.stand("POST /test/sign-out", {"token": left})
    time.sleep(1)  # until every copy has heard of it
    for copy in range(len(t.copies)):
        t.call(left, "GET /v1/me", 401, "signed_out", copy=copy, case=SIGNED_OUT)
    t.call(None, f"GET /v1/me?access_token={ada.token}", 401, "signed_out")


# -- Sheets and folders


def sheets(t):
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    title = f"Quarter {RUN}"
    sheet = new_sheet(t, ada, title)
    path = f"/v1/sheets/{sheet['id']}"
    t.has("a new sheet", sheet, title=title, role="owner", version=0, folder_id=None, trashed_at=None, copies=0)
    t.same("its owner", sheet["owner"]["uuid"], ada.uuid)
    t.that("its link", sheet["url"].endswith(f"/s/{sheet['id']}"), sheet["url"])
    t.same("a sheet without a title", t.call(ada, "POST /v1/sheets", 201, body={})["title"], "Untitled sheet")
    got = t.call(ada, f"GET {path}").json
    t.same("its tabs", [(b["name"], b["rows"], b["cols"], b["used"]) for b in got["tabs"]], [("Tab 1", 1000, 26, None)])
    t.same("not public", got["public"]["enabled"], False)
    folder = t.call(ada, "POST /v1/folders", 201, body={"name": "Finance"}).json
    t.has("renamed and moved", t.call(ada, f"PATCH {path}", body={"title": title + "!", "folder_id": folder["id"]}).json, title=title + "!", folder_id=folder["id"])
    t.same("the list of a folder", ids(t.call(ada, f"GET /v1/sheets?folder={folder['id']}")["sheets"]), [sheet["id"]])
    t.has("moved out again", t.call(ada, f"PATCH {path}", body={"folder_id": None}).json, title=title + "!", folder_id=None)
    for given in ({"title": "x" * 301}, {"title": "a\u0007b"}, {"title": 5}, {"folder_id": NO_FOLDER}):
        t.call(ada, "POST /v1/sheets", 422, "invalid_field", body=given)
    t.call(ada, f"PATCH {path}", 422, "invalid_field", body={"title": "  "})
    t.call(eve, "POST /v1/sheets", 422, "invalid_field", body={"folder_id": folder["id"]}, case=OTHER)

    # Lists
    others = [new_sheet(t, ada, f"{title} {n}")["id"] for n in range(3)]
    t.that("my list has my sheets", {sheet["id"], *others} <= set(ids(t.call(ada, "GET /v1/sheets?scope=mine&limit=500")["sheets"])))
    for scope in ("all", "mine", "shared", "trash"):
        seen = t.call(eve, f"GET /v1/sheets?scope={scope}", case=OTHER).json
        t.same(f"somebody else's list ({scope}) is empty", (seen["sheets"], seen["folders"]), ([], []))
    t.same("found by title", sorted(ids(t.call(ada, f"GET /v1/sheets?scope=all&q={quote(title)}")["sheets"])), sorted([sheet["id"], *others]))
    pages, cursor = [], ""
    for _ in range(3):
        page = t.call(ada, f"GET /v1/sheets?scope=mine&limit=2{cursor}").json
        pages += ids(page["sheets"])
        if not page["next_cursor"]:
            break
        cursor = "&cursor=" + quote(page["next_cursor"])
    t.that("the pages together hold each sheet once", len(pages) == 5 == len(set(pages)), pages)
    for query, status, code in (("scope=nothing", 422, "invalid_field"), ("limit=0", 422, "invalid_field"), ("limit=501", 422, "invalid_field"), ("cursor=nonsense", 422, "invalid_field"), ("limit=abc", 400, "invalid_request")):
        t.call(ada, f"GET /v1/sheets?{query}", status, code)

    # Shared, then the trash
    share(t, ada, path, bob, "editor")
    t.same("shared with Bob", ids(t.call(bob, "GET /v1/sheets?scope=shared")["sheets"]), [sheet["id"]])
    t.same("Bob's role", t.call(bob, f"GET {path}")["role"], "editor")
    t.call(bob, f"DELETE {path}", 403, "not_allowed", case=OTHER)
    t.call(ada, f"POST {path}/restore", 409)
    t.call(ada, f"DELETE {path}/forever?confirm={quote(title + '!')}", 409)
    t.call(ada, f"DELETE {path}", 204)
    t.that("in the trash", sheet["id"] in ids(t.call(ada, "GET /v1/sheets?scope=trash")["sheets"]))
    t.that("not in the list", sheet["id"] not in ids(t.call(ada, "GET /v1/sheets?limit=500")["sheets"]))
    t.call(bob, f"GET {path}", 404, "not_found", case=OTHER)
    t.that("its owner still sees it", t.call(ada, f"GET {path}")["trashed_at"] is not None)
    t.call(ada, f"PATCH {path}", 409, body={"title": "x"})
    t.same("restored", t.call(ada, f"POST {path}/restore")["trashed_at"], None)
    t.call(bob, f"GET {path}")
    t.call(ada, f"DELETE {path}", 204)
    t.call(ada, f"DELETE {path}/forever?confirm=something", 422, "invalid_field")
    t.call(ada, f"DELETE {path}/forever?confirm={quote(title + '!')}", 204)
    t.call(ada, f"GET {path}", 404, "not_found")


def folders(t):
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    top = t.call(ada, "POST /v1/folders", 201, body={"name": f"Top {RUN}"}).json
    t.has("a new folder", top, name=f"Top {RUN}", parent_id=None, role="owner", trashed_at=None)
    inner = t.call(ada, "POST /v1/folders", 201, body={"name": "Inner", "parent_id": top["id"]}).json
    sheet = new_sheet(t, ada, "Inside", folder_id=inner["id"])
    seen = t.call(ada, f"GET /v1/folders/{inner['id']}").json
    t.same("its path and contents", (ids(seen["path"])[:1], ids(seen["sheets"]), seen["folder"]["parent_id"]), ([top["id"]], [sheet["id"]], top["id"]))
    t.same("the top folder's folders", ids(t.call(ada, f"GET /v1/folders/{top['id']}")["folders"]), [inner["id"]])
    t.same("renamed", t.call(ada, f"PATCH /v1/folders/{inner['id']}", body={"name": "Within"})["name"], "Within")
    for given in ({}, {"name": " "}, {"name": "x" * 201}, {"name": "x", "parent_id": NO_FOLDER}):
        t.call(ada, "POST /v1/folders", 422, "invalid_field", body=given)
    t.call(ada, f"PATCH /v1/folders/{top['id']}", 422, "invalid_field", body={"parent_id": inner["id"]})
    t.call(eve, "POST /v1/folders", 422, "invalid_field", body={"name": "x", "parent_id": top["id"]}, case=OTHER)

    # What is shared with a folder reaches everything in it
    path = f"/v1/folders/{top['id']}"
    share(t, ada, path, bob, "editor")
    t.same("Bob's role inside", t.call(bob, f"GET /v1/sheets/{sheet['id']}")["role"], "editor")
    made = new_sheet(t, bob, "Bob's", folder_id=inner["id"])
    t.same("a sheet made in Ada's folder", (made["owner"]["uuid"], made["created_by"]["uuid"]), (ada.uuid, bob.uuid))
    t.call(bob, f"DELETE {path}", 403, "not_allowed", case=OTHER)

    t.call(ada, f"POST {path}/restore", 409)
    t.call(ada, f"DELETE {path}/forever?confirm=x", 409)
    t.call(ada, f"DELETE {path}", 204)
    t.call(bob, f"GET {path}", 404, "not_found", case=OTHER)
    t.call(bob, f"GET /v1/sheets/{sheet['id']}", 404, "not_found", case=OTHER)
    t.same("restored", t.call(ada, f"POST {path}/restore")["trashed_at"], None)
    t.call(bob, f"GET /v1/sheets/{sheet['id']}")
    t.call(ada, f"DELETE {path}", 204)
    t.call(ada, f"DELETE {path}/forever?confirm=x", 422, "invalid_field")
    t.call(ada, f"DELETE {path}/forever?confirm={quote(top['name'])}", 204)
    t.call(ada, f"GET {path}", 404, "not_found")
    t.call(ada, f"GET /v1/sheets/{sheet['id']}", 404, "not_found")


def sharing(t, kind):
    """Sharing a sheet or a folder: with people, by email, and with groups of a work account."""
    ada, bob, cleo, eve = person(t, "Ada"), person(t, "Bob", "si"), person(t, "Cleo"), person(t, "Eve")
    if kind == "folder":
        folder = t.call(ada, "POST /v1/folders", 201, body={"name": "Shared"}).json
        item, sheet = f"/v1/folders/{folder['id']}", new_sheet(t, ada, "In it", folder_id=folder["id"])["id"]
    else:
        sheet = new_sheet(t, ada, "Shared")["id"]
        item = f"/v1/sheets/{sheet}"
    look = f"GET /v1/sheets/{sheet}"
    empty = t.call(ada, f"GET {item}/sharing").json
    t.same("nobody yet", (empty["owner"]["uuid"], empty["members"], empty["invites"]), (ada.uuid, [], []))
    late = f"late-{RUN}-{secrets.token_hex(2)}@example.test"
    given = t.call(ada, f"POST {item}/sharing", body={"invite": [bob.id, late], "role": "viewer", "notify": False}).json
    t.same("its members", [(m["account"]["uuid"], m["role"]) for m in given["members"]], [(bob.uuid, "viewer")])
    t.same("its invites", [(i["email"], i["role"]) for i in given["invites"]], [(late, "viewer")])
    t.same("Bob can look", t.call(bob, look)["role"], "viewer")
    t.call(bob, f"POST {item}/sharing", 403, "not_allowed", body={"invite": [cleo.id], "role": "viewer"}, case=OTHER)
    t.same("Bob's new role", t.call(ada, f"PATCH {item}/sharing/{bob.uuid}", body={"role": "commenter"}).status, 200)
    t.same("Bob can comment", t.call(bob, look)["role"], "commenter")
    unknown = t.call(ada, f"POST {item}/sharing", 422, "invalid_field", body={"invite": ["c:nobody-has-this"], "role": "viewer"})
    t.that("the unknown id is named", "c:nobody-has-this" in json.dumps(unknown["error"].get("details")), unknown["error"])
    for given in ({"invite": [cleo.id], "role": "owner"}, {"invite": [], "role": "viewer"}, {"role": "viewer"}, {"invite": [cleo.id], "role": "king"}):
        t.call(ada, f"POST {item}/sharing", 422, "invalid_field", body=given)
    t.call(ada, f"PATCH {item}/sharing/{bob.uuid}", 422, "invalid_field", body={})
    t.call(ada, f"PATCH {item}/sharing/{ada.uuid}", 409, body={"role": "viewer"})
    t.call(ada, f"PATCH {item}/sharing/{eve.uuid}", 404, "not_found", body={"role": "viewer"})
    t.call(ada, f"DELETE {item}/sharing/{ada.uuid}", 409)
    t.call(ada, f"DELETE {item}/sharing/{eve.uuid}", 404, "not_found")
    t.call(ada, f"PATCH {item}/sharing/{bob.uuid}", body={"role": "editor"})
    t.call(bob, f"POST {item}/sharing", body={"invite": [cleo.id], "role": "editor", "notify": False})
    t.call(bob, f"DELETE {item}/sharing/{cleo.uuid}", 204)
    t.call(cleo, look, 404, "not_found", case=OTHER)
    t.call(bob, f"DELETE {item}/sharing/{bob.uuid}", 204)  # he leaves
    t.call(bob, look, 404, "not_found", case=OTHER)

    # Somebody whose account comes later
    t.call(ada, f"DELETE {item}/invites/{quote('other@example.test')}", 404, "not_found")
    newcomer = person(t, "Late", email=late)
    t.call(newcomer, "GET /v1/me")
    t.same("the invite became a membership", t.call(newcomer, look)["role"], "viewer")
    t.same("and is gone", t.call(ada, f"GET {item}/sharing")["invites"], [])
    unproven = f"unproven-{RUN}-{secrets.token_hex(2)}@example.test"
    t.call(ada, f"POST {item}/sharing", body={"invite": [unproven], "role": "viewer", "notify": False})
    t.call(person(t, "Mallory", email=unproven, email_verified=False), look, 404, "not_found", case=OTHER)
    t.call(ada, f"DELETE {item}/invites/{quote(unproven)}", 204)
    t.call(person(t, "Mallory", email=unproven), look, 404, "not_found", case=OTHER)

    # Groups
    org = f"studio{RUN}{secrets.token_hex(2)}"
    boss, worker = (Person(t.stand("POST /test/accounts", {"id": f"c:{n}.{org}"})) for n in ("boss", "worker"))
    team = {"id": "design", "name": "Design", "members": [worker.uuid]}
    t.stand("POST /test/organizations", {"org": org, "members": {boss.uuid: True, worker.uuid: False}, "teams": [team]})
    if kind == "folder":
        item = "/v1/folders/" + t.call(boss, "POST /v1/folders", 201, body={"name": "Work"})["id"]
        look = "GET /v1/sheets/" + new_sheet(t, boss, "Work", folder_id=item.split("/")[-1])["id"]
    else:
        item = f"/v1/sheets/{new_sheet(t, boss, 'Work')['id']}"
        look = f"GET {item}"
    whom = f"team:{org}/design"
    t.same("no groups yet", t.call(boss, f"GET {item}/group-shares")["items"], [])
    t.call(worker, look, 404, "not_found", case=OTHER)
    t.call(boss, f"PUT {item}/group-shares", 204, body={"principal": whom, "role": "viewer"})
    t.same("the group's role", t.call(worker, look)["role"], "viewer")
    t.call(boss, f"PUT {item}/group-shares", 204, body={"principal": whom, "role": "editor"})
    t.same("the groups", [(g["principal"], g["role"]) for g in t.call(boss, f"GET {item}/group-shares")["items"]], [(whom, "editor")])
    t.that("in the worker's list", ids(t.call(worker, "GET /v1/sheets?scope=shared").json["sheets" if kind == "sheet" else "folders"]) == [item.split("/")[-1]])
    t.call(boss, f"PUT {item}/group-shares", 422, "invalid_field", body={"principal": whom, "role": "owner"})
    t.call(boss, f"PUT {item}/group-shares", 403, body={"principal": "organization:elsewhere", "role": "viewer"}, case=WRONG)
    t.stand("POST /test/organizations", {"org": org, "members": {boss.uuid: True, worker.uuid: False}, "teams": [{**team, "members": []}]})
    t.call(worker, look, 404, "not_found", case=OTHER)
    t.stand("POST /test/organizations", {"org": org, "members": {boss.uuid: True, worker.uuid: False}, "teams": [team]})
    t.call(worker, look)
    t.call(boss, f"DELETE {item}/group-shares?principal={quote(whom)}", 204)
    t.call(worker, look, 404, "not_found", case=OTHER)


def tabs_shared(t):
    """Only some tabs of a sheet, for a person and for the link."""
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    path = new_line(t, ada, "sheet", "Partly")
    edit(t, ada, path, {"type": "add_tab", "name": "Open"}, {"type": "add_tab", "name": "Secret"})
    tabs = {b["name"]: b["id"] for b in t.call(ada, f"GET {path}/tabs")["tabs"]}
    edit(t, ada, path, {"type": "set", "tab": tabs["Open"], "at": "A1", "rows": [["seen", "=Secret!A1"]]}, {"type": "set", "tab": tabs["Secret"], "at": "A1", "rows": [["hush"]]})
    share(t, ada, path, bob, "editor", tab_ids=[tabs["Open"]])
    t.same("Bob's tabs", [b["name"] for b in t.call(bob, f"GET {path}/tabs")["tabs"]], ["Open"])
    t.same("Bob's sheet says so", t.call(bob, f"GET {path}")["tab_scope"], [tabs["Open"]])
    cells = t.call(bob, f"GET {path}/tabs/{tabs['Open']}/cells").json["cells"]
    t.that("a formula of a hidden tab shows only its value", [c["t"] for c in cells] == ["seen", "hush"] and not any("Secret" in str(c.get("f")) for c in cells), cells)
    hidden = t.call(bob, f"GET {path}/tabs/{tabs['Secret']}/cells", 404, case=OTHER).json
    t.same("a hidden tab answers like none", {**hidden, "error": {**hidden["error"], "message": ""}}, {**(none := t.call(bob, f"GET {path}/tabs/999/cells", 404, case=OTHER).json), "error": {**none["error"], "message": ""}})
    t.call(bob, f"GET {path}/versions", 403, "not_allowed", case=OTHER)
    file = t.call(bob, f"GET {path}/download?format=json")
    t.that("a download has only his tab, and says so", "Open" in file.text and "Secret" not in file.text and "x-calc-export-notice" in file.headers, file.short())
    for given in ([], [999]):
        t.call(ada, f"PATCH {path}/sharing/{bob.uuid}", 422, "invalid_field", body={"tab_ids": given})
    t.call(ada, f"PATCH {path}/sharing/{bob.uuid}", body={"tab_ids": None})
    t.same("all tabs again", len(t.call(bob, f"GET {path}/tabs")["tabs"]), 3)
    link = t.call(ada, f"PUT {path}/public", body={"enabled": True, "access": "view", "tab_ids": [tabs["Open"]]}).json
    t.has("the link", link, enabled=True, access="view")
    for who in (None, eve):
        t.same("the link's tabs", [b["name"] for b in t.call(who, f"GET {path}/tabs")["tabs"]], ["Open"])


def public_links(t):
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    path = new_line(t, ada, "sheet", "Open to all")
    edit(t, ada, path, put("A1", ["hello"]))
    share(t, ada, path, bob, "editor")
    t.call(None, f"GET {path}", 401, "signed_out")
    link = t.call(ada, f"PUT {path}/public", body={"enabled": True, "access": "view"}).json
    t.has("the link", link, enabled=True, access="view", require_email=False)
    for copy in range(len(t.copies)):
        t.same("anyone reads it", values(t, None, path, "A1", copy=copy), [["hello"]])
    given = t.call(None, f"POST {path}/events/pass").json
    opened = t.stream(None, f"{path}/events?pass={given['pass']}", headers={"Origin": t.origin})
    t.that("a visitor can watch with a pass", opened.wait("presence") is not None, opened.seen)
    opened.close()
    t.same("the role by link", t.call(eve, f"GET {path}")["role"], "viewer")
    t.call(eve, f"POST {path}/edits", 403, "not_allowed", body={"edits": [put("A1", ["x"])]}, case=OTHER)
    t.call(None, f"POST {path}/edits", 401, "signed_out", body={"edits": [put("A1", ["x"])]})
    t.that("not in Eve's list", ids(t.call(eve, "GET /v1/sheets?scope=all", case=OTHER)["sheets"]) == [])
    t.call(ada, f"PUT {path}/public", body={"enabled": True, "access": "edit"})
    edit(t, eve, path, put("A2", ["by Eve"]))
    t.call(ada, f"PUT {path}/public", 422, "invalid_field", body={"enabled": True, "access": "own"})
    t.call(ada, f"PUT {path}/public", 422, "invalid_field", body={"access": "view", "enabled": "perhaps"})
    folder = t.call(ada, "POST /v1/folders", 201, body={"name": "x"})["id"]
    t.call(ada, f"PUT /v1/folders/{folder}/public", 400, "invalid_request", body={"enabled": True, "access": "view"})

    # Who looks at it
    t.call(None, f"POST {path}/visits", 409, body={"email": "reader@example.test"}, case=WRONG)
    t.call(bob, f"PUT {path}/public", 403, "not_allowed", body={"enabled": True, "access": "view", "require_email": True}, case=OTHER)
    t.has("the link asks for an email", t.call(ada, f"PUT {path}/public", body={"enabled": True, "access": "view", "require_email": True}).json, require_email=True)
    t.call(None, f"GET {path}/tabs", 403, "email_required", case=SIGNED_OUT)
    t.call(None, f"POST {path}/visits", 422, "invalid_field", body={"email": "nobody"})
    t.call(None, f"POST {path}/visits", 413, "too_large", body={"email": "x" * 2000 + "@example.test"})
    visit = t.call(None, f"POST {path}/visits", body={"email": "reader@example.test"}).json
    t.that("the visitor gets a receipt", visit["ok"] is True and visit.get("view_grant"), visit)
    for copy in range(len(t.copies)):
        t.call(None, f"GET {path}/tabs", headers={"x-calc-view-grants": visit["view_grant"]}, copy=copy)
    t.call(None, f"GET {path}/tabs", 403, "email_required", headers={"x-calc-view-grants": "nonsense"}, case=SIGNED_OUT)
    t.call(eve, f"POST {path}/visits", body={"email": "someone@example.test"}, case=OTHER)
    t.call(eve, f"GET {path}/tabs")
    seen = t.call(ada, f"GET {path}/viewers").json
    t.same("the viewers", sorted((v["email"], v["email_source"]) for v in seen["viewers"] if v["email"] != bob.email), sorted([("reader@example.test", "entered"), (eve.email, "account")]))
    t.call(bob, f"GET {path}/viewers", 403, "not_allowed", case=OTHER)
    t.call(ada, f"GET {path}/viewers?offset=abc", 400, "invalid_request")
    t.call(ada, f"PUT {path}/public", body={"enabled": False, "access": "view"})
    t.call(None, f"GET {path}/tabs", 401, "signed_out", headers={"x-calc-view-grants": visit["view_grant"]})
    t.call(eve, f"GET {path}", 404, "not_found", case=OTHER)


def transfers(t, kind):
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    if kind == "folder":
        item = "/v1/folders/" + t.call(ada, "POST /v1/folders", 201, body={"name": "To give"})["id"]
    else:
        item = f"/v1/sheets/{new_sheet(t, ada, 'To give')['id']}"

    def offer():
        return t.call(ada, f"POST {item}/transfer", 201, body={"to": bob.id}).json

    first = offer()
    t.has("the offer", first, kind=kind, item_id=item.split("/")[-1], title="To give", status="pending")
    t.same("from and to", (first["from"]["uuid"], first["to"]["uuid"]), (ada.uuid, bob.uuid))
    t.same("Bob sees it", ids(t.call(bob, "GET /v1/transfers")["incoming"]), [first["id"]])
    t.same("Ada sees it", ids(t.call(ada, "GET /v1/transfers")["outgoing"]), [first["id"]])
    nothing = t.call(eve, "GET /v1/transfers", case=OTHER).json
    t.same("Eve doesn't", (nothing["incoming"], nothing["outgoing"]), ([], []))
    for verb, who in (("accept", ada), ("decline", ada), ("cancel", bob)):
        t.call(who, f"POST /v1/transfers/{first['id']}/{verb}", 403, "not_allowed", case=OTHER)
    t.same("cancelled", t.call(ada, f"POST /v1/transfers/{first['id']}/cancel")["status"], "cancelled")
    for verb, who in (("accept", bob), ("decline", bob), ("cancel", ada)):
        t.call(who, f"POST /v1/transfers/{first['id']}/{verb}", 409)
    t.same("declined", t.call(bob, f"POST /v1/transfers/{offer()['id']}/decline")["status"], "declined")
    t.same("accepted", t.call(bob, f"POST /v1/transfers/{offer()['id']}/accept")["status"], "accepted")
    now = t.call(ada, f"GET {item}").json
    now = now.get("folder", now)
    t.same("Bob owns it, Ada edits", (now["owner"]["uuid"], now["role"]), (bob.uuid, "editor"))
    t.call(ada, f"POST {item}/transfer", 403, "not_allowed", body={"to": eve.id}, case=OTHER)
    for given in ({}, {"to": "c:nobody-has-this"}, {"to": bob.id}):
        t.call(bob, f"POST {item}/transfer", 422, "invalid_field", body=given)


# -- What is in a sheet. Each of these runs for a sheet and for a copy of one.


def cells(t, kind):
    ada, bob = person(t, "Ada"), person(t, "Bob", "si")
    line = new_line(t, ada, kind, "Ledger")
    share(t, ada, f"/v1/sheets/{sheet_of(line)}", bob, "editor")
    first = t.call(ada, f"GET {line}/tabs").json
    t.same("one empty tab", (first["version"], [(b["id"], b["name"], b["index"]) for b in first["tabs"]]), (0, [(1, "Tab 1", 0)]))
    made = edit(t, ada, line, put("A1", ["4", "=A1*2"], ["8", "=SUM(A1:A2)"]), base_version=0, client_id="test").json
    t.same("the first edit", (made["version"], made["overwrote"], made["skipped"]), (1, [], 0))
    for copy in range(len(t.copies)):
        t.same("calculated, on every copy of Calc", values(t, ada, line, "A1:B2", copy=copy), [[4, 8], [8, 12]])
    over = edit(t, bob, line, {"type": "set", "tab": "Tab 1", "cells": [{"a": "A1", "input": "5"}]}, base_version=0).json
    t.same("Bob replaced a cell of Ada", [(o["a"], o["by"]["id"], o["before"]) for o in over["overwrote"]], [("A1", ada.id, {"t": "number", "v": 4})])
    edit(t, ada, line, {"type": "style", "tab": 1, "range": "A1:B1", "patch": {"bold": True, "num_fmt": "#,##0.00"}})
    seen = t.call(ada, f"GET {line}/tabs/1/cells?range=A1:B2").json
    by = {c["a"]: c for c in seen["cells"]}
    t.has("a formula's cell", by["B1"], v={"t": "number", "v": 10}, t="10.00", f="=A1*2", r=0, c=1)
    t.same("its style", seen["styles"][str(by["B1"]["s"])].get("bold"), True)
    t.same("who changed it", seen["accounts"][by["A1"]["by"]]["id"], ada.id)
    t.has("the answer", seen, version=3, range="A1:B2")
    csv = t.call(ada, f"GET {line}/tabs/1/cells?range=A1:B2&format=csv")
    t.same("as CSV", (csv.text, csv.headers.get("content-type"), csv.headers.get("x-calc-version")), ("5.00,10.00\r\n8,13\r\n", "text/csv; charset=utf-8", "3"))
    t.same("as CSV by header", t.call(ada, f"GET {line}/tabs/1/cells?range=A2", headers={"Accept": "text/csv"}).text, "8\r\n")
    t.same("an older version", values(t, ada, line, "A1:B2&version=1"), [[4, 8], [8, 12]])
    one = t.call(ada, f"GET {line}/tabs/1/cells/A1").json
    t.same("the cell's history", [h["by"]["id"] if isinstance(h["by"], dict) else one["accounts"][h["by"]]["id"] for h in one["history"]][-2:], [bob.id, ada.id])
    edit(t, bob, line, {"type": "undo"})
    t.same("Bob's change undone", values(t, ada, line, "A1:B1"), [[4, 8]])
    edit(t, bob, line, {"type": "redo"})
    t.same("and done again", values(t, ada, line, "A1:B1"), [[5, 10]])

    # Every other kind of edit
    version = edit(t, ada, line, {"type": "values", "tab": 1, "at": "D11", "rows": [["b", 2], ["a", 1], ["=1+1", True]]})["version"]
    t.same("raw values", values(t, ada, line, "D11:E13"), [["b", 2], ["a", 1], ["=1+1", True]])
    for change in (
        # Sorting moves whole rows, and their formulas with them. So these two rows are away from the formulas in A1:B2.
        {"type": "sort", "tab": 1, "range": "D11:E12", "by": [{"col": "D", "asc": True}], "header": False},
        {"type": "fill", "tab": 1, "from": "B1", "to": "B2:B4"},
        {"type": "insert_rows", "tab": 1, "at": 0, "count": 1},
        {"type": "delete_rows", "tab": 1, "at": 0, "count": 1},
        {"type": "insert_cols", "tab": 1, "at": 0, "count": 1},
        {"type": "delete_cols", "tab": 1, "at": 0, "count": 1},
        {"type": "move_rows", "tab": 1, "from": 3, "count": 1, "to": 5},
        {"type": "move_cols", "tab": 1, "from": 6, "count": 1, "to": 8},
        {"type": "col_width", "tab": 1, "cols": "A:B", "width": 140},
        {"type": "row_height", "tab": 1, "rows": "2:3", "height": 40},
        {"type": "hide_rows", "tab": 1, "range": "9:9"},
        {"type": "hide_cols", "tab": 1, "range": "J:J"},
        {"type": "merge", "tab": 1, "range": "F1:G1"},
        {"type": "tab_props", "tab": 1, "frozen_rows": 1, "color": "#1F5FB8"},
        {"type": "names", "names": [{"name": "Total", "ref": "'Tab 1'!$A$1:$A$2"}]},
        {"type": "chart", "chart": {"tab": 1, "kind": "bar", "title": "Bars", "range": "A1:B2", "anchor": "H2", "width": 480, "height": 300}},
        {"type": "format_rule", "tab": 1, "range": "A1:A9", "rule": {"kind": "condition", "condition": "greater", "value": "6", "second": "", "paint": {"bold": True}}},
        {"type": "add_tab", "name": "Notes"},
        {"type": "rename_tab", "tab": "Notes", "name": "Words"},
        {"type": "move_tab", "tab": "Words", "index": 0},
        {"type": "set", "tab": "Words", "cells": [{"a": "A1", "input": "=SUM(Total)"}]},
    ):
        now = edit(t, ada, line, change)["version"]
        t.that(f"the edit {change['type']} is one version", now == version + 1, now)
        version = now
    seen = t.call(ada, f"GET {line}/tabs/1/cells?range=A1:J10").json
    t.has("the tab", seen, merges=["F1:G1"], hidden_rows=[9], hidden_cols=["J"], frozen_rows=1)
    t.same("its sizes and chart", (seen["col_widths"].get("A"), seen["row_heights"].get("2"), [c["title"] for c in seen["charts"]]), (140, 40, ["Bars"]))
    t.same("sorted", values(t, ada, line, "D11:E12"), [["a", 1], ["b", 2]])
    t.same("filled", values(t, ada, line, "B1:B2"), [[10], [16]])
    names = t.call(ada, f"GET {line}/tabs").json
    t.same("the tabs in order", [b["name"] for b in names["tabs"]], ["Words", "Tab 1"])
    t.that("the names", "Total" in json.dumps(names["names"]), names["names"])
    t.same("a name in a formula", values(t, ada, line, "A1", tab="Words"), [[13]])
    rule = names["tabs"][1]["format_rules"][0]["id"]
    edit(t, ada, line, {"type": "delete_format_rule", "tab": 1, "id": rule}, {"type": "delete_chart", "id": seen["charts"][0]["id"]}, {"type": "unmerge", "tab": 1, "range": "F1:G1"},
         {"type": "show_rows", "tab": 1, "range": "9:9"}, {"type": "show_cols", "tab": 1, "range": "J:J"}, {"type": "clear", "tab": 1, "range": "D11:E13", "what": "all"}, {"type": "delete_tab", "tab": "Words"})
    t.same("several edits are one version", t.call(ada, f"GET {line}/tabs")["version"], version + 1)

    # A protected range
    edit(t, ada, line, {"type": "protect", "protection": {"tab": 1, "range": "A1:A2", "editors": [], "description": "Original"}})
    edit(t, bob, line, put("A1", ["9"]), status=403, code="protected", case=OTHER)
    edit(t, bob, line, {"type": "protect", "protection": {"tab": 1, "range": "B1", "editors": []}}, status=403, case=OTHER)
    mark = t.call(ada, f"GET {line}/tabs/1/cells?range=A1")["protections"][0]["id"]
    edit(t, ada, line, {"type": "unprotect", "id": mark})
    edit(t, bob, line, put("A1", ["9"]))

    # Refused, and nothing of it is kept
    before = t.call(ada, f"GET {line}/tabs")["version"]
    bad = edit(t, ada, line, put("A1", ["1"]), put("B1", ["=SUM("]), status=422, code="bad_formula")
    t.same("the bad edit is named", bad["error"]["details"].get("index"), 1)
    for change in ({"type": "dance"}, {"type": "set", "tab": 1}, {"type": "set", "tab": 1, "at": "A0", "rows": [["1"]]}, {"type": "clear", "tab": 1, "range": "nowhere"}, {"type": "style", "tab": 1, "range": "A1", "patch": {"bold": "very"}}):
        edit(t, ada, line, change, status=422, code="invalid_field")
    edit(t, ada, line, {"type": "undo"}, {"type": "undo"}, status=422, code="invalid_field")
    edit(t, ada, line, {"type": "rename_tab", "tab": 99, "name": "x"}, status=422, code="no_such_tab")
    edit(t, ada, line, put("A1", ["1"]), status=422, base_version=-1)
    t.call(ada, f"POST {line}/edits", 422, "invalid_field", body={"edits": []})
    t.same("nothing changed", (t.call(ada, f"GET {line}/tabs")["version"], values(t, ada, line, "A1")), (before, [[9]]))
    t.call(ada, f"GET {line}/tabs/1/cells?range=nowhere", 422, "invalid_field")
    t.call(ada, f"GET {line}/tabs/1/cells?format=xml", 422, "invalid_field")
    t.call(ada, f"GET {line}/tabs/99/cells", 404, "no_such_tab")
    t.call(ada, f"GET {line}/tabs/1/cells?version=999999", 404, "no_such_version")
    t.call(ada, f"GET {line}/tabs/1/cells/nowhere", 422, "invalid_field")


def at_once(t):
    """Many edits at the same time, by turns to every copy of Calc: none may be lost or counted twice."""
    ada, bob = person(t, "Ada"), person(t, "Bob")
    line = new_line(t, ada, "sheet", "Busy")
    share(t, ada, line, bob, "editor")

    def one(n):
        for _ in range(8):
            answer = t.call(bob if n % 2 else ada, f"POST {line}/edits", body={"edits": [put(f"A{n + 1}", [str(n)])]}, quiet=True, copy=n)
            if answer.status == 200:
                return answer["version"]
            if (answer.json or {}).get("error", {}).get("code") != "changed_elsewhere":
                break
        t.fail(f"edit {n} of 40 at once -> {answer.short()}, expected 200")
        return None

    with concurrent.futures.ThreadPoolExecutor(10) as pool:
        versions = list(pool.map(one, range(40)))
    t.same("40 edits at once are 40 versions", sorted(v for v in versions if v), list(range(1, 41)))
    for copy in range(len(t.copies)):
        t.same("each is kept, on every copy", values(t, ada, line, "A1:A40", copy=copy), [[n] for n in range(40)])


def versions(t, kind):
    ada, bob = person(t, "Ada"), person(t, "Bob", "si")
    line = new_line(t, ada, kind, "History")
    share(t, ada, f"/v1/sheets/{sheet_of(line)}", bob, "editor")
    edit(t, ada, line, put("A1", ["1", "2"]))
    t.same("a name", (named := t.call(ada, f"POST {line}/versions/1/name", body={"name": "Baseline"}).json).get("name"), "Baseline")
    t.same("its version", named["version"], 1)
    edit(t, bob, line, put("A1", ["9"]))
    edit(t, ada, line, put("B1", ["7"]))
    listed = t.call(ada, f"GET {line}/versions").json["versions"]
    t.that("newest first", [v["version"] for v in listed] == sorted((v["version"] for v in listed), reverse=True) and listed[0]["version"] == 3, listed)
    t.that("the name is listed", any(v["version"] == 1 and v["name"] == "Baseline" for v in listed), listed)
    page = t.call(ada, f"GET {line}/versions?limit=1").json
    t.that("one page of it", len(page["versions"]) == 1 and page["next_cursor"], page)
    t.that("the next page is older", t.call(ada, f"GET {line}/versions?limit=1&cursor={page['next_cursor']}")["versions"][0]["version"] < 3)
    old = t.call(ada, f"GET {line}/versions/1/tabs").json
    t.same("the tabs then", (old["version"], [b["name"] for b in old["tabs"]]), (1, ["Tab 1"]))
    t.same("the cells then", t.call(ada, f"GET {line}/versions/1/tabs/1/cells?range=A1:B1&format=values")["values"], [[1, 2]])
    diff = t.call(ada, f"GET {line}/compare?from=1&to=head").json
    t.same("what changed since", (diff["cells_changed"], diff["truncated"], sorted(diff["accounts"][c["by"]]["id"] if isinstance(c["by"], str) else c["by"]["id"] for c in diff["cells"])), (2, False, sorted([ada.id, bob.id])))
    t.same("what changed in one cell", t.call(ada, f"GET {line}/compare?from=1&to=3&tab=1&range=A1")["cells_changed"], 1)
    undone = t.call(ada, f"POST {line}/versions/1/undo-account", body={"account": bob.id}).json
    t.same("Bob's changes undone", (undone["cells_changed"], values(t, ada, line, "A1:B1")), (1, [[1, 7]]))
    t.call(ada, f"POST {line}/versions/1/restore", body={"tab": 1, "range": "B1"})
    t.same("one cell restored", values(t, ada, line, "A1:B1"), [[1, 2]])
    edit(t, ada, line, put("A1", ["50", "60"]))
    last = t.call(ada, f"POST {line}/versions/1/restore", body={})["version"]
    t.same("all restored", (values(t, ada, line, "A1:B1"), last), ([[1, 2]], t.call(ada, f"GET {line}/tabs")["version"]))
    other = t.call(ada, f"POST {line}/versions/1/new-sheet", 201, body={"title": "Recovered"}).json
    t.has("a sheet of that version", other, title="Recovered", version=0, role="owner")
    t.same("its cells", values(t, ada, f"/v1/sheets/{other['id']}", "A1:B1"), [[1, 2]])
    t.call(ada, f"DELETE {line}/versions/1/name", 204)
    t.that("the name is gone", not any(v["name"] for v in t.call(ada, f"GET {line}/versions")["versions"]))

    for query in ("limit=0", "limit=201", "cursor=-1"):
        t.call(ada, f"GET {line}/versions?{query}", 422, "invalid_field")
    for name in ("", "x" * 201):
        t.call(ada, f"POST {line}/versions/1/name", 422, "invalid_field", body={"name": name})
    t.call(ada, f"POST {line}/versions/999/name", 404, "no_such_version", body={"name": "x"})
    t.call(ada, f"DELETE {line}/versions/999/name", 404, "no_such_version")
    t.call(ada, f"GET {line}/versions/999/tabs", 404, "no_such_version")
    t.call(ada, f"GET {line}/versions/1/tabs/99/cells", 404, "no_such_tab")
    t.call(ada, f"GET {line}/versions/999/tabs/1/cells", 404, "no_such_version")
    t.call(ada, f"GET {line}/compare?from=999", 404, "no_such_version")
    t.call(ada, f"GET {line}/compare?from=1&range=A1", 422, "invalid_field")
    t.call(ada, f"POST {line}/versions/999/restore", 404, "no_such_version", body={})
    t.call(ada, f"POST {line}/versions/1/restore", 422, "invalid_field", body={"range": "A1"})
    t.call(ada, f"POST {line}/versions/1/undo-account", 422, "invalid_field", body={"account": "c:nobody-has-this"})
    t.call(ada, f"POST {line}/versions/999/new-sheet", 404, "no_such_version", body={"title": "x"})
    t.call(ada, f"POST {line}/versions/1/new-sheet", 422, "invalid_field", body={"title": "x" * 301})
    share(t, ada, f"/v1/sheets/{sheet_of(line)}", carl := person(t, "Carl"), "viewer")
    t.call(carl, f"GET {line}/versions")
    for request, body in (("POST {}/versions/1/restore", {}), ("POST {}/versions/1/name", {"name": "x"}), ("DELETE {}/versions/1/name", None), ("POST {}/versions/1/undo-account", {"account": bob.id})):
        t.call(carl, request.format(line), 403, "not_allowed", body=body, case=OTHER)


def copies(t):
    ada, bob = person(t, "Ada"), person(t, "Bob")
    sheet = new_line(t, ada, "sheet", "Copies")
    share(t, ada, sheet, bob, "editor")
    edit(t, ada, sheet, put("A1", ["1", "2"]))
    copy = t.call(bob, f"POST {sheet}/copies", 201, body={"name": "Try"}).json
    t.has("a copy", copy, name="Try", parent_id=None, forked_at=1, version=0, status="open", sheet_id=sheet_of(sheet))
    mine = f"{sheet}/copies/{copy['id']}"
    nested = t.call(bob, f"POST {mine}/copies", 201, body={"name": "Deeper"}).json
    t.same("a copy of a copy", nested["parent_id"], copy["id"])
    t.same("the open ones", sorted(ids(t.call(ada, f"GET {sheet}/copies")["copies"])), sorted([copy["id"], nested["id"]]))
    t.same("renamed", t.call(ada, f"PATCH {mine}", body={"name": "Tried"})["name"], "Tried")
    t.call(ada, f"DELETE {sheet}/copies/{nested['id']}", 204)
    t.same("one is left", ids(t.call(ada, f"GET {sheet}/copies")["copies"]), [copy["id"]])
    t.same("all of them", {c["id"]: c["status"] for c in t.call(ada, f"GET {sheet}/copies?status=all")["copies"]}, {copy["id"]: "open", nested["id"]: "deleted"})
    t.same("a closed copy can be read", values(t, ada, f"{sheet}/copies/{nested['id']}", "A1:B1"), [[1, 2]])
    edit(t, ada, f"{sheet}/copies/{nested['id']}", put("A1", ["x"]), status=409)

    edit(t, bob, mine, put("A1", ["10", "20"]))
    edit(t, ada, sheet, put("A1", ["5"]))
    seen = t.call(ada, f"GET {mine}/compare").json
    t.same("both changed A1", (seen["parent_changed"], [c["a"] for c in seen["conflicts"]], seen["diff"]["cells_changed"]), (True, ["A1"], 2))
    dry = t.call(bob, f"POST {mine}/merge", body={"dry_run": True}).json
    t.same("a try", (dry["cells_taken"], [(c["a"], c["taken"]) for c in dry["conflicts"]], values(t, ada, sheet, "A1:B1")), (2, [("A1", "copy")], [[5, 2]]))
    part = t.call(bob, f"POST {mine}/merge", body={"dry_run": True, "range": {"tab": 1, "range": "B1:B9"}}).json
    t.same("a try of a part", (part["cells_taken"], part["conflicts"]), (1, []))
    t.call(bob, f"POST {mine}/merge", 422, "invalid_field", body={"default": "neither"})
    t.call(bob, f"POST {mine}/merge", 404, "no_such_tab", body={"tabs": [99]})
    done = t.call(bob, f"POST {mine}/merge", body={"resolutions": [{"tab": 1, "a": "A1", "take": "sheet"}], "close": True}).json
    t.same("merged", (done["version"], values(t, ada, sheet, "A1:B1")), (3, [[5, 20]]))
    t.same("and closed", [c["status"] for c in t.call(ada, f"GET {sheet}/copies?status=all")["copies"] if c["id"] == copy["id"]], ["merged"])
    t.call(bob, f"POST {mine}/merge", 409, body={})
    t.call(ada, f"GET {sheet}/copies?status=lost", 422, "invalid_field")
    for name in ("", "x" * 201):
        t.call(ada, f"POST {sheet}/copies", 422, "invalid_field", body={"name": name})
    again = t.call(ada, f"POST {sheet}/copies", 201, body={"name": "Again"})["id"]
    t.call(ada, f"PATCH {sheet}/copies/{again}", 422, "invalid_field", body={"name": ""})
    t.call(ada, f"POST {sheet}/copies/{again}/copies", 422, "invalid_field", body={"name": ""})


def live(t, kind):
    """Live connections. The change is made on another copy of Calc than the one that holds the connection."""
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    line = new_line(t, ada, kind, "Live")
    share(t, ada, f"/v1/sheets/{sheet_of(line)}", bob, "editor")
    edit(t, ada, line, put("A1", ["1"]))
    stream = t.stream(ada, f"{line}/events", copy=0)
    t.that("first it says who is there", stream.wait("presence") is not None, stream.seen)
    for copy in range(len(t.copies)):
        version = edit(t, bob, line, put("A2", [str(copy)]), copy=copy, client_id="other")["version"]
        got = stream.wait("change", lambda d: d["version"] == version)
        if t.that(f"a change on copy {copy + 1} arrives", got, stream.seen[-3:]):
            t.same("who and what", (got["by"]["id"], got["changes"], got.get("client_id")), (bob.id, [{"tab": 1, "range": "A2"}], "other"))
    t.call(bob, f"POST {line}/presence", 204, body={"tab": 1, "range": "B2", "client_id": "page"}, copy=1)
    here = stream.wait("presence", lambda d: any(v["client_id"] == "page" for v in d["viewers"]))
    t.that("Bob is there", here and any((v["account"]["id"], v["tab"], v["range"]) == (bob.id, 1, "B2") for v in here["viewers"]), here or stream.seen[-3:])
    thread = t.call(bob, f"POST {line}/comments", 201, body={"tab": 1, "range": "A1", "body": "Live?"}, copy=1).json
    t.that("a comment arrives", stream.wait("comment", lambda d: d["thread"]["id"] == thread["id"]), stream.seen[-3:])
    copied = t.call(bob, f"POST {line}/copies", 201, body={"name": "Live"}, copy=1).json
    t.that("a new copy arrives", stream.wait("copy", lambda d: d["copy"]["id"] == copied["id"]), stream.seen[-3:])
    stream.close()

    late = t.stream(ada, f"{line}/events?since=1", copy=1)
    missed = [late.wait("change", lambda d, n=n: d["version"] == n) for n in range(2, version + 1)]
    t.that("missed changes come first", all(missed), late.seen)
    late.close()
    late = t.stream(ada, f"{line}/events", headers={"Last-Event-ID": str(version - 1)}, copy=0)
    t.that("also after the last one seen", late.wait("change", lambda d: d["version"] == version), late.seen)
    late.close()
    late = t.stream(ada, f"{line}/events?since=99999")
    t.same("a version it doesn't know", (late.wait("reset") or {}).get("version"), version)
    late.close()
    t.stream(None, f"{line}/events?access_token={ada.token}", status=401)

    t.stream(None, f"{line}/events", status=401)
    t.stream(eve, f"{line}/events", status=404, case=OTHER)
    t.stream(ada, f"{line}/events?since=-1", status=422)
    for given in ({"tab": 1, "range": "nowhere"}, {"tab": [1]}):
        t.call(ada, f"POST {line}/presence", 422, "invalid_field", body=given)
    t.call(ada, f"POST {line}/presence", 404, "no_such_tab", body={"tab": 99})

    # Taking the access away ends the connection
    watching = t.stream(bob, f"{line}/events", copy=0)
    watching.wait("presence")
    t.call(ada, f"DELETE /v1/sheets/{sheet_of(line)}/sharing/{bob.uuid}", 204, copy=1)
    t.that("it ends without access", watching.wait("access", seconds=30), watching.seen)
    watching.close()

    # A pass, for Calc's own pages
    page = {"Origin": t.origin}
    given = t.call(ada, f"POST {line}/events/pass", copy=0).json
    t.same("how long a pass lasts", given["expires_in"], 60)
    t.stream(None, f"{line}/events?pass={given['pass']}", status=403, case=WRONG)
    t.stream(None, f"{line}/events?pass={given['pass']}", headers={"Origin": "https://elsewhere.example"}, status=403, case=WRONG)
    opened = t.stream(None, f"{line}/events?pass={given['pass']}", headers=page, copy=1)
    t.that("a pass opens it, on the other copy", opened.wait("presence") is not None, opened.seen)
    version = edit(t, ada, line, put("A3", ["pass"]), copy=0)["version"]
    t.that("changes arrive with a pass", opened.wait("change", lambda d: d["version"] == version), opened.seen)
    opened.close()
    for copy in range(len(t.copies)):
        spent = t.stream(None, f"{line}/events?pass={given['pass']}", headers=page, copy=copy, status=401, case=WRONG)
        t.that("a pass works once", b"pass_ended" in spent.body, spent.body.decode())
    elsewhere = new_line(t, ada, "sheet")
    given = t.call(ada, f"POST {line}/events/pass").json
    t.stream(None, f"{elsewhere}/events?pass={given['pass']}", headers=page, status=401, case=WRONG)
    t.stream(None, f"{line}/events?pass=nonsense", headers=page, status=401, case=WRONG)
    token = t.stand("POST /test/tokens", {"uuid": ada.uuid})["token"]
    given = t.call(token, f"POST {line}/events/pass").json
    t.stand("POST /test/sign-out", {"token": token})
    time.sleep(1)
    t.stream(None, f"{line}/events?pass={given['pass']}", headers=page, status=401)


def commands(t, kind):
    """Results of JavaScript that a browser ran. The server only stores them."""
    ada, bob = person(t, "Ada"), person(t, "Bob")
    line = new_line(t, ada, kind, "Commands")
    share(t, ada, f"/v1/sheets/{sheet_of(line)}", bob, "viewer")
    edit(t, ada, line, put("A1", ["5"]))
    given = {"code": "throw new Error('never runs here')", "base_version": 1, "inputs": [1], "columns": ["total", "text"], "rows": [[30, "=1+1"], [None, True]], "into": {"new_tab": "Totals"}}
    t.call(bob, f"POST {line}/run", 403, "not_allowed", body=given, case=OTHER)
    done = t.call(ada, f"POST {line}/run", body=given).json
    t.has("the result", done, columns=given["columns"], rows=given["rows"], row_count=2, truncated=False, version=2)
    t.same("its tab", (done["tab"]["name"], done["tab"]["code"]["language"], done["tab"]["code"]["inputs"]), ("Totals", "javascript", [1]))
    t.same("its cells", values(t, ada, line, "A1:B3", tab="Totals"), [["total", "text"], [30, "=1+1"], [None, True]])
    t.call(ada, f"POST {line}/run", 409, "conflict", body=given)
    again = t.call(ada, f"POST {line}/run", body={**given, "base_version": 2, "columns": ["n"], "rows": [[7]], "into": {"tab": done["tab"]["id"], "at": "A1", "replace": True}}).json
    t.same("a command run again replaces its tab", (again["version"], values(t, ada, line, "A1:B3", tab="Totals")), (3, [["n", None], [7, None], [None, None]]))
    given = {**given, "base_version": 3}
    for wrong in ({"language": "python"}, {"rows": [[1]]}, {"into": {}}, {"columns": []}, {"inputs": ["x"]}):
        t.call(ada, f"POST {line}/run", 422, "invalid_field", body={**given, **wrong})

    # Functions of a sheet, and their results
    double = {"name": "DOUBLE_VALUE", "parameters": ["value"], "code": "return value * 2;"}
    before = t.call(bob, f"GET {line}/functions").json
    t.same("no functions yet", (before["version"], before["functions"], before["calls"]), (3, [], []))
    put_it = {"base_version": 3, "function": double}
    t.call(bob, f"PUT {line}/functions", 403, "not_allowed", body=put_it, case=OTHER)
    t.same("a function", t.call(ada, f"PUT {line}/functions", body=put_it)["version"], 4)
    t.call(ada, f"PUT {line}/functions", 409, "conflict", body=put_it)
    t.call(ada, f"PUT {line}/functions", 422, "invalid_field", body={"base_version": 4, "function": {**double, "name": "not a name"}})
    t.call(ada, f"PUT {line}/functions", 422, "invalid_field", body={"base_version": 4, "function": {**double, "account": bob.uuid}})
    edit(t, ada, line, put("B1", ["=DOUBLE_VALUE(A1)", "=B1+1"]))
    now = t.call(ada, f"GET {line}/functions").json
    t.same("a call waits for a browser", [(c["name"], c["row"], c["col"], c["args"]) for c in now["calls"]], [("DOUBLE_VALUE", 0, 1, [5])])
    results = {"base_version": now["version"], "epoch": now["epoch"], "results": [[now["calls"][0]["id"], {"rows": [[{"t": "number", "v": 10}]]}]]}
    t.call(bob, f"POST {line}/javascript/results", 403, "not_allowed", body=results, case=OTHER)
    t.call(ada, f"POST {line}/javascript/results", body=results)
    for copy in range(len(t.copies)):
        t.same("the results are in", values(t, bob, line, "A1:C1", copy=copy), [[5, 10, 11]])
    t.call(ada, f"POST {line}/javascript/results", 409, body=results)
    t.call(ada, f"POST {line}/javascript/results", 422, "invalid_field", body={**results, "results": []})
    t.call(ada, f"POST {line}/javascript/results", 413, "too_large", raw=b'{"x":"' + b"x" * (8 << 20) + b'"}', headers={"Content-Type": "application/json"})


def comments(t, kind):
    ada, bob, carl, eve = person(t, "Ada"), person(t, "Bob", "si"), person(t, "Carl"), person(t, "Eve")
    line = new_line(t, ada, kind, "Talk")
    sheet = f"/v1/sheets/{sheet_of(line)}"
    share(t, ada, sheet, bob, "commenter")
    share(t, ada, sheet, carl, "viewer")
    edit(t, ada, line, put("A1", ["name", "1,200"]))
    said = t.call(bob, f"POST {line}/comments", 201, body={"tab": 1, "range": "A1:B1", "body": f"Look, @{ada.id}"}).json
    t.has("a comment", said, tab=1, tab_name="Tab 1", range="A1:B1", quote="name | 1,200", status="open", detached=False, copy_id=line.split("/")[5] if kind == "copy" else None)
    first = said["comments"][0]
    t.same("its author and mention", (first["author"]["id"], [m["id"] for m in first["mentions"]], first["body"]), (bob.id, [ada.id], f"Look, @{ada.id}"))
    t.same("the list", ids(t.call(carl, f"GET {line}/comments")["threads"]), [said["id"]])
    t.same("the list of one tab", ids(t.call(ada, f"GET {line}/comments?tab=1&status=all")["threads"]), [said["id"]])
    t.same("none is resolved", t.call(ada, f"GET {line}/comments?status=resolved")["threads"], [])
    for given, status in (({"range": "A1", "body": "x"}, 403),):
        t.call(carl, f"POST {line}/comments", status, "not_allowed", body={"tab": 1, **given}, case=OTHER)
    for given in ({"body": ""}, {"body": "x" * 10001}, {"body": "Hi @c:nobody-has-this"}, {"body": "x", "range": "nowhere"}):
        t.call(ada, f"POST {line}/comments", 422, "invalid_field", body={"tab": 1, "range": "A1", **given})
    t.call(ada, f"POST {line}/comments", 404, "no_such_tab", body={"tab": 99, "body": "x"})
    t.call(ada, f"GET {line}/comments?status=lost", 422, "invalid_field")
    edit(t, ada, line, {"type": "insert_rows", "tab": 1, "at": 0, "count": 2})
    t.has("it moves with its cells", t.call(ada, f"GET /v1/comments/{said['id']}").json, range="A3:B3", original_range="A1:B1")
    t.same("found by its comment too", t.call(ada, f"GET /v1/comments/{first['id']}")["id"], said["id"])

    answered = t.call(ada, f"POST /v1/comments/{said['id']}/replies", 201, body={"body": "I see"}).json
    t.same("a reply", (answered["thread_id"], answered["author"]["id"], answered["body"]), (said["id"], ada.id, "I see"))
    changed = t.call(ada, f"PATCH /v1/comments/{answered['id']}", body={"body": "I see it"})
    t.that("changed", "I see it" in changed.text and t.call(ada, f"GET /v1/comments/{said['id']}")["comments"][1]["edited_at"], changed.short())
    t.call(bob, f"PATCH /v1/comments/{answered['id']}", 403, "not_allowed", body={"body": "x"}, case=OTHER)
    t.call(ada, f"PATCH /v1/comments/{answered['id']}", 422, "invalid_field", body={"body": ""})
    t.call(ada, f"POST /v1/comments/{said['id']}/replies", 422, "invalid_field", body={"body": " "})
    react = f"/v1/comments/{answered['id']}/reactions"
    t.same("a reaction", [(r["emoji"], [a["id"] for a in r["accounts"]]) for r in t.call(bob, f"POST {react}", body={"emoji": "👍"})["reactions"]], [("👍", [bob.id])])
    t.call(bob, f"POST {react}", 422, "invalid_field", body={"emoji": "two words"})
    t.call(carl, f"POST {react}", 403, "not_allowed", body={"emoji": "👍"}, case=OTHER)
    t.same("somebody else can't take it back", len(t.call(ada, f"DELETE {react}/{quote('👍')}", case=OTHER)["reactions"]), 1)
    t.same("taken back", t.call(bob, f"DELETE {react}/{quote('👍')}")["reactions"], [])
    t.has("resolved", t.call(ada, f"POST /v1/comments/{said['id']}/resolve").json, status="resolved")
    t.same("in the list of resolved", ids(t.call(ada, f"GET {line}/comments?status=resolved")["threads"]), [said["id"]])
    t.call(carl, f"POST /v1/comments/{said['id']}/reopen", 403, "not_allowed", case=OTHER)
    t.has("open again", t.call(ada, f"POST /v1/comments/{said['id']}/reopen").json, status="open", resolved_by=None)
    t.call(carl, f"DELETE /v1/comments/{answered['id']}", 403, "not_allowed", case=OTHER)
    t.call(ada, f"DELETE /v1/comments/{answered['id']}", 204)
    t.same("one comment is left", len(t.call(ada, f"GET /v1/comments/{said['id']}")["comments"]), 1)
    for request, body in (("GET /v1/comments/{}", None), ("PATCH /v1/comments/{}", {"body": "x"}), ("DELETE /v1/comments/{}", None), ("POST /v1/comments/{}/replies", {"body": "x"}), ("POST /v1/comments/{}/resolve", None), ("POST /v1/comments/{}/reopen", None), ("POST /v1/comments/{}/reactions", {"emoji": "x"}), ("DELETE /v1/comments/{}/reactions/x", None)):
        for none in (NOBODY, "not-an-id"):
            t.call(ada, request.format(none), 404, "not_found", body=body)


# -- Files


def files(t, kind, conversions):
    ada = person(t, "Ada")
    line = new_line(t, ada, kind, "Files")
    edit(t, ada, line, put("A1", ["region", "amount"], ["EU", "10"], ["US", "=B2*2"]), {"type": "add_tab", "name": "More"})
    csv = b"region,amount\nEU,10\nUS,20\n"
    got = t.call(ada, f"GET {line}/download?format=csv&tab=1")
    t.same("CSV", (got.body, "attachment" in got.headers.get("content-disposition", "")), (csv, True))
    t.same("TSV", t.call(ada, f"GET {line}/download?format=tsv").body, csv.replace(b",", b"\t"))
    t.same("JSON", t.call(ada, f"GET {line}/download?format=json").json["tabs"][0], {"name": "Tab 1", "rows": [["region", "amount"], ["EU", 10], ["US", 20]]})
    t.that("JSON with formulas", '"=B2*2"' in t.call(ada, f"GET {line}/download?format=json&formulas=true").text)
    t.that("HTML", "<table" in (page := t.call(ada, f"GET {line}/download?format=html")).text and "region" in page.text, page.short())
    t.same("an older version", t.call(ada, f"GET {line}/download?format=csv&version=0").body.strip(), b"")
    excel = t.call(ada, f"GET {line}/download?format=xlsx").body
    t.that("XLSX is a zip file", excel.startswith(b"PK"), repr(excel[:20]))
    parquet = t.call(ada, f"GET {line}/download?format=parquet&tab=1").body
    t.that("Parquet is one", parquet[:4] == parquet[-4:] == b"PAR1", repr(parquet[:20]))

    # The same files open again: as a new sheet, and as tabs of this one
    for name, data in (("data.csv", csv), ("data.tsv", csv.replace(b",", b"\t")), ("data.xlsx", excel), ("data.parquet", parquet), ("data.json", b'[{"region":"EU","amount":10},{"region":"US","amount":20}]')):
        made = t.call(ada, f"POST /v1/sheets/import?filename={name}&title=Opened", 201, raw=data).json
        t.has(f"{name} as a sheet", made, title="Opened", version=1)
        t.same(f"{name}: its cells", values(t, ada, f"/v1/sheets/{made['id']}", "A1:B3", tab=made["tabs"][0]["id"]), [["region", "amount"], ["EU", 10], ["US", 20]])
    formula = t.call(ada, f"GET /v1/sheets/{t.call(ada, 'POST /v1/sheets/import?filename=data.xlsx', 201, raw=excel)['id']}/tabs/1/cells/B3").json
    t.same("XLSX keeps formulas", formula.get("f"), "=B2*2")
    added = t.call(ada, f"POST {line}/tabs/import?filename=extra.csv&mode=new_tab", raw=csv).json
    t.same("a new tab", [b["name"] for b in added["tabs"]], ["Tab 1", "More", "extra"])
    replaced = t.call(ada, f"POST {line}/tabs/import?filename=other.csv&mode=replace&tab=More", raw=b"x,y\r\n1,2\r\n").json
    t.same("a replaced tab", (len(replaced["tabs"]), values(t, ada, line, "A1:B2", tab=2)), (3, [["x", "y"], [1, 2]]))

    # Refused
    for path in ("/v1/sheets/import?", f"{line}/tabs/import?mode=new_tab&"):
        t.call(ada, f"POST {path}filename=what.xyz", 422, "unknown_format", raw=b"\x00\x01\x02")
        t.call(ada, f"POST {path}filename=page.pdf", 422, "unsupported_format", raw=b"%PDF-1.4")
        t.call(ada, f"POST {path.rstrip('?&')}", 400, "invalid_request", raw=csv)
        t.call(ada, f"POST {path}filename=broken.xlsx", 422, raw=b"PK\x03\x04 not a workbook")
    t.call(ada, f"POST {line}/tabs/import?filename=odd.csv&mode=new_tab", raw=b"odd\x00text,1\n")
    t.call(ada, "POST /v1/sheets/import?filename=odd.csv", 201, raw=b"odd\x00text,1\n")
    folder, eve = t.call(ada, "POST /v1/folders", 201, body={"name": "x"})["id"], person(t, "Eve")
    t.same("into a folder", t.call(ada, f"POST /v1/sheets/import?filename=a.csv&folder_id={folder}", 201, raw=csv)["folder_id"], folder)
    t.call(eve, f"POST /v1/sheets/import?filename=a.csv&folder_id={folder}", 422, "invalid_field", raw=csv, case=OTHER)
    t.call(ada, f"POST {line}/tabs/import?filename=a.csv&mode=sideways", 422, "invalid_field", raw=csv)
    t.call(ada, f"POST {line}/tabs/import?filename=a.csv&mode=replace", 422, "invalid_field", raw=csv)
    t.call(ada, f"GET {line}/download?format=doc", 422, "invalid_field")
    t.call(ada, f"GET {line}/download", 400, "invalid_request")
    t.call(ada, f"GET {line}/download?format=csv&tab=99", 404)
    t.call(ada, f"GET {line}/download?format=csv&version=999", 404, "no_such_version")
    most = t.call(None, "GET /v1/meta")["limits"]["max_upload_bytes"]
    if most <= 20_000_000:
        for path in ("/v1/sheets/import?", f"{line}/tabs/import?mode=new_tab&"):
            t.call(ada, f"POST {path}filename=big.csv", 413, "too_large", raw=b"a,b\r\n" * (most // 5 + 1))
    elif "too large files (start Calc with a small CALC_MAX_UPLOAD_BYTES)" not in t.left_out:
        t.left_out.append("too large files (start Calc with a small CALC_MAX_UPLOAD_BYTES)")

    # XLS, ODS, PDF and Numbers need LibreOffice or Python, and those need their box (crates/confine).
    starts = {"xls": b"\xd0\xcf\x11\xe0", "ods": b"PK", "pdf": b"%PDF", "numbers": b"PK"}
    if conversions == "work":
        for form in ("xls", "ods", "pdf"):
            made = t.call(ada, f"GET {line}/download?format={form}").body
            t.that(f"{form} is one", made.startswith(starts[form]), repr(made[:20]))
            if form != "pdf":
                back = t.call(ada, f"POST /v1/sheets/import?filename=back.{form}", 201, raw=made).json
                t.same(f"{form} opens again", values(t, ada, f"/v1/sheets/{back['id']}", "A1:B3"), [["region", "amount"], ["EU", 10], ["US", 20]])
        # Numbers can't hold formulas, so this one has values only.
        t.call(ada, f"GET {line}/download?format=numbers", 422, "code_failed")
        plain = t.call(ada, "POST /v1/sheets/import?filename=plain.csv", 201, raw=b"region,amount\nEU,10\n").json["id"]
        made = t.call(ada, f"GET /v1/sheets/{plain}/download?format=numbers").body
        t.that("numbers is one", made.startswith(starts["numbers"]), repr(made[:20]))
        back = t.call(ada, "POST /v1/sheets/import?filename=back.numbers", 201, raw=made).json
        t.same("numbers opens again", values(t, ada, f"/v1/sheets/{back['id']}", "A1:B2"), [["region", "amount"], ["EU", 10]])
        t.call(ada, "POST /v1/sheets/import?filename=broken.numbers", 422, "code_failed", raw=starts["numbers"] + b"\x00" * 600)
        return
    refused = [t.call(ada, f"GET {line}/download?format={form}", 422, "code_failed") for form in starts]
    refused += [t.call(ada, f"POST /v1/sheets/import?filename=old.{form}", 422, "code_failed", raw=starts[form] + b"\x00" * 600) for form in ("xls",)]
    for answer in refused:
        said = (answer.json or {}).get("error", {})
        t.that(f"{answer.asked[:60]}: the message says that it doesn't work here, and what does", "can't" in said.get("message", "") and "XLSX" in said.get("hint", ""), said)


def imports(t):
    """A file sent in parts and read in the background, with the messages about it."""
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    row = b"%05d,some words to fill a line of this file\r\n"
    data = b"n,text\r\n" + b"".join(row % n for n in range(CHUNK // len(row % 0) + 1000))
    parts = [data[:CHUNK], data[CHUNK:]]

    def job(who=ada, content=data, start=True, **more):
        path = f"/v1/imports/{uuid.uuid4()}"
        t.call(who, f"PUT {path}", body={"filename": "parts.csv", "size": len(content), **more})
        if start:
            for n in range(0, len(content), CHUNK):
                t.call(who, f"POST {path}/chunks/{n // CHUNK}", raw=content[n : n + CHUNK])
            t.call(who, f"POST {path}/start")
        return path

    def finished(who, path, state="completed"):
        last = {}

        def look():
            last.update(t.call(who, f"GET {path}").json)
            return last["state"] in ("completed", "failed", "cancelled")

        t.until(f"{path} ends", look, 60)
        t.same("how it ended", (last["state"], (last.get("error") or {}).get("message") if state == "completed" else None), (state, None))
        return last

    # Hears of it as it happens
    stream = t.stream(ada, "/v1/imports/events", copy=0)
    ready = stream.wait("ready", seconds=30)
    t.that("ready", ready and ready["session_id"], stream.seen)
    others = t.stream(eve, "/v1/imports/events", copy=1, case=OTHER)
    others.wait("ready", seconds=30)

    path = f"/v1/imports/{uuid.uuid4()}"
    request = {"filename": "parts.csv", "size": len(data), "title": "In parts"}
    first = t.call(ada, f"PUT {path}", body=request).json
    t.has("a new import", first, state="uploading", chunks=[], uploaded=0, chunk_size=CHUNK, result=None, error=None)
    t.same("the same again", t.call(ada, f"PUT {path}", body=request)["state"], "uploading")
    t.call(ada, f"PUT {path}", 409, body={**request, "title": "Other"})
    t.call(ada, f"POST {path}/start", 409)
    t.has("the first part", t.call(ada, f"POST {path}/chunks/0", raw=parts[0]).json, chunks=[0], uploaded=CHUNK)
    t.call(ada, f"POST {path}/chunks/0", raw=parts[0])
    t.call(ada, f"POST {path}/chunks/0", 409, raw=b"x" * CHUNK)
    t.call(ada, f"POST {path}/chunks/7", 422, "invalid_field", raw=b"x")
    t.call(ada, f"POST {path}/chunks/1", 422, "invalid_field", raw=b"short")
    t.call(ada, f"POST {path}/chunks/1", 400, "invalid_request", raw=b"x" * (CHUNK + 1000))

    # The second part goes straight from a page, with a pass
    page = {"Origin": t.origin}
    given = t.call(ada, f"POST {path}/chunks/pass").json
    t.same("how long that pass lasts", given["expires_in"], 600)
    t.call(None, f"POST {path}/chunks/1", 403, "not_allowed", raw=parts[1], headers={"X-Calc-Pass": given["pass"]}, case=WRONG)
    t.call(None, f"POST {path}/chunks/1", 401, "pass_ended", raw=parts[1], headers={"X-Calc-Pass": "nonsense", **page}, case=WRONG)
    for _ in t.copies:
        t.has("the second part, with a pass", t.call(None, f"POST {path}/chunks/1", raw=parts[1], headers={"X-Calc-Pass": given["pass"], **page}).json, chunks=[0, 1], uploaded=len(data))
    t.call(None, f"POST {path}/start", 401, headers={"X-Calc-Pass": given["pass"], **page})
    t.that("started", t.call(ada, f"POST {path}/start")["state"] in ("queued", "processing", "completed"))
    t.call(ada, f"POST {path}/chunks/1", 409, raw=parts[1])
    done = finished(ada, path)
    t.that("the message about it arrives", stream.wait("import", lambda d: d["import_id"] == path.split("/")[-1], 30), stream.seen)
    sheet = done["result"]["sheet"]
    t.has("its sheet", t.call(ada, f"GET /v1/sheets/{sheet}").json, title="In parts", version=0, role="owner")
    t.same("its last row", values(t, ada, f"/v1/sheets/{sheet}", "A1:B2"), [["n", "text"], ["00000", "some words to fill a line of this file"]])
    t.that("in the list", path.split("/")[-1] in ids(t.call(ada, "GET /v1/imports").json["imports"]))
    t.same("somebody else's list is empty", t.call(eve, "GET /v1/imports", case=OTHER).json["imports"], [])
    t.same("a finished one is not tried again", t.call(ada, f"POST {path}/retry")["state"], "completed")
    t.same("put away", t.call(ada, f"DELETE {path}")["dismissed"], True)
    t.same("and not in the list", ids(t.call(ada, "GET /v1/imports").json["imports"]), [])

    # Into a sheet that exists, and into a copy of it
    small = b"a,b\r\n1,2\r\n"
    target = new_line(t, ada, "sheet", "Target")
    copy = t.call(ada, f"POST {target}/copies", 201, body={"name": "c"})["id"]
    for more in ({"sheet": sheet_of(target)}, {"sheet": sheet_of(target), "copy": copy}):
        result = finished(ada, job(content=small, **more))["result"]
        t.has("where it went", result, **{"copy": None, **more}, version=1)
        place = target + (f"/copies/{copy}" if "copy" in more else "")
        t.same("two tabs", [b["name"] for b in t.call(ada, f"GET {place}/tabs")["tabs"]], ["Tab 1", "parts"])
    for more in ({"sheet": sheet_of(target)}, {"folder_id": t.call(ada, "POST /v1/folders", 201, body={"name": "x"})["id"]}):
        t.that("nobody imports into what is hidden", t.call(eve, f"PUT /v1/imports/{uuid.uuid4()}", 404 if "sheet" in more else 422, body={"filename": "a.csv", "size": 4, **more}, case=OTHER).status >= 400)

    # One that can't be read, and one that is cancelled
    broken = job(content=b"PK\x03\x04 not a workbook", filename="broken.xlsx")
    t.that("why it failed", finished(ada, broken, "failed")["error"]["message"])
    t.that("another try", t.call(ada, f"POST {broken}/retry")["state"] in ("queued", "processing", "failed"))
    finished(ada, broken, "failed")
    t.same("cancelled", t.call(ada, f"DELETE {job(start=False)}")["state"], "cancelled")

    most = t.call(None, "GET /v1/meta")["limits"]["max_upload_bytes"]
    t.call(ada, f"PUT /v1/imports/{uuid.uuid4()}", 413, "too_large", body={"filename": "a.csv", "size": most + 1})
    for given in ({"filename": "a.csv"}, {"filename": "a.csv", "size": 4, "colour": "red"}, {"filename": "a.csv", "size": 4, "copy": copy}):
        t.call(ada, f"PUT /v1/imports/{uuid.uuid4()}", 422, "invalid_field", body=given)

    t.that("Eve heard nothing", not any(e[0] == "import" for e in others.seen) and others.wait("import", seconds=1) is None, others.seen)
    for open_one in (stream, others):
        open_one.close()
    t.stream(None, "/v1/imports/events", status=401)
    given = t.call(ada, "POST /v1/imports/events/pass").json
    byeve = t.call(eve, "POST /v1/imports/events/pass", case=OTHER).json
    t.stream(None, f"/v1/imports/events?pass={given['pass']}", status=403, case=WRONG)
    opened = t.stream(None, f"/v1/imports/events?pass={given['pass']}", headers=page)
    foreign = t.stream(None, f"/v1/imports/events?pass={byeve['pass']}", headers=page, case=OTHER)
    t.that("a pass opens it", opened.wait("ready", seconds=30) and foreign.wait("ready", seconds=30), opened.seen)
    path = job(content=small)
    finished(ada, path)
    t.that("Ada's pass hears Ada's import", opened.wait("import", lambda d: d["import_id"] == path.split("/")[-1], 30), opened.seen)
    t.that("Eve's doesn't", foreign.wait("import", seconds=1) is None, foreign.seen)
    opened.close()
    foreign.close()
    t.stream(None, f"/v1/imports/events?pass={given['pass']}", headers=page, status=401, case=WRONG)
    t.call(None, "POST /v1/imports/events/pass?x=1", 401, "signed_out")


# -- What belongs to an account


def library(t):
    """Saved number formats and functions of an account, and search."""
    ada, eve = person(t, "Ada"), person(t, "Eve")
    kept = t.call(ada, "POST /v1/me/formats", 201, body={"name": " Lakh ", "code": "#,##,##0.00"}).json
    t.has("a format", kept, name="Lakh", code="#,##,##0.00")
    path = f"/v1/me/formats/{kept['id']}"
    t.same("the formats", t.call(ada, "GET /v1/me/formats")["formats"], [kept])
    t.same("somebody else has none", t.call(eve, "GET /v1/me/formats", case=OTHER)["formats"], [])
    t.call(ada, "POST /v1/me/formats", 409, "format_name_exists", body={"name": "lakh", "code": "0"})
    t.call(eve, "POST /v1/me/formats", 201, body={"name": "Lakh", "code": "0"}, case=OTHER)
    t.has("changed", t.call(ada, f"PUT {path}", body={"name": "Crore", "code": "0.0"}).json, id=kept["id"], name="Crore", code="0.0")
    for given in ({"name": "", "code": "0"}, {"name": "x" * 81, "code": "0"}, {"name": "x", "code": ""}, {"name": "x", "code": "0" * 513}, {"name": "x"}):
        t.call(ada, "POST /v1/me/formats", 422, "invalid_field", body=given)
        t.call(ada, f"PUT {path}", 422, "invalid_field", body=given)
    t.call(ada, "POST /v1/me/formats", 413, "too_large", body={"name": "x", "code": "0" * 40000})
    t.call(ada, f"DELETE {path}", 204)
    t.same("none is left", t.call(ada, "GET /v1/me/formats")["formats"], [])
    t.has("a preview", t.call(ada, "POST /v1/formats/preview", body={"value": {"t": "number", "v": 1234567.891}, "code": "#,##,##0.00"}).json, text="12,34,567.89")
    t.call(ada, "POST /v1/formats/preview", 422, "invalid_field", body={"value": {"t": "number", "v": 1}, "code": "0" * 513})
    t.call(ada, "POST /v1/formats/preview", 422, "invalid_field", body={"value": 5, "code": "0"})

    double = {"name": "DOUBLE_VALUE", "parameters": ["value"], "code": "return value * 2;"}
    path = "/v1/me/functions/DOUBLE_VALUE"
    t.has("a function", t.call(ada, f"PUT {path}", body={**double, "name": "double_value"}).json, **double, account=ada.uuid)
    t.same("the functions", [f["name"] for f in t.call(ada, "GET /v1/me/functions")["functions"]], ["DOUBLE_VALUE"])
    t.same("somebody else has none", t.call(eve, "GET /v1/me/functions", case=OTHER)["functions"], [])
    t.call(eve, f"PUT {path}", body={**double, "code": "return 3;"}, case=OTHER)
    t.call(eve, f"DELETE {path}", case=OTHER)
    t.same("Ada's is as it was", [f["code"] for f in t.call(ada, "GET /v1/me/functions")["functions"]], [double["code"]])
    for given in ({**double, "parameters": ["a b"]}, {**double, "code": "x" * 70000}, {"name": "DOUBLE_VALUE"}):
        t.call(ada, f"PUT {path}", 422, "invalid_field", body=given)
    t.same("removed", t.call(ada, f"DELETE {path}").json, {"deleted": True})
    t.same("no functions", t.call(ada, "GET /v1/me/functions")["functions"], [])


def search(t):
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    word = f"needle{RUN}{secrets.token_hex(2)}"
    named = new_sheet(t, ada, f"All about {word}")["id"]
    filled = t.call(ada, "POST /v1/sheets/import?filename=words.csv", 201, raw=f"a,b\r\nx,the {word}\r\n".encode())["id"]
    found = t.call(ada, f"GET /v1/search?q={word}").json["results"]
    t.same("by title and by cell", sorted(r["sheet"]["id"] for r in found), sorted([named, filled]))
    t.same("the cell", [(m["tab_name"], m["a"], m["text"]) for r in found if r["sheet"]["id"] == filled for m in r["matches"]], [("words", "B2", f"the {word}")])
    t.same("only as many as asked", len(t.call(ada, f"GET /v1/search?q={word}&limit=1").json["results"]), 1)
    t.same("somebody else finds nothing", t.call(eve, f"GET /v1/search?q={word}", case=OTHER).json["results"], [])
    share(t, ada, f"/v1/sheets/{filled}", bob, "viewer")
    t.same("Bob finds what is shared", [r["sheet"]["id"] for r in t.call(bob, f"GET /v1/search?q={word}").json["results"]], [filled])
    for query in ("", "?q=", "?q=" + "x" * 201, "?q=x&limit=0", "?q=x&limit=101"):
        t.call(ada, f"GET /v1/search{query}", 422, "invalid_field")


def people(t):
    ada, bob, cleo, eve = person(t, "Ada"), person(t, "Bob", "si"), person(t, "Cleo"), person(t, "Eve")
    made = t.call(ada, "POST /v1/contacts", body={"id": bob.id, "name": "Research partner", "trust": 2}).json
    t.has("a contact", made, uuid=bob.uuid, id=bob.id, kind="silicon", display_name="Research partner", trust=2)
    t.has("the same again", t.call(ada, "POST /v1/contacts", body={"id": bob.id, "name": "Research partner", "trust": 2}).json, uuid=bob.uuid)
    t.call(ada, "POST /v1/contacts", 409, body={"id": bob.id, "name": "Someone else", "trust": 2})
    photo = t.stand("POST /test/contacts", {"owner": ada.uuid, "uuid": cleo.uuid, "name": "Cleo", "trust": 9, "photo": True, "email": cleo.email})["photo_id"]
    book = t.call(ada, "GET /v1/contacts").json
    t.same("the contacts, most trusted first", ([p["uuid"] for p in book["items"]], book["total"], book["offset"]), ([cleo.uuid, bob.uuid], 2, 0))
    t.same("a page of them", [p["uuid"] for p in t.call(ada, "GET /v1/contacts?offset=1&limit=1")["items"]], [bob.uuid])
    t.same("one by name", [p["uuid"] for p in t.call(ada, "GET /v1/contacts?q=research")["items"]], [bob.uuid])
    t.same("somebody else's book is empty", t.call(eve, "GET /v1/contacts", case=OTHER)["items"], [])
    t.call(eve, "POST /v1/contacts", body={"id": bob.id, "name": "Mine", "trust": 1}, case=OTHER)
    t.same("Ada's book is as it was", t.call(ada, "GET /v1/contacts?q=research")["total"], 1)
    picture = t.call(ada, f"GET /v1/contacts/photos/{photo}")
    t.same("a photo", (picture.headers.get("content-type"), picture.body[:4]), ("image/png", b"\x89PNG"))
    t.call(eve, f"GET /v1/contacts/photos/{photo}", 404, case=OTHER)
    t.call(ada, f"GET /v1/contacts/photos/{NOBODY}", 404)
    found = t.call(ada, f"GET /v1/people?q={eve.id}").json
    t.same("an exact id is found", ((found.get("resolved") or {}).get("uuid"), found["contacts_status"]), (eve.uuid, "available"))
    t.that("contacts are suggested", {bob.uuid, cleo.uuid} <= {p["uuid"] for p in t.call(ada, "GET /v1/people")["items"]})
    mine = t.call(eve, "GET /v1/people?q=research", case=OTHER).json
    t.that("Ada's names are not shown to others", not any(p["display_name"] == "Research partner" for p in mine["items"]), mine)
    for given, status in (({"id": bob.id, "name": "x", "trust": 0}, 422), ({"id": bob.id, "name": "", "trust": 1}, 422), ({"id": ada.id, "name": "Me", "trust": 1}, 422), ({"id": "c:nobody-has-this", "name": "x", "trust": 1}, 404), ({"id": bob.id, "name": "x", "trust": 1, "colour": "red"}, 422)):
        t.call(ada, "POST /v1/contacts", status, body=given)
    for route in ("people", "contacts"):
        for query in ("limit=0", "limit=201", "q=" + "x" * 257):
            t.call(ada, f"GET /v1/{route}?{query}", 422, "invalid_field")


def organizations(t):
    org = f"studio{RUN}{secrets.token_hex(2)}"
    boss, worker = (Person(t.stand("POST /test/accounts", {"id": f"c:{n}.{org}"})) for n in ("boss", "worker"))
    eve = person(t, "Eve")
    t.stand("POST /test/organizations", {"org": org, "members": {boss.uuid: True, worker.uuid: False}, "teams": []})
    mine = t.call(boss, "GET /v1/organizations").json
    t.same("whose it is", mine["account_uuid"], boss.uuid)
    t.that("the organization and its group", len(mine["organizations"]) == 1 and mine["groups"] == [f"organization:{org}"] and mine["share_targets"], mine)
    none = t.call(eve, "GET /v1/organizations", case=OTHER).json
    t.same("somebody else has none", (none["organizations"], none["groups"], none["share_targets"]), ([], [], []))
    path = f"/v1/organizations/{org}"
    seen = t.call(boss, f"GET {path}").json
    t.same("its members", sorted(m["uuid"] for m in seen["members"]), sorted([boss.uuid, worker.uuid]))
    key = {"Idempotency-Key": str(uuid.uuid4())}
    act = {"action": "team_create", "name": "Design"}
    made = t.call(boss, f"POST {path}/actions", body=act, headers=key).json
    t.same("the same key is one action", t.call(boss, f"POST {path}/actions", body=act, headers=key).json, made)
    t.same("the teams", [x["name"] for x in t.call(boss, f"GET {path}")["teams"]], ["Design"])
    t.call(boss, f"POST {path}/actions", 422, "invalid_field", body=act)
    t.call(boss, f"POST {path}/actions", 422, body={"action": "dance"}, headers={"Idempotency-Key": str(uuid.uuid4())})
    t.call(worker, f"POST {path}/actions", 403, body=act, headers={"Idempotency-Key": str(uuid.uuid4())}, case=OTHER)
    t.that("a colleague is suggested", worker.uuid in [p["uuid"] for p in t.call(boss, "GET /v1/people?q=worker")["items"]])


def notifications(t):
    """The switch, and each of the kinds of notification: once, to the right account, from the right one."""
    ada, bob, carl, eve = person(t, "Ada"), person(t, "Bob", "si"), person(t, "Carl"), person(t, "Eve")
    path = "/v1/me/notifications"
    t.same("off at first", t.call(ada, f"GET {path}").json, {"enabled": False})
    t.same("on", t.call(ada, f"POST {path}", body={}).json, {"enabled": True})
    t.same("on, on every copy", [t.call(ada, f"GET {path}", copy=n)["enabled"] for n in range(len(t.copies))], [True] * len(t.copies))
    t.same("not for somebody else", t.call(eve, f"GET {path}", case=OTHER).json, {"enabled": False})
    t.call(eve, f"POST {path}", body={}, case=OTHER)
    t.same("off for one", t.call(eve, f"DELETE {path}", case=OTHER).json, {"enabled": False})
    t.same("still on for the other", t.call(ada, f"GET {path}")["enabled"], True)
    t.same("off", t.call(ada, f"DELETE {path}").json, {"enabled": False})
    t.same("off is kept", t.call(ada, f"GET {path}").json, {"enabled": False})
    t.call(ada, f"POST {path}", 422, "invalid_field", body={"colour": "red"})
    for who in (ada, bob, carl):
        t.call(who, f"POST {path}", body={})

    def told(what, sender, to, **about):
        def look():
            return [g for g in t.stand("GET /test/tings")["tings"] if (g["body"].get("type"), g["body"].get("for"), g["body"].get("from")) == (what, to.uuid, sender.uuid) and sheet in json.dumps(g["body"])]

        found = t.until(f"{what} reaches {to.display_name}", look)
        if found:
            t.same(f"{what}: how often", (len(found), found[0]["times"]), (1, 1))
            t.has(f"{what}: what it says", found[0]["body"]["data"].get("sheet"), id=sheet)

    sheet = new_sheet(t, ada, "Told")["id"]
    line = f"/v1/sheets/{sheet}"
    for who in (bob, carl):
        t.call(ada, f"POST {line}/sharing", body={"invite": [who.id], "role": "editor", "notify": True})
        told("calc.sheetShared", ada, who)
    thread = t.call(bob, f"POST {line}/comments", 201, body={"tab": 1, "range": "A1", "body": f"What about this, @{carl.id}?"})["id"]
    told("calc.commentCreated", bob, ada)
    told("calc.mentionReceived", bob, carl)
    t.call(ada, f"POST /v1/comments/{thread}/replies", 201, body={"body": "It is fine"})
    told("calc.commentReplied", ada, bob)
    t.call(ada, f"POST /v1/comments/{thread}/resolve")
    told("calc.threadResolved", ada, bob)
    copy = t.call(bob, f"POST {line}/copies", 201, body={"name": "Told"})["id"]
    edit(t, bob, f"{line}/copies/{copy}", put("A1", ["1"]))
    t.call(bob, f"POST {line}/copies/{copy}/merge", body={})
    told("calc.copyMerged", bob, ada)
    # Eve turned it off, so Ting refuses what is for her. That is for good: turning it on later brings nothing old.
    t.call(ada, f"POST {line}/sharing", body={"invite": [eve.id], "role": "viewer", "notify": True})
    refused = lambda: t.stand("GET /test/tings")["refused"].get(eve.uuid, 0)
    t.until("the notification for Eve is tried", refused)
    time.sleep(3)
    t.same("how often it is tried", refused(), 1)
    t.call(eve, f"POST {path}", body={}, case=OTHER)
    time.sleep(3)
    mine = [g["body"]["type"] for g in t.stand("GET /test/tings")["tings"] if g["body"].get("for") == eve.uuid]
    t.same("Eve is told nothing, also not later", mine, [])


# -- Limits, and services that are away


def limits(t):
    ada = person(t, "Ada")
    line = new_line(t, ada, "sheet", "Limits")
    header = {"Content-Type": "application/json"}
    t.call(ada, f"POST {line}/edits", 413, "too_large", raw=b'{"edits":["' + b"x" * (16 << 20) + b'"]}', headers=header)
    rows = [["x" * 60] * 500 for _ in range(200)]  # 100,000 cells and 6 MB: allowed
    t.same("a large edit", edit(t, ada, line, {"type": "values", "tab": 1, "at": "A1", "rows": rows}).json.get("version"), 1)
    t.same("its last cell", values(t, ada, line, "SF200"), [["x" * 60]])
    edit(t, ada, line, {"type": "values", "tab": 1, "at": "A1", "rows": [[1] * 1000] * 201}, status=413, code="too_large")
    edit(t, ada, line, *[{"type": "set", "tab": 1, "cells": []}] * 10001, status=413, code="too_large")
    big = {"code": "x", "base_version": 1, "inputs": [], "columns": ["n"], "rows": [[1]] * 200_000, "into": {"new_tab": "n"}}
    t.call(ada, f"POST {line}/run", 413, "too_large", body=big)
    t.same("nothing of these is kept", t.call(ada, f"GET {line}/tabs")["version"], 1)


def away(t):
    """Calc says which service is away, goes on with the rest, and stays ready (or every copy would be taken away)."""
    ada, bob = person(t, "Ada"), person(t, "Bob")
    line = new_line(t, ada, "sheet", "Away")
    try:
        for copy in range(len(t.copies)):
            t.call(ada, "GET /v1/me", copy=copy)
        t.stand("POST /test/down", {"services": ["accounts"]})
        new = t.stand("POST /test/tokens", {"uuid": ada.uuid})["token"]
        for copy in range(len(t.copies)):
            t.call(ada, "GET /v1/me", copy=copy)  # each copy knows this sign-in already
            t.call(new, "GET /v1/me", 503, "unavailable", copy=copy, case=AWAY)
            t.call(None, "GET /healthz", copy=copy)
            t.call(None, "GET /readyz", 200, copy=copy)
        t.stand("POST /test/down", {"services": ["organizations", "contacts", "ting"]})
        t.call(ada, "GET /v1/organizations", 503, "unavailable", case=AWAY)
        t.call(ada, "GET /v1/contacts", 503, "unavailable", case=AWAY)
        t.call(ada, "GET /v1/me/notifications", 503, "unavailable", case=AWAY)
        t.stream(ada, "/v1/imports/events", status=503, case=AWAY)
        t.has("people without Contacts", t.call(ada, f"GET /v1/people?q={bob.id}").json, contacts_status="unavailable")
        t.call(ada, f"POST {line}/sharing", body={"invite": [bob.id], "role": "viewer", "notify": True})
        edit(t, ada, line, put("A1", ["still works"]))
        t.same("Bob reads it", values(t, bob, line, "A1"), [["still works"]])
    finally:
        t.stand("POST /test/down", {"services": []})
    t.call(ada, "GET /v1/me")
    t.until("the notification goes out when Ting is back", lambda: any(g["body"].get("for") == bob.uuid for g in t.stand("GET /test/tings")["tings"]), 90)


# -- Every route at once: without a sign-in, with somebody else's, and with ids and bodies that are nonsense

LINE = {
    "GET /tabs/{tab}/cells": {"query": "?range=A1"},
    "POST /edits": {"body": {"edits": [put("A1", ["stolen"])]}},
    "POST /presence": {"body": {"tab": 1, "range": "A1"}},
    "POST /versions/{v}/name": {"body": {"name": "stolen"}},
    "POST /versions/{v}/restore": {"body": {}},
    "POST /versions/{v}/undo-account": {"body": {"account": "BOB"}},
    "POST /versions/{v}/new-sheet": {"body": {"title": "stolen"}},
    "GET /compare": {"query": "?from=0"},
    "POST /copies": {"body": {"name": "stolen"}},
    "POST /run": {"body": {"code": "", "base_version": 1, "inputs": [], "columns": ["n"], "rows": [[1]], "into": {"new_tab": "stolen"}}},
    "POST /tabs/import": {"query": "?filename=a.csv&mode=new_tab", "raw": b"a,b\r\n"},
    "GET /download": {"query": "?format=csv"},
    "PUT /functions": {"body": {"base_version": 1, "function": {"name": "STOLEN", "parameters": [], "code": "return 1;"}}},
    "POST /javascript/results": {"body": {"base_version": 1, "epoch": 0, "results": [[1, {"rows": [[{"t": "number", "v": 1}]]}]]}},
    "POST /comments": {"body": {"tab": 1, "range": "A1", "body": "stolen"}},
}
ITEM = {
    "PUT /group-shares": {"body": {"principal": "organization:x", "role": "viewer"}},
    "DELETE /group-shares": {"query": "?principal=organization:x"},
    "POST /sharing": {"body": {"invite": ["BOB"], "role": "viewer", "notify": False}},
    "PATCH /sharing/{account}": {"body": {"role": "viewer"}},
    "PUT /public": {"body": {"enabled": True, "access": "view"}},
    "POST /transfer": {"body": {"to": "BOB"}},
    "DELETE /forever": {"query": "?confirm=Hidden"},
}
PROPER = {
    "GET /v1/accounts/lookup": {"query": "?id=BOB"},
    "POST /v1/sheets": {"body": {"title": "x"}},
    "PATCH /v1/sheets/{sheet}": {"body": {"title": "stolen"}},
    "PATCH /v1/sheets/{sheet}/copies/{copy}": {"body": {"name": "stolen"}},
    "POST /v1/sheets/{sheet}/copies/{copy}/merge": {"body": {}},
    "POST /v1/sheets/{sheet}/visits": {"body": {"email": "reader@example.test"}},
    "POST /v1/sheets/import": {"query": "?filename=a.csv", "raw": b"a,b\r\n"},
    "POST /v1/folders": {"body": {"name": "x"}},
    "PATCH /v1/folders/{folder}": {"body": {"name": "stolen"}},
    "POST /v1/formats/preview": {"body": {"value": {"t": "number", "v": 1}, "code": "0"}},
    "POST /v1/me/formats": {"body": {"name": "x", "code": "0"}},
    "PUT /v1/me/formats/{id}": {"body": {"name": "stolen", "code": "0"}},
    "PUT /v1/me/functions/{name}": {"body": {"name": "STOLEN", "parameters": [], "code": "return 1;"}},
    "POST /v1/me/notifications": {"body": {}},
    "PUT /v1/imports/{id}": {"body": {"filename": "a.csv", "size": 4}},
    "POST /v1/imports/{id}/chunks/{part}": {"raw": b"stol"},
    "PATCH /v1/comments/{id}": {"body": {"body": "stolen"}},
    "POST /v1/comments/{id}/replies": {"body": {"body": "stolen"}},
    "POST /v1/comments/{id}/reactions": {"body": {"emoji": "x"}},
    "POST /v1/contacts": {"body": {"id": "BOB", "name": "x", "trust": 1}},
    "POST /v1/organizations/{org}/actions": {"body": {"action": "team_create", "name": "stolen"}, "headers": {"Idempotency-Key": "stolen"}},
    "GET /v1/search": {"query": "?q=x"},
    **{f"{m} /v1/sheets/{{sheet}}{c}{p}": g for k, g in LINE.items() for m, p in [k.split(" ")] for c in ("", "/copies/{copy}")},
    **{f"{m} /v1/{i}{p}": g for k, g in ITEM.items() for m, p in [k.split(" ")] for i in ("sheets/{sheet}", "folders/{folder}")},
}
OPEN = {"GET /healthz", "GET /readyz", "GET /docs/interface-api.md", "GET /v1/meta"}  # for anyone, without a sign-in


def every_route(t):
    ada, bob, eve = person(t, "Ada"), person(t, "Bob"), person(t, "Eve")
    sheet = new_line(t, ada, "sheet", "Hidden")
    edit(t, ada, sheet, put("A1", ["hidden"]))
    copy = t.call(ada, f"POST {sheet}/copies", 201, body={"name": "Hidden"})["id"]
    folder = t.call(ada, "POST /v1/folders", 201, body={"name": "Hidden"})["id"]
    thread = t.call(ada, f"POST {sheet}/comments", 201, body={"tab": 1, "range": "A1", "body": "Hidden"})["id"]
    job = str(uuid.uuid4())
    t.call(ada, f"PUT /v1/imports/{job}", body={"filename": "hidden.csv", "size": 4})
    form = t.call(ada, "POST /v1/me/formats", 201, body={"name": "Hidden", "code": "0"})["id"]
    offer = t.call(ada, f"POST {sheet}/transfer", 201, body={"to": bob.id})["id"]
    photo = t.stand("POST /test/contacts", {"owner": ada.uuid, "uuid": bob.uuid, "name": "Hidden", "photo": True})["photo_id"]
    org = f"hidden{RUN}{secrets.token_hex(2)}"
    t.stand("POST /test/organizations", {"org": org, "members": {ada.uuid: True}, "teams": []})
    own = sheet_of(new_line(t, eve, "sheet", "Eve's"))
    rest = {"account": ada.uuid, "email": "x%40example.test", "tab": "1", "a1": "A1", "v": "1", "part": "0", "emoji": "x", "name": "STOLEN"}

    def which(route):
        """The {id} of this route: one that Ada has, and one that nobody has."""
        for start, real, none in (("/v1/comments", thread, NOBODY), ("/v1/imports", job, NOBODY), ("/v1/me/formats", form, NOBODY), ("/v1/transfers", offer, NO_TRANSFER)):
            if route.split(" ")[1].startswith(start):
                return real, none
        return None, None

    def path(route, **given):
        real, none = which(route)
        known = {**rest, "sheet": sheet_of(sheet), "copy": copy, "folder": folder, "id": real, "photo": photo, "org": org, **given}
        known["id"] = none if known["id"] == "NONE" else known["id"]
        return route.format(**{k: str(v) for k, v in known.items()})

    def proper(route):
        given = json.loads(json.dumps({k: v for k, v in PROPER.get(route, {}).items() if k != "raw"}).replace('"BOB"', json.dumps(bob.id)).replace("BOB", bob.id))
        return given.pop("query", ""), {**given, **({"raw": PROPER[route]["raw"]} if "raw" in PROPER.get(route, {}) else {})}

    def about(answer):
        return answer.status, answer.text

    state = [f"GET {sheet}", f"GET {sheet}/tabs", f"GET {sheet}/copies", f"GET {sheet}/sharing", f"GET {sheet}/versions", f"GET {sheet}/comments", f"GET /v1/folders/{folder}", f"GET /v1/imports/{job}", "GET /v1/me/formats", "GET /v1/transfers"]
    before = [t.call(ada, look).text for look in state]

    for route in sorted(t.routes - OPEN):
        query, given = proper(route)
        # Nobody signed in
        t.call(None, path(route) + query, 401, "signed_out", **given)
        # Somebody else: what is hidden answers exactly like what doesn't exist
        params = [p for p in ("sheet", "folder", "id", "photo", "org") if f"{{{p}}}" in route]
        if params:
            none = {"sheet": NO_SHEET, "folder": NO_FOLDER, "id": "NONE", "photo": NOBODY, "org": "nowhere"}[params[0]]
            free = route in ("PUT /v1/imports/{id}", "DELETE /v1/me/formats/{id}")  # an id nobody has is fine here
            wanted = {"PUT /v1/imports/{id}": 404, "DELETE /v1/me/formats/{id}": 204}.get(route, 404)
            hidden = t.call(eve, path(route) + query, wanted, "not_found" if wanted == 404 else None, case=OTHER, **given)
            if not free or wanted == 204:
                missing = t.call(eve, path(route, **{params[0]: none}) + query, quiet=True, **given)
                t.that(f"{route}: hidden and missing answer the same", about(hidden) == about(missing), f"hidden: {hidden.short()}, missing: {missing.short()}")
        if "{copy}" in route:
            hidden = t.call(eve, path(route, sheet=own) + query, 404, "not_found", case=OTHER, **given)
            missing = t.call(eve, path(route, sheet=own, copy=NO_COPY) + query, quiet=True, **given)
            t.that(f"{route}: a copy of another sheet and a missing one answer the same", about(hidden) == about(missing), f"other's: {hidden.short()}, missing: {missing.short()}")
        # Ids that are nonsense
        for name, nonsense in {"sheet": "NOT%20AN%20ID", "copy": "NOT%20AN%20ID", "folder": "NOT%20AN%20ID", "id": "not-an-id", "photo": "not-an-id", "account": "not-an-id", "v": "abc", "part": "abc"}.items():
            if f"{{{name}}}" in route:
                answer = t.call(ada, path(route, **{name: nonsense}) + query, quiet=True, **given)
                error = answer.json.get("error") if isinstance(answer.json, dict) else None
                ok = answer.status in (400, 404, 422) and isinstance(error, dict) and error.get("code") and error.get("message")
                t.covered[route, WRONG] = t.covered.get((route, WRONG), 0) + 1
                t.that(f"{route} with {{{name}}} = {nonsense}: 400, 404 or 422 in Calc's error shape", ok, answer.short())
        # Bodies that are nonsense
        if "body" in given:
            asked = path(route, sheet=sheet_of(sheet)) + query
            more = {**given.get("headers", {}), "Content-Type": "application/json"}
            t.call(ada, asked, 400, "invalid_request", raw=b'{', headers=more)
            if route != "PUT /v1/folders/{folder}/public":  # always refuses, whatever it gets
                t.call(ada, asked, 422, "invalid_field", raw=b'"words"', headers=more)
    after = [t.call(ada, look).text for look in state]
    for look, was, now in zip(state, before, after):
        t.that(f"{look} is as it was before all this", was == now, f"before {was[:200]} after {now[:200]}")


NEEDLESS = {
    **{(route, case): "for anyone, and it takes nothing" for route in OPEN for case in (SIGNED_OUT, OTHER, WRONG)},
    ("PUT /v1/folders/{folder}/public", WORKS): "folders have no public link, so it always refuses",
    ("GET /v1/me", OTHER): "it is about the one who asks",
    ("GET /v1/accounts/lookup", OTHER): "every signed-in account may look up an id",
    ("POST /v1/formats/preview", OTHER): "it stores and reads nothing",
    **{(route, WRONG): "it takes no input" for route in ("GET /v1/me", "GET /v1/me/formats", "GET /v1/me/functions", "GET /v1/me/notifications", "GET /v1/organizations", "GET /v1/transfers", "GET /v1/imports", "DELETE /v1/me/notifications", "POST /v1/imports/events/pass", "DELETE /v1/me/functions/{name}", "GET /v1/organizations/{org}")},
}
LEFT_OUT = [
    "what happens to live connections and imports when a copy stops: the pods worker's own tests do that",
    "the 45 seconds after which a viewer is gone, and the 60 seconds and 10 minutes after which a pass ends",
    "the ping every 20 seconds, 9 observers of imports, 100,000 passes, 256 saved formats and functions",
    "files between 20 MB and the 500 MB limit",
]


def main():
    given = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    given.add_argument("--calc", action="append", required=True, metavar="URL")
    given.add_argument("--stand-in", required=True, metavar="URL")
    given.add_argument("--source", type=Path, default=Path(__file__).resolve().parent / "../../../crates/calc-api/src")
    given.add_argument("--conversions", choices=("refused", "work"), default="work", help="XLS, ODS, PDF and Numbers: `refused` where their box can't work")
    given.add_argument("--only", action="append", help="only the parts whose name starts like this (then routes are not counted)")
    args = given.parse_args()
    t = Test(args.calc, args.stand_in, args.source)
    both = ("sheet", "copy")
    parts = [("service", service), ("signing in", signing_in), ("sheets", sheets), ("folders", folders)]
    parts += [(f"sharing a {k}", sharing, k) for k in ("sheet", "folder")] + [("sharing tabs", tabs_shared), ("public links", public_links)]
    parts += [(f"giving away a {k}", transfers, k) for k in ("sheet", "folder")]
    parts += [(f"{name} of a {k}", run, k) for name, run in (("cells", cells), ("versions", versions), ("live", live), ("commands", commands), ("comments", comments)) for k in both]
    parts += [(f"files of a {k}", files, k, args.conversions) for k in both]
    parts += [("edits at once", at_once), ("copies", copies), ("imports", imports), ("library", library), ("search", search), ("people", people)]
    parts += [("organizations", organizations), ("notifications", notifications), ("limits", limits), ("every route", every_route), ("away", away)]
    start = time.monotonic()
    for name, run, *more in parts:
        if not args.only or any(name.startswith(o) for o in args.only):
            t.part(name, run, *more)
    skipped = {} if args.only else t.totals(NEEDLESS)
    print(f"\n{t.calls} requests to {len(t.copies)} copies of Calc and {t.checks} checks in {time.monotonic() - start:.0f} s.")
    if not args.only:
        for case in (WORKS, SIGNED_OUT, OTHER, WRONG):
            print(f"  {case}: {len({r for r, c in t.covered if c == case and r in t.routes})} of {len(t.routes)} methods and paths")
        print("Left out:")
        for why, which in skipped.items():
            print(f"  - {why}: {', '.join(which)}")
        for line in LEFT_OUT + t.left_out:
            print(f"  - {line}")
        if args.conversions == "refused":
            print("  - conversions of XLS, ODS, PDF and Numbers: only that they are refused clearly")
    if not t.calls or not t.checks:
        t.failures.append("nothing was tested")
    print(f"\n{'FAILED' if t.failures else 'OK'}: {len(t.failures) or 'no'} failures{', but only a part was tested' if args.only else ''}")
    return 1 if t.failures else 2 if args.only else 0


if __name__ == "__main__":
    sys.exit(main())
