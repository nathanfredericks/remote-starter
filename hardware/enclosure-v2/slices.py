"""Draw floor-plan slices of the two halves, front on top: plastic grey, clamps pink, thinner than `limit` red,
parts outlined in blue. .venv/bin/python slices.py limit z [z ...]"""
import sys
from concurrent.futures import ProcessPoolExecutor

import trimesh
from PIL import Image, ImageDraw

import concept as K
import layout as L
from thin import opened, section

PX = 6


def draw(job):
    limit, z = job
    high = int(L.HEIGHT*PX)+40
    img = Image.new("RGB", (int(L.WIDTH*PX)+40, 2*high), "white")
    d = ImageDraw.Draw(img)
    for row, side in enumerate(("front", "rear")):
        def at(points):
            return [(20+x*PX, row*high+20+(L.HEIGHT-y)*PX) for x, y in points]

        def fill(g, colour):
            for q in getattr(g, "geoms", [g]):
                if q.geom_type == "Polygon" and not q.is_empty:
                    d.polygon(at(q.exterior.coords), fill=colour)
                    for h in q.interiors:
                        d.polygon(at(h.coords), fill="white")
        for n, (_, group, where) in K.BUILD.items():
            if where != side:
                continue
            v, f = K.load(n).tessellate(.05, .2)
            s = section(trimesh.Trimesh([p.toTuple() for p in v], f), 2, z)
            if s is None or s.is_empty:
                continue
            fill(s, "#e3b8bb" if group == "clamps" else "#c9ced6")
            fill(s.difference(opened(s, limit)).buffer(-.12).buffer(.12), "#d3202c")
        for n in {**L.FRONT, **L.REAR, **L.RAISED}:
            if L.half(n) != side:
                continue
            x0, y0, a, x1, y1, b = L.envelope(n)
            if a-3 <= z <= b:
                d.rectangle([*at([(x0, y1)])[0], *at([(x1, y0)])[0]], outline="#1d4ed8", width=2)
            d.text(at([((x0+x1)/2-4, (y0+y1)/2)])[0], n, fill="#1d4ed8")
        for i in range(0, int(L.WIDTH)+1, 10):
            d.line(at([(i, -2), (i, 0)]), fill="black")
            d.text((20+i*PX-6, row*high+4), str(i), fill="black")
            if i <= L.HEIGHT:
                d.text((0, row*high+14+(L.HEIGHT-i)*PX), str(i), fill="black")
        d.text((24, row*high+high-14), f"{side} half at height {z:g}", fill="black")
    img.save(f"build/slice-{z:g}.png")


if __name__ == "__main__":
    limit, *zs = map(float, sys.argv[1:])
    with ProcessPoolExecutor(4) as pool:
        list(pool.map(draw, [(limit, z) for z in zs]))
