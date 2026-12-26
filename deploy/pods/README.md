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
stops, kills and restarts a single copy instead. `test.sh` does that by itself when `pod.yaml` says `update: stop_first`.

## The server's commands

| Command | What it does |
| --- | --- |
| `/server serve` | Answers requests until SIGTERM |
| `/server migrate` | Brings the database to what this version needs. Once before an update; can run again |
| `/server move-data [FOLDER]` | Copies the files of an old server's folder to the bucket and checks them. Only reads the folder and the database; can run again while the old server still runs, and copies only what is new |

`move-data` stops at the first difference: a damaged file, a file the bucket has with other contents, or a file the database
names that is nowhere. It does not copy the database. Run it once more after the old server has stopped.

## Not possible on the first day

- **An update nobody notices.** With one copy (see below) Calc is away while the old copy stops and the new one starts.

## One copy for now

`pod.yaml` says `update: stop_first` and at most one copy: at an update the old copy stops, then the new one starts. The
server is built for several copies at once: Postgres decides the order of changes, and copies tell each other about them.
The Rust tests run up to three copies in one program and pass. Missing before `pod.yaml` may ask for more:

1. `two-copies.sh IMAGE` passes with two containers. `pod.yml` runs it when started by hand, as "Two copies at once".
2. `COPIES=2 api-test/run.sh IMAGE` passes: the requests go to the copies by turns.

Then take out `update: stop_first` and raise `scale: max`. `test.sh` then runs both with two copies by itself.

## What surprises people

- **XLS, ODS, PDF and Numbers need Landlock.** LibreOffice and Python open files from strangers, so each run is locked in
  ([`crates/confine`](../../crates/confine/src/lib.rs)): no network, no other files, no other processes. It needs no extra
  rights, but Linux 5.19 or newer with Landlock switched on: `cat /sys/kernel/security/lsm` must name `landlock`. Without it
  Calc says so at its start and in its answer, and everything else works. Never set `CALC_CODE_SANDBOX=off` on a server.
- **Conversions wait for each other.** A copy runs one LibreOffice or Python at a time, so that its memory is enough.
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
