#!/usr/bin/env bash
# Regenerate every README / tour / manual image, GIF and video from the real app.
#
#   cargo build --release --locked -p daw-ui
#   scripts/showcase/capture.sh OUT_DIR       # a scratch folder; copy what you want into site/media
#                                             # (the *-full.png files there are intermediates, not published)
#
# Needs Xvfb, xrandr, xdotool, ImageMagick, ffmpeg and pulseaudio (no sound card:
# the engine plays into a null sink, and recordings take its real output).
#
# Environment (all optional):
#   RUSTY_BIN         the daw-ui binary to capture          (./target/release/daw-ui)
#   SHOWCASE_PROJECT  an existing showcase project to open   (generated when unset)
#   DISPLAY_NUM       the private X display                  (:99; the tall pass uses the next one)
#   SHOWCASE_DIR      scratch directory                      (/tmp/rusty-showcase)
#   ONLY              stills | tall | crops | video  to run one pass (crops needs the first two)
#
# Coordinates are logical pixels for the default 1540x940 window and the
# showcase project (Ember Night). The tall pass uses a 1540x1300 window so the
# device faces in the Channel are not capped; if the layout changes, adjust the
# numbers here. The screens are the design of 13 December 2026: bone text,
# lamp-red boxed keys, cobalt accents, ember orange for what is lit.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="${1:-$ROOT/site/media}"
cd "$ROOT"
BIN="${RUSTY_BIN:-./target/release/daw-ui}"
ONLY="${ONLY:-all}"
BASE_DISPLAY="${DISPLAY_NUM:-:99}"
mkdir -p "$OUT"

PROJECT="${SHOWCASE_PROJECT:-}"
if [ -z "$PROJECT" ]; then
  PROJECT="${SHOWCASE_DIR:-/tmp/rusty-showcase}/ember-night.rusty"
  mkdir -p "$(dirname "$PROJECT")"
  cargo run -q --release -p daw-engine --example showcase_project -- "$PROJECT"
fi

# ----------------------------------------------------------------- the stage
start_stage() { # WIN_H DISPLAY
  export WIN_H="$1" DISPLAY_NUM="$2"
  source scripts/showcase/env.sh
  set +e
  stage_up
}
# A fresh home for every pass, with a generous audio buffer (Settings, audio): a
# busy capture machine would otherwise count dropouts into the status bar.
fresh_home() {
  export HOME="$SHOWCASE_DIR/home"; rm -rf "$HOME"; mkdir -p "$HOME/.config/rustie"
  echo "${CAPTURE_BUFFER_FRAMES:-1024}" > "$HOME/.config/rustie/audio-buffer-frames"
  # The saved window size is what the app opens at, so a taller capture window
  # needs it seeded: resizing from outside leaves the app laid out at its old height.
  echo "1540 ${WIN_H}" > "$HOME/.config/rustie/window-size"
}

park() { move 1180 $((WIN_H - 5)); sleep "${1:-0.4}"; }     # status bar: no tooltip
split_to() { move 897 "$1"; sleep 0.3; xdotool mousedown 1; sleep 0.3; glide 897 "$1" 897 "$2" 20; sleep 0.3; xdotool mouseup 1; sleep 0.8; }
fit() { click 523 144 1.0; }                                 # FIT: the whole song across the timeline
seek_bar5() { click 750 202 0.4; }                           # the loop bracket starts at bar 5
view_arr() { click 175 28 1.0; }
view_ses() { click 216 28 1.0; }
# Each launch opens a fresh copy, so a stopped capture never leaves a recovery
# prompt behind for the next one.
open() {
  fresh_home
  rm -rf "$SHOWCASE_DIR/work"; mkdir -p "$SHOWCASE_DIR/work"; cp -a "$PROJECT" "$SHOWCASE_DIR/work/"
  launch_rusty "$BIN" --project "$SHOWCASE_DIR/work/$(basename "$PROJECT")"; sleep 2
}

# Editor tabs sit 23 px under the splitter when the editor is raised to its
# limit (y=277), and 31 px under it at the default split (y=497).
TAB_Y_TALL=300; TAB_Y_DEFAULT=528
tab() { case "$1" in piano) click 367 "$2";; channel) click 471 "$2";; mixer) click 537 "$2";; esac; }
# Pick a track in the Channel's TRACK drop-down: drums bass keys pad bells piano.
channel_track() {
  local idx; case "$1" in drums) idx=0;; bass) idx=1;; keys) idx=2;; pad) idx=3;; bells) idx=4;; piano) idx=5;; esac
  click 734 302 0.6; click 648 $((338 + idx * 33)) 1.2
}

# ---------------------------------------------------------------- pass 1: stills at 1540x940
stills() {
  start_stage 940 "$BASE_DISPLAY"; fresh_home
  # Hero: the whole song, the arrangement raised, playing.
  open; fit; split_to 497 640; seek_bar5
  key space; sleep 4.5; park 1
  shot "$OUT/arrangement.png"
  shot "$OUT/closeup-dashboard.png" 0 0 1540 92
  key space; sleep 0.5

  # Volume and pan lanes under Drums, each drawn with a few points (a click adds one).
  open; fit; split_to 497 640
  click 330 327 0.8; click 298 361 0.8; click 410 361 1.0     # + AUTOMATION > mixer > VOLUME
  click 330 327 0.8; click 298 361 0.8; click 396 391 1.0     # + AUTOMATION > mixer > PAN
  for pt in "520 380" "640 366" "780 372" "930 358" "1080 376" "1230 362"; do click $pt 0.35; done
  for pt in "520 424" "660 440" "800 410" "950 432" "1100 414" "1230 428"; do click $pt 0.35; done
  park 0.6; shot "$OUT/automation-full.png" 262 170 1275 470

  # Session: scene 1 launched.
  open; fit; view_ses; click 274 302 3.0; park 1
  shot "$OUT/session.png"
  key space

  # Mixer tab at the default split, playing.
  open; fit; tab mixer $TAB_Y_DEFAULT; seek_bar5
  key space; sleep 4.5; park 1
  shot "$OUT/mixer.png"
  key space; sleep 0.5

  # Piano roll on the Keys clip.
  open; fit; click 900 470 0.8; tab piano $TAB_Y_DEFAULT; sleep 1.2; park 0.5
  shot "$OUT/piano-full.png"

  # Step sequencer, raised editor.
  open; fit; split_to 497 250; park 0.6
  shot "$OUT/steps-full.png"

  # Settings, audio page.
  open; fit; click 237 73 1.5; park 0.6
  shot "$OUT/settings-full.png"
  stop_rusty
}

