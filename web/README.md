# web: Calc's website

Last updated: 2026-12-26

The pages of Silicon Calc, and the small server behind them. Carbons use it in the browser. Built with Next.js 16,
React 19 and TypeScript, from the Silicon web kit.

## How it works

The browser talks only to this site. It never gets a token.

1. **Signing in.** `/auth/sign-in` sends the browser to Silicon Accounts, and `/auth/callback` trades the answer for
   tokens. They go into one sealed cookie that scripts can't read (`lib/server/session.ts`).
2. **Every page** passes through `proxy.ts`, which renews the sign-in when needed and sets the security headers.
3. **Every call for data** goes to `/api/*`. `app/api/[...path]/route.ts` adds the token and passes the call on to
   [calc-api](../crates/calc-api/README.md). Answers, downloads and live updates are streamed back.
4. **An open sheet** is a `SheetSession` in the browser (`lib/sheet/session.ts`): the cells that are loaded, the live
   stream, and the edits waiting to be sent. `components/sheet/` draws it.
5. **JavaScript commands** run in a worker inside a sandboxed frame with no network (`lib/sheet/code-sandbox.ts`). Only
   the result is sent to the backend.
6. **Imports** are kept in the browser until every 1 MiB part is uploaded, so a reload doesn't lose them
   (`lib/client/imports.ts`).

[SIGN-IN.md](SIGN-IN.md) explains the sign-in, its renewal and the `/api` proxy in detail.

| Part | Where |
| --- | --- |
| Name, navigation, links, landing page words | `lib/app.config.ts` (it is sent to the browser: no secrets) |
| Pages | `app/(workspace)/` (sheets, shared, trash, folders), `app/s/[sheet]/`, `app/page.tsx` |
| The sheet editor | `components/sheet/`, `lib/sheet/` |
| Calls to the backend | `lib/calc/api.ts`, `lib/client/api.ts` in the browser, `lib/server/rsc.ts` on the server |
| Look and components | The npm package `@teamofsilicons/silicon-ui`, with Calc's colours and fonts in `styles/` and its own parts in `components/foundation/`; the rules are in [DESIGN.md](DESIGN.md) |
| Calc's own versions of three Silicon UI components | `components/calc/`: comment thread, mention input, avatar group |

## Run and test

`scripts/dev.sh` in the root of the repository starts the website with everything it needs, on
`http://127.0.0.1:8731`. By hand, with Node 24 or newer and pnpm:

```sh
pnpm install
cp .env.example .env.local     # fill in APP_SECRET and SESSION_SECRET
pnpm dev
pnpm typecheck && pnpm lint && pnpm test && pnpm build
pnpm test:e2e                  # in a browser, against the local Accounts and calc-api
```

`CALC_MOCK=1 pnpm test:e2e` uses the stand-in backend in `mock/` instead of calc-api. Accounts must still be running.

## Settings and addresses (environment)

Read and checked when the server starts (`lib/server/env.ts`). [.env.example](.env.example) lists them all.

| Setting | What it is |
| --- | --- |
| `APP_SECRET`, `SESSION_SECRET` | Required: Calc's app secret, and at least 32 random bytes that seal the cookies |
| `ACCOUNTS_URL`, `APP_API_URL`, `PUBLIC_URL` | Required: Silicon Accounts, calc-api, and this site's own address |
| `ACCOUNTS_API_URL` | Where this server reaches Accounts, when that is another address |
| `REFRESH_STATE_PATH`, or `REFRESH_STATE_TABLE` with `REFRESH_STATE_REGION` | Required in production: where sign-ins are saved |
| `REFRESH_STATE_ROLE_ARN` | The AWS role for that table, on Vercel |
| `APP_ID`, `EXTRA_IMG_ORIGINS`, `EXTRA_ORIGINS` | The app id (`calc`), and more allowed addresses |

The address to register at Accounts is `{PUBLIC_URL}/auth/callback`. [PRODUCTION.md](PRODUCTION.md) covers building and
running it on a server.

## Where data is kept

Sheets are in calc-api, not here. This server keeps only sign-ins, encrypted: in a SQLite file or a DynamoDB table in
production, and in `.dev/refresh-state.sqlite` on your machine.

## Things that surprise people

- **Losing the saved sign-ins, or changing `SESSION_SECRET`, breaks every current sign-in.** Keep both across releases.
- In production the pages open without a place to save sign-ins, but signing in fails.
- Every page is made per request, because each one gets its own security code (a nonce).
- Accounts limits how many email codes it sends, so repeated browser test runs may have to wait.
- Public sheets open without signing in. Every other workspace page sends the visitor to Accounts.
- [ADOPTING.md](ADOPTING.md) is the web kit's guide for starting another app. It is not about Calc.
