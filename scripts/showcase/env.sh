#!/usr/bin/env bash
# Headless stage for capturing Rusty: Xvfb at 2x scale plus a PulseAudio null
# sink, so the engine really plays and its output can be recorded.
# Source this file; it exports DISPLAY, XDG_RUNTIME_DIR and helper functions.
set -euo pipefail
export SHOWCASE_DIR="${SHOWCASE_DIR:-/tmp/rusty-showcase}"
export DISPLAY="${DISPLAY_NUM:-:99}"
export XDG_RUNTIME_DIR="$SHOWCASE_DIR/xdg"
export SCALE=2
export WIN_W="${WIN_W:-1540}" WIN_H="${WIN_H:-940}"
# The app keeps its own X11 backend and never reads the desktop session.
unset WAYLAND_DISPLAY
export WINIT_UNIX_BACKEND=x11
export DBUS_SESSION_BUS_ADDRESS="unix:path=$SHOWCASE_DIR/no-bus"
mkdir -p "$SHOWCASE_DIR" "$XDG_RUNTIME_DIR"; chmod 700 "$XDG_RUNTIME_DIR"

stage_up() {
  if ! xdpyinfo >/dev/null 2>&1; then
    command -v xrandr >/dev/null || { echo "the stage needs xrandr to give its screen the full size" >&2; return 1; }
    setsid nohup Xvfb "$DISPLAY" -screen 0 $((WIN_W * SCALE))x$((WIN_H * SCALE))x24 -nolisten tcp -noreset >"$SHOWCASE_DIR/xvfb.log" 2>&1 &
    for _ in $(seq 50); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
    # Newer Xvfb reports one 1280x1024 monitor on a larger screen, and the
    # pointer can't leave it. Give the screen a mode of its full size.
    local w=$((WIN_W * SCALE)) h=$((WIN_H * SCALE))
    if xrandr --newmode full 100 "$w" "$w" "$w" "$w" "$h" "$h" "$h" "$h" 2>/dev/null; then
      xrandr --addmode screen full && xrandr --output screen --mode full
    fi
  fi
  if ! pactl info >/dev/null 2>&1; then
    # A private sound server in its own home, never the desktop's.
    HOME="$SHOWCASE_DIR/pulsehome" bash -c 'mkdir -p "$HOME"; pulseaudio --start --exit-idle-time=-1 -n \
      --load="module-null-sink sink_name=null" \
      --load="module-native-protocol-unix" --load="module-always-sink"'
  fi
}

# launch_rusty BIN [args...]: start the app and wait for its window. Only the
# copy started here is ever stopped, so another agent's Rusty keeps running.
stop_rusty() { [ -n "${APP_PID:-}" ] && kill "$APP_PID" 2>/dev/null; APP_PID=""; sleep 0.5; }
launch_rusty() {
  stop_rusty
  setsid nohup env WINIT_X11_SCALE_FACTOR=$SCALE "$@" >"$SHOWCASE_DIR/app.log" 2>&1 &
  APP_PID=$!
  for _ in $(seq 200); do
    RUSTY_WIN=$(xdotool search --pid "$APP_PID" --name "Rusty" 2>/dev/null | head -1 || true)
    [ -n "$RUSTY_WIN" ] && break; sleep 0.1
  done
  export RUSTY_WIN APP_PID
  # Resize first and place second, with a pause between: the app re-centres
  # itself after its first resize, so a taller-than-default window needs the move last.
  sleep 1
  xdotool windowsize "$RUSTY_WIN" $((WIN_W * SCALE)) $((WIN_H * SCALE)); sleep 1
  xdotool windowmove "$RUSTY_WIN" 0 0
  sleep 2
  xdotool windowfocus "$RUSTY_WIN"
}

# Coordinates are in logical (1x) pixels; the helpers scale them.
s() { echo $(( $1 * SCALE )); }
move() { xdotool mousemove "$(s "$1")" "$(s "$2")"; }
click() { move "$1" "$2"; sleep 0.15; xdotool click 1; sleep "${3:-0.6}"; }
rclick() { move "$1" "$2"; sleep 0.15; xdotool click 3; sleep 0.6; }
key() { xdotool windowfocus "$RUSTY_WIN"; xdotool key "$@"; sleep 0.4; }
# glide X1 Y1 X2 Y2 STEPS: smooth pointer travel for recordings.
glide() {
  local n=${5:-30}
  for i in $(seq 0 "$n"); do
    xdotool mousemove $(( $(s "$1") + ($(s "$3") - $(s "$1")) * i / n )) $(( $(s "$2") + ($(s "$4") - $(s "$2")) * i / n ))
    sleep 0.016
  done
}
drag() { move "$1" "$2"; xdotool mousedown 1; glide "$1" "$2" "$3" "$4" "${5:-20}"; xdotool mouseup 1; sleep 0.5; }

# shot NAME [X Y W H]: full window, or a logical-pixel crop, saved at 2x.
shot() {
  local out="$1"; shift
  local full="$SHOWCASE_DIR/.full.png"
  import -window root "$full"
  if [ $# -eq 4 ]; then
    convert "$full" -crop "$(s "$3")x$(s "$4")+$(s "$1")+$(s "$2")" +repage "$out"
  else
    convert "$full" -crop "$(s $WIN_W)x$(s $WIN_H)+0+0" +repage "$out"
  fi
}

# record OUT SECONDS [X Y W H]: video of the window (or a crop) with the
# engine's real output from the null sink.
record_start() {
  local out="$1" secs="$2"; shift 2
  local geo="$(s $WIN_W)x$(s $WIN_H)" off="+0,0"
  if [ $# -eq 4 ]; then geo="$(s "$3")x$(s "$4")"; off="+$(s "$1"),$(s "$2")"; fi
  ffmpeg -y -loglevel error -f x11grab -framerate 30 -video_size "$geo" -i "$DISPLAY$off" \
    -f pulse -i null.monitor -t "$secs" -c:v libx264 -preset ultrafast -crf 12 -pix_fmt yuv420p \
    -c:a pcm_s16le "$out.mkv" &
  RECORD_PID=$!
  sleep 0.5
}
record_wait() { wait "$RECORD_PID"; }
