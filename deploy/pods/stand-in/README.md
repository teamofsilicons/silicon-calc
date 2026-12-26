# Stand-in for Accounts, Organizations, Contacts and Ting

One small container that answers every call Calc's backend makes to other Silicon services, so that its tests need none of
them. Only Python's standard library. It keeps everything in memory and makes its signing key at start: there are no real
keys, names or addresses in it.

    python3 stand_in.py check     # starts it and tries every call, about a second
    docker build -t tos-calc-stand-in deploy/pods/stand-in

## Settings for Calc

| Setting | Value |
| --- | --- |
| `SILICON_ACCOUNTS_BACKEND_URL`, `SILICON_ORGANIZATIONS_BACKEND_URL`, `SILICON_CONTACTS_BACKEND_URL`, `SILICON_TING_BACKEND_URL` | `http://127.0.0.1:9000` |
| `CALC_APP_ID` | `calc` (`STAND_IN_APP_ID` changes it) |
| `CALC_APP_SECRET` | `sa_app_stand_in` (`STAND_IN_APP_SECRET` changes it) |

**It has to be 127.0.0.1.** Calc and its Accounts client send tokens over plain HTTP only within one machine, and that stays
so. Between containers, start a second container from the same image that passes connections on, and put Calc into its network:

    docker network create tos-calc-x
    docker run -d --name tos-calc-x-stand-in --network tos-calc-x tos-calc-stand-in
    docker run -d --name tos-calc-x-near-1 --network tos-calc-x tos-calc-stand-in forward 9000=tos-calc-x-stand-in:9000
    docker run -d --name tos-calc-x-copy-1 --network container:tos-calc-x-near-1 --read-only --user 65532 … CALC_IMAGE

Other containers on `tos-calc-x` then reach this copy of Calc as `http://tos-calc-x-near-1:8080`. For a second copy, the same
again with 2: both copies ask the same stand-in.

## Calls only for tests

All take and answer JSON.

| Call | What it does |
| --- | --- |
| `POST /test/accounts` `{"id": "c:ada", "display_name"?, "email"?, "email_verified"?}` | A new account and a signed token for it: `{"uuid", "id", …, "token"}`. Ids with `si:` are Silicons |
| `POST /test/tokens` `{"uuid", "aud"?, "iss"?, "expires_in"?, "type"?: "id", "bad_signature"?}` | Another token for it, or one that must be refused |
| `POST /test/sign-out` `{"token"}` or `{"uuid"}` | Ends one token, or all of an account |
| `POST /test/organizations` `{"org": "studio", "members": {"<uuid>": true}, "teams"?: [{"id", "name", "members": ["<uuid>"]}]}` | An organization. `true` makes an administrator. The same name again replaces it. A work account has an id like `c:ada.studio` |
| `POST /test/contacts` `{"owner": "<uuid>", "uuid", "name", "trust"?, "blocked"?, "email"?, "photo"?: true}` | Saves a contact for `owner` |
| `GET /test/tings` | Every ting Calc sent, with `times`: how often it came. More than 1 means it was sent twice. `refused` counts, per account, tings for someone who turned the app off |
| `GET /test/calls` | How often each call was made |
| `POST /test/down` `{"services": ["ting"]}` | These answer 503 until the next call with `[]`: `accounts`, `organizations`, `contacts`, `ting` |
| `GET /test/health` | It is up |

## What surprises people

- Tokens are signed with Ed25519 (`EdDSA`): the Accounts client accepts nothing else. Python has no Ed25519 of its own, so the
  few lines of RFC 8032 are in the file, checked against the RFC's first example.
- The issuer in the tokens is `https://accounts.stand-in.example`, not the stand-in's address. Calc finds it in
  `/.well-known/openid-configuration`, as with the real Accounts.
- It is strict where Calc must be right: the app's secret, which app a proof is for, its scope, and one `Idempotency-Key` per
  action. A ting for an unknown account is refused.

Last updated: 26 December 2026
