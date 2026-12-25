# Nova Scotia fuel price zones

`ns-counties.geojson` holds Nova Scotia's municipal units (towns, districts, county and regional municipalities), each tagged with its county. Simplified to about 65–90 m by `build_ns_counties.py`.

**Source:** "Municipality Boundaries", Nova Scotia Open Data, dataset `7bqh-hssn`, downloaded 2026-12-06 from https://data.novascotia.ca/api/geospatial/7bqh-hssn?method=export&format=GeoJSON. Contains information licensed under the Open Government Licence – Nova Scotia.

## Zone rules

The zones come from the Petroleum Products Pricing Regulations, s.13: https://novascotia.ca/just/regulations/regs/ppprice.htm

| Zone | Counties |
|---|---|
| 1 | Halifax, Hants, Colchester south of line A |
| 2 | Kings, Lunenburg, Annapolis east of line B |
| 3 | Queens, Shelburne, Yarmouth, Digby, Annapolis west of line B |
| 4 | Cumberland |
| 5 | Guysborough, Antigonish, Pictou, Colchester north of line A, Inverness inside area C |
| 6 | Cape Breton, Victoria, Richmond, Inverness outside area C |

A point inside no county is out of province, and the trip uses the manual price. The relay makes one exception for shorelines, see "How to use it".

## Split lines

These points are derived from the boundary data, except where marked as a source or an approximation.

**Line A**
- Runs from Clifton (45.33289 N, 63.44846 W, CWRC gazetteer) to the Colchester–Pictou–Guysborough–Halifax county junction.
- The junction is about 45.2747 N, 62.7159 W. It is computed as the point the four county polygons share.

**Line B**
- Starts at the north end of the Queens–Lunenburg county line, about 44.5363 N, 64.9480 W, computed the same way.
- Runs on a true bearing of 315° (northwest) to the Bay of Fundy.
- The regulation says only "northwest", so the exact bearing is an approximation.

**Area C**
- The Town of Port Hawkesbury polygon.
- It also includes the strip bounded by the town's eastern boundary, extended north to Highway 105, and by Highway 105 southwest to the Strait of Canso.
- That strip is approximated by the polygon (61.327 W, 45.643 N), (61.327 W, 45.675 N), (61.418 W, 45.648 N), (61.378 W, 45.640 N).
- Highway 105's path there is not in this data, so this polygon is an approximation.

## Ready-made zone polygons

`ns-price-zones.geojson` is built by `build_ns_price_zones.py` from the municipality data. Each polygon carries `zone` (1–6), `county` and `name`. The split counties are already cut along lines A and B, by half-plane clipping in a local flat projection.

**How to use it**
- Find every polygon that contains the point: inside the outer ring and outside every hole.
- If one of them has `"overlay": true` (area C), use its zone.
- Otherwise use the zone of any containing polygon.
- If no polygon contains the point, it is out of province. The relay first allows for the simplified shoreline: it uses the nearest zone within 150 m, except around the land border with New Brunswick (north of 45.82 N and west of 64.02 W).

**Test towns**

| Town | Zone |
|---|---|
| Halifax | 1 |
| Windsor | 1 |
| Stewiacke | 1 |
| Wolfville | 2 |
| Kentville | 2 |
| Bridgewater | 2 |
| Middleton | 2 |
| Annapolis Royal | 3 |
| Digby | 3 |
| Yarmouth | 3 |
| Liverpool | 3 |
| Amherst | 4 |
| Truro | 5 |
| Tatamagouche | 5 |
| New Glasgow | 5 |
| Antigonish | 5 |
| Port Hawkesbury | 5 |
| Port Hastings | 5 |
| Sydney | 6 |
| Baddeck | 6 |
| Inverness | 6 |
| Arichat | 6 |
| Moncton, NB | out of province |

Truro lands in zone 5 because it is north of line A, as the regulation's wording gives it. Check this against a Truro pump price once.

The iOS app bundles two files in `ios/Packages/RemoteStarterKit/Sources/RemoteStarterKit/Resources/`. `ns-price-zones.geojson` there is a smaller, coarser copy of this file (234 KB against 861 KB) that `PriceZoneMap.bundled` loads for zone lookups. `ns-price-zones-display.geojson` is a dissolved, simplified copy for drawing the map, built from the app's `ns-price-zones.geojson` by `scripts/make-zone-display.sh`.
