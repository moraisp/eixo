#!/usr/bin/env bash
# The provider layer in vendor/t3code: gets it, updates it, says how it stands. Runs on macOS too (bash 3.2, BSD tools).
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: scripts/upstream.sh [setup [--dev] | update [<ref>] | status]

  setup         Get the pinned version (vendor/UPSTREAM) and install what the bridge needs from it.
                Does nothing if all is in place. --dev adds the tools for `npm run typecheck`.
  update [ref]  Move to the newest version (or a branch, tag or full commit) and pin it, if the
                bridge still typechecks and passes its tests. Goes back to the old one if not.
  status        Pinned, installed and newest version.
USAGE
}

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PIN="$ROOT/vendor/UPSTREAM"
VENDOR="$ROOT/vendor/t3code"
LINKS="$ROOT/bridge/node_modules"
# "<commit> run" or "<commit> dev" once an install is complete.
STAMP="$VENDOR/node_modules/.eixo-setup"
# All that is checked out of the repo: the server, its packages, and the source of assets/harness-icons.
SPARSE=(apps/server packages patches apps/mobile-nitro/src/features/modelPicker/icons)

export NPM_CONFIG_UPDATE_NOTIFIER=false
URL="" COMMIT=""
. "$PIN"

say() { echo "[upstream] $*"; }
die() { say "$*" >&2; exit 1; }
vgit() { git -C "$VENDOR" "$@"; }
head_commit() { [ -e "$VENDOR/.git" ] && vgit rev-parse -q --verify HEAD || echo none; }
short() { echo "$1" | cut -c1-10; }

guard() {
  command -v git >/dev/null || die "git is missing."
  command -v node >/dev/null || die "Node.js 26 or newer is missing: https://nodejs.org"
  [ "$(node -p 'process.versions.node.split(".")[0]')" -ge 26 ] ||
    die "Node.js 26 or newer is required (\`node\` is $(node --version))."
  command -v npm >/dev/null || die "npm is missing."
  command -v npx >/dev/null || die "npx is missing."
  [ ! -L "$VENDOR" ] || die "vendor/t3code is a link to another checkout. Run this there."
  if [ -e "$VENDOR/.git" ] && [ -n "$(vgit status --porcelain)" ]; then
    vgit status --short >&2
    die "vendor/t3code has local changes, so it stays as it is. Undo them first."
  fi
}

# Only this commit and only the files we need: 95 MB in place of 550.
fetch() {
  [ -e "$VENDOR/.git" ] || git init -q "$VENDOR"
  vgit remote add origin "$URL" 2>/dev/null || vgit remote set-url origin "$URL"
  vgit sparse-checkout set --cone "${SPARSE[@]}"
  vgit fetch -q --depth 1 --filter=blob:none origin "$1"
}

