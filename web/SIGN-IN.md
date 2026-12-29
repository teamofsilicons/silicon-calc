# Sign-in and the API proxy

Last updated: 2026-12-26

How the website keeps a Carbon signed in without giving the browser a token. The short version is in
[README.md](README.md).

```
browser ──── cookie ────────────▶ this Next server ──── Basic app_id:app_secret ────▶ Silicon Accounts
   │  sealed httpOnly cookie        │  /auth/*: PKCE, exchange, refresh, revoke
   │                                └── Authorization: Bearer <access token> ─────────▶ calc-api
   ├── live streams and uploads, with a short-lived pass ──────────────────────────────▶ calc-api
   └── /auth/sign-in ──▶ the sign-in page of Accounts ──▶ /auth/callback
```

## Addresses

| Path | What it does |
| --- | --- |
| `/auth/sign-in?return_to=/x` | Seals a fresh `state` and PKCE verifier into a 10-minute cookie (up to three at once, for three tabs) and sends the browser to the sign-in page that Accounts names in its discovery document (`lib/server/accounts.ts`). A request on another host than `SILICON_CALC_URL`'s goes there first, so the cookie is where the callback lands. `prompt` and `intent=signup` pass through. |
| `/auth/callback` | Checks the `state`, exchanges the code on the server, saves the session and writes the cookie. A sign-in it replaces is revoked. Failures land on `/sign-in?error=<code>` with fixed words, never the address's own `error_description`. |
| `/auth/sign-out` (POST) | Saves the sign-out, revokes the sign-in at Accounts and clears the cookie. |
| `/auth/session` | Says who is signed in and until when. Never a token. |
| `/auth/refresh` | POST: the browser asks for a renewal, which happens when under 5 minutes are left. GET with `return_to`: for a page that found the token expired. |
| `/api/*` | The proxy to calc-api. |

## The session

The cookie is `calc_session`, or `__Host-calc_session` over https: httpOnly and SameSite=Lax, sealed with AES-256-GCM
under a key derived from `SESSION_SECRET` (`lib/server/seal.ts`). It holds the access token (30 minutes), the refresh
token (replaced at every use) and the account as the pages may show it.

The cookie is not the final word. The current session is saved on the server, encrypted, in the store from
`lib/server/refresh-store.ts`: DynamoDB when `REFRESH_STATE_TABLE` and `REFRESH_STATE_REGION` are set, otherwise a SQLite
file at `REFRESH_STATE_PATH`. Production has no other fallback, and Vercel needs DynamoDB. The table's key is `pk`; turn on
its time-to-live for `expires`. `REFRESH_STATE_ROLE_ARN` names a role that may only get and put items.

## Renewal

Accounts ends a sign-in when a used refresh token comes back without its operation key, so renewal is careful
(`lib/server/tokens.ts`, `refresh-state.ts`):

1. Before asking Accounts, the server saves a random operation key. Every retry, tab and server uses that same key, so a
   crash or a lost answer can be recovered.
2. The answer is saved only if nothing newer was saved in between. A late answer can't undo a newer one or a sign-out.
3. Only `invalid_grant` ends the sign-in. Network failures, 5xx answers and storage failures keep it and ask the browser
   to try again.

The browser asks for a renewal 5 minutes before the end, one tab at a time, and tells the other tabs
(`lib/client/session.ts`). Page loads renew at 2 minutes left (`proxy.ts`) and `/api/*` at 30 seconds. Cookies from
before this store existed are taken over the first time they are used.

All servers must run this version before they share visitors. Don't go back to a version without the store once these
sessions are in use.

## The API proxy

`/api/v1/x?q=y` reaches `{SILICON_CALC_BACKEND_URL}/v1/x?q=y` with the same method, query and body, streamed. `lib/server/forward.ts`
lists the headers that pass in each direction. Cookies and the browser's own `Authorization` never pass, and neither does
a `Set-Cookie` from the backend. Answers are marked `private, no-store`. Paths with an empty, dot or encoded-slash part are
refused with `invalid_path`. A call may take up to 5 minutes.

Without a session, only reads of public sheets pass, without a token. When calc-api answers 401, the cookie is cleared
and the browser goes to sign in again.

## Straight to the backend

Vercel ends long requests and refuses bodies over 4.5 MB, so live streams and the parts of an imported file go from the
browser to calc-api (`lib/client/direct.ts`). The browser asks this site for a pass, which this site gets from calc-api with
the account's token. A stream's pass opens that one stream once, within a minute. An upload's pass works for the parts of
that one file for ten minutes. Both work only from this site's own address. [docs/API.md](../docs/API.md) describes them
under "Passes".

## Protections

- **Other sites can't act for a visitor.** Calls that change something must carry this site's `Origin` (or one from
  `EXTRA_ORIGINS`), otherwise the answer is 403 `cross_site_request`.
- **Page headers** (`proxy.ts`): a content security policy with a new nonce for each page, no framing by other sites, no
  camera, microphone or location, and HSTS over https. Pages may connect only to this site and to Calc's backend.
- **Errors** have one shape everywhere: `{"error": {"code", "message", "hint", "details"?}}`. In code they are `ApiError`
  (`lib/errors.ts`).

`tests/refresh-recovery.test.ts` and `tests/refresh-restart.test.ts` cover renewal; `e2e/session.spec.ts` and
`e2e/refresh.spec.ts` try it in a browser.
