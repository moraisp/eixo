#!/usr/bin/env bash
# Installs eixo on Linux and macOS, or updates it.
#   In a clone:    scripts/install.sh
#   Without one:   curl -fsSL https://raw.githubusercontent.com/moraisp/eixo/main/scripts/install.sh | bash
#                  gets the code into ~/.local/src/eixo first. EIXO_SRC names another folder, EIXO_REPO a fork.
set -euo pipefail

say() { echo "[install] $*"; }
missing=0
need() { echo "[install] MISSING: $*" >&2; missing=1; }

check_tools() {
  command -v git >/dev/null || need "git"
  if ! command -v node >/dev/null; then
    need "Node.js 26 or newer: https://nodejs.org"
  elif [ "$(node -p 'process.versions.node.split(".")[0]')" -lt 26 ]; then
    need "Node.js 26 or newer. \`node\` is $(node --version) now: https://nodejs.org"
  elif ! command -v npm >/dev/null; then
    need "npm. Some systems have it in a package of its own, apart from Node.js."
  fi
  if ! command -v cargo >/dev/null || ! command -v rustc >/dev/null; then
    need "Rust 1.91 or newer: https://rustup.rs"
  else
    local rver rmaj rmin
    rver="$(rustc --version | sed -n 's/^rustc \([0-9]*\.[0-9]*\).*/\1/p')"
    rmaj="${rver%%.*}"
    rmin="${rver#*.}"
    if [ -n "$rmaj" ] && [ -n "$rmin" ] && { [ "$rmaj" -lt 1 ] || { [ "$rmaj" -eq 1 ] && [ "$rmin" -lt 91 ]; }; }; then
      need "Rust 1.91 or newer. \`rustc\` is $(rustc --version) now: https://rustup.rs"
    fi
  fi
  command -v cc >/dev/null || need "a C compiler (Linux: the package gcc or build-essential; macOS: xcode-select --install)"
  [ "$missing" = 0 ] || exit 1
}

get_code() {
  local src="${EIXO_SRC:-$HOME/.local/src/eixo}" repo="${EIXO_REPO:-https://github.com/moraisp/eixo.git}"
  if [ -e "$src/.git" ]; then
    say "Updating $src"
    git -C "$src" pull --ff-only
  else
    say "Getting the code into $src"
    git clone --depth 1 "$repo" "$src"
  fi
  exec "$src/scripts/install.sh"
}

install() {
  local root="$1" bin="$HOME/.local/bin/eixo"
  say "1/3 Provider layer (about 1 GB in vendor/)"
  "$root/scripts/upstream.sh" setup
  say "2/3 Building"
  (cd "$root" && cargo build --release --locked)
  say "3/3 Linking $bin"
  if [ -e "$bin" ] && [ ! -L "$bin" ]; then
    say "$bin is a file that is not from here, so it stays. Start $root/target/release/eixo, or link it yourself." >&2
    exit 1
  fi
  mkdir -p "$(dirname "$bin")"
  ln -sfn "$root/target/release/eixo" "$bin"

  case ":$PATH:" in
    *":$(dirname "$bin"):"*) say "Done. Start it with: eixo" ;;
    *) say "Done. $(dirname "$bin") is not on your PATH: add it, or start $bin" ;;
  esac
}

# In a function, so that a download that breaks off runs nothing. Piped into bash, there is no file.
main() {
  local self="${BASH_SOURCE[0]:-}"
  check_tools
  if [ -f "$self" ] && [ -f "$(dirname "$self")/upstream.sh" ] && [ -f "$(dirname "$self")/../Cargo.toml" ]; then
    install "$(cd "$(dirname "$self")/.." && pwd)"
  else
    get_code
  fi
}
main
