#!/usr/bin/env bash
# Generates the app's relay client from the relay's OpenAPI document:
#   crates/relay-server/openapi.json  ->  ios/Packages/RemoteStarterKit/Sources/RemoteStarterKit/Relay/Generated/*.swift
# The output is committed and never edited by hand. Run this after the relay's spec changes.
#
#   scripts/generate-relay-client.sh           regenerate in place
#   scripts/generate-relay-client.sh --check   regenerate into a temporary folder and fail if the committed files differ
#
# The generator is Apple's swift-openapi-generator at a fixed version. Without Homebrew: the tag is cloned into a cache
# folder and built once with `swift build -c release`, then reused. Set SWIFT_OPENAPI_GENERATOR to the path of an
# already built binary to skip that (it must be the same version).
set -euo pipefail

GENERATOR_VERSION="1.14.4"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SPEC="$ROOT/crates/relay-server/openapi.json"
OUT="$ROOT/ios/Packages/RemoteStarterKit/Sources/RemoteStarterKit/Relay/Generated"
CONFIG="$OUT/openapi-generator-config.yaml"
CACHE="${XDG_CACHE_HOME:-$HOME/Library/Caches}/remote-starter/swift-openapi-generator-$GENERATOR_VERSION"

check=false
case "${1:-}" in
  "") ;;
  --check) check=true ;;
  *) echo "usage: $(basename "$0") [--check]" >&2; exit 2 ;;
esac

# Finds or builds the generator and prints its path.
generator() {
  if [[ -n "${SWIFT_OPENAPI_GENERATOR:-}" ]]; then
    echo "$SWIFT_OPENAPI_GENERATOR"
    return
  fi
  local binary="$CACHE/.build/release/swift-openapi-generator"
  if [[ ! -x "$binary" ]]; then
    echo "Building swift-openapi-generator $GENERATOR_VERSION in $CACHE (once)..." >&2
    rm -rf "$CACHE"
    mkdir -p "$(dirname "$CACHE")"
    git clone --quiet --depth 1 --branch "$GENERATOR_VERSION" \
      https://github.com/apple/swift-openapi-generator "$CACHE" >&2
    swift build --package-path "$CACHE" -c release --product swift-openapi-generator >&2
  fi
  echo "$binary"
}

# Runs the generator into the folder $1. Its progress lines are only shown when it fails.
generate() {
  local binary log
  binary="$(generator)"
  mkdir -p "$1"
  if ! log="$("$binary" generate "$SPEC" --config "$CONFIG" --output-directory "$1" 2>&1)"; then
    echo "$log" >&2
    exit 1
  fi
}

if ! $check; then
  generate "$OUT"
  echo "Generated $(ls "$OUT"/*.swift | wc -l | tr -d ' ') files in ${OUT#"$ROOT"/}"
  exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
generate "$TMP/out"
if diff -r -q -x '*.md' -x '*.yaml' "$OUT" "$TMP/out" >"$TMP/diff.txt"; then
  echo "Relay client is up to date."
else
  echo "The committed relay client differs from crates/relay-server/openapi.json:" >&2
  sed "s|$TMP/out|<regenerated>|g; s|$ROOT/||g" "$TMP/diff.txt" >&2
  changed="$(diff -r -u -x '*.md' -x '*.yaml' "$OUT" "$TMP/out" | grep -c '^[-+][^-+]' || true)"
  echo "$changed changed lines." >&2
  echo "Run scripts/generate-relay-client.sh and commit the result." >&2
  exit 1
fi
