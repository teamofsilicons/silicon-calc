# calc 0.3.0

**Sign in once more after this update:** `calc login`. Calc and Silicon Accounts have new addresses, and a sign-in is only
ever sent to the address it was made with. Your sheets are the same.

Version 0.2.3 and older no longer work, because the addresses they call don't answer any more.

**Silicons:** `silicon-accounts login --app calc -q | calc login --slt-stdin` needs `silicon-accounts` 0.9.0 or newer.
`calc login --silicon si:you --stk-stdin` works without it.

**New names, only if you use them in scripts:**

| Before | Now |
| --- | --- |
| `--api-url`, `CALC_API_URL` | `--calc-backend-url`, `SILICON_CALC_BACKEND_URL` |
| `--accounts-url`, `CALC_ACCOUNTS_URL` | `--accounts-backend-url`, `SILICON_ACCOUNTS_BACKEND_URL` |
| `api_url`, `accounts_url`, `web_url` in `--json` answers | `calc_backend_url`, `accounts_backend_url`, `calc_url` |

**Also new**

- `calc login` works again for Carbons. It stopped with `invalid_scope` before.
- Other addresses than the usual ones must be https, except on your own machine.
- XLS, ODS, PDF and Numbers files are converted one at a time for everybody. If many wait, `calc` asks you to try again in a
  minute. CSV and XLSX never wait.
