# silicon-calc-client: Calc's API for Rust

Last updated: 2026-12-26

A Rust library with one method for each route of Calc's backend. The `calc` command line is built on it. It is not
published to crates.io.

## How it works

- `client.rs` holds `Client`. Give it an address and a token, or a `TokenSource` that can renew the token. After a 401 it
  asks the source for a new token once and tries again. When the service answers `slow_down` it waits and tries again.
- `types.rs` has the shape of every request and answer. Missing optional fields are fine, so a newer backend does not
  break an older client.
- `events.rs` follows a sheet live, and reconnects from the last version it saw.
- `a1.rs` reads addresses such as `Sales!A1:B9`. `error.rs` holds the errors, with the service's own code and advice.
- Files are streamed in both directions, so large ones don't fill the memory.
- `endpoints.rs` is the one file with the addresses that Calc's Rust code uses, and the setting that replaces each. The
  service and the command line read theirs from it.

`src/lib.rs` starts with a short example.

## Run and test

```sh
cargo test -p silicon-calc-client        # against a stand-in server inside the tests
```

## Settings, addresses and data

The default address is `CALC_BACKEND` in `endpoints.rs`. `Client` reads no environment variables and keeps no data; the
program that uses it stores the sign-in.

## Things that surprise people

- Every method has an entry in [docs/API.md](../../docs/API.md). Change that file, `types.rs` and `calc-api` together.
- A version of this crate and a version of the `calc` command are different numbers.
