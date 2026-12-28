#!/usr/bin/env bash
# Install a versioned Rusty UI/worker pair; never launch old master from the app menu.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT"
if [[ -n "$(git status --porcelain)" ]]; then
  echo "Refusing to install uncommitted Rusty source. Commit and pass QA first." >&2
  exit 2
fi
SHA="$(git rev-parse --short=12 HEAD)"
BUNDLE="$SHA"
FEATURES=()
TARGET_DIR="${RUSTY_TARGET_DIR:-$HOME/.cache/rustie-target-integration}"
if (( $# == 1 )) && [[ "$1" == "--native-pipewire" ]]; then
  FEATURES=(--features daw-ui/native-pipewire)
  BUNDLE="$SHA-native-pipewire"
  TARGET_DIR="$TARGET_DIR/native-pipewire"
elif (( $# != 0 )); then
  echo "Usage: $0 [--native-pipewire]" >&2
  exit 2
fi
PREFIX="$HOME/.local/opt/rusty"
VERSIONS="$PREFIX/versions"
# Serialize installers sharing the version store through build, activation and pruning.
mkdir -p "$VERSIONS"
exec {install_lock}<"$VERSIONS"
flock --exclusive "$install_lock"
# This value is a declared Cargo build input, not a post-build guess.
# Cargo must rebuild whenever the integrated source revision advances.
export RUSTY_BUILD_REVISION="$SHA"
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# The licence bundle must match Cargo.lock before anything is installed.
python3 scripts/generate-third-party-notices.py --check
# Every worktree builds into this folder, and Cargo takes a file older than the
# last build as unchanged. A new time makes it compile this worktree's code.
find crates third_party -name '*.rs' -exec touch -- {} +
cargo build --locked --release -p daw-ui -p daw-plugin-host "${FEATURES[@]}"
BIN="$TARGET_DIR/release"
ACTUAL="$("$BIN/daw-ui" --version)"
if [[ "$ACTUAL" != *"($SHA)"* ]]; then
  echo "Build identity mismatch: expected $SHA, binary reports $ACTUAL" >&2
  exit 3
fi
DEST="$VERSIONS/$BUNDLE"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
APPS="$DATA_HOME/applications"
LEGACY_DESKTOP="$DATA_HOME/rusty/legacy-desktop"
mkdir -p "$HOME/.local/bin" "$APPS" "$LEGACY_DESKTOP"
if [[ ! -d "$DEST" ]]; then
  STAGE="$(mktemp -d "$VERSIONS/.staging-$SHA.XXXXXXXX")"
  trap 'rm -rf -- "$STAGE"' EXIT
  install -m 0755 "$BIN/daw-ui" "$STAGE/rusty"
  install -m 0755 "$BIN/daw-plugin-host" "$STAGE/rusty-plugin-host"
  # Legal notices travel with every installed build.
  install -m 0644 LICENSE THIRD_PARTY_LICENSES.txt THIRD_PARTY_NOTICES.md "$STAGE/"
  (cd "$STAGE" && sha256sum rusty rusty-plugin-host LICENSE \
    THIRD_PARTY_LICENSES.txt THIRD_PARTY_NOTICES.md > SHA256SUMS)
  test "$("$STAGE/rusty" --version)" = "$ACTUAL"
  mv -- "$STAGE" "$DEST"
  trap - EXIT
else
  # A source revision is immutable; never overwrite an existing build silently.
  (cd "$DEST" && sha256sum --check --status SHA256SUMS)
  test "$("$DEST/rusty" --version)" = "$ACTUAL"
fi
LAUNCHER="$HOME/.local/bin/rusty"
LAUNCHER_TMP="$(mktemp "$HOME/.local/bin/.rusty.XXXXXXXX")"
cat > "$LAUNCHER_TMP" <<'LAUNCHER_EOF'
#!/usr/bin/env bash
set -euo pipefail
BIN="$HOME/.local/opt/rusty/current/rusty"
if [[ ! -x "$BIN" ]]; then
    message="Rusty is not installed. Run the project's scripts/install-rusty-local.sh"
    echo "$message" >&2
    if command -v zenity >/dev/null 2>&1; then
        zenity --error --title="Rusty" --text="$message" || true
    fi
    exit 1
fi
if [[ "${1:-}" = "--version" || "${1:-}" = "-V" ]]; then
    exec "$BIN" "$@"
fi
LOG_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/rusty"
mkdir -p "$LOG_DIR"
LOG="$LOG_DIR/launcher.log"
if [[ -f "$LOG" ]] && (( $(stat -c %s "$LOG") > 1048576 )); then
    mv -f "$LOG" "$LOG.old"
fi
printf '\n[%s] launching %s\n' "$(date -Is)" "$("$BIN" --version)" >> "$LOG"
exec "$BIN" "$@" >> "$LOG" 2>&1
LAUNCHER_EOF
chmod 0755 "$LAUNCHER_TMP"
mv -f -- "$LAUNCHER_TMP" "$LAUNCHER"
for legacy in slate-studio.desktop rustie-ux-review.desktop; do
  old="$APPS/$legacy"
  if [[ -f "$old" ]] && [[ ! -f "$LEGACY_DESKTOP/$legacy" ]]; then
    cp -p -- "$old" "$LEGACY_DESKTOP/$legacy"
  fi
done
# App icon (original artwork in assets/icons). Installed by name so the menu entry can use Icon=rusty.
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
install -D -m 0644 assets/icons/rusty.svg "$ICONS/scalable/apps/rusty.svg"
install -D -m 0644 assets/icons/rusty-256.png "$ICONS/256x256/apps/rusty.png"
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$ICONS" || true
cat > "$APPS/rusty.desktop" <<DESKTOP_EOF
[Desktop Entry]
Type=Application
Name=Rusty
GenericName=Digital Audio Workstation
Comment=$ACTUAL | Native Linux DAW
Exec=$HOME/.local/bin/rusty
TryExec=$HOME/.local/bin/rusty
Icon=rusty
Terminal=false
Categories=AudioVideo;Audio;Music;
StartupNotify=true
DESKTOP_EOF
# One menu entry only. Earlier installers also wrote a hidden legacy shortcut
# and "UX Review" entries; remove those so the menu shows a single Rusty.
for stale in slate-studio.desktop rusty-ux-review.desktop rustie-ux-review.desktop rusty-app.desktop rusty-app-ux-review.desktop; do
  rm -f -- "$APPS/$stale"
done
if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$APPS/rusty.desktop"
fi
# Atomic switch only after new executables and desktop-entry syntax are verified.
NEXT="$PREFIX/.current-next-$$"
ln -s "versions/$BUNDLE" "$NEXT"
mv -Tf -- "$NEXT" "$PREFIX/current"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" || true
python3 scripts/check-rusty-desktop-entries.py \
  --applications-dir "$APPS" \
  --launcher "$LAUNCHER" \
  --current-binary "$PREFIX/current/rusty"
# Keep the new build and the one before it (for a quick rollback); older
# installed builds are removed so they do not pile up.
mapfile -t OLD_BUILDS < <(ls -1t "$VERSIONS" | grep -vxF -- "$BUNDLE" | tail -n +2)
for old_build in "${OLD_BUILDS[@]}"; do
  [[ -n "$old_build" ]] && rm -rf -- "${VERSIONS:?}/$old_build"
done
printf 'Installed: %s\nVersion:   %s\nApp menu:  Rusty\nLauncher:  %s\nWorker:    %s\n' \
  "$DEST" "$("$LAUNCHER" --version)" "$LAUNCHER" "$PREFIX/current/rusty-plugin-host"
