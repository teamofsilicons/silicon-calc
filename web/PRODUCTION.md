# Calc web production

The pages run on Vercel at `https://calc.teamofsilicons.com`. The backend runs on AWS at
`https://backend.calc.teamofsilicons.com` ([deploy/PRODUCTION.md](../deploy/PRODUCTION.md)) and serves no pages.

This Next.js server keeps the Accounts tokens in a sealed, HTTP-only cookie and calls the backend for the browser: page
data, edits and downloads go through this site's `/api/*`. Two things go from the browser straight to the backend, each
with a pass that opens that one thing for a short time (`docs/API.md`, "Passes"): live streams, and the parts of an
imported file. JavaScript commands run inside an isolated browser worker; the backend only accepts their validated table
results.

## Vercel project

- Root directory `web`, framework Next.js, Node 24 or newer, pnpm (`packageManager` pins it). No build setting is
  needed, and no secret at build time: settings are read per request.
- `/api/*` may run for 300 seconds (`maxDuration` in its route), Vercel's default limit.
- Vercel refuses a request body over 4.5 MB. Imports are sent in parts of 1 MiB to the backend; one single edit that is
  larger, such as a very large paste, fails. Downloads are streamed and have no such limit.

| Variable | Production value |
| --- | --- |
| `APP_SECRET` | Calc's production Accounts app secret. Sensitive |
| `SESSION_SECRET` | At least 32 random bytes, kept across deployments; a new one signs every browser out. Sensitive |
| `REFRESH_STATE_TABLE`, `REFRESH_STATE_REGION` | The DynamoDB table of browser sessions, and its region. The table's only key is `pk`, a string; turn TTL on for `expires` |
| `REFRESH_STATE_ROLE_ARN` | An AWS role that trusts this Vercel project's OIDC identity, with only GetItem and PutItem on that table |

Every address has a default (`lib/endpoints.ts`), so production needs no address setting. A company with its own
Accounts sets `SILICON_ACCOUNTS_BACKEND_URL`, and `SILICON_CALC_URL` and `SILICON_CALC_BACKEND_URL` for its own Calc; the
sign-in page and the issuer are read from that Accounts. The backend's `SILICON_CALC_URL` must be the same address: it
accepts passes from that site only.

Register the exact redirect URI **`https://calc.teamofsilicons.com/auth/callback`** on the production `calc` app. The
hosted authorize request uses PKCE S256, `response_type=code`, and the `email` scope. Server-side token exchange, refresh
and revocation use the app's HTTP Basic credentials. HTTPS gives the `__Host-calc_session` and `__Host-calc_signin`
cookies Secure, HTTP-only and SameSite=Lax attributes, for this host alone. Sign-in requests arriving on a different host
redirect to `SILICON_CALC_URL` before setting their pending cookie.

## Headers

Ordinary pages have a nonce CSP and `X-Frame-Options: DENY`. **`/code-sandbox` must keep its own CSP and must not receive
a blanket frame-denial header**, so set no headers in the Vercel project. The parent allows this same-origin URL as a
frame. Its `sandbox="allow-scripts"` creates an opaque origin, and its CSP permits only the inline bridge and Blob worker
while `connect-src 'none'` blocks network access. Do not add `allow-same-origin` or loosen the sandbox CSP.

## Your own server

`NEXT_OUTPUT=standalone pnpm build` makes a server in `.next/standalone` (Node 24 or newer). Copy `.next/static` and `public`
beside it as Next.js describes, and run it as an unprivileged account behind your HTTPS proxy. Give it the settings above, with `REFRESH_STATE_PATH` on a private, durable volume in place of
DynamoDB, and `EXTRA_ORIGINS` empty for one domain. The proxy must preserve `Host` and set trusted `X-Forwarded-Host`,
`X-Forwarded-Proto` and `X-Forwarded-For`.

## Release verification

Run `CALC_WEB_CHECK_URL=https://calc.teamofsilicons.com node scripts/check-production.mjs`. It checks public redirects,
cookie attributes, PKCE, HSTS, both CSPs and CSRF rejection without exchanging a sign-in code. Then sign in on the public
domain, create and edit a sheet, watch an update arrive in a second tab, import a file, download one, run and save a
JavaScript command, and verify that its network access is blocked.
