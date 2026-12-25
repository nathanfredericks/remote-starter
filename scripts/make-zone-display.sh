#!/usr/bin/env bash
# Builds the display-only price zone file: the 333 census polygons dissolved into one MultiPolygon per zone,
# plus the Port Hawkesbury overlay kept as its own feature, simplified. The detailed ns-price-zones.geojson
# stays the source for zone lookups. Needs node and mapshaper (set MAPSHAPER to its path, default `mapshaper`).
set -euo pipefail
MAPSHAPER="${MAPSHAPER:-mapshaper}"
DIR="$(cd "$(dirname "$0")/.." && pwd)/ios/Packages/RemoteStarterKit/Sources/RemoteStarterKit/Resources"
SRC="$DIR/ns-price-zones.geojson"
OUT="$DIR/ns-price-zones-display.geojson"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# The six zones: close the slivers between neighbours, dissolve by zone, drop slivers, simplify.
"$MAPSHAPER" "$SRC" \
  -filter 'overlay !== true' \
  -snap interval=0.0005 \
  -dissolve zone \
  -clean gap-fill-area=2e6 \
  -filter-slivers min-area=2e5 \
  -simplify visvalingam 8% keep-shapes \
  -clean \
  -o "$TMP/zones.json" format=geojson precision=0.0001

# The overlay sits over a county polygon, so it is simplified on its own and never cleaned against the zones.
"$MAPSHAPER" "$SRC" \
  -filter 'overlay === true' \
  -dissolve zone copy-fields=overlay,county,name \
  -simplify visvalingam 8% keep-shapes \
  -o "$TMP/overlay.json" format=geojson precision=0.0001

node -e '
const fs = require("fs");
const zones = JSON.parse(fs.readFileSync(process.argv[1]));
const overlay = JSON.parse(fs.readFileSync(process.argv[2]));
zones.features.sort((a, b) => a.properties.zone - b.properties.zone);
zones.features.push(...overlay.features);
fs.writeFileSync(process.argv[3], JSON.stringify(zones));
' "$TMP/zones.json" "$TMP/overlay.json" "$OUT"
