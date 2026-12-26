# Calc's part of the live server

Last updated: 2026-12-26

Since 2026-12-25 Calc runs on a server that it shares with other apps: `silicon-work-apps`, in AWS `us-east-1`,
Ubuntu 24.04 on ARM64 with 2 GB of memory. The host in `us-west-2` that [PRODUCTION.md](../PRODUCTION.md),
[production.json](../production.json) and [stack.json](../stack.json) describe is the previous one.

This was read from the server on 2026-12-26. It is a record, not an installer.

| What | Compared with this repository |
| --- | --- |
| Release `source-80ac9d983dd6fcbd19ed` in `/opt/silicon-calc/releases` | The release `production.json` records. All 1,539 listed files pass their checksums. |
| `calc-api.service`, `calc-web.service`, `calc-backup.service`, `calc-backup.timer` | Identical to the files in [deploy](..) at commit `ad00310` |
| `/etc/apparmor.d/silicon-calc` | Identical to [silicon-calc.apparmor](../silicon-calc.apparmor) |
| [Caddyfile.calc](Caddyfile.calc) | Calc's two sites in `/etc/caddy/Caddyfile`, copied unchanged. The website goes to local port 8731 and the API to 8730. Unlike [Caddyfile](../Caddyfile), it passes the visitor's address on in `X-Forwarded-For`. |
| [systemd](systemd) | Two `90-shared-host.conf` files added for the shared server, copied unchanged. They lower the memory limits and block the instance metadata address. |

The server-wide Caddy options and the other apps' sites are left out: each app keeps its own part in its own repository.

Calc also uses these programs from the server: PostgreSQL 16, LibreOffice 24.2, Node 24.21 in `/opt/node`, and
Python 3.14 in `/opt/silicon-calc/runner-venv`.

## Settings

The values are in `/etc/silicon-calc`, which only root can open, and are not in this repository. The names are:

- `api.env`: `CALC_ACCOUNTS_URL`, `CALC_APP_ID`, `CALC_APP_SECRET`, `CALC_BIND`, `CALC_BLOB_DIR`, `CALC_CODE_SANDBOX`,
  `CALC_DATABASE_URL`, `CALC_RUNNER_LIBREOFFICE`, `CALC_RUNNER_NUMBERS_ENABLE`, `CALC_RUNNER_PYTHON`,
  `CALC_TING_APP_ID`, `CALC_TING_URL`, `CALC_WEB_URL`, `RUST_LOG`
- `web.env`: `ACCOUNTS_API_URL`, `ACCOUNTS_URL`, `APP_API_URL`, `APP_ID`, `APP_SECRET`, `HOSTNAME`,
  `NEXT_TELEMETRY_DISABLED`, `NODE_ENV`, `PORT`, `PUBLIC_URL`, `SESSION_SECRET`
- `backup.env`: `AWS_REGION`, `CALC_BACKUP_BUCKET`

## Before the next release

- **Do not install [Caddyfile](../Caddyfile) on the shared server.** Step 5 of the release guide puts it in place of the
  whole server file, which would take the other apps' sites offline. Change only Calc's two sites.
- [install.py](../install.py) was written for a server of Calc's own. It has not been tried on the shared one.
- The live website does not save sign-in state. A build with the durable sign-in fix needs `REFRESH_STATE_PATH` and a
  private folder that the `calc-web` user can write to. Without them, sign-in fails.