install() { # run | dev
  local version prod=--prod
  [ "$1" = run ] || prod=
  version="$(sed -n 's/.*"packageManager": "pnpm@\([0-9.]*\).*/\1/p' "$VENDOR/package.json")"
  [ -n "$version" ] || die "Could not read pnpm version from $VENDOR/package.json."
  # Always anew, which takes seconds with pnpm's store: an old install made with another store (the folder was
  # copied, or pnpm has a new major version) makes pnpm stop.
  rm -rf "$VENDOR/node_modules" "$VENDOR"/apps/server/node_modules "$VENDOR"/packages/*/node_modules
  # Its own pnpm version, whatever is on the PATH. No install scripts: the bridge needs none.
  (cd "$VENDOR" && npx --yes "pnpm@$version" install --frozen-lockfile --ignore-scripts $prod \
    --filter t3 --filter './packages/*')
  link
  echo "$(head_commit) $1" >"$STAMP"
}

# The packages of bridge/package.json, and links to what the bridge imports from upstream. The links are relative, so the folder can be moved or copied.
link() {
  local manifest dir name
  (cd "$ROOT/bridge" && npm ci --ignore-scripts --no-audit --no-fund --loglevel=error)
  mkdir -p "$LINKS/@t3tools" "$LINKS/@effect" "$LINKS/@types"
  for manifest in "$VENDOR"/packages/*/package.json; do
    dir="$(basename "$(dirname "$manifest")")"
    name="$(sed -n 's/^  "name": "\(.*\)",$/\1/p' "$manifest")"
    case "$name" in
      */*)
        mkdir -p "$LINKS/$(dirname "$name")"
        ln -s "../../../vendor/t3code/packages/$dir" "$LINKS/$name"
        ;;
      ?*) ln -s "../../vendor/t3code/packages/$dir" "$LINKS/$name" ;;
    esac
  done
  ln -s ../../vendor/t3code/apps/server/node_modules/effect "$LINKS/effect"
  ln -s ../../../vendor/t3code/apps/server/node_modules/@effect/platform-node "$LINKS/@effect/platform-node"
  ln -s ../../vendor/t3code/packages/client-runtime/node_modules/gt-i18n "$LINKS/gt-i18n"
  if [ -e "$VENDOR/packages/shared/node_modules/@types/node" ]; then
    ln -s ../../../vendor/t3code/packages/shared/node_modules/@types/node "$LINKS/@types/node"
  fi
  # Without its dev dependencies the server does not find the packages of its own repo. Node looks here next.
  ln -sfn ../bridge/node_modules "$ROOT/vendor/node_modules"
}

setup() { # run | dev
  local stamp
  guard
  stamp="$(cat "$STAMP" 2>/dev/null || true)"
  if [ "$(head_commit)" = "$COMMIT" ] && [ -e "$LINKS/effect/package.json" ] &&
    { [ "$stamp" = "$COMMIT dev" ] || [ "$stamp" = "$COMMIT $1" ]; }; then
    say "$(short "$COMMIT") is in place."
    return
  fi
  say "Getting $(short "$COMMIT")..."
  fetch "$COMMIT"
  vgit checkout -q --detach "$COMMIT"
  install "$1"
  say "Done."
}

# The files of the repo that the bridge names: imports, and the adapters it patches while they load.
used_files() {
  (cd "$ROOT/bridge" && node --input-type=module -e '
    import fs from "node:fs";
    import { fileURLToPath } from "node:url";
    const vendor = fs.realpathSync("../vendor/t3code") + "/";
    const used = new Set();
    for (const dir of ["src", "test"]) for (const file of fs.readdirSync(dir)) {
      const text = fs.readFileSync(`${dir}/${file}`, "utf8");
      for (const [, path] of text.matchAll(/\/((?:apps|packages)\/[\w.\/-]+\.ts)"/g)) used.add(path);
      for (const [, name] of text.matchAll(/"(@t3tools\/[\w.\/-]+)"/g)) {
        try {
          used.add(fs.realpathSync(fileURLToPath(import.meta.resolve(name))).replace(vendor, ""));
        } catch {}
      }
    }
    console.log([...used].sort().join("\n"));
  ')
}

STEP=""
roll_back() {
  local code=$?
  trap - EXIT INT TERM
  set +e
  say "FAILED: $STEP. Going back to $(short "$COMMIT")..." >&2
  vgit checkout -q --detach "$COMMIT" && install dev >/dev/null &&
    say "Back on $(short "$COMMIT"). The pin is unchanged. What broke is above: $STEP." >&2 ||
    say "Could not go back. Run: scripts/upstream.sh setup --dev" >&2
  [ "$code" -ne 0 ] || code=1
  exit "$code"
}

update() {
  local new files
  setup dev
  fetch "$1"
  new="$(vgit rev-parse FETCH_HEAD)"
  if [ "$new" = "$COMMIT" ]; then
    say "$(short "$COMMIT") is the newest already."
    return
  fi
  say "$(short "$COMMIT") -> $(short "$new"), in the files that the bridge uses:"
  files="$(used_files)"
  if [ -n "$files" ]; then
    # shellcheck disable=SC2086 # one path per line, without spaces
    vgit --no-pager diff --stat=110 "$COMMIT" "$new" -- $files
  fi
  say "All of it: ${URL%.git}/compare/$(short "$COMMIT")...$(short "$new")"

  trap roll_back EXIT
  trap 'exit 130' INT TERM
  STEP="checkout"
  vgit checkout -q --detach "$new"
  STEP="install"
  install dev
  STEP="typecheck of the bridge (cd bridge && npm run typecheck)"
  (cd "$ROOT/bridge" && npm run --silent typecheck)
  STEP="tests of the bridge (cd bridge && npm test)"
  (cd "$ROOT/bridge" && npm test --silent)
  STEP="writing the pin"
  sed "s/^COMMIT=.*/COMMIT=$new/" "$PIN" >"$PIN.new"
  mv "$PIN.new" "$PIN"
  trap - EXIT INT TERM
  say "Pinned $(short "$new"). Commit vendor/UPSTREAM. A running daemon keeps the old code until it restarts."
}

status() {
  local newest
  newest="$(git ls-remote "$URL" refs/heads/main 2>/dev/null | cut -f1)" || true
  echo "pinned:      $COMMIT"
  echo "checked out: $(head_commit)"
  echo "installed:   $(cat "$STAMP" 2>/dev/null || echo "no (run scripts/upstream.sh setup)")"
  echo "newest:      ${newest:-unknown (no connection)}"
}

case "${1:-setup}" in
  setup)
    case "${2:-}" in
      "") setup run ;;
      --dev) setup dev ;;
      *) usage >&2; exit 2 ;;
    esac ;;
  update) update "${2:-main}" ;;
  status) status ;;
  -h | --help | help) usage ;;
  *) usage >&2; exit 2 ;;
esac
