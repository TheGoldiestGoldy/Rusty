#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Exercise the sound card handover against a stand-in holder on a private bus.
set -euo pipefail
cd "$(dirname "$0")/.."
exec dbus-run-session -- bash -c '
  ready=$(mktemp)
  python3 tools/reserve-holder.py >"$ready" & holder=$!
  trap "kill $holder; rm -f $ready" EXIT
  for _ in $(seq 50); do [[ $(grep -c ready "$ready") == 3 ]] && break; sleep 0.1; done
  cargo test --locked -p daw-engine --lib alsa_reserve -- --include-ignored
'
