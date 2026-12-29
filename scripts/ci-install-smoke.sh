#!/usr/bin/env bash
# Offline CI smoke test for clean install and upgrade in an isolated temporary HOME.
# Never touches the real user HOME, never calls models, and requires no provider credentials.
# By default copies the workspace into a temp dir so a developer's live target/release/eixo is
# never overwritten; set EIXO_SMOKE_IN_PLACE=1 in ephemeral CI runners to reuse the built tree.
# Portable across Linux and macOS (bash 3.2, BSD tools).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ORIG_HOME="${HOME:-}"
CARGO_HOME_KEEP="${CARGO_HOME:-$ORIG_HOME/.cargo}"
RUSTUP_HOME_KEEP="${RUSTUP_HOME:-$ORIG_HOME/.rustup}"
MISE_DATA_DIR_KEEP="${MISE_DATA_DIR:-$ORIG_HOME/.local/share/mise}"
MISE_CONFIG_DIR_KEEP="${MISE_CONFIG_DIR:-$ORIG_HOME/.config/mise}"
MISE_STATE_DIR_KEEP="${MISE_STATE_DIR:-$ORIG_HOME/.local/state/mise}"
MISE_CACHE_DIR_KEEP="${MISE_CACHE_DIR:-$ORIG_HOME/.cache/mise}"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/eixo-install-smoke.XXXXXX")"
trap 'rm -rf "$TMP_ROOT"' EXIT

say() { echo "[install-smoke] $*"; }
fail() { echo "[install-smoke] FAIL: $*" >&2; exit 1; }

copy_tree() {
  local src="$1" dst="$2"
  if [ "$(uname -s)" = "Darwin" ]; then
    cp -cR "$src" "$dst" 2>/dev/null || cp -R "$src" "$dst"
  else
    cp -a --reflink=auto "$src" "$dst" 2>/dev/null || cp -a "$src" "$dst"
  fi
}

if [ "${EIXO_SMOKE_IN_PLACE:-0}" = "1" ]; then
  WORK_ROOT="$ROOT"
else
  WORK_ROOT="$TMP_ROOT/repo"
  mkdir -p "$WORK_ROOT/target"
  for item in Cargo.toml Cargo.lock src assets plugins skills scripts bridge vendor; do
    [ -e "$ROOT/$item" ] && copy_tree "$ROOT/$item" "$WORK_ROOT/$item"
  done
  if [ -d "$ROOT/target/release" ]; then
    copy_tree "$ROOT/target/release" "$WORK_ROOT/target/release"
  fi
fi

FAKE_HOME="$TMP_ROOT/home"
FAKE_BIN="$FAKE_HOME/.local/bin/eixo"
if [ "$(uname -s)" = "Darwin" ]; then
  CONFIG_DIR="$FAKE_HOME/Library/Application Support/eixo"
else
  CONFIG_DIR="$FAKE_HOME/.config/eixo"
fi
SETTINGS_FILE="$CONFIG_DIR/settings.json"
CUSTOM_FILE="$CONFIG_DIR/themes/smoke-keep.json"

TOOL_PATH="$PATH"
if command -v mise >/dev/null 2>&1; then
  for tool in cargo rustc node npm; do
    resolved="$(mise which "$tool" 2>/dev/null || true)"
    if [ -n "$resolved" ]; then
      TOOL_PATH="$(dirname "$resolved"):$TOOL_PATH"
    fi
  done
fi

run_isolated() {
  env -u EIXO_CONFIG_DIR -u EIXO_DATA_DIR -u EIXO_CACHE_DIR -u EIXO_SOCKET \
    CI=true \
    HOME="$FAKE_HOME" \
    XDG_CONFIG_HOME="$FAKE_HOME/.config" \
    XDG_DATA_HOME="$FAKE_HOME/.local/share" \
    XDG_CACHE_HOME="$FAKE_HOME/.cache" \
    CARGO_HOME="$CARGO_HOME_KEEP" \
    RUSTUP_HOME="$RUSTUP_HOME_KEEP" \
    MISE_DATA_DIR="$MISE_DATA_DIR_KEEP" \
    MISE_CONFIG_DIR="$MISE_CONFIG_DIR_KEEP" \
    MISE_STATE_DIR="$MISE_STATE_DIR_KEEP" \
    MISE_CACHE_DIR="$MISE_CACHE_DIR_KEEP" \
    PATH="$FAKE_HOME/.local/bin:$TOOL_PATH" \
    "$@"
}

