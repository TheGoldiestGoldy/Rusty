#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run control-thread D-Bus tests without using desktop services or the scheduler.
set -euo pipefail
cd "$(dirname "$0")/.."
# Keep compilation outside the fixture deadline.
cargo test --locked -p daw-engine --lib --no-run
exec dbus-run-session -- bash -euc '
  scratch=$(mktemp -d)
  python3 tools/reserve-holder.py >"$scratch/ready" & holder=$!
  cleanup() {
    kill "$holder" 2>/dev/null || true
    rm -f "$scratch/ready"
    rmdir "$scratch"
  }
  trap cleanup EXIT
  for _ in $(seq 50); do [[ $(grep -c ready "$scratch/ready") == 4 ]] && break; sleep 0.1; done
  [[ $(grep -c ready "$scratch/ready") == 4 ]]
  export RUSTY_PRIVATE_BUS=1
  DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS" timeout 30s \
    cargo test --locked -p daw-engine --lib -- --include-ignored alsa_reserve private_rtkit_grant_and_refusal
  DBUS_SYSTEM_BUS_ADDRESS="unix:path=$scratch/absent-bus" timeout 15s \
    cargo test --locked -p daw-engine --lib -- --ignored private_rtkit_offline
'
