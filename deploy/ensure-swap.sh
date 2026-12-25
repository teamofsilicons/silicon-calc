#!/usr/bin/env bash
# Run as root on the encrypted Calc host; safe to repeat without restarting Calc.
set -euo pipefail
[[ "$(id -u)" == 0 ]] || { echo 'Run this host setup as root.' >&2; exit 1; }
exec 9>/run/lock/silicon-calc-swap.lock
flock -x 9

swap_dir=/var/lib/silicon-calc-swap
swap_file=$swap_dir/swapfile
[[ ! -L "$swap_dir" && ! -L "$swap_file" ]] || { echo 'Refusing a symlink at the swap path.' >&2; exit 1; }
install -d -o root -g root -m 0700 "$swap_dir"
if [[ ! -e "$swap_file" ]]; then
  available=$(df -B1 --output=avail "$swap_dir" | tail -n 1 | tr -d ' ')
  (( available >= 3221225472 )) || { echo 'At least 3 GiB free disk is required.' >&2; exit 1; }
  swap_temp=$(mktemp "$swap_dir/.swapfile.XXXXXX")
  trap 'rm -f -- "$swap_temp"' EXIT
  chmod 0600 "$swap_temp"
  fallocate -l 2G "$swap_temp"
  mkswap "$swap_temp"
  mv "$swap_temp" "$swap_file"
  trap - EXIT
fi
[[ -f "$swap_file" && "$(blkid -p -s TYPE -o value "$swap_file")" == swap ]] || {
  echo 'Existing swap path is not a swap file; leaving it unchanged.' >&2; exit 1;
}
chown root:root "$swap_file"
chmod 0600 "$swap_file"
if ! swapon --show=NAME --noheadings --raw | grep -Fxq "$swap_file"; then
  swapon "$swap_file"
fi
if ! awk -v path="$swap_file" '$1 == path && $3 == "swap" { found=1 } END { exit !found }' /etc/fstab; then
  if [[ ! -e /etc/fstab.before-silicon-calc-swap ]]; then
    cp -a /etc/fstab /etc/fstab.before-silicon-calc-swap
  fi
  printf '\n%s none swap sw 0 0\n' "$swap_file" >> /etc/fstab
  systemctl daemon-reload
fi
printf 'vm.swappiness=10\n' > /etc/sysctl.d/60-silicon-calc-swap.conf
chmod 0644 /etc/sysctl.d/60-silicon-calc-swap.conf
sysctl -p /etc/sysctl.d/60-silicon-calc-swap.conf
swapon --show
free -m
