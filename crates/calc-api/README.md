# calc-api: Calc's backend

Last updated: 2026-12-29

The service behind Silicon Calc, at `backend.calc.teamofsilicons.com`. It keeps every sheet, applies every edit and
decides who may see what. The website, the `calc` command line and other interfaces call it over HTTP. It serves no pages.

## How it works

`src/main.rs` starts it, `src/lib.rs` builds the routes and the background tasks. A request goes like this:

1. **Who is asking** (`auth.rs`, `accounts.rs`). The bearer token is checked against Silicon Accounts' keys. Accounts is
   asked about it once, and then says when the sign-in ends. A public sheet can be read without a token. Calc's pages open live
   streams and upload files here with a short-lived pass instead, because a browser never holds a token (`passes.rs`).
2. **What they may do** (`perms.rs`, `tab_scope.rs`). The highest role wins: owner, member (directly, through a folder or
   through an organization) or public link. Someone invited to a few tabs sees only those.
3. **The sheet itself** (`lines/`). A sheet has one main *line* and any number of copies, which are lines too. The first
   request opens a line: `registry.rs` loads the latest snapshot and the operations after it into memory and gives the
   line one task (`task.rs`).
4. **An edit** is turned into operations (`edits.rs`), applied by that task one at a time (`apply.rs`), saved with its
   inverse in one database transaction (`store.rs`), then sent to everyone watching (`events.rs`).
5. **Reads** (`view.rs`) come from memory and never wait for the task.

Three things run in the background: `notify.rs` sends notifications to Silicon Ting from the `outbox` table, `imports.rs`
turns uploaded files into sheets, and the lines' maintenance writes snapshots and unloads sheets nobody is using.

| Part | Files |
| --- | --- |
| Sheets, folders, trash, transfers | `sheets.rs`, `folders.rs`, `transfers.rs` |
| Sharing and public links | `sharing.rs`, `visitors.rs`, `organizations.rs`, `people.rs` |
| Copies, versions, comments, search | `lines/copies.rs`, `lines/versions.rs`, `lines/restore.rs`, `comments.rs`, `search.rs` |
| Files in and out | `imports.rs`, `files.rs`, with the `calc-engine` and `calc-runner` crates |
| Results of JavaScript commands | `code.rs`, `javascript.rs` |

## Main addresses

There is no OpenAPI file. [docs/API.md](../../docs/API.md) describes every route, and the service serves the same text at
`/docs/interface-api.md`. `{line}` is `/v1/sheets/{sheet}` or `/v1/sheets/{sheet}/copies/{copy}`.

| Address | What it does |
| --- | --- |
| `GET /healthz`, `GET /readyz` | Running at all; the database answers |
| `/v1/me`, `/v1/meta` | The signed-in account; limits and version |
| `/v1/sheets`, `/v1/folders` | List, create, rename, move, trash |
| `{item}/sharing`, `{item}/public` | Invites, roles, the public link |
| `{line}/tabs`, `{line}/tabs/{tab}/cells` | Read tabs and cells, now or at a version |
| `POST {line}/edits` | Every kind of edit, undo and redo included |
| `GET {line}/events`, `POST {line}/presence` | Live changes, and who is looking where |
| `POST {route}/pass` | A pass that opens one live stream or one upload from Calc's own pages |
| `POST {line}/run` | Save the result of a command that ran in the browser |
| `{line}/versions`, `{line}/copies`, `{line}/comments` | History, copies and merging, comment threads |
| `/v1/imports`, `{line}/download` | Bring files in, take files out |
| `/v1/search`, `/v1/contacts`, `/v1/organizations` | Search; the caller's contacts and organizations |

## Run and test

From the root of the repository:

```sh
scripts/dev.sh                 # everything on this machine: Postgres, Accounts, a stand-in Ting, this service, the website
scripts/setup-runner.sh        # once: Python for the file converters
cargo test -p calc-api         # needs Postgres on 127.0.0.1:5482, or CALC_TEST_DATABASE_URL
cargo run -p calc-api --bin calc-preflight   # tries the real file converters, as a release does before it starts
```

## Settings and addresses

All come from the environment and are checked at start (`src/config.rs`). Every address has a default, and all of them are
in one file: [endpoints.rs](../silicon-calc-client/src/endpoints.rs).

| Setting | What it is |
| --- | --- |
| `CALC_DATABASE_URL`, `CALC_APP_SECRET` | Required: Postgres, and Calc's app secret |
| `SILICON_ACCOUNTS_BACKEND_URL` | Silicon Accounts' backend. The issuer of its tokens is read from there |
| `CALC_BIND` | Where it listens (`127.0.0.1:8730`; `0.0.0.0:8080` in the image) |
| `SILICON_CALC_URL` | The website: for links in notifications, and the only site whose pages may use a pass |
| `SILICON_TING_BACKEND_URL`, `SILICON_CONTACTS_BACKEND_URL`, `SILICON_ORGANIZATIONS_BACKEND_URL` | The other services it calls |
| `CALC_APP_ID`, `CALC_TING_APP_ID` | App ids at Accounts (`calc`, `ting`) |
| `CALC_FILES_BUCKET` | The S3 bucket where large pieces of sheets are kept |
| `CALC_BLOB_DIR` | The folder for them without a bucket. Only for one copy of the service |
| `CALC_DATABASE_CONNECTIONS`, `CALC_THREADS`, `CALC_STOP_DELAY_SECONDS`, `CALC_LOG_FORMAT` | How one copy runs |
| `CALC_RUNNER_PYTHON`, `CALC_CODE_SANDBOX`, `CALC_CODE_TIMEOUT_SECONDS` | The file converters |
| `CALC_MAX_UPLOAD_BYTES`, `CALC_SNAPSHOT_EVERY`, `CALC_LINE_IDLE_SECONDS`, `CALC_LOG` | Limits and logging |

## Where data is kept

- **Postgres:** accounts, folders, sheets, members, comments, every operation and the notification queue. The tables are
  in [migrations](../../migrations). `calc-api migrate` runs them, once before an update; the service doesn't start
  without them.
- **`CALC_FILES_BUCKET` (or `CALC_BLOB_DIR`):** snapshots and large operations, as files named by their content.
  `calc-api move-data` copies them from the folder to the bucket and checks them.

One without the other is not a backup.

## Things that surprise people

- **Any number of copies may run, and any may stop at any moment.** Nothing is only in memory. How that works is in
  [docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md), Live editing; how to try it in [deploy/pods](../../deploy/pods/README.md).
- With a folder instead of a bucket, run one copy: the others don't see its files.
- RAND, NOW and TODAY are worked out by each copy for itself, so two copies can show different values until the next change.
- **It never runs anyone's code.** JavaScript commands run in the browser; only their results arrive here.
- `CALC_CODE_*` settings are about file converters. The names are older than that rule.
- With another Accounts than the default, Ting, Contacts and Organizations have no default either, so that its tokens
  never go to ours. Without a Ting address, notifications are kept and marked as not sent. Nothing fails.
- It stops at start if only an old Accounts setting (`CALC_ACCOUNTS_URL`) is there, and says what to rename it to.
- Addresses must be https, except on this machine.
- SIGTERM: it says 503 at `/readyz`, finishes what it is doing and exits within 25 seconds. Every change is saved already.
- If Accounts can't be reached, sign-ins it was asked about lately go on (3 minutes, longer while it still tells of
  sign-outs). New ones get 503, and so do deleting forever, transfers and changes of sharing.
- A live stream's access is checked when sharing changes (`live::access_changed`) and at each ping, every 20 seconds.
