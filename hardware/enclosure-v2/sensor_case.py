"""Case for the cabin temperature sensor (KY-028 without header pins): base, lid and cable saddle.

Base frame: X from the cable end to the bead end, Y across, Z from the flat back up. mm.
Every nut lies in the base with its pocket top at Z 4.25, where the printer pauses once.

    .venv/bin/python sensor_case.py             builds, checks, slices and draws the case
"""
from functools import partial
from itertools import combinations
from math import cos, radians
from pathlib import Path
import re
import sys
import tempfile

import cadquery as cq
import numpy as np

HERE = Path(__file__).parent
STEP = .25                                      # one layer
X, Y, RIM, TOP = 65.5, 31, 21, 23.75            # outside, open edge of the base, outer face of the lid
WALL, THIN = 3, 2.4                             # walls round the board, and beside the saddle
HOLE, LOOSE, HEAD = 3.4, 4, 6.4                 # bolt hole over a nut, bolt hole in a loose part, sunk head
NUT_Z, NUT_TOP, POCKET_AF = 1.5, 4.25, 5.9
TIP = .5                                        # the bore ends here, below every bolt tip
RING = HOLE / 2 + 3                             # radius of a bolt column

BOARD_X, BOARD_Y, BOARD_Z = 23.5, 3.4, 7.25     # cable end, low edge and underside of the board
LONG, WIDE, THICK, TALL, PLAY = 36, 14.79, 1.64, 13.3, .4
MID = BOARD_Y + WIDE / 2
SCREW = BOARD_X + 7.7, MID                      # board bolt
BLOCK, CABLE_Y, CABLE_D, CABLE_Z = 13.5, Y / 2, 5.5, 7.25          # end of the saddle's block, axis, jacket, lowest point of the jacket
SEAT, SQUEEZE, SADDLE_TOP = CABLE_Z + CABLE_D, .8, 16.75
SADDLE = [(8.4, CABLE_Y - 7.7), (8.4, CABLE_Y + 7.7)]
LID = [(18.4, 6.2), (59.3, 24.8)]
LID_SEAT, SPLIT = 20.75, 17.75                  # under the lid's bolt heads, and where its two bosses stand on the base
TIES = [(37.5, 4.75), (47.5, 5)]                # tunnels for zip ties, 5.5 wide: X and roof. Roofs in one layer would share long bridge lines


def box(x0, y0, z0, x1, y1, z1):
    return cq.Workplane().box(x1 - x0, y1 - y0, z1 - z0, centered=False).translate((x0, y0, z0))


def rod(x, y, z0, z1, d):
    return cq.Workplane().circle(d / 2).extrude(z1 - z0).translate((x, y, z0))


def joined(solids, cuts=()):
    out = solids[0]
    for s in solids[1:]:
        out = out.union(s)
    for c in cuts:
        out = out.cut(c)
    return out


def outline(z0, z1):
    return box(0, 0, z0, X, Y, z1).edges("|Z").fillet(3)


def nut_pocket(x, y, top, turn):
    """Closed pocket. The two layers over it leave a strip, then a square, so that they bridge it in straight lines."""
    a, r = POCKET_AF / 2, HOLE / 2
    hexagon = cq.Workplane().polygon(6, POCKET_AF / cos(radians(30))).extrude(NUT_TOP - NUT_Z).translate((0, 0, NUT_Z))
    cut = joined([hexagon, box(-r, -a, NUT_TOP, r, a, NUT_TOP + STEP), box(-r, -r, NUT_TOP, r, r, NUT_TOP + 2 * STEP)])
    return [cut.rotate((0, 0, 0), (0, 0, 1), turn).translate((x, y, 0)), rod(x, y, TIP, top, HOLE)]


def head_recess(x, y):
    """Sunk head in the lid. The lid prints face down, so the two layers past the recess narrow in straight lines."""
    r, z = LOOSE / 2, LID_SEAT
    return [rod(x, y, z, TOP + 1, HEAD), rod(x, y, z - STEP, z, HEAD).intersect(box(x - r, y - 9, 0, x + r, y + 9, TOP)),
            box(x - r, y - r, z - 2 * STEP, x + r, y + r, z), rod(x, y, 0, z, LOOSE)]


