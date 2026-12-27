"""Find thin plastic. Slices every case part, removes everything a circle of the
given size fits into, and reports what is left.

.venv/bin/python thin.py [limit mm] [name filter]
"""
import sys
from concurrent.futures import ProcessPoolExecutor

import numpy as np
import trimesh
from shapely.geometry import MultiPolygon, Polygon
from shapely.ops import unary_union

import concept as K

AXES = {"z": (2, (0, 1)), "x": (0, (1, 2)), "y": (1, (0, 2))}


def section(mesh, axis, at):
    n = np.eye(3)[axis]
    lines = trimesh.intersections.mesh_plane(mesh, n, n*at)
    if len(lines) == 0:
        return None
    keep = [i for i in range(3) if i != axis]
    path = trimesh.path.exchange.load.load_path(lines[:, :, keep])
    rings = [Polygon(p) for p in path.discrete if len(p) > 3]
    rings = sorted((r.buffer(0) for r in rings), key=lambda r: -r.area)
    out = Polygon()
    for r in rings:                         # odd-even fill
        out = out.symmetric_difference(r)
    return out.buffer(0)


def opened(s, d):
    """What a square-cornered tool of width d can fill of this section."""
    r = d/2-.02
    return s.buffer(-r, join_style=2).buffer(r*1.05, join_style=2)


def true_width(s, g, limit):
    """The widest tool that still covers half of the thin piece g."""
    lo, hi = .4, limit
    while hi-lo > .1:
        mid = (lo+hi)/2
        lo, hi = (mid, hi) if g.intersection(opened(s, mid)).area > g.area/2 else (lo, mid)
    return lo


def scan(job):
    name, limit, axes = job
    v, f = K.load(name).tessellate(.05, .2)
    mesh = trimesh.Trimesh([p.toTuple() for p in v], f)
    lo, hi = mesh.bounds
    found = {}
    for label in axes:
        axis = AXES[label][0]
        step = 1.0 if label == "z" else 2.5
        for at in np.arange(lo[axis]+.37, hi[axis], step):
            s = section(mesh, axis, at)
            if s is None or s.is_empty:
                continue
            thin = s.difference(opened(s, limit))
            thin = thin.buffer(-.25).buffer(.25)
            for g in (thin.geoms if isinstance(thin, MultiPolygon) else [thin]):
                if g.area < 3:
                    continue
                a, b, c, d = g.bounds
                width = true_width(s, g, limit)
                key = (label, round((a+c)/2/4), round((b+d)/2/4))
                old = found.get(key)
                box = (a, c, b, d)
                if old:
                    found[key] = (min(width, old[0]), old[1], [min(old[2][0], at), max(old[2][1], at)],
                                  (min(old[3][0], a), max(old[3][1], c), min(old[3][2], b), max(old[3][3], d)))
                else:
                    found[key] = (width, label, [at, at], box)
    return name, sorted(found.values(), key=lambda t: t[0])


if __name__ == "__main__":
    limit = float(sys.argv[1]) if len(sys.argv) > 1 else 3
    names = [n for n in K.BUILD if not sys.argv[2:] or any(a in n for a in sys.argv[2:])]
    jobs = [(n, limit, a) for n in names for a in (AXES if "half" in n else ["xyz"])]
    with ProcessPoolExecutor(4) as pool:
        for (name, _, axes), (_, rows) in zip(jobs, pool.map(scan, jobs)):
            print(f"\n{name}, cut across {axes}: {len(rows)} spots thinner than {limit}")
            for w, axis, (p, q), b in rows[:40]:
                print(f"  about {w:4.1f} thick, cut across {axis} {p:6.1f} to {q:6.1f}, at "
                      + " x ".join(f"{b[2*i]:.0f}..{b[2*i+1]:.0f}" for i in range(2)))
