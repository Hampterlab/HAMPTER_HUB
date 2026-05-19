#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CORE_DIR="$ROOT/hampter-core-rs"
INSTALL_DIR="${HAMPTER_INSTALL_DIR:-$HOME/.local/bin}"
SKIP_BUILD="${HAMPTER_SKIP_BUILD:-0}"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo was not found on PATH. Install Rust with rustup, or use a prebuilt CLI archive." >&2
  exit 1
fi

if [[ "$SKIP_BUILD" != "1" ]]; then
  (cd "$CORE_DIR" && cargo build --release --bins)
fi

mkdir -p "$INSTALL_DIR"
for bin in hampter hampter-cli hampter-core-rs hampter-mqtt-broker; do
  source="$CORE_DIR/target/release/$bin"
  if [[ ! -f "$source" ]]; then
    echo "missing built binary: $source" >&2
    exit 1
  fi
  install -m 0755 "$source" "$INSTALL_DIR/$bin"
done

cat <<EOF
{
  "ok": true,
  "install_dir": "$INSTALL_DIR",
  "binaries": ["hampter", "hampter-cli", "hampter-core-rs", "hampter-mqtt-broker"],
  "next": "Ensure $INSTALL_DIR is on PATH, then run: hampter doctor"
}
EOF
