#!/usr/bin/env bash
# The two copies test: Postgres, an S3 stand-in, a stand-in for the services Calc asks, and two copies of Calc's image with
# a read-only disk. What it checks is in two_copies.py. Everything it makes starts with tos-calc-two- and goes at the end.
#
# Copies reach Postgres as in production: encrypted, and only if its certificate is right (made here for this test).
#
#   deploy/pods/two-copies.sh [IMAGE]      builds the image first when none is given
#   COPIES=1 deploy/pods/two-copies.sh     the same for one copy: it stops, dies and starts again, and nothing is lost
set -euo pipefail
cd "$(dirname "$0")/../.."
P=tos-calc-two
image="${1:-}"
copies="${COPIES:-2}"
clean() {
  docker ps -aq --filter "name=^$P-" | xargs docker rm -fv >/dev/null 2>&1 || true
  docker volume rm "$P-old" "$P-certificates" >/dev/null 2>&1 || true
  docker network rm "$P" "$P-inside" >/dev/null 2>&1 || true
}
ended() {
  code=$?
  if [ "$code" != 0 ]; then
    for c in copy-1 copy-2 copy-3 copy-4 copy-5 copy-6 copy-7 stand-in s3; do echo "--- the end of the log of $c"; docker logs --tail 25 "$P-$c" 2>&1 || true; done
    echo "FAILED"
  fi
  clean
  exit "$code"
}
clean
trap ended EXIT
if [ -z "$image" ]; then
  image=tos-calc-server
  docker build -t "$image" .
fi
docker build -q -t tos-calc-stand-in deploy/pods/stand-in >/dev/null
docker network create "$P" >/dev/null
keys="$(mktemp -d)"
(
  cd "$keys"
  for ca in rds other; do openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=$ca, only for this test" -keyout "$ca.key" -out "$ca.pem"; done
  openssl req -newkey rsa:2048 -nodes -subj "/CN=$P-pg" -keyout server.key -out server.csr
  echo "subjectAltName=DNS:$P-pg" >names
  openssl x509 -req -days 2 -in server.csr -CA rds.pem -CAkey rds.key -CAcreateserial -extfile names -out server.pem
) >"$keys/log" 2>&1 || { cat "$keys/log"; exit 1; }
COPYFILE_DISABLE=1 tar -C "$keys" -cf - rds.pem other.pem server.pem server.key | docker run -i --rm -v "$P-certificates:/certificates" postgres:18-alpine \
  sh -c 'tar -xf - -C /certificates && chown postgres /certificates/server.key && chmod 600 /certificates/server.key && chmod 644 /certificates/*.pem'
rm -rf "$keys"
docker run -d --name "$P-pg" --network "$P" -v "$P-certificates:/certificates:ro" -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=calc \
  postgres:18-alpine -c ssl=on -c ssl_cert_file=/certificates/server.pem -c ssl_key_file=/certificates/server.key >/dev/null
docker run -d --name "$P-s3" --network "$P" adobe/s3mock >/dev/null
docker run -d --name "$P-stand-in" --network "$P" tos-calc-stand-in >/dev/null

# Made-up settings: nothing here opens anything but these containers.
verified="sslmode=verify-full&sslrootcert=/certificates"
settings=(
  -v "$P-certificates:/certificates:ro"
  -e CALC_DATABASE_URL="postgres://postgres@$P-pg:5432/calc?$verified/rds.pem" -e CALC_APP_SECRET=sa_app_stand_in -e CALC_FILES_BUCKET=calc-files
  -e AWS_ENDPOINT_URL_S3="http://$P-s3:9090" -e AWS_REGION=us-east-1 -e AWS_ACCESS_KEY_ID=test -e AWS_SECRET_ACCESS_KEY=test
  -e SILICON_CALC_URL=https://calc.example.com
)
for service in ACCOUNTS ORGANIZATIONS CONTACTS TING; do settings+=(-e "SILICON_${service}_BACKEND_URL=http://127.0.0.1:9000"); done
locked=(--read-only --tmpfs /tmp:size=1g --user 65532:65532 --cap-drop ALL --security-opt no-new-privileges)
# A copy of Calc. It reaches the stand-in as 127.0.0.1, because it sends tokens over plain HTTP nowhere else.
copy() {
  docker run -d --name "$P-near-$1" --network "$P" tos-calc-stand-in forward "9000=$P-stand-in:9000" >/dev/null
  docker run -d --name "$P-copy-$1" --network "container:$P-near-$1" "${locked[@]}" "${settings[@]}" "$image" >/dev/null
}
check() {
  docker run -i --rm --network "$P" -e STATE="${state:-}" -e PREFIX="$P" python:3.13-alpine python -u - "$@" <deploy/pods/two_copies.py
}

