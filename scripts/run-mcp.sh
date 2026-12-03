#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
ROOT_DIR="${PLUGIN_ROOT:-$(dirname -- "$SCRIPT_DIR")}"

for candidate in \
  "$ROOT_DIR/bin/darwin-bridge" \
  "$ROOT_DIR/target/release/darwin-bridge"
do
  if [ -x "$candidate" ]; then
    exec "$candidate" serve "$@"
  fi
done

if command -v darwin-bridge >/dev/null 2>&1; then
  exec "$(command -v darwin-bridge)" serve "$@"
fi

if [ -n "${HOME:-}" ] && [ -x "$HOME/.cargo/bin/darwin-bridge" ]; then
  exec "$HOME/.cargo/bin/darwin-bridge" serve "$@"
fi

printf '%s\n' \
  "darwin-bridge binary not found." \
  "Build and install it first:" \
  "  cargo build --release && ./target/release/darwin-bridge install-plugin" >&2
exit 127