# ---------------------------------------------------------------- pass 2: tall window, Channel close-ups
tall() {
  local tall_display=":$(( ${BASE_DISPLAY#:} + 1 ))"
  start_stage 1300 "$tall_display"; fresh_home
  open; fit; click 317 257 0.6; split_to 855 250
  tab channel $TAB_Y_TALL; sleep 1.5; park 0.6
  shot "$OUT/channel-drums-full.png"
  channel_track bass;  sleep 1.2; park 0.6; shot "$OUT/channel-bass-full.png"
  channel_track pad;   sleep 1.2; park 0.6; shot "$OUT/channel-pad-full.png"
  channel_track bells; sleep 1.2; park 0.6; shot "$OUT/channel-bells-full.png"
  stop_rusty
}

# ---------------------------------------------------------------- pass 3: motion at 1540x940
video() {
  start_stage 940 "$BASE_DISPLAY"; fresh_home
  open; fit; split_to 497 640; seek_bar5
  record_start "$SHOWCASE_DIR/tour" 34
  key space; sleep 1
  glide 1300 930 720 74 40; sleep 2.5          # over the top bar: the hover readout
  glide 720 74 1000 330 40; sleep 2            # over the arrangement
  view_ses; click 274 302 3.0                  # session view, scene 1
  view_arr                                     # back to the arrangement
  glide 1000 330 317 257 30; click 317 257 0.3 # select Drums
  split_to 640 250
  tab channel $TAB_Y_TALL; glide 480 300 600 520 30; sleep 3.5   # drum rack
  channel_track pad; glide 600 520 420 740 30; sleep 3            # keyed COMP
  tab mixer $TAB_Y_TALL; glide 420 740 900 600 30; sleep 3.5     # mixer meters
  split_to 250 640
  glide 897 640 1180 930 30
  record_wait
  key space

  # Clean sound. With Rusty's short fixed PulseAudio period, a loaded headless
  # machine drops samples (heard as static) even though the picture is fine.
  # Pulse's default buffer never drops out but adds latency, so record the same
  # playback again that way and line it up with the video's audio.
  stop_rusty
  export RUSTIE_PULSE_DEFAULT_BUFFER=1
  open; fit; seek_bar5
  parec -d null.monitor --format=float32le --channels=2 --rate=44100 >"$SHOWCASE_DIR/clean.f32" &
  PAREC=$!; sleep 0.5
  key space; sleep 38
  kill "$PAREC"; key space
  unset RUSTIE_PULSE_DEFAULT_BUFFER
  stop_rusty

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
}

# ---------------------------------------------------------------- crops: the published close-ups
# Cut the files the website, README and manual use out of the full-window
# captures of passes 1 and 2. Regions are in 2x pixels of those captures.
crops() (
  # A subshell with its own errexit: start_stage turned it off for the script,
  # and a missing capture must stop the run instead of leaving stale images.
  set -e
  cd "$OUT"
  for f in automation-full channel-drums-full channel-pad-full piano-full settings-full channel-bells-full steps-full; do
    [ -f "$f.png" ] || { echo "crops: $f.png missing, run the stills and tall passes first" >&2; exit 1; }
  done
  cp automation-full.png closeup-automation.png
  convert channel-drums-full.png -crop 1420x600+510+845 +repage closeup-drumrack.png
  convert channel-pad-full.png   -crop 1160x700+505+1800 +repage closeup-effects.png
  convert channel-pad-full.png   -crop 2560x850+515+845 +repage closeup-syn1.png
  convert piano-full.png         -crop 2570x840+510+1000 +repage closeup-pianoroll.png
  # Manual figures (the Settings crop stops above the status row, which counts
  # dropouts on a loaded capture machine).
  mkdir -p figures
  convert settings-full.png -crop 1470x660+925+445 +repage -resize 1500x -quality 88 figures/settings-audio-detail.jpg
  convert channel-bells-full.png -crop 2560x1860+515+665 +repage -resize 1900x -quality 88 figures/channel-tall-detail.jpg
  convert steps-full.png -crop 2560x1030+520+640 +repage -resize 1800x -quality 88 figures/steps-detail3.jpg
  convert piano-full.png -resize 2000x -quality 88 figures/piano.jpg
  convert channel-bells-full.png -crop 840x700+1290+1800 +repage -quality 90 figures/beatfx2.jpg
)

case "$ONLY" in
  stills) stills ;;
  tall)   tall ;;
  video)  video ;;
  crops)  crops || exit 1 ;;
  all)    stills; tall; crops || exit 1; video ;;
esac
convert "$OUT/arrangement.png" -resize 1200x630^ -gravity north -extent 1200x630 "$OUT/og.png" 2>/dev/null || true
cp assets/icons/rusty-256.png "$OUT/icon.png"
echo "Captured into $OUT"; ls -la "$OUT"
