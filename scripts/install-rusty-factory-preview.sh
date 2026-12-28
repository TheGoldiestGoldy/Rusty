#!/usr/bin/env bash
# Install the Factory Library preview build next to the stable Rusty.
#
# It never touches the stable install: its own prefix
# (~/.local/opt/rusty-factory-preview), its own launcher
# (~/.local/bin/rusty-factory-preview), its own menu entry
# ("Rustie — Factory Library Preview") and its own Cargo target folder.
# scripts/install-rusty-local.sh only removes the desktop files it lists by
# name, so this entry survives stable installs; remove it with --uninstall.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT"
PREFIX="$HOME/.local/opt/rusty-factory-preview"
LAUNCHER="$HOME/.local/bin/rusty-factory-preview"
APPS="$HOME/.local/share/applications"
DESKTOP="$APPS/rusty-factory-preview.desktop"
if [[ "${1:-}" = "--uninstall" ]]; then
  rm -rf -- "$PREFIX"
  rm -f -- "$LAUNCHER" "$DESKTOP"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" || true
  echo "Removed the Factory Library preview. Stable Rusty and the content packs are untouched."
  exit 0
fi
if [[ -n "$(git status --porcelain)" ]]; then
  echo "Refusing to install uncommitted source." >&2
  exit 2
fi
SHA="$(git rev-parse --short=12 HEAD)"
export RUSTY_BUILD_REVISION="$SHA"
TARGET_DIR="${RUSTY_PREVIEW_TARGET_DIR:-$HOME/.cache/rusty-factory-preview-target}"
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
# One preview installer at a time, from the build to the switch.
VERSIONS="$PREFIX/versions"
mkdir -p "$VERSIONS"
exec {install_lock}<"$VERSIONS"
flock --exclusive "$install_lock"
python3 scripts/generate-third-party-notices.py --check
# Every worktree builds into this folder, and Cargo takes a file older than the
# last build as unchanged. A new time makes it compile this worktree's code.
find crates third_party -name '*.rs' -exec touch -- {} +
cargo build --release -p daw-ui -p daw-plugin-host
cargo build --release -p daw-engine --bin rusty-sfz-check
BIN="$TARGET_DIR/release"
ACTUAL="$("$BIN/daw-ui" --version)"
if [[ "$ACTUAL" != *"($SHA)"* ]]; then
  echo "Build identity mismatch: expected $SHA, binary reports $ACTUAL" >&2
  exit 3
fi
DEST="$VERSIONS/$SHA"
mkdir -p "$HOME/.local/bin" "$APPS"
if [[ ! -d "$DEST" ]]; then
  STAGE="$(mktemp -d "$VERSIONS/.staging-$SHA.XXXXXXXX")"
  trap 'rm -rf -- "$STAGE"' EXIT
  install -m 0755 "$BIN/daw-ui" "$STAGE/rusty"
  install -m 0755 "$BIN/daw-plugin-host" "$STAGE/rusty-plugin-host"
  install -m 0755 "$BIN/rusty-sfz-check" "$STAGE/rusty-sfz-check"
  install -m 0644 LICENSE THIRD_PARTY_LICENSES.txt THIRD_PARTY_NOTICES.md "$STAGE/"
  for doc in THIRD_PARTY_CONTENT.md FACTORY_CONTENT_LICENSES.md; do
    [[ -f "$doc" ]] && install -m 0644 "$doc" "$STAGE/"
  done
  (cd "$STAGE" && sha256sum rusty rusty-plugin-host rusty-sfz-check > SHA256SUMS)
  mv -- "$STAGE" "$DEST"
  trap - EXIT
fi
NEXT="$PREFIX/.current-next-$$"
ln -s "versions/$SHA" "$NEXT"
mv -Tf -- "$NEXT" "$PREFIX/current"
LAUNCHER_TMP="$(mktemp "$HOME/.local/bin/.rusty-factory-preview.XXXXXXXX")"
cat > "$LAUNCHER_TMP" <<'LAUNCHER_EOF'
#!/usr/bin/env bash
set -euo pipefail
BIN="$HOME/.local/opt/rusty-factory-preview/current/rusty"
if [[ ! -x "$BIN" ]]; then
  echo "The Factory Library preview is not installed." >&2
  exit 1
fi
if [[ "${1:-}" = "--version" || "${1:-}" = "-V" ]]; then
  exec "$BIN" "$@"
fi
LOG_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/rusty-factory-preview"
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
cat > "$DESKTOP" <<DESKTOP_EOF
[Desktop Entry]
Type=Application
Name=Rustie — Factory Library Preview
GenericName=Digital Audio Workstation (preview)
Comment=$ACTUAL | Factory sound library preview build
Exec=$LAUNCHER
TryExec=$LAUNCHER
Icon=rusty
Terminal=false
Categories=AudioVideo;Audio;Music;
StartupNotify=true
DESKTOP_EOF
if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$DESKTOP"
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" || true
# Keep this build and the one before it.
mapfile -t OLD_BUILDS < <(ls -1t "$VERSIONS" | grep -vxF -- "$SHA" | tail -n +2)
for old_build in "${OLD_BUILDS[@]}"; do
  [[ -n "$old_build" ]] && rm -rf -- "${VERSIONS:?}/$old_build"
done
printf 'Installed: %s\nVersion:   %s\nApp menu:  Rustie — Factory Library Preview\nLauncher:  %s\n' \
  "$DEST" "$ACTUAL" "$LAUNCHER"
