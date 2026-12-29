# Calc's server in pods

A pod is one running copy of the server in its own small box. Kubernetes starts more copies when there is much to do and
stops them again, at any moment. This folder holds the proof that nobody loses anything when that happens.

| File | What it is |
| --- | --- |
| [../../Dockerfile](../../Dockerfile) | The image: the server, and LibreOffice and Python for some file formats |
| [../pod.yaml](../pod.yaml) | What the server needs from the infrastructure |
| [test.sh](test.sh) | All tests of a finished image, in one command: `deploy/pods/test.sh IMAGE` |
| [two-copies.sh](two-copies.sh), [two_copies.py](two_copies.py) | The two copies test, with `move-data` |
| [api-test](api-test) | Every call of the API, against the finished image |
| [stand-in](stand-in) | Plays Accounts, Organizations, Contacts and Ting in tests |
| [../../.github/workflows/pod.yml](../../.github/workflows/pod.yml) | Runs the Rust tests on GitHub, on ARM. Started by hand, it also builds the image and runs the rest |

## Try two copies on your computer

You need Docker and nothing else:

    deploy/pods/two-copies.sh

It builds the image (the first time 10 to 30 minutes), starts Postgres, an S3 stand-in, the services Calc asks and two copies
of Calc with a read-only disk, and prints what it checked. It removes everything it started at the end. With `COPIES=1` it
stops, kills and restarts a single copy instead.

## The server's commands

| Command | What it does |
| --- | --- |
| `/server serve` | Answers requests until SIGTERM |
| `/server migrate` | Brings the database to what this version needs. Once before an update; can run again |
| `/server move-data [FOLDER]` | Copies the files of an old server's folder to the bucket and checks them. Only reads the folder and the database; can run again while the old server still runs, and copies only what is new |

`move-data` stops at the first difference: a damaged file, a file the bucket has with other contents, or a file the database
names that is nowhere. It does not copy the database. Run it once more after the old server has stopped.

## Several copies

`pod.yaml` allows 1 to 6 copies; one runs today. One is enough when it is quiet. At an update the new copy starts first, and the old one
stops after it. Postgres decides the order of changes, and copies tell each other about them.

- **`test.sh` runs everything with two copies.** `COPIES=1` before it does the same with a single one.
- **A stopping copy finishes what it was asked**, for up to 175 seconds, because a conversion can wait 60 seconds for its
  turn and then take 100. Without one it ends after a few seconds. `stop_seconds` in `pod.yaml` must stay a little longer.
- **An import goes on in another copy** when the one that works on it stops or dies.

## What surprises people

- **XLS, ODS, PDF and Numbers need Landlock.** LibreOffice and Python open files from strangers, so each run is locked in
  ([`crates/confine`](../../crates/confine/src/lib.rs)): no network, no other files, no other processes. It needs no extra
  rights, but Linux 5.19 or newer with Landlock switched on: `cat /sys/kernel/security/lsm` must name `landlock`. Without it
  Calc says so at its start and in its answer, and everything else works. Never set `CALC_CODE_SANDBOX=off` on a server.
- **Conversions wait for each other.** Among all copies one LibreOffice, Python or Parquet reader runs at a time (the turn `converter` in
  Postgres), because several copies can share one small server. Whoever waits longer than a minute gets 503 with
  `Retry-After`. CSV, XLSX, JSON and downloads as Parquet never wait. More copies therefore don't make conversions faster.
- **Each copy keeps the sheets it uses in memory**, for 10 minutes after the last use. A sheet of 2.6 million cells takes 0.4 to
  0.7 GB in every copy that was asked for it.
- **Without `SILICON_TING_BACKEND_URL` notifications go to the real Ting.** A practice pod must get an address that leads
  nowhere, such as `https://ting.invalid`. Notifications then wait, and everything else works.
- **Postgres must be reached directly.** Copies tell each other about changes with `LISTEN/NOTIFY`, which doesn't work
  through a proxy that shares connections (PgBouncer, RDS Proxy).
- **Encrypted connections to Postgres** need `?sslmode=verify-full&sslrootcert=/certificates/rds.pem` at the end of
  `CALC_DATABASE_URL`, and that file mounted. The test does the same with a certificate of its own.
- **A copy needs 5 connections**, one of them for these messages. It works with 3, slower.
- **The server doesn't start on a database without the newest tables.** It says which are missing. Newer tables than it
  knows are fine, so the old and the new version can run side by side.
- **The bucket needs ListBucket.** Without it S3 says "forbidden" for a file that isn't there, and storing fails.
- **An import into a sheet shared through a team waits when its copy dies**, until its owner's browser asks for it again.
  The owner's sign-in is needed to check access, and it is never stored.
- Plain HTTP to Accounts works only on the same machine. That is why each copy in the test has a small neighbour that passes
  `127.0.0.1:9000` on to the stand-in.

Last updated: 26 December 2026