def bosses(z0, z1, gap=0):
    """The two columns of the lid's bolts, out to the outer faces. gap widens them, for the notch in the base."""
    r = RING + gap
    (ax, ay), (bx, by) = LID
    a = [rod(ax, ay, z0, z1, 2 * r), box(ax - r, 0, z0, ax + r, ay, z1)]
    b = [rod(bx, by, z0, z1, 2 * r), box(bx - r, by, z0, X, Y, z1), box(bx, by - r, z0, X, Y, z1)]
    return joined(a + b).intersect(outline(z0, z1))


def slots():
    """Air slots round the bead, open to the rim: two in the near long wall, two in the end wall, one in the far long wall."""
    return [box(50, -1, BOARD_Z, 54, WALL + .01, RIM + 1), box(57.5, -1, BOARD_Z, 61.5, WALL + .01, RIM + 1),
            box(X - WALL - .01, MID - 2.25, 6, X + 1, MID + 2.25, RIM + 1), box(X - WALL - .01, MID + 5.25, 6, X + 1, MID + 9, RIM + 1),
            box(43.5, Y - WALL - .01, BOARD_Z, 47.5, Y + 1, RIM + 1)]


def base():
    high = BOARD_Y + WIDE + PLAY                # the board's far edge, with play
    end, back = X - WALL, Y - WALL
    body = outline(0, RIM)
    for room in (box(WALL, THIN, SEAT, BLOCK, Y - THIN, RIM + 1), box(BLOCK, WALL, 4.75, 28.5, back, RIM + 1),
                 box(28.5, WALL, 6, 56, back, RIM + 1), box(55.9, WALL, 4.75, end, back, RIM + 1)):
        body = body.cut(room)
    rails = [box(28.5, WALL - .1, 4, 59.5, BOARD_Y + 1.1, BOARD_Z), box(28.5, high - PLAY - 1.1, 4, 59.5, high + 3, BOARD_Z),
             box(28.5, high, 4, 59.5, high + 3, 9.25)]                      # under both long edges, and a guide beside the far one
    fill = box(BLOCK - .1, WALL - .1, 4, BLOCK + .6, LID[0][1], SEAT)           # no gap between the block and the lid's column
    pad = rod(*SCREW, 4, BOARD_Z, 5.6)                                      # only as wide as the bare ring
    cable = [rod(0, 0, -1, BLOCK + 1, 6).rotate((0, 0, 0), (0, 1, 0), 90).translate((0, CABLE_Y, CABLE_Z + 3)),
             box(-1, CABLE_Y - 3, CABLE_Z + 3, BLOCK + 1, CABLE_Y + 3, RIM + 1)]
    ties = [box(x, -1, 3, x + 5.5, Y + 1, z) for x, z in TIES]
    pockets = [c for at, turn in [(SCREW, 90)] + [(p, 0) for p in SADDLE + LID] for c in nut_pocket(*at, RIM + 1, turn)]
    return joined([body, *rails, fill, pad, bosses(4, SPLIT)], [bosses(SPLIT, RIM + 1, .3), *cable, *slots(), *ties, *pockets])


def lid_in_place():
    tab = box(0, CABLE_Y - 2.7, SEAT + .3, WALL, CABLE_Y + 2.7, RIM + .1)   # closes the slot over the cable
    air = [box(x, 5, 0, x + 4, 17, TOP + 1) for x in (50.5, 57.7)]
    return joined([outline(RIM, TOP), bosses(SPLIT, RIM + .1), tab], [*air, *(c for p in LID for c in head_recess(*p))])


def saddle_in_place():
    x0, half = SADDLE[0][0], 12.7
    bar = box(x0 - 5, CABLE_Y - half, SEAT, x0 + 5, CABLE_Y + half, SADDLE_TOP)
    ribs = [box(x0 + d - 1.3, CABLE_Y - 2.6, SEAT - SQUEEZE, x0 + d + 1.3, CABLE_Y + 2.6, SEAT + .1).edges("<Z and |Y").chamfer(.5) for d in (-3, 3)]
    return joined([bar, *ribs], [rod(*p, 0, 30, LOOSE) for p in SADDLE])


