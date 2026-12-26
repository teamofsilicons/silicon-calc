#!/usr/bin/env bash
# Every setting converts larger and larger sheets until it refuses one. See .github/workflows/large-sheets.yml.
set -uo pipefail
files=$PWD/files
mkdir -p "$files" && chmod 755 "$files"
if [ -z "$(swapon --show)" ]; then sudo fallocate -l 4G /swap && sudo chmod 600 /swap && sudo mkswap -q /swap && sudo swapon /swap; fi
swapon --show

# The live server lets Calc and its converters together have this much (deploy/live/systemd/calc-api.service.d/90-shared-host.conf).
live() {
  timeout 600 sudo systemd-run --quiet --scope --uid="$(id -u)" --gid="$(id -g)" -p MemoryHigh=768M -p MemoryMax=1G -p MemorySwapMax=1G \
    env CALC_CODE_SANDBOX=bwrap bin/newer "$@"
}
live_code() { timeout 600 env CALC_CODE_SANDBOX=bwrap bin/newer "$@"; }
pod() {
  local program=$1 memory=$2
  shift 2
  timeout 600 docker run --rm --read-only -v /tmp --user 65532:65532 --cap-drop ALL --security-opt no-new-privileges --memory "$memory" \
    --memory-swap "$memory" -v "$PWD/bin/$program:/measure:ro" -v "$files:$files:ro" -e HOME=/tmp -e CALC_CODE_SANDBOX=landlock office /measure "$@"
}
present() { pod present 3g "$@"; }
newer() { pod newer 4g "$@"; }

sizes=("1000 10" "3000 10" "10000 10" "30000 10" "65000 10" "65000 20" "65000 40" "65000 80")
for size in "${sizes[@]}"; do
  # shellcheck disable=SC2086
  CALC_CODE_SANDBOX=bwrap bin/newer make "$files" $size || echo "no files for $size"
done
ls -l "$files"

for what in "xls in" "ods in" "xls out" "ods out" "pdf out"; do
  for setting in live live_code present newer; do
    for size in "${sizes[@]}"; do
      # shellcheck disable=SC2086
      set -- $size $what
      if [ "$4" = in ] && [ ! -s "$files/$1x$2.$3" ]; then echo "RESULT $setting | $what | $1 x $2 | no file"; break; fi
      line=$($setting run "$files" "$@" 2>error.txt)
      code=$?
      [ -n "$line" ] || line="STOPPED with $code: $(tail -c 200 error.txt | tr '\n' ' ')"
      echo "RESULT $setting | $what | $1 x $2 | $line"
      [ $code = 0 ] || break
    done
  done
done 2>&1 | tee results.txt
grep -c "^RESULT" results.txt