check wait-for-services
for n in $(seq 60); do docker exec "$P-pg" pg_isready -q -h 127.0.0.1 -U postgres && break; [ "$n" != 60 ] || exit 1; sleep 1; done
echo "== A copy refuses a database that isn't ready, migrate makes it ready, and can run again"
if docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" "$image" >/dev/null 2>&1; then echo "it started without migrate"; exit 1; fi
docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" "$image" migrate
docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" "$image" migrate
if docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" -e CALC_DATABASE_URL="postgres://postgres@$P-pg:5432/calc?$verified/other.pem" "$image" migrate >/dev/null 2>&1; then
  echo "it trusted a Postgres with another certificate"; exit 1
fi
copy 1; [ "$copies" = 1 ] || copy 2
state="$(check start $(seq "$copies"))"
sleep 3
echo "Idle: $(docker stats --no-stream --format '{{.Name}} {{.MemUsage}}' $(seq -f "$P-copy-%g" "$copies") | tr '\n' ';')"
connections() {
  docker exec "$P-pg" psql -U postgres -d calc -Atc "select count(*) || ' connections, at most ' || max(n) || ' from one copy, ' || count(*) filter (where ssl) || ' encrypted, '
    || count(*) filter (where query ilike 'listen%') || ' of them listening' || case when bool_and(ssl) and max(n) <= 5 then '' else ' WRONG' end
    from (select ssl, query, count(*) over (partition by client_addr) n from pg_stat_activity join pg_stat_ssl using (pid) where client_addr is not null) x"
}
connected="$(connections)"; echo "Postgres, with sslmode=verify-full: $connected"; [[ "$connected" != *WRONG* ]]
echo "Image: $(docker image inspect --format '{{.Size}}' "$image" | awk '{printf "%.0f MB", $1/1e6}')"

# Requests while copy 1 gets a signal. The log comes afterwards, in one piece.
under_load() { # HOW SECONDS SIGNAL COPIES...
  local how=$1 seconds=$2 signal=$3 log from code
  shift 3
  log="$(mktemp)"
  check load "$how" "$seconds" "$@" >"$log" 2>&1 & local load=$!
  sleep 6
  from=$(date +%s); docker kill -s "$signal" "$P-copy-1" >/dev/null; code=$(docker wait "$P-copy-1")
  echo "Copy 1 ended $(( $(date +%s) - from )) s after SIG$signal with exit code $code"
  [ "$#" -gt 1 ] || { docker rm -fv "$P-copy-1" "$P-near-1" >/dev/null; copy 1; }
  if wait "$load"; then cat "$log"; rm -f "$log"; else cat "$log"; rm -f "$log"; return 1; fi
  [ "$signal" != TERM ] || [ "$code" = 0 ]
}

if [ "$copies" = 1 ]; then
echo "== Nothing happens twice"; check once 1
echo "== The copy stops in the middle of edits, and a new one starts"; under_load die 25 TERM 1
echo "== The copy dies in the middle of edits, and a new one starts"; under_load die 25 KILL 1
before="$(check snapshot 1)"
docker rm -fv "$P-copy-1" "$P-near-1" >/dev/null; copy 3; check wait-for-copies 3
echo "== A restart with nothing kept"
after="$(check snapshot 3)"
[ "$before" = "$after" ] || { echo "before: $before"; echo "after:  $after"; exit 1; }
check still-works 3 3
else
echo "== 1. What one copy saves, the other reads at once"; check save
echo "== 2. Live messages reach viewers on the other copy"; check live
echo "== 3. Timed work happens once"; check once
connected="$(connections)"; echo "Postgres after all this: $connected"; [[ "$connected" != *WRONG* ]]
echo "== 4. A copy stops in the middle of requests"
under_load stop 14 TERM 1 2
echo "== 4b. A copy dies in the middle of requests"
docker rm -fv "$P-copy-1" "$P-near-1" >/dev/null; copy 1; check wait-for-copies 1 2
under_load die 14 KILL 1 2
echo "== 5. Both start again with nothing kept"
before="$(check snapshot 2)"
docker rm -fv "$P-copy-1" "$P-near-1" "$P-copy-2" "$P-near-2" >/dev/null
copy 3; copy 4
check wait-for-copies 3 4
after="$(check snapshot 3 4)"
[ "$before" = "$after" ] && echo "The same $(printf '%s' "$after" | wc -c | tr -d ' ') characters of answers as before" || { echo "before: $before"; echo "after:  $after"; exit 1; }
check still-works 3 4
echo "== 6. One conversion at a time among all copies"
log="$(mktemp)"
check convert 3 4 >"$log" 2>&1 & converting=$!
converts() { docker top "$P-copy-$1" -o pid,comm 2>/dev/null | grep -q soffice; }
seen=0; before=no; both=0
while kill -0 "$converting" 2>/dev/null; do
  now=no
  if converts 3; then seen=$((seen + 1)); if converts 4 && converts 3; then now=yes; fi; elif converts 4; then seen=$((seen + 1)); fi
  # Twice in a row: one may end and the other begin while we look.
  [ "$now$before" != yesyes ] || both=$((both + 1))
  before=$now; sleep 0.05