def flipped(make):
    """A part as it prints: its outer face on the bed."""
    s = make().rotate((0, 0, 0), (1, 0, 0), 180)
    b = s.val().BoundingBox()
    return s.translate((-b.xmin, -b.ymin, -b.zmin))


BUILD = {"sensor base": base, "sensor lid": partial(flipped, lid_in_place), "sensor saddle": partial(flipped, saddle_in_place)}


def placed():
    return {"sensor base": base(), "sensor lid": lid_in_place(), "sensor saddle": saddle_in_place()}


def nuts():
    return [("sensor base", x, y, NUT_Z) for x, y in (SCREW, *SADDLE, *LID)]


def bolts():
    return [(*SCREW, BOARD_Z + THICK, 8, "board")] + [(*p, SADDLE_TOP, 16, "saddle") for p in SADDLE] + [(*p, LID_SEAT, 20, "lid") for p in LID]


def keepouts():
    x, y, z = BOARD_X, BOARD_Y, BOARD_Z
    end = x + LONG
    over = box(x, y, z + THICK, end, y + WIDE, z + TALL).cut(rod(*SCREW, 0, 30, 8))
    solder = box(x, y + 1.6, z - .9, end, y + WIDE - 1.6, z).cut(rod(*SCREW, 0, 30, 6))
    return [("board", box(x, y, z, end, y + WIDE, z + THICK).cut(rod(*SCREW, 0, 30, 3.5))), ("solder", solder), ("trimmer, anywhere", over),
            ("bead", box(end - 2.5, MID - 2.25, z - 1.7, end + 1.73, MID + 2.25, z + THICK + 3)),
            ("wires at the board", box(x, MID - 5.5, z - 2.5, x + 5, MID + 5.5, z + THICK + 5)),
            ("wires to the cable", box(BLOCK, CABLE_Y - 4, CABLE_Z, x, CABLE_Y + 4, z + THICK + 5)),
            ("cable", rod(0, 0, -15, BLOCK + 1.5, CABLE_D).rotate((0, 0, 0), (0, 1, 0), 90).translate((0, CABLE_Y, CABLE_Z + CABLE_D / 2)))]


# ---- checks ----

def meshed(shape, fine=.02):
    import trimesh
    points, faces = shape.val().tessellate(fine, .1)
    return trimesh.Trimesh([p.toTuple() for p in points], faces)


def section(mesh, axis, at):
    import trimesh
    from shapely.geometry import Polygon
    n = np.eye(3)[axis]
    lines = trimesh.intersections.mesh_plane(mesh, n, n * at)
    out = Polygon()
    if len(lines):
        path = trimesh.path.exchange.load.load_path(lines[:, :, [i for i in range(3) if i != axis]])
        for ring in (Polygon(p).buffer(0) for p in path.discrete if len(p) > 3):
            out = out.symmetric_difference(ring)
    return out.buffer(0)


def pieces(shape):
    return [g for g in getattr(shape, "geoms", [shape]) if g.area > .01]


def opened(s, d):
    """What a square-cornered tool of width d can fill of this section."""
    r = d / 2 - .02
    return s.buffer(-r, join_style=2).buffer(r * 1.05, join_style=2)


def thin(mesh, limit=3):
    """Thin spots as lines of text: width, cut direction, range and place."""
    found = {}
    for axis, step in ((2, .5), (0, 1), (1, 1)):
        for at in np.arange(mesh.bounds[0][axis] + .37, mesh.bounds[1][axis], step):
            s = section(mesh, axis, at)
            for g in pieces(s.difference(opened(s, limit)).buffer(-.25).buffer(.25)):
                if g.area < 3:
                    continue
                width = next((w for w in np.arange(.4, limit, .1) if g.intersection(opened(s, w)).area < g.area / 2), limit)
                a, b, c, d = (round(v) for v in g.bounds)
                found.setdefault(("xyz"[axis], a, b, c, d), []).append((width, at))
    return [f"{min(w for w, _ in v):.1f} thick, cut across {k[0]} {v[0][1]:.1f} to {v[-1][1]:.1f}, at {k[1]}..{k[3]} x {k[2]}..{k[4]}" for k, v in found.items()]


