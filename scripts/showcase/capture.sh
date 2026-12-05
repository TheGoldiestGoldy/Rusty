#!/usr/bin/env bash
# Regenerate every README / tour image, GIF and video from the real app.
#
#   cargo build --release --locked -p daw-ui -p daw-plugin-host
#   scripts/showcase/capture.sh [OUT_DIR]     # default: site/media
#
# Needs Xvfb, xdotool, ImageMagick, ffmpeg and pulseaudio (no sound card: the
# engine plays into a null sink, and recordings take its real output).
# Coordinates are logical pixels for the default 1540x940 window and the
# showcase project; if the layout changes, adjust them here.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="${1:-$ROOT/site/media}"
cd "$ROOT"
source scripts/showcase/env.sh
set +e
mkdir -p "$OUT"
PROJECT="$SHOWCASE_DIR/ember-night.rusty"
cargo run -q --release -p daw-engine --example showcase_project -- "$PROJECT" || exit 1
# A fresh home, so the first-run guide shows and no earlier layout leaks in.
export HOME="$SHOWCASE_DIR/home"; rm -rf "$HOME"; mkdir -p "$HOME"
stage_up
APP=(./target/release/daw-ui --project "$PROJECT")

park() { move 1180 930; sleep "${1:-0.3}"; }           # status bar: no tooltip
split_to() { move 897 "$1"; sleep 0.3; xdotool mousedown 1; sleep 0.3; glide 897 "$1" 897 "$2" 20; sleep 0.3; xdotool mouseup 1; sleep 0.6; }
seek_bar5() { click 766 202 0.4; }
tab() { case "$1" in piano) click 375 "$2";; device) click 480 "$2";; fx) click 557 "$2";; mixer) click 633 "$2";; esac; }

FIRST_RUN=1
launch() {
  launch_rusty "${APP[@]}"
  sleep 3
  # Skip the first-run guide (fresh HOME shows it once).
  if [ "$FIRST_RUN" = 1 ]; then click 590 604 0.5; FIRST_RUN=0; fi
  drag 660 154 632 154          # zoom out to show all 16 bars
}

# ---------------------------------------------------------------- stills
launch
split_to 619 770                # tall arrangement for the overview
seek_bar5; key space; sleep 4
move 720 78; sleep 0.25         # hover readout shows the SWING help
shot "$OUT/arrangement.png"
shot "$OUT/closeup-dashboard.png" 0 0 1540 100
park 1
shot "$OUT/closeup-automation.png" 255 450 1285 265

# Session view, with scene 1 launched
click 231 28 1.0; click 314 302 2.5; park 1; shot "$OUT/session.png"
key space; click 183 28 1.0

# Bottom-panel close-ups. Pick the track or clip in the tall arrangement,
# then raise the bottom panel, open a tab and capture it.
up() { split_to 768 430; }
down() { split_to 432 770; }
seek_bar5; key space; sleep 1
click 319 233; up; tab device 461; sleep 2; park 0.2      # Drums
shot "$OUT/closeup-drumrack.png" 255 470 700 285
tab mixer 461; sleep 1.5; park 0.2
shot "$OUT/mixer.png"
down; click 314 311; up; tab device 461; sleep 1; park 0.2  # Bass
shot "$OUT/closeup-syn1.png" 255 470 1285 440
down; click 311 467; up; tab fx 461; sleep 2; park 0.2      # Pad, keyed COMP
shot "$OUT/closeup-effects.png" 255 500 610 270
down; click 900 412; up; tab piano 461; sleep 1; park 0.2   # Keys clip
shot "$OUT/closeup-pianoroll.png" 255 470 1285 445
key space; down

# ---------------------------------------------------------------- motion
launch
split_to 619 770
seek_bar5
record_start "$SHOWCASE_DIR/tour" 34
key space; sleep 1
glide 1300 930 720 78 40; sleep 2.5          # swing knob: hover readout
glide 720 78 1000 470 40; sleep 2            # over the pad lane
click 231 28 3.0                             # session view
click 183 28 1.0                             # back to the arrangement
glide 1000 470 319 233 30; click 319 233 0.3 # select Drums
split_to 768 430
tab device 461; glide 480 461 600 650 30; sleep 3.5   # drum rack, pads lighting
tab fx 461; glide 557 461 420 640 30; sleep 3          # COMP needle
tab mixer 461; glide 633 461 900 700 30; sleep 3.5     # mixer meters
split_to 432 770
glide 897 770 1180 930 30
record_wait
key space

# Clean sound. With Rusty's short fixed PulseAudio period, a loaded headless
# machine drops samples (heard as static) even though the picture is fine.
# Pulse's default buffer never drops out but adds latency, so record the same
# playback again that way and line it up with the video's audio.
pkill -x daw-ui; sleep 1
export RUSTIE_PULSE_DEFAULT_BUFFER=1
launch
seek_bar5
parec -d null.monitor --format=float32le --channels=2 --rate=44100 >"$SHOWCASE_DIR/clean.f32" &
PAREC=$!; sleep 0.5
key space; sleep 38
kill "$PAREC"; key space
unset RUSTIE_PULSE_DEFAULT_BUFFER

ffmpeg -y -loglevel error -i "$SHOWCASE_DIR/tour.mkv" -vn -ac 1 -ar 44100 -f f32le "$SHOWCASE_DIR/video-audio.f32"
ffmpeg -y -loglevel error -f f32le -ar 44100 -ac 2 -i "$SHOWCASE_DIR/clean.f32" -ac 1 -f f32le "$SHOWCASE_DIR/clean-mono.f32"
SHIFT=$(python3 scripts/showcase/align_audio.py "$SHOWCASE_DIR/video-audio.f32" "$SHOWCASE_DIR/clean-mono.f32")
echo "clean take lags the video's audio by ${SHIFT}s"

# Video with the clean sound for the tour site, the song, and a silent GIF.
ffmpeg -y -loglevel error -i "$SHOWCASE_DIR/tour.mkv" -ss "$SHIFT" -f f32le -ar 44100 -ac 2 -i "$SHOWCASE_DIR/clean.f32" \
  -map 0:v -map 1:a -shortest -vf "scale=1540:-2" -c:v libx264 -preset slow -crf 23 \
  -pix_fmt yuv420p -movflags +faststart -c:a aac -b:a 160k "$OUT/rusty-playing.mp4"
ffmpeg -y -loglevel error -f f32le -ar 44100 -ac 2 -i "$SHOWCASE_DIR/clean.f32" \
  -af "silenceremove=start_periods=1:start_threshold=-60dB,atrim=0:37,afade=t=out:st=35:d=2" \
  -c:a libmp3lame -b:a 192k "$OUT/ember-night.mp3"
ffmpeg -y -loglevel error -i "$SHOWCASE_DIR/tour.mkv" \
  -vf "fps=12,scale=960:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
  "$OUT/rusty-playing.gif"
convert "$OUT/arrangement.png" -resize 1200x630^ -gravity north -extent 1200x630 "$OUT/og.png"
cp assets/icons/rusty-256.png "$OUT/icon.png"
pkill -x daw-ui
echo "Captured into $OUT"; ls -la "$OUT"
