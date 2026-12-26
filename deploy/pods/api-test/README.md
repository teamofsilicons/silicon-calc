# API test

Calls every method of every path of Calc's backend over HTTP, against the finished image, the way pods run it.

```sh
deploy/pods/api-test/run.sh            # builds the image from the repo's Dockerfile
deploy/pods/api-test/run.sh IMAGE      # tests an image that is already here
```

It ends with 0 only if every test ran and passed. `run.sh` needs `docker` and `bash` and nothing else, on ARM or Intel; it
is what [`deploy/pods/test.sh`](../test.sh) calls. It starts Postgres 18, an S3 stand-in, [our stand-in](../stand-in/README.md) for
Accounts, Organizations, Contacts and Ting, runs `migrate`, and starts two copies of Calc: read-only disk, user 65532,
256 MB. The requests go to the copies by turns, so what one copy writes another has to know. At the end everything is
removed. Its settings (`COPIES`, `MEMORY`, `CONVERSIONS`, `ONLY`) are explained at the top of the file.

Without Docker, against a Calc that runs already:

```sh
python3 deploy/pods/api-test/api_test.py --calc http://127.0.0.1:8730 --stand-in http://127.0.0.1:9000
```

## What it checks

For every route: that it works and its answer holds the right contents, without a sign-in, with somebody else's sign-in,
and with wrong input. What somebody may not see has to answer exactly like what doesn't exist.

The routes are read from `crates/calc-api/src`. **A route without a test in one of the four ways is a failure**, so a new
route needs a test here. Where a way makes no sense, `NEEDLESS` in `api_test.py` says why; the run lists those.

- `api_test.py`: the tests, one function per subject. `PROPER` holds a proper request for each route that needs a query
  or a body; `every_route` sends it without a sign-in, as somebody else, and with nonsense in it.
- `calls.py`: reads the routes, sends requests, holds live connections, counts.

## The output

One line per failure with the request, the answer and what was expected; then the totals and what is left out.

XLS, ODS, PDF and Numbers can't be converted in a pod yet, so the test expects the message that says so. Once they can:
`CONVERSIONS=work deploy/pods/api-test/run.sh`, and change the default in `run.sh` and `api_test.py`.
