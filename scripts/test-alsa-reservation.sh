#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run control-thread D-Bus tests without using desktop services or the scheduler.
# Needs pulseaudio: a private one with a null output stands in for a sound server.
set -euo pipefail
cd "$(dirname "$0")/.."
# Keep compilation outside the fixture deadline.
cargo test --locked -p daw-engine --lib --no-run
exec dbus-run-session -- bash -euc '
  scratch=$(mktemp -d)
  pulse=
  cleanup() {
    [[ -z $pulse ]] || kill "$pulse" 2>/dev/null || true
    sleep 0.3
    rm -r "$scratch"
  }
  trap cleanup EXIT
  HOME=$scratch XDG_RUNTIME_DIR=$scratch XDG_CONFIG_HOME=$scratch pulseaudio -n \
    --daemonize=no --exit-idle-time=-1 --use-pid-file=no \
    -L "module-native-protocol-unix socket=$scratch/pulse.sock auth-anonymous=1" \
    -L "module-null-sink sink_properties=alsa.card=95" >"$scratch/pulse.log" 2>&1 & pulse=$!
  for _ in $(seq 50); do [[ -S $scratch/pulse.sock ]] && break; sleep 0.1; done
  [[ -S $scratch/pulse.sock ]] || { cat "$scratch/pulse.log"; exit 1; }
  export RUSTY_PRIVATE_BUS=1 RUSTY_PRIVATE_PULSE=$scratch/pulse.sock
  unset PULSE_SERVER PULSE_RUNTIME_PATH
  # The tests themselves find no sound server but the one they name.
  DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS" timeout 60s env XDG_RUNTIME_DIR="$scratch" \
    cargo test --locked -p daw-engine --lib -- --include-ignored alsa_reserve private_rtkit_grant_and_refusal
  # A card list and an ALSA configuration of our own: names that do not say
  # which card they open.
  mkdir -p "$scratch/asound/card95/pcm0p/sub0" "$scratch/empty"
  echo closed >"$scratch/asound/card95/pcm0p/sub0/status"
  echo " 95 [Private        ]: Null - Private card" >"$scratch/asound/cards"
  cat >"$scratch/alsa.conf" <<END
pcm.hw { type null }
pcm.lavrate { type plug slave.pcm "hw" }
pcm.upmix { type plug slave.pcm "hw" }
pcm.sysdefault { type plug slave.pcm "hw" }
namehint.pcm [ "lavrate|Rate" "upmix|Upmix" "sysdefault|Direct" ]
END
  private_names() {
    timeout 30s bwrap --dev-bind / / --tmpfs /dev/snd --bind "$scratch/asound" /proc/asound \
      env RUSTY_PRIVATE_NAMES=1 ALSA_CONFIG_PATH="$scratch/alsa.conf" "${@:2}" \
      cargo test --locked -p daw-engine --lib -- --ignored "$1"
  }
  private_names private_name_without_a_card_is_left PULSE_SERVER="unix:$scratch/pulse.sock"
  private_names private_name_without_a_card_plays XDG_RUNTIME_DIR="$scratch/empty"
  private_names private_name_default_shares XDG_RUNTIME_DIR="$scratch/empty" RUSTY_PRIVATE_PULSE_PID="$pulse"
  DBUS_SYSTEM_BUS_ADDRESS="unix:path=$scratch/absent-bus" timeout 15s \
    cargo test --locked -p daw-engine --lib -- --ignored private_rtkit_offline
'
