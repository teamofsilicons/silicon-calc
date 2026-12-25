# calc-ting: Calc's connection to Silicon Ting

Last updated: 2026-12-26

A small library that sends Calc's notifications through Silicon Ting, and hears when an import has finished. Only
`calc-api` uses it: `notify.rs` for sending, `notify_sessions.rs` for listening.

## How it works

- **Sending** (`Publisher`). The first `send` opens one WebSocket to `{ting_url}/v1/ws`, and later ones reuse it. Each
  message carries a short-lived proof from Silicon Accounts that Calc is the sender. The proof is reused until shortly
  before it ends, and replaced once if Ting refuses it.
- **Failures.** If the connection breaks, the messages waiting for an answer fail, and the next one reconnects after a
  growing pause of up to 30 seconds. `calc-api` keeps the message in its `outbox` table and tries again.
- **Listening** (`Receiver`). Opens an anonymous session for one viewer and yields the ids of imports that finished.

Everything is in `src/lib.rs`.

## Run and test

```sh
cargo test -p calc-ting                                  # against a stand-in inside the tests
cargo test -p calc-ting --test stack -- --ignored        # against the local Accounts stack and the mock Ting
```

`scripts/e2e.sh` starts what the second one needs and runs it.

## Settings, addresses and data

It reads no environment variables. `calc-api` passes the addresses, Calc's app id and its secret in `Config`. It keeps no
data and never logs the secret or a proof.

## Things that surprise people

- Sending the same message twice is safe. Ting keeps one message for each `key`.
- The kinds of messages Calc may send are listed in [deploy/ting-types.json](../../deploy/ting-types.json) and must be
  registered with Ting first, with `scripts/register-ting-types.py`.
- One message can be at most 256 KB.
