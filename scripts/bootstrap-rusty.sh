#!/usr/bin/env bash
# One command from nothing to Rusty in the app menu, on Debian/Ubuntu or Arch/CachyOS.
#
#   bash <(curl -fsSL https://raw.githubusercontent.com/TheGoldiestGoldy/Rustie/main/scripts/bootstrap-rusty.sh)
#
# Or from an existing checkout:  ./scripts/bootstrap-rusty.sh [branch]
#
# It installs the build packages (asks for your password once), installs Rust
# through rustup if Cargo is missing or too old, clones or updates a dedicated
# checkout, then runs scripts/install-rusty-local.sh. It never touches your audio
# settings, your projects or any other checkout.
set -euo pipefail

REPO_URL="${RUSTY_REPO_URL:-https://github.com/TheGoldiestGoldy/Rustie.git}"
BRANCH="${1:-${RUSTY_BRANCH:-main}}"
CHECKOUT="${RUSTY_CHECKOUT:-$HOME/Projects/Rustie}"
MIN_RUST="1.89"

say() { printf '\n==> %s\n' "$*"; }

# Same list as .github/workflows/ci.yml, plus git, curl and the runtime helpers.
PACKAGES=(pkg-config build-essential libasound2-dev libjack-jackd2-dev
  libpulse-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libxi-dev
  libxcursor-dev libxrandr-dev libxinerama-dev libgl1-mesa-dev
  git curl python3 zenity desktop-file-utils)

if command -v apt-get >/dev/null 2>&1; then
  missing=()
  for p in "${PACKAGES[@]}"; do
    dpkg -s "$p" >/dev/null 2>&1 || missing+=("$p")
  done
  if ((${#missing[@]})); then
    say "Installing build packages: ${missing[*]}"
    sudo apt-get update
    sudo apt-get install -y --no-install-recommends "${missing[@]}"
  else
    say "Build packages already installed"
  fi
elif command -v pacman >/dev/null 2>&1; then
  # Arch, CachyOS, Manjaro. pipewire-jack or jack2 both provide libjack.
  ARCH_PACKAGES=(base-devel pkgconf alsa-lib libpulse libxkbcommon libxkbcommon-x11 wayland libx11
    libxi libxcursor libxrandr libxinerama mesa git curl python zenity desktop-file-utils)
  missing=()
  for p in "${ARCH_PACKAGES[@]}"; do
    pacman -Qq "$p" >/dev/null 2>&1 || pacman -Qqg "$p" >/dev/null 2>&1 || missing+=("$p")
  done
  pacman -Qq pipewire-jack >/dev/null 2>&1 || pacman -Qq jack2 >/dev/null 2>&1 || missing+=(pipewire-jack)
  if ((${#missing[@]})); then
    say "Installing build packages: ${missing[*]}"
    sudo pacman -S --needed --noconfirm "${missing[@]}"
  else
    say "Build packages already installed"
  fi
else
  echo "No apt-get or pacman found. Install the equivalents of: ${PACKAGES[*]}" >&2
  echo "then re-run this script." >&2
  exit 1
fi

# Rust toolchain.
[[ -f "$HOME/.cargo/env" ]] && . "$HOME/.cargo/env"
rust_ok() {
  command -v cargo >/dev/null 2>&1 || return 1
  local v; v="$(rustc --version | awk '{print $2}')"
  [[ "$(printf '%s\n%s\n' "$MIN_RUST" "$v" | sort -V | head -1)" == "$MIN_RUST" ]]
}
if ! rust_ok; then
  if command -v rustup >/dev/null 2>&1; then
    say "Updating Rust (need $MIN_RUST or later)"
    rustup update stable
  else
    say "Installing Rust with rustup"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal  # DevSkim: ignore DS440001,DS440016 - rustup documents TLS 1.2 as the minimum
  fi
  . "$HOME/.cargo/env"
fi
say "Using $(rustc --version)"

# Source checkout. A dedicated folder, so local work elsewhere is never touched.
if [[ -d "$CHECKOUT/.git" ]]; then
  say "Updating $CHECKOUT to origin/$BRANCH"
  git -C "$CHECKOUT" fetch origin "$BRANCH"
  if [[ -n "$(git -C "$CHECKOUT" status --porcelain)" ]]; then
    echo "$CHECKOUT has uncommitted changes. Commit or move them, then re-run." >&2
    exit 2
  fi
  git -C "$CHECKOUT" checkout -B "$BRANCH" FETCH_HEAD
else
  say "Cloning $REPO_URL ($BRANCH) into $CHECKOUT"
  mkdir -p "$(dirname "$CHECKOUT")"
  git clone --branch "$BRANCH" "$REPO_URL" "$CHECKOUT"
fi

say "Building and installing (the first build takes several minutes)"
"$CHECKOUT/scripts/install-rusty-local.sh"

say "Done. Open your apps menu and search for Rusty."