def hang(mesh):
    """Pieces without anything below them, and roofs wider than 1.6, with their narrower side."""
    before, out = None, []
    for z in np.arange(STEP / 2, mesh.bounds[1][2], STEP):
        now = section(mesh, 2, z)
        if before is not None:
            out += [f"starts in mid-air at {z:.2f}: {[round(v) for v in g.bounds]}" for g in pieces(now) if g.intersection(before).area < .05 * g.area]
            for g in pieces(now.difference(before.buffer(.3))):
                if not g.buffer(-.8).is_empty:
                    a, b, c, d = g.bounds
                    out.append(f"bridge at z {z:.2f}: {c - a:.1f} x {d - b:.1f} at {[round(v) for v in g.bounds]}")
        before = now
    return out


def meet(a, b):
    return a.intersect(b).val().Volume() if a.intersect(b).vals() else 0


def fit_check(parts, stuff):
    """Overlaps, and what is in the way of bolts and keys. A 2.5 mm key needs 5 across, straight from above."""
    bad = []
    for (n, a), (m, b) in [*combinations(parts.items(), 2), *((p, k) for p in parts.items() for k in stuff)]:
        v = meet(a, b)
        meant = {n, m} == {"sensor saddle", "cable"}
        if v > .01:
            bad.append(f"{'meant' if meant else 'OVERLAP'}: {n} and {m}, {v:.2f} mm3")
    for x, y, z, long, what in bolts():
        tip, end = z - long, [("shaft", rod(x, y, z - long, z, 3)), ("head", rod(x, y, z, z + 3.1, 5.36)), ("key", rod(x, y, z + 3.1, 60, 5))]
        hit = [f"{e} in {n}" for e, s in end for n, p in [*parts.items(), *((k, v) for k, v in stuff if k != "cable")]
               if not (n == "sensor lid" and what != "lid") and meet(s, p) > .01]
        bad.append(f"M3x{long} {what}: tip at Z {tip:.2f}{'' if .2 <= tip <= NUT_Z else ' WRONG'}, head top {z + 3.1:.2f}, {'BLOCKED: ' + ', '.join(hit) if hit else 'clear'}")
    return bad


def slice_check(meshes, keep=None):
    """All parts on one bed, with the settings of plates.py, without pauses. What the slicer warns of, the time and the plastic. keep: where to leave the G-code."""
    import plates
    with tempfile.TemporaryDirectory() as tmp:
        work, laid = Path(tmp), []
        for i, (name, m) in enumerate(meshes.items()):
            laid.append((name, m.copy().apply_translation((30, 30 + 40 * i, 0) - m.bounds[0])))
        plates.write_project(work / "all.3mf", laid, plates.profiles(4, work))
        said = plates.run(work, "--dont-arrange", "--export-gcode", "-o", work / "all.gcode", work / "all.3mf")
        code = (work / "all.gcode").read_text()
    if keep:
        Path(keep).write_text(code)
    warning = re.search(r"print warning: (.*?)(?=\n\d+ =>|$)", said, re.S)
    facts = [re.search(p, code)[1] for p in (r"printing time \(normal mode\) = (.*)", r"filament used \[g\] = (.*)")]
    return f"slicer: {'WARNING ' + warning[1] if warning else 'no print warning'}, {facts[0]}, {facts[1]} g"