done
wait "$converting" || { cat "$log"; exit 1; }
cat "$log"; echo "Looked $seen times while a copy converted; both did $both times"
if [ "$seen" = 0 ] || [ "$both" != 0 ]; then exit 1; fi
echo "== 7. A copy that stops finishes its conversion"
check finish 3 >"$log" 2>&1 & converting=$!
for n in $(seq 1200); do ! { grep -q begins "$log" && converts 3; } || break; [ "$n" != 1200 ] || { cat "$log"; exit 1; }; sleep 0.1; done
sleep 1; from=$(date +%s); docker kill -s TERM "$P-copy-3" >/dev/null; code=$(docker wait "$P-copy-3")
wait "$converting" || { cat "$log"; exit 1; }
cat "$log"; rm -f "$log"; echo "Copy 3 ended $(( $(date +%s) - from )) s after SIGTERM with exit code $code"; [ "$code" = 0 ]
fi

echo "== move-data: from the folder of an old server to the bucket"
docker run -i --rm --user 0 -v "$P-old:/old" python:3.13-alpine python - make-old-files <deploy/pods/two_copies.py
move=(docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" -v "$P-old:/old:ro" "$image" move-data /old)
"${move[@]}"; "${move[@]}"
check moved-files
docker run -i --rm --user 0 -v "$P-old:/old" python:3.13-alpine python - damage-old-file <deploy/pods/two_copies.py
if "${move[@]}"; then echo "a damaged file was not noticed"; exit 1; else echo "A damaged file stops it"; fi

echo "== An old database, full of data, moves from Postgres 16 to 18"
docker run -d --name "$P-pg16" --network "$P" -e POSTGRES_HOST_AUTH_METHOD=trust -e POSTGRES_DB=calc postgres:16-alpine >/dev/null
for n in $(seq 60); do docker exec "$P-pg16" pg_isready -q -h 127.0.0.1 -U postgres && break; [ "$n" != 60 ] || exit 1; sleep 1; done
usual=("${settings[@]}")
settings=("${usual[@]}" -e CALC_DATABASE_URL="postgres://postgres@$P-pg16:5432/calc")
docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" "$image" migrate
copy 6; check fill 6
before="$(check snapshot 6)"
docker stop -t 30 "$P-copy-6" >/dev/null
# What this version's migrations added goes again: an old database, with everything in it that people made.
docker exec -i "$P-pg16" psql -q -v ON_ERROR_STOP=1 -U postgres calc <<'SQL'
drop table turns, line_events, line_presence, passes, blob_uses;
alter table ops drop column overwrote;
alter table import_jobs drop column needs_sign_in, drop column sign_in_at, drop column sign_in_until;
delete from _sqlx_migrations where version = 20261226000000;
SQL
docker exec "$P-pg" createdb -U postgres moved
docker exec "$P-pg" sh -c "pg_dump -h $P-pg16 -U postgres --no-owner calc | psql -q -v ON_ERROR_STOP=1 -U postgres moved" >/dev/null
settings=("${usual[@]}" -e CALC_DATABASE_URL="postgres://postgres@$P-pg:5432/moved?$verified/rds.pem")
if docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" "$image" >/dev/null 2>&1; then echo "it started on the old tables"; exit 1; fi
docker run --rm --network "$P" "${locked[@]}" "${settings[@]}" "$image" migrate
copy 7; check wait-for-copies 7
after="$(check snapshot 7)"
[ "$before" = "$after" ] && echo "The same $(printf '%s' "$after" | wc -c | tr -d ' ') characters of answers on Postgres 18 as on 16" || { echo "before: $before"; echo "after:  $after"; exit 1; }
check still-works 7 7
settings=("${usual[@]}")

echo "== A practice pod: Ting's address leads nowhere, and there is no way out to the internet"
docker network create --internal "$P-inside" >/dev/null
for c in pg s3 stand-in; do docker network connect "$P-inside" "$P-$c"; done
docker exec "$P-pg" createdb -U postgres practice
practice=("${settings[@]}" -e CALC_DATABASE_URL="postgres://postgres@$P-pg:5432/practice?$verified/rds.pem" -e SILICON_TING_BACKEND_URL=https://ting.invalid)
docker run --rm --network "$P-inside" "${locked[@]}" "${practice[@]}" "$image" migrate
docker run -d --name "$P-near-5" --network "$P-inside" tos-calc-stand-in forward "9000=$P-stand-in:9000" >/dev/null
docker run -d --name "$P-copy-5" --network "container:$P-near-5" "${locked[@]}" "${practice[@]}" "$image" >/dev/null
docker run -i --rm --network "$P-inside" -e STATE="$state" -e PREFIX="$P" python:3.13-alpine python -u - without-ting 5 <deploy/pods/two_copies.py
echo "ALL PASSED"
