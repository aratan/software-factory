#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BIN="${SOFTWARE_FACTORY_BIN:-}"

if [[ -z "$BIN" ]]; then
  for candidate in "$SCRIPT_DIR/software-factory" "$SCRIPT_DIR/bin/software-factory" "$SCRIPT_DIR/target/release/software-factory"; do
    if [[ -x "$candidate" ]]; then BIN="$candidate"; break; fi
  done
fi

if [[ -z "$BIN" ]]; then
  BIN="$(command -v software-factory || true)"
fi

if [[ -z "$BIN" || ! -x "$BIN" ]]; then
  printf '%s\n' "Software Factory binary not found." >&2
  printf '%s\n' "Place the release binary beside run.sh, in bin/, or set SOFTWARE_FACTORY_BIN." >&2
  exit 127
fi

exec "$BIN" "$@"
