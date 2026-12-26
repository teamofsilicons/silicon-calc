# Silicon Calc production

**Calc moved on 2026-12-25 to a server that it shares with other apps.** This guide describes the previous host. Read
[live/README.md](live/README.md) before you release: step 5 below must not be run on the shared server.

The pages are `https://calc.teamofsilicons.com`, on Vercel ([web/PRODUCTION.md](../web/PRODUCTION.md)); the backend is
`https://backend.calc.teamofsilicons.com`, on AWS. The backend serves no pages. JavaScript commands execute in the browser's
isolated worker. The service commits their materialized results and runs only
trusted file converters.

The native Ubuntu 24.04 ARM64 host is in AWS `us-west-2`. Its retained private
artifact bucket and runtime secret are in `us-east-2`; pass that region for
artifact and secret operations. This split avoids the exhausted host/IP quota
in `us-east-2`. Use the `silicon-production` profile. The host stack is
`silicon-calc-production`; `production.json` records verified release details.

Only ports 80 and 443 are public. Administration uses SSM, with no inbound SSH.
Caddy terminates HTTPS and proxies to the API on `127.0.0.1:8730`. One API process owns the in-memory workbook actors. Postgres
uses Unix-socket peer authentication for the `calc` account. Sheet data lives in
the `silicon_calc` database and `/var/lib/silicon-calc/blobs` together.

The current `t4g.micro` has about 904 MiB usable RAM. After global out-of-memory
kills on 2026-11-03, `ensure-swap.sh` provisions 2 GiB of private swap on the
existing encrypted root disk, persists it in `/etc/fstab`, and sets swappiness
to 10. The script is idempotent and requires no service restart. This provides
burst headroom, not the memory capacity recommended for sustained conversions.
The swap directory is separate from sheet blobs and is not included in backups.
Check `swapon --show`, `free -m`, and kernel OOM logs when investigating failures.

## Release

1. Run the repository checks. `package-source.py` archives the complete selected
   working source, including uncommitted files, and records a content hash and
   its base Git revision. It excludes local configuration, credentials, and
   development state. Review the archive before upload.
2. Upload the source under the private bucket's `releases/` prefix. Through SSM,
   download it and verify its archive SHA-256 before extracting or executing it.
3. On a bootstrapped host, run `bash deploy/build-on-host.sh`. It installs the
   pinned converter dependencies, builds the API and CLI, and
   produces a complete file/symlink manifest. The build uses no runtime secrets.
4. Run the release's `deploy/install.py` with its absolute release path, runtime
   secret ARN, backup bucket and `--region us-east-2`. Secrets are read with the
   instance role into root-only environment files. The installer checks the
   manifest, backs up existing state, switches `current`, runs real converter
   preflight, and checks readiness. Failures restore prior units/configuration
   and the prior release link. Schema downgrades are not automatic.
5. On a server of Calc's own only, validate and install the release's Caddyfile, then reload Caddy. Verify public
   HTTPS, a genuine Accounts sign-in, editing/reload, browser JavaScript, file
   export, and the exact deployed hashes before recording completion.

Native Numbers automation is disabled. On Linux, values-only Numbers conversion
uses the sandboxed library; formula-bearing Numbers export reports the library's
limitation. LibreOffice supplies XLS, ODS, and PDF conversions. Both converters
run without network access, with read-only runtime files and private scratch.

## Backups and recovery

`calc-backup.timer` runs daily at 03:20 UTC. The backup job briefly stops the
API, drains open workbooks, captures Postgres and blobs together, restarts the
services, and uploads an encrypted private archive. It retains two successful
local backups and 30 days in S3. Archives include private runtime configuration
and must never be published. Host root disks are encrypted and retained on
instance termination.

Run `verify-backup.py` against a downloaded or S3 backup and an explicit seed
sheet expectation. It checks archive/dump hashes, restores into an isolated
temporary database, verifies sheet heads and referenced blobs, and removes only
its own temporary resources. Test restore before relying on a backup.

To roll back code, select a verified prior release with the installer. Preserve
the database and blobs unless an explicitly reviewed data restore is required.
Use SSM in `us-west-2`; use the release receipt's region for Secrets Manager/S3.