mkdir -p "$FAKE_HOME"
EXPECTED_TARGET="$WORK_ROOT/target/release/eixo"

say "1/3 Clean install into empty isolated HOME ($FAKE_HOME)"
[ ! -e "$SETTINGS_FILE" ] || fail "expected empty isolated HOME before clean install"
run_isolated "$WORK_ROOT/scripts/install.sh"

[ -L "$FAKE_BIN" ] || fail "expected $FAKE_BIN to be a symlink after clean install"
TARGET="$(readlink "$FAKE_BIN")"
[ "$TARGET" = "$EXPECTED_TARGET" ] || fail "symlink target was '$TARGET', expected '$EXPECTED_TARGET'"
[ -x "$FAKE_BIN" ] || fail "$FAKE_BIN is not executable"

run_isolated "$FAKE_BIN" --version >/dev/null
run_isolated "$FAKE_BIN" --help >/dev/null
run_isolated "$FAKE_BIN" customize check >/dev/null

say "2/3 Upgrade with legacy max_visible_bg_tasks settings and custom theme preserved"
mkdir -p "$CONFIG_DIR/themes"
printf '{"max_visible_bg_tasks":4,"bg_terminal_max_lines":16}\n' >"$TMP_ROOT/expected-settings.json"
printf '{"light":false,"colors":{"accent":"#5fd7ff"}}\n' >"$TMP_ROOT/expected-theme.json"
cp "$TMP_ROOT/expected-settings.json" "$SETTINGS_FILE"
cp "$TMP_ROOT/expected-theme.json" "$CUSTOM_FILE"

OLD_BIN="$TMP_ROOT/old-eixo"
printf '#!/usr/bin/env bash\necho old-eixo\n' >"$OLD_BIN"
chmod +x "$OLD_BIN"
ln -sfn "$OLD_BIN" "$FAKE_BIN"

run_isolated "$WORK_ROOT/scripts/install.sh"

[ -L "$FAKE_BIN" ] || fail "expected $FAKE_BIN to remain a symlink after upgrade"
TARGET="$(readlink "$FAKE_BIN")"
[ "$TARGET" = "$EXPECTED_TARGET" ] || fail "upgrade did not update symlink target: got '$TARGET'"
run_isolated "$FAKE_BIN" --version >/dev/null

CHECK_OUT="$(run_isolated "$FAKE_BIN" customize check)"
printf '%s\n' "$CHECK_OUT" | grep -q "max_visible_bg_tasks" ||
  fail "customize check did not read legacy max_visible_bg_tasks from $SETTINGS_FILE"

cmp -s "$SETTINGS_FILE" "$TMP_ROOT/expected-settings.json" ||
  fail "settings.json was modified during upgrade"
cmp -s "$CUSTOM_FILE" "$TMP_ROOT/expected-theme.json" ||
  fail "custom theme file was modified during upgrade"

say "3/3 Refuses to overwrite a non-symlink file at ~/.local/bin/eixo"
rm -f "$FAKE_BIN"
printf '#!/usr/bin/env bash\necho user-owned-binary\n' >"$TMP_ROOT/expected-user-bin"
cp "$TMP_ROOT/expected-user-bin" "$FAKE_BIN"
chmod +x "$FAKE_BIN"
if run_isolated "$WORK_ROOT/scripts/install.sh" >/dev/null 2>&1; then
  fail "install.sh should fail when $FAKE_BIN is a regular file"
fi
[ ! -L "$FAKE_BIN" ] && cmp -s "$FAKE_BIN" "$TMP_ROOT/expected-user-bin" ||
  fail "regular file at $FAKE_BIN was overwritten"

say "All isolated install/upgrade smoke checks passed."
