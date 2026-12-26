# scripts: local work, tests and releases of the command line

Last updated: 2026-12-26

## What is here

| Script | What it does |
| --- | --- |
| `dev.sh` | Starts everything on this machine and prints the addresses and test accounts. `stop.sh` stops it |
| `e2e.sh` | Runs the end-to-end tests on their own ports and prints a summary |
| `accounts-stack.sh` | Starts the local Silicon Accounts that `dev.sh` and `e2e.sh` sign in with |
| `setup-runner.sh` | Installs the pinned Python for file conversions into `.dev/runner-venv` |
| `build-cli-release.py`, `package-cli-release.py` | Build and package the `calc` command line. They never upload |
| `register-ting-types.py` | Registers Calc's kinds of notifications with Silicon Ting |
| `lib/common.sh` | Ports, folders and helpers shared by the shell scripts |

## How to use it

```sh
scripts/dev.sh                  # start or refresh; --no-web, --fresh-db and more are explained at the top of the file
scripts/e2e.sh 02 04            # only journeys 02 and 04
scripts/stop.sh
python3 -m unittest discover -s scripts/tests -p 'test_*.py'
```

You need Postgres 16, Rust, Node 24 or newer, and a built `silicon-accounts` checkout next to this repository, or
`SILICON_ACCOUNTS_DIR` pointing at one.

Everything runs on `127.0.0.1`: the website on 8731, the backend on 8730, the stand-in Ting on 8735, Accounts on 9990 and
Postgres on 5482. The end-to-end tests use 8780 to 8782, so both can run at once.

## Settings and data

Each script lists its settings at the top of the file. Data, logs and test accounts are in `.dev/`, which Git ignores.

## Things that surprise people

- `dev.sh --fresh-db` deletes the local sheets.
- When a build fails, the last program that did build is used, and the script says so.
- `register-ting-types.py` talks to the live Ting unless `SILICON_TING_BACKEND_URL` says otherwise, and needs Calc's app secret in the
  environment. It never changes a type that is already registered.