def picture(meshes):
    """Base with the board and cable in it, the saddle beside its place, and the lid with its inside up."""
    from PIL import Image, ImageDraw, ImageFont
    from raster import raster
    cell, line = .07, (12, 30, 42)
    colours = {"plastic": (195, 203, 211), "saddle": (227, 154, 160), "board": (91, 155, 213), "trimmer": (45, 90, 190), "bead": (45, 45, 50),
               "cable": (90, 95, 100), "steel": (60, 70, 80)}
    stuff = dict(keepouts())
    trimmer = box(BOARD_X + 12, BOARD_Y + .5, BOARD_Z + THICK, BOARD_X + 22, BOARD_Y + 5.5, BOARD_Z + TALL)
    x, y, z, _, _ = bolts()[0]
    screw = rod(x, y, z, z + 3.1, 5.36).cut(cq.Workplane().polygon(6, 2.9).extrude(9).translate((x, y, z + 1.3)))
    inside = [(meshes["sensor base"], "plastic"), (meshed(stuff["board"]), "board"), (meshed(trimmer), "trimmer"), (meshed(stuff["bead"]), "bead"),
              (meshed(stuff["cable"]), "cable"), (meshed(screw), "steel")]
    dx, y1, y2, rows = 14, 38, 72, []
    for m, c in inside:
        rows.append((m.copy().apply_translation((dx, y1 + 2, 0)), c))
    rows.append((meshes["sensor base"].copy().apply_translation((dx + 84, y1 + 2, 0)), "plastic"))
    rows.append((meshes["sensor lid"].copy().apply_translation((dx, 2, 0)), "plastic"))
    rows.append((meshes["sensor saddle"].copy().apply_translation((dx + 84, 4, 0)), "saddle"))
    wide, tall = dx + 84 + X + 4, y2 + 4
    high, top = raster([m for m, _ in rows], wide, tall, cell)
    out = np.full((*top.shape, 3), 255.)
    for n, (_, c) in enumerate(rows):
        on = top == n
        out[on] = np.array(colours[c]) * (.55 + .5 * np.clip(high[on] / RIM, 0, 1)[:, None])
    h = np.where(top < 0, -20, high)
    edge = np.zeros(top.shape, bool)
    edge[1:] |= (abs(np.diff(h, axis=0)) > .4) | (np.diff(top, axis=0) != 0)
    edge[:, 1:] |= (abs(np.diff(h, axis=1)) > .4) | (np.diff(top, axis=1) != 0)
    out[edge] = line
    body = Image.fromarray(np.clip(out, 0, 255).astype("uint8")[::-1])
    img = Image.new("RGB", (body.width, body.height + 50), "white")
    img.paste(body, (0, 50))
    d, face = ImageDraw.Draw(img), ImageFont.truetype("/System/Library/Fonts/Helvetica.ttc", 30, index=1)
    for words, px, py in (("Base with the board, saddle left out", dx, y1 + 2 + Y), ("Base, empty", dx + 84, y1 + 2 + Y), ("Lid, inside up", dx, 2 + Y), ("Saddle, ribs up", dx + 84, 4 + 25.4)):
        d.text((px / cell, 50 + (tall - py) / cell - 42), words, font=face, fill=line)
    out = HERE / "build/guide/sensor-case.png"
    out.parent.mkdir(parents=True, exist_ok=True)
    img.save(out)


if __name__ == "__main__":
    parts, meshes = {n: f() for n, f in BUILD.items()}, {}
    (HERE / "build/concept").mkdir(parents=True, exist_ok=True)
    for name, part in parts.items():
        shape, b = part.val(), part.val().BoundingBox()
        shape.exportBrep(str(HERE / f"build/concept/{name}.brep"))
        meshes[name] = meshed(part)
        print(f"\n{name}: {b.xlen:.2f} x {b.ylen:.2f} x {b.zlen:.2f}, on the bed at {b.zmin:.2f}, {shape.Volume() / 1000:.1f} cm3, "
              f"{'one valid solid' if part.val().isValid() and len(part.solids().vals()) == 1 and meshes[name].is_watertight else 'BAD SOLID'}")
        print(*(hang(meshes[name]) or ["nothing hangs"]), sep="\n")
        print(*(thin(meshes[name]) or ["nothing under 3"]), sep="\n")
    print("\nfit", *fit_check(placed(), keepouts()), sep="\n")
    picture(meshes)
    if "noslice" not in sys.argv:
        print(slice_check(meshes))
