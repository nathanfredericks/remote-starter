"""Checks of the finished parts that concept.py does not make itself.

RSTART_CASE_BOARD chooses the controller board, see layout.py.

    python checks.py build NAME    build one part again and list what it hits
    python checks.py plastic | closing | swing | drop | bolts     concept.py's own checks, one at a time
    python checks.py snap          how hard you must push the weakest free-standing pieces to snap them
    python checks.py hang          anything that starts in mid-air or hangs too far, in print position
    python checks.py tangle        free height between the closed halves, for the owner's wire tangle
"""
from concurrent.futures import ProcessPoolExecutor
import sys

import numpy as np
import trimesh

import concept as K
import layout as L
from raster import raster
from thin import section

BETWEEN_LAYERS = 20.0                      # MPa, PETG pulled apart between two layers. A careful figure, not measured


def meshed(shape):
    points, faces = shape.tessellate(.05, .2)
    return trimesh.Trimesh([p.toTuple() for p in points], faces)


def polygons(shape):
    return [g for g in getattr(shape, "geoms", [shape]) if g.area > .3] if shape is not None else []


def inside_width(shape):
    """Diameter of the largest circle that fits into a flat shape."""
    lo, hi = 0, 60
    while hi - lo > .1:
        mid = (lo + hi) / 2
        lo, hi = (lo, mid) if shape.buffer(-mid / 2).is_empty else (mid, hi)
    return lo


def snap(name):
    """[(kg, height, thickness, x, y, z)] of pieces that stand alone, weakest first. Bent at their foot, between two layers.
    It takes every part as printed flat, so it says nothing about the left Waveshare clamp, which prints on its side."""
    mesh = meshed(K.load(name))
    heights = np.arange(mesh.bounds[0][2] + .3, mesh.bounds[1][2], .5)
    layers = [polygons(section(mesh, 2, z)) for z in heights]
    out = []
    for i in range(len(heights) - 1, -1, -1):
        above = layers[i + 1] if i + 1 < len(heights) else []
        for top in layers[i]:
            if any(top.intersection(u).area > .5 * min(top.area, u.area) for u in above):
                continue
            foot, j = top, i
            while j > 0:
                below = [h for h in layers[j - 1] if h.intersection(foot).area > .3 * foot.area]
                if not below or below[0].area > 2.2 * top.area + 30:
                    break
                foot, j = below[0], j - 1
            high = heights[i] - heights[j] + .5
            c = list(foot.minimum_rotated_rectangle.exterior.coords)
            thick = min(np.hypot(c[1][0] - c[0][0], c[1][1] - c[0][1]), np.hypot(c[2][0] - c[1][0], c[2][1] - c[1][1]))
            force = BETWEEN_LAYERS * foot.area * thick / 6 / high
            if high > 1:
                out.append((force / 9.81, high, thick, *foot.centroid.coords[0], heights[j]))
    return name, sorted(out)


def hang(name):
    """Pieces without anything below them, and roofs wider than 1.6 without a bridge under both sides."""
    import plates
    mesh, before, out = plates.mesh(name), None, []
    for z in np.arange(L.LAYER / 2, mesh.bounds[1][2], L.LAYER):
        now = section(mesh, 2, z)
        if before is not None and now is not None:
            for g in polygons(now):
                if g.intersection(before).area < .05 * g.area:
                    out.append(f"starts in mid-air at {z:.2f}: {[round(v) for v in g.bounds]}")
            for g in polygons(now.difference(before.buffer(.3))):
                wide = inside_width(g)
                if wide > 1.6:
                    out.append(f"z {z:.2f}: {wide:.1f} wide over air at {[round(v) for v in g.bounds]}")
        before = now
    return name, out


def tops(side, cell=1.0):
    """Height map of everything in one half, from its outer face. The power board counts as its low parts and two tall ones."""
    solids = [K.load(n) for n, b in K.BUILD.items() if b[2] == side and n != "antenna block"]
    solids += [s for n, s in K.keepouts(side) if not any(w in n for w in ("room", "allowance", "wires", "power component"))]
    if side == "rear":
        solids += [s for _, s in K.power_parts()]
    high, _ = raster([meshed(s) for s in solids], L.WIDTH, L.HEIGHT, cell)
    return np.maximum(high, 0)


def tangle():
    with ProcessPoolExecutor(2) as pool:
        front, rear = pool.map(tops, ("front", "rear"))
    free = 2 * L.RIM - front - rear[:, ::-1]
    print(f"free height between the halves, front half's X across from left, Y up (every 10)")
    for j in range(85, 4, -10):
        print(f"  Y {j:2d} ", *(f"{free[j, i]:4.0f}" for i in range(5, 170, 10)))
    spots = [(free[j:j + 45, i:i + 60], i, j) for i in range(4, 24, 2) for j in range(36, 47, 2)]             # over the logic board, where it lies
    best, i, j = max(((spot.clip(0, 45).mean(), i, j) for spot, i, j in spots))
    print(f"  over 60 x 45 at X {i}, Y {j} it is {best:.0f} on average. The tangle needs {L.TANGLE:.0f}")


if __name__ == "__main__":
    what, *names = sys.argv[1:]
    if what == "build":
        line, bad = K.make(names[0])
        print(line, *bad, sep="\n    ")
    elif what in ("plastic", "closing", "swing", "drop"):
        print(what, *(getattr(K, f"{what}_check")() or ["nothing found"]), sep="\n    ")
    elif what == "bolts":
        bad, used = K.bolt_check()
        print(what, *(bad or ["nothing found"]), f"bolts by length {used}, nuts {len(K.nuts())}", sep="\n    ")
    elif what == "tangle":
        tangle()
    else:
        import plates
        every = list(K.BUILD) if what == "snap" else [n for p in plates.PLATES.values() for n in p if plates.ours(n)]
        with ProcessPoolExecutor(3) as pool:
            for name, rows in pool.map({"snap": snap, "hang": hang}[what], [n for n in every if not names or n in names]):
                if what == "snap":
                    rows = [f"{kg:.0f} kg: {h:.1f} high, {t:.1f} thick, at X {x:.0f}, Y {y:.0f}, from Z {z:.1f}" for kg, h, t, x, y, z in rows[:5]]
                print(name, *(rows or ["nothing found"]), sep="\n    ")
