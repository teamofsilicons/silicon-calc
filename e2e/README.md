# e2e: tests with real Carbons and Silicons

Last updated: 2026-12-26

End-to-end tests of the backend and the `calc` command line, called journeys. They sign up real accounts on a local
Silicon Accounts and use Calc the way a Carbon and a Silicon would. The website's browser tests are in `web/e2e`.

## How it works

1. `scripts/e2e.sh` starts Postgres, Accounts, a stand-in Silicon Ting (`mock-ting/server.ts`) and the backend with an
   empty database.
2. `journeys/run.ts` runs each file in `journeys/` in order. A journey is a list of steps (`lib/journey.ts`).
3. `lib/world.ts` gives a journey its accounts, the backend over HTTP (`lib/calc.ts`), the command line (`lib/cli.ts`)
   and what the stand-in Ting received (`lib/ting.ts`).
4. The results are printed and written to `.dev/e2e/results.json`. Then the database is dropped.

The ten journeys cover a first sheet, mentions, copies, versions, protected cells, public links, the trash, downloads,
a million rows, and folders with sharing.

## Run it

```sh
scripts/e2e.sh                                # everything, browser tests included
scripts/e2e.sh --skip-web 03-copies-merge     # one journey
```

It needs Node 24 or newer and the `silicon-accounts` checkout next to this repository, whose test helpers it uses. It
installs nothing.

## Settings, addresses and data

`stack.json` holds the addresses of the local services and the app secrets for them. `scripts/accounts-stack.sh` writes
it. Those secrets work only on that local Accounts. `SILICON_CALC_BACKEND_URL`, `SILICON_CALC_URL`, `MOCK_TING_URL` and
`CALC_CLI` point the journeys at something else.

## Things that surprise people

- `stack.json` changes each time the local Accounts is prepared. Don't commit those changes.
- Journey 08 needs LibreOffice and the Python from `scripts/setup-runner.sh`. Without them its download steps fail.
  Calc can't write formulas to a Numbers file without Apple's Numbers app, so the journey expects that download to be
  refused. With `CALC_RUNNER_NUMBERS_ENABLE=1` on a Mac that has the app, it expects the formulas to be kept.
- Accounts limits how many email codes it sends, so signing up many accounts in a short time makes the tests wait.
- Local accounts cannot sign in to the live Calc, and the other way round.
