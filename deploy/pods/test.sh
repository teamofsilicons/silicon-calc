#!/usr/bin/env bash
# All tests of the finished image, one after the other: the two copies test with move-data, and every call of the API.
# Ends with 0 only if all of them ran and passed. The Rust tests run in .github/workflows/pod.yml.
#
#   deploy/pods/test.sh IMAGE
set -uo pipefail
cd "$(dirname "$0")"
image="${1:?which image? deploy/pods/test.sh IMAGE}"
docker image inspect "$image" >/dev/null 2>&1 || docker pull -q "$image" >/dev/null || { echo "There is no image $image"; exit 1; }
failed=()
# One copy at a time is enough to go live when pod.yaml says so. Then the same test runs with one.
if grep -q '^update: stop_first' ../pod.yaml; then export COPIES=1; echo "pod.yaml says stop_first: the tests run with one copy"; fi
for part in two-copies.sh api-test/run.sh; do
  echo "######## $part"
  from=$SECONDS
  if [ ! -x "$part" ]; then
    echo "$part is missing"; failed+=("$part")
  elif bash "$part" "$image"; then
    echo "######## $part passed in $((SECONDS - from)) s"
  else
    echo "######## $part FAILED after $((SECONDS - from)) s"; failed+=("$part")
  fi
done
if [ "${#failed[@]}" -gt 0 ]; then echo "FAILED: ${failed[*]}"; exit 1; fi
echo "All tests of $image passed."
