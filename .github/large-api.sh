#!/usr/bin/env bash
# Large sheets through the whole server, in the image, with the memory of its pod. See .github/workflows/large-api.yml.
#   .github/large-api.sh IMAGE
# The first part of deploy/pods/two-copies.sh starts Postgres, the S3 stand-in and one copy. Only the copy's limits differ.
set -euo pipefail
export COPIES=1
sed -n '1,/^state=/p' deploy/pods/two-copies.sh | sed -e '/^cd "/d' -e 's|--tmpfs /tmp:size=1g|-v /tmp --cpus 2 --memory 3g --memory-swap 3g|' >start.sh
grep -q -- "--memory 3g" start.sh
# shellcheck disable=SC1091
source start.sh "$1"

measure() { # NAME COPY
  local id address
  id=$(docker inspect -f '{{.Id}}' "$P-copy-$2")
  address=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$P-near-$2")
  STATE="$state" GROUP="/sys/fs/cgroup/system.slice/docker-$id.scope" python3 .github/large_api.py "$1" "http://$address:8080" || true
  docker inspect -f "$1: running {{.State.Running}}, ended by the kernel {{.State.OOMKilled}}" "$P-copy-$2"
}
measure "pod, 3 GB" 1
