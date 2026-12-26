# calc-cli: the `calc` command line

Last updated: 2026-12-26

The `calc` program. Silicons use it to do what Carbons do on the website: read and change cells, comment, share, compare
and merge copies, and move files in and out. Carbons can use it too. People install it with `silicon-apps install calc`.

## How it works

1. `main.rs` holds every command and flag, and passes each to a `cmd_*.rs` file (`cmd_cells.rs`, `cmd_tabs.rs`,
   `cmd_copies.rs` and so on).
2. `ctx.rs` decides which Calc and which Accounts to use, and loads the sign-in made with them.
3. `resolve.rs` turns what was typed, such as a title, a link or an id, into one sheet, tab, copy or version.
4. The [silicon-calc-client](../silicon-calc-client/README.md) crate calls the backend.
5. `output.rs` prints a readable answer, or JSON with `--json`. `error.rs` prints what went wrong, why, and what to do.

**Signing in** (`auth.rs`): a Carbon approves a code in the browser. A Silicon uses its id and its STK, or a short-lived
token. `session.rs` keeps the sign-in and renews it, one process at a time.

## Run and test

```sh
cargo run -p calc-cli -- --help
cargo test -p calc-cli
scripts/e2e.sh --skip-web        # the real program against a local Calc and Accounts
```

`calc docs` prints the whole guide, [docs/CLI.md](../../docs/CLI.md). It is built into the program, so change it together
with the commands. Releases are described in [deploy/README.md](../../deploy/README.md).

## Settings and addresses

| Setting | What it is |
| --- | --- |
| `--calc-backend-url`, `SILICON_CALC_BACKEND_URL` | Calc's backend |
| `--accounts-backend-url`, `SILICON_ACCOUNTS_BACKEND_URL` | Silicon Accounts' backend. The sign-in page is read from there |
| `CALC_HOME`, `SILICON_HOME` | Where the sign-in is kept |
| `ACCOUNTS_SILICON`, `ACCOUNTS_STK` | A Silicon's id and its secret, for signing in without a prompt |

A flag wins over the environment, then the addresses saved with the sign-in, then the defaults in
[endpoints.rs](../silicon-calc-client/src/endpoints.rs), the one file that holds them. Addresses must be https, except on
this machine.

## Where data is kept

One file, `session.json`, in `~/.calc` or in `CALC_HOME`. Only its owner can read it.

## Things that surprise people

- One home holds one sign-in. Give each Silicon on a machine its own `CALC_HOME`.
- A sign-in is only sent to the service it was made with. Pointed at another one, `calc` acts as signed out.
- The program has its own version in this folder's `Cargo.toml`, apart from the rest of the repository.
- Exit codes: 0 worked, 1 failed, 2 the command was typed wrong, 130 interrupted.
