#!/usr/bin/env bash
# Tests Calc's finished image: starts it twice, as pods run it, with everything it needs, and calls every route.
#
#   run.sh [IMAGE]      without IMAGE it is built from the repo's Dockerfile
#
#   COPIES=2            how many copies of Calc run
#   MEMORY=256m         what one copy may use
#   CONVERSIONS=refused `work` once XLS, ODS, PDF and Numbers are converted in a pod
#   ONLY=NAME           only the parts of the test whose name starts like this (never ends with 0)
#
# Ends with 0 only if every test ran and passed. Needs docker and bash, on ARM or Intel, and nothing else.
# Everything it starts is named tos-calc-api-…, has no port on this machine, and is removed at the end.
set -euo pipefail
cd "$(dirname "$0")"
repo=../../..
name=tos-calc-api
image=${1:-$name-image}
copies=${COPIES:-2}
memory=${MEMORY:-256m}

clean() {
  docker ps -aq --filter "name=^$name-" | xargs docker rm -fv >/dev/null 2>&1 || true
  docker network rm $name-net >/dev/null 2>&1 || true
}
trap clean EXIT
trap 'exit 130' INT TERM HUP
clean

# until SECONDS WHAT COMMAND...: waits until COMMAND works
until_ok() {
  local seconds=$1 what=$2 n=0
  shift 2
  until "$@" >/dev/null 2>&1; do
    n=$((n + 1))
    if [ $n -ge "$seconds" ]; then echo "$what did not start in $seconds s"; return 1; fi
    sleep 1
  done
}
get() { docker exec "$1" python -c "import sys, urllib.request as u; u.urlopen(u.Request(sys.argv[1], method=sys.argv[2]))" "$2" "${3:-GET}"; }

if [ $# = 0 ]; then docker build -q -t "$image" $repo >/dev/null; fi
docker build -q -t $name-stand-in-image ../stand-in >/dev/null

docker network create $name-net >/dev/null
docker run -d --name $name-pg --network $name-net -e POSTGRES_USER=calc -e POSTGRES_HOST_AUTH_METHOD=trust postgres:18-alpine >/dev/null
docker run -d --name $name-s3 --network $name-net adobe/s3mock >/dev/null
docker run -d --name $name-stand-in --network $name-net $name-stand-in-image >/dev/null
until_ok 60 Postgres docker exec $name-pg pg_isready -h 127.0.0.1 -U calc
until_ok 30 "The stand-in" get $name-stand-in http://127.0.0.1:9000/test/health
until_ok 90 "The S3 stand-in" get $name-stand-in http://$name-s3:9090/calc-files PUT

database=postgres://calc@$name-pg:5432/calc
if ! docker run --name $name-migrate --network $name-net --read-only --user 65532 -e CALC_DATABASE_URL=$database "$image" migrate >/dev/null 2>&1; then
  docker logs $name-migrate 2>&1 | tail -20
  echo "FAILED: migrate"
  exit 1
fi

calc=""
for n in $(seq "$copies"); do
  # Calc speaks plain HTTP only with its own machine. So the stand-in is passed on to 127.0.0.1 in the copy's network.
  docker run -d --name $name-near-$n --network $name-net $name-stand-in-image forward 9000=$name-stand-in:9000 >/dev/null
  docker run -d --name $name-copy-$n --network container:$name-near-$n \
    --read-only -v /tmp --user 65532 --memory "$memory" --memory-swap "$memory" --cap-drop ALL --security-opt no-new-privileges \
    -e CALC_DATABASE_URL=$database -e CALC_FILES_BUCKET=calc-files -e AWS_ENDPOINT_URL_S3=http://$name-s3:9090 \
    -e AWS_REGION=us-east-1 -e AWS_ACCESS_KEY_ID=stand-in -e AWS_SECRET_ACCESS_KEY=stand-in \
    -e CALC_APP_ID=calc -e CALC_APP_SECRET=sa_app_stand_in -e SILICON_CALC_URL=https://calc.example.test \
    -e SILICON_ACCOUNTS_BACKEND_URL=http://127.0.0.1:9000 -e SILICON_ORGANIZATIONS_BACKEND_URL=http://127.0.0.1:9000 \
    -e SILICON_CONTACTS_BACKEND_URL=http://127.0.0.1:9000 -e SILICON_TING_BACKEND_URL=http://127.0.0.1:9000 \
    -e CALC_MAX_UPLOAD_BYTES=20000000 "$image" >/dev/null
  calc="$calc --calc http://$name-near-$n:8080"
done
for n in $(seq "$copies"); do
  if ! until_ok 60 "Copy $n of Calc" get $name-near-$n http://127.0.0.1:8080/readyz; then
    docker logs $name-copy-$n 2>&1 | tail -20
    exit 1
  fi
done

# shellcheck disable=SC2086 # $calc is several arguments
docker create --name $name-test --network $name-net --entrypoint python $name-stand-in-image -u /test/api_test.py \
  $calc --stand-in http://$name-stand-in:9000 --source /source --conversions "${CONVERSIONS:-refused}" ${ONLY:+--only "$ONLY"} >/dev/null
docker cp . $name-test:/test >/dev/null
docker cp $repo/crates/calc-api/src $name-test:/source >/dev/null
result=0
docker start -a $name-test || result=1
[ "$(docker inspect -f '{{.State.Status}} {{.State.ExitCode}}' $name-test)" = "exited 0" ] || result=1

for n in $(seq "$copies"); do
  state=$(docker inspect -f '{{if .State.OOMKilled}}ran out of memory{{else if .State.Running}}runs{{else}}stopped with {{.State.ExitCode}}{{end}}' $name-copy-$n)
  panics=$(docker logs $name-copy-$n 2>&1 | grep -c panicked || true)
  echo "Copy $n: $state, $panics panics, $(docker stats --no-stream --format '{{.MemUsage}}' $name-copy-$n)"
  if [ "$state" != runs ] || [ "$panics" != 0 ]; then
    result=1
    docker logs $name-copy-$n 2>&1 | grep -A3 panicked | head -20 || true
  fi
done
if [ -n "${LOGS:-}" ]; then for n in $(seq "$copies"); do docker logs $name-copy-$n >"$LOGS-$n.txt" 2>&1; done; fi
if [ $result = 0 ]; then echo "The API test passed."; else echo "The API test FAILED."; fi
exit $result
