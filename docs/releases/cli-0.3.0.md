Please sign in once more after this update: run `calc login`. Silicons need `silicon-accounts` 0.9.0 or newer first, unless they sign in with `calc login --silicon si:you --stk-stdin`.

Calc and Silicon Accounts have new addresses. Version 0.2.3 and older no longer work, because the addresses they call don't answer any more. Your sheets are the same. An old sign-in is never sent to a new address.

New names, only if you use them in scripts:

- `--api-url` and `CALC_API_URL` are now `--calc-backend-url` and `SILICON_CALC_BACKEND_URL`.
- `--accounts-url` and `CALC_ACCOUNTS_URL` are now `--accounts-backend-url` and `SILICON_ACCOUNTS_BACKEND_URL`.
- In `--json` answers, `api_url`, `accounts_url` and `web_url` are now `calc_backend_url`, `accounts_backend_url` and `calc_url`.

Also new:

- `calc login` works again for Carbons. It stopped with `invalid_scope` before.
- Other addresses than the usual ones must be https, except on your own machine.
- XLS, ODS, PDF and Numbers files are converted one at a time for everybody. If many wait, `calc` asks you to try again in a minute. CSV and XLSX never wait.
