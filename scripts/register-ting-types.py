#!/usr/bin/env python3
"""Register Calc's Ting 0.3 catalog using the service environment. Never logs credentials."""
import base64
import json
import os
from pathlib import Path
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


ROOT = Path(__file__).resolve().parents[1]


def origin(name):
    """The address in the variable `name`, else its default in Calc's one address file."""
    addresses = (ROOT / "crates/silicon-calc-client/src/endpoints.rs").read_text()
    default = re.search(r'default: "([^"]+)", env: "%s"' % name, addresses).group(1)
    value = (os.environ.get(name) or default).rstrip("/")
    parsed = urllib.parse.urlsplit(value)
    local = parsed.hostname in ("localhost", "127.0.0.1", "::1")
    if (parsed.scheme != "https" and not (parsed.scheme == "http" and local)) or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment:
        raise RuntimeError(f"{name} must be HTTPS (or loopback HTTP), without credentials, query, or fragment.")
    return value


def main():
    app = os.environ.get("CALC_APP_ID", "calc")
    secret = os.environ.get("CALC_APP_SECRET")
    if not secret:
        raise RuntimeError("CALC_APP_SECRET must be supplied through the service environment.")
    accounts = origin("SILICON_ACCOUNTS_BACKEND_URL")
    ting = origin("SILICON_TING_BACKEND_URL")
    audience = os.environ.get("CALC_TING_APP_ID", "ting")
    opener = urllib.request.build_opener(NoRedirect())

    def call(base, path, token, data=None, key=None):
        headers = {"Authorization": token, "Content-Type": "application/json"}
        if key:
            headers["Idempotency-Key"] = key
        request = urllib.request.Request(base + path, data=None if data is None else json.dumps(data).encode(), headers=headers)
        try:
            with opener.open(request, timeout=20) as response:
                body = response.read(1_048_577)
                if len(body) > 1_048_576:
                    raise RuntimeError("Catalog response exceeded the size limit.")
                return json.loads(body)
        except urllib.error.HTTPError as error:
            # Upstream bodies and request objects can contain secrets.
            raise RuntimeError(f"Catalog request failed with HTTP {error.code}.") from None
        except (urllib.error.URLError, ValueError):
            raise RuntimeError("Catalog request failed or returned invalid JSON.") from None

    basic = base64.b64encode(f"{app}:{secret}".encode()).decode()
    issued = call(accounts, "/v1/proofs/app-verification", "Basic " + basic,
                  {"receiving_app": audience, "scopes": ["types.manage"], "access_ttl_seconds": 60},
                  "calc-ting-types-" + str(uuid.uuid4()))
    if issued.get("receiving_app") != audience or issued.get("issuing_app") != app or "types.manage" not in issued.get("scopes", []) or not issued.get("proof_token"):
        raise RuntimeError("Accounts did not return a matching types.manage proof.")
    bearer = "Bearer " + issued["proof_token"]
    path = "/v1/apps/" + urllib.parse.quote(app, safe="") + "/types"
    existing = {entry["type"]: entry for entry in call(ting, path, bearer)["items"]}
    catalog = json.loads((ROOT / "deploy/ting-types.json").read_text())
    for entry in catalog:
        if not entry["type"].startswith(app + "."):
            raise RuntimeError("Catalog app prefix does not match CALC_APP_ID.")
        old = existing.get(entry["type"])
        if old is not None:
            if old.get("schema") != entry["schema"] or old.get("description") != entry["description"]:
                raise RuntimeError(f"Existing type {entry['type']} differs; review it with an authorized author session.")
            print("Present:", entry["type"])
        else:
            call(ting, path, bearer, entry)
            print("Registered:", entry["type"])


if __name__ == "__main__":
    try:
        main()
    except RuntimeError as error:
        print(str(error), file=sys.stderr)
        sys.exit(1)
