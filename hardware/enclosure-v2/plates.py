"""Print files for four Prusa MINI+ printers: one 3MF project and one G-code file per printer, in print/.
Every part also goes to print/parts/ as STL, in print position, and as STEP.

Nuts are printed over: the print pauses, the nuts go into their pockets, and the next layers close them in. The pauses are part of the files.
Every G-code file is read back: it must pause at the planned heights and nowhere else, every nut pocket must be open, big enough and covered,
the slicer must have no warnings, and it must stay on the bed. Nothing is sent to a printer.

    python plates.py [1 2 3 4]
"""
from concurrent.futures import ThreadPoolExecutor
from functools import cache
from math import dist
from pathlib import Path
import json
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

import numpy as np
import trimesh

import case_plan as plan
import concept as K
import layout as L
import plate
import sensor_case as S

CLI = "/Applications/PrusaSlicer.app/Contents/MacOS/PrusaSlicer"
PROFILES = Path.home() / "Library/Application Support/PrusaSlicer"
OUT = Path(__file__).with_name("print")
BED = 180
GAP = EDGE = 5                              # least room between parts, and to the edge of the bed
FILAMENT = np.pi * 1.75 ** 2 / 4
PRESETS = {"printer": "Original Prusa MINI & MINI+ Input Shaper", "material": "Generic PETG @MINIIS", "print": "0.20mm SPEED @MINIIS 0.4"}
SETTINGS = {
    "first-layer-height": L.LAYER, "layer-height": L.LAYER, "perimeters": 4, "top-solid-layers": 5, "bottom-solid-layers": 5,
    "fill-density": "15%", "fill-pattern": "cubic", "external-perimeter-speed": 70, "small-perimeter-speed": 50, "perimeter-speed": 110,
    "retract-before-wipe": "70%", "temperature": 240,         # 240 until the label on the spool is read
}
# About 15% less time for nearly the same strength: three wide outlines hold almost as much plastic as four narrow ones. The flow stays at the
# printer's own limit, 9 mm3/s, and the nozzle at the 245 that limit is meant for. The roofs over the nuts keep five solid layers.
FASTER = {f"{line}-extrusion-width": .55 for line in ("perimeter", "external-perimeter", "infill", "solid-infill")} | {
    "perimeters": 3, "top-solid-layers": 4, "fill-pattern": "adaptivecubic", "external-perimeter-speed": 85, "small-perimeter-speed": 60,
    "top-solid-infill-speed": 100, "gap-fill-speed": 100, "temperature": 245,
}
CHANGES = {1: FASTER, 2: FASTER}        # printer: settings that differ from SETTINGS
SWITCHES = ["--no-support-material", "--no-binary-gcode", "--avoid-crossing-perimeters", "--only-retract-when-crossing-perimeters", "--wipe"]
TURN = {"fob clamp": 180, "buck clamp": 180, "waveshare clamp, left": 180}          # degrees about X, for what does not print as drawn
PLATES = {                                 # printer: its parts
    1: ["front half"],
    2: ["rear half"],
    3: ["antenna block", "left spacer", "right spacer", "relay clamp", "fob clamp", "buck clamp", "fob top clamp",
        "board clamp, logic", "board clamp, middle", "board clamp, driver", "power clamp, lower", "power clamp, upper",
        "waveshare clamp, left", "cable saddle", "sensor lid", "sensor saddle"],
    4: ["waveshare clamp, right", "shelf", "sensor base"],                 # with nuts, and what does not fit on plate 3
}
HALF_AT = (5, 42, 0)                       # left, front edge on the bed, quarter turns. pack() places the parts of plates 3 and 4
PAUSES = {1: [L.PAUSE_1], 2: [L.PAUSE_1, L.PAUSE_2], 4: [L.PAUSE_SMALL]}          # the layer that ends here is the last one before the nuts go in
NAMES = {1: "printer-1-front-half", 2: "printer-2-rear-half", 3: "printer-3-parts-without-nuts", 4: "printer-4-parts-with-nuts"}

TURNS = 6.35                               # a nut can turn in a pocket this wide
SPACER_BOLT = 5.75                         # plastic under the head of the M3x12 that holds a spacer on the case


def spacer(side):
    """Solid block between the case and the plate, flat side down. The head of its own bolt is sunk below the plate."""
    block = plate.slab(plan.spacer_area(side), plan.spacer_face, plan.BACK, cell=1.0)
    x, y = next((plan.LEFT + plan.WIDTH - a, b + plan.BOTTOM) for a, b in L.SPACERS
                if plan.SPACERS[side][0] < plan.LEFT + plan.WIDTH - a < plan.SPACERS[side][1])
    tools = [trimesh.creation.cylinder(d / 2, segment=((x, y, plan.BACK + z0), (x, y, plan.BACK + 40)), sections=64)
             for d, z0 in ((L.BOLT_HOLE, -1), (6.6, SPACER_BOLT))]
    return trimesh.boolean.difference([block, *tools], engine="manifold")


def solid(name):
    return S.BUILD[name]().val() if name in S.BUILD else K.load(name)


@cache
def lying(name):
    """The part as it lies on the bed, its lower left corner at 0, 0, and the matrix that moves it there from the frame it is drawn in."""
    if name.endswith("spacer"):
        m = spacer(name.split()[0])
    else:
        points, faces = solid(name).tessellate(.01, .1)
        m = trimesh.Trimesh([p.toTuple() for p in points], faces)
    if not m.is_watertight:
        raise ValueError(f"{name} is not watertight")
    return moved(m, trimesh.transformations.rotation_matrix(np.radians(TURN.get(name, 0)), (1, 0, 0)), (0, 0))


def moved(m, matrix, corner):
    """A copy of a mesh turned by a matrix, with its lower left corner at a place on the bed, and the whole matrix."""
    m = m.copy()
    m.apply_transform(matrix)
    shift = trimesh.transformations.translation_matrix((*corner, 0) - m.bounds[0])
    m.apply_transform(shift)
    return m, shift @ matrix


def mesh(name):
    return lying(name)[0].copy()


def pack(names):
    """{name: (left, front edge, quarter turns)} of the parts that fit on one bed, and the names of those that do not.
    Each part goes as far to the front, then to the left, as it can. Of a few orders the one that leaves out the least counts."""
    size = {n: lying(n)[0].extents[:2] for n in names}

    def attempt(order):
        spots, boxes = {}, []
        for n in order:
            free = []
            for turns in (0, 1):
                w, d = size[n][::-1] if turns else size[n]
                for x in [EDGE] + [b[2] + GAP for b in boxes]:
                    for y in [EDGE] + [b[3] + GAP for b in boxes]:
                        if max(x + w, y + d) <= BED - EDGE and all(x >= b[2] + GAP or x + w + GAP <= b[0] or y >= b[3] + GAP or y + d + GAP <= b[1] for b in boxes):
                            free.append((y + d, x, y, turns, x + w))
            if free:
                back, x, y, turns, right = min(free)
                spots[n] = (x, y, turns)
                boxes.append((x, y, right, back))
        left = [n for n in names if n not in spots]
        return sum(np.prod(size[n]) for n in left), max((b[3] for b in boxes), default=0), spots, left

    orders = [sorted(names, key=lambda n: (-key(size[n]), n)) for key in (max, min, np.prod, sum)]
    return min(map(attempt, orders), key=lambda a: a[:2])[2:]


@cache
def places():
    """{printer: {part: place}}. Parts without nuts that do not fit on plate 3 go to plate 4."""
    third, extra = pack(PLATES[3])
    fourth, left = pack(PLATES[4] + extra)
    if extra:
        print("moved from plate 3 to plate 4:", ", ".join(extra), flush=True)
    if left:
        raise SystemExit(f"does not fit on plates 3 and 4: {', '.join(left)}")
    return {3: third, 4: fourth}


def placed(number):
    """[(name, mesh, matrix)] of one plate, on the bed."""
    spots = {PLATES[number][0]: HALF_AT} if number in (1, 2) else places()[number]
    out = []
    for name, (x, y, turns) in spots.items():
        m, matrix = lying(name)
        m, turn = moved(m, trimesh.transformations.rotation_matrix(turns * np.pi / 2, (0, 0, 1)), (x, y))
        out.append((name, m, turn @ matrix))
    return out


def laid_out(number):
    """[(name, mesh)] of one plate, on the bed."""
    return [p[:2] for p in placed(number)]


def nuts_on(parts):
    """[(part, x, y, underside)] of every nut pocket on a plate, on the bed."""
    out = []
    for part, x, y, z in [(f"{side} half", *at) for side, *at in K.nuts()] + K.bracket_nuts() + S.nuts():
        for name, _, matrix in parts:
            if name == part:
                a, b = trimesh.transform_points([(x, y, z), (x, y, z + L.POCKET_H)], matrix)
                if dist(a[:2], b[:2]) > .01:
                    raise ValueError(f"{name}: the nut at {x:.1f}, {y:.1f} does not lie flat")
                out.append((name, *a[:2], round(min(a[2], b[2]), 3)))
    return out


def at_pause(nuts, z):
    """The nuts that go in at one pause."""
    return [n for n in nuts if abs(n[3] + L.POCKET_H - z) < .01]


def support_zones(number, parts):
    """Boxes (low corner, high corner) on the bed that get support: only the roof of the USB opening, 13 wide. Nothing may end up in a nut pocket."""
    if number != 1:
        return []
    ox, oy = parts[0][2][:2, 3]
    x, z, w, h = L.USB
    return [((ox + x - w / 2 - 1, oy - 1, z), (ox + x + w / 2 + 1, oy + L.WALL + 1, z + h / 2 + 1))]


def with_support(config):
    """The settings with support switched on, but only where a zone asks for it. A gap of one layer, so that PETG lets go of it."""
    on = {"support_material": 1, "support_material_auto": 0, "dont_support_bridges": 0, "support_material_contact_distance": L.LAYER,
          "support_material_interface_layers": 2, "support_material_interface_spacing": .4}
    return [f"{key} = {on.get(key, value)}" for key, value in (line.split(" = ", 1) for line in config)]


def write_project(path, parts, config, zones=(), pauses=()):
    """A PrusaSlicer project: the parts [(name, mesh)] where they lie, the settings, the support zones as part of the first object,
    and the pauses [(height, number of nuts)]. A pause comes before the layer it is written at, so that is the layer above the nuts."""
    objects, items, names = [], [], []
    for i, (name, m) in enumerate(parts, 1):
        last, zone = len(m.faces) - 1, ""
        if zones and i == 1:
            boxes = trimesh.util.concatenate([trimesh.creation.box(bounds=z) for z in zones])
            m = trimesh.Trimesh(np.vstack([m.vertices, boxes.vertices]), np.vstack([m.faces, boxes.faces + len(m.vertices)]), process=False)
            zone = (f'<volume firstid="{last + 1}" lastid="{len(m.faces) - 1}"><metadata type="volume" key="name" value="support here"/>'
                    '<metadata type="volume" key="volume_type" value="SupportEnforcer"/></volume>')
        points = "".join(f'<vertex x="{x:.5f}" y="{y:.5f}" z="{z:.5f}"/>' for x, y, z in m.vertices)
        faces = "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in m.faces)
        objects.append(f'<object id="{i}" type="model"><mesh><vertices>{points}</vertices><triangles>{faces}</triangles></mesh></object>')
        items.append(f'<item objectid="{i}" transform="1 0 0 0 1 0 0 0 1 0 0 0" printable="1"/>')
        names.append(f'<object id="{i}" instances_count="1"><metadata type="object" key="name" value="{name}"/>'
                     f'<volume firstid="0" lastid="{last}"><metadata type="volume" key="name" value="{name}"/>'
                     f'<metadata type="volume" key="volume_type" value="ModelPart"/></volume>{zone}</object>')
    head = '<?xml version="1.0" encoding="UTF-8"?>\n'
    files = {
        "[Content_Types].xml": head + '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>',
        "_rels/.rels": head + '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship '
            'Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>',
        "3D/3dmodel.model": head + '<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" '
            'xmlns:slic3rpe="http://schemas.slic3r.org/3mf/2017/06"><metadata name="slic3rpe:Version3mf">1</metadata>'
            f'<resources>{"".join(objects)}</resources><build>{"".join(items)}</build></model>',
        "Metadata/Slic3r_PE_model.config": head + f'<config>{"".join(names)}</config>',
        "Metadata/Slic3r_PE.config": "; generated by PrusaSlicer 2.9.6\n" + "".join(f"; {line}\n" for line in config),
    }
    codes = "".join(f'<code print_z="{z + L.LAYER:.2f}" type="1" extruder="1" color="" extra="Put in {n} nuts, then continue" gcode="M601"/>' for z, n in pauses)
    if codes:
        files["Metadata/Prusa_Slicer_custom_gcode_per_print_z.xml"] = head + f'<custom_gcodes_per_print_z bed_idx="0">{codes}<mode value="SingleExtruder"/></custom_gcodes_per_print_z>'
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, text in files.items():
            z.writestr(name, text)


def run(work, *args):
    """What the slicer said."""
    done = subprocess.run([CLI, "--datadir", work, *map(str, args)], text=True, capture_output=True)
    if done.returncode:
        raise RuntimeError((done.stdout + done.stderr)[-2000:])
    return done.stdout + done.stderr


def profiles(number, work):
    """A private copy of the installed profiles, and the settings of one plate written out in full."""
    (work / "vendor").mkdir(parents=True)
    shutil.copy(PROFILES / "PrusaSlicer.ini", work)
    for f in ("PrusaResearch.ini", "PrusaResearch.idx"):
        shutil.copy(PROFILES / "vendor" / f, work / "vendor")
    run(work, *(a for k, v in PRESETS.items() for a in (f"--{k}-profile", v)), *(a for k, v in (SETTINGS | CHANGES.get(number, {})).items() for a in (f"--{k}", v)),
        *SWITCHES, "--save", work / "print.ini")
    lines = [s for s in (work / "print.ini").read_text().splitlines() if " = " in s and not s.startswith("#")]
    return [s for s in lines if not s.startswith(("print_host", "printhost_"))]


def along(start, end, move, centre):
    """Points of a move: its two ends, or steps along an arc (G2 clockwise, G3 the other way)."""
    if move not in ("G2", "G3"):
        return [start, end]
    c = np.add(start, centre)
    a, b = (np.arctan2(*(np.subtract(p, c)[::-1])) for p in (start, end))
    turn = (b - a) % (2 * np.pi) - (2 * np.pi if move == "G2" else 0)
    r, steps = dist(start, c), max(2, int(abs(turn) / .2) + 1)
    return [(c[0] + r * np.cos(a + turn * i / steps), c[1] + r * np.sin(a + turn * i / steps)) for i in range(steps + 1)]


def read_back(path):
    """Layers of a G-code file as {top z: [(x0, y0, x1, y1, width)] of printed lines}, the pauses [(height, minutes since the start)],
    and the slicer's own numbers. Support is kept apart, as facts["support"]."""
    layers, support, pauses, facts = {}, [], [], {}
    in_support, start, left = False, None, 0
    x = y = z = 0.0
    for line in path.open():
        if line.startswith(";Z:"):
            z = float(line[3:])
        elif line.startswith("M601"):
            pauses.append((round(max(layers, default=0), 2), (start or 0) - left))
        elif line.startswith("M73 P"):
            left = int(re.search(r" R(\d+)", line)[1])
            start = left if start is None else start
        elif line[:3] in ("G1 ", "G0 ", "G2 ", "G3 "):
            p = {k: float(v) for k, v in re.findall(r"([XYEIJ])(-?\d*\.?\d+)", line)}
            a, b = p.get("X", x), p.get("Y", y)
            if p.get("E", 0) > 0 and (a, b) != (x, y):
                points = along((x, y), (a, b), line[:2], (p.get("I", 0), p.get("J", 0)))
                area = p["E"] * FILAMENT / sum(dist(*q) for q in zip(points, points[1:]))
                wide = area / L.LAYER + L.LAYER * (1 - np.pi / 4)
                printed = [(*q, *r, wide) for q, r in zip(points, points[1:])]
                if in_support:
                    support += [(*q[:4], z) for q in printed]
                else:
                    layers.setdefault(z, []).extend(printed)
            x, y = a, b
        elif line.startswith("; estimated printing time (normal"):
            facts["time"] = line.split("= ")[1].strip()
        elif line.startswith("; filament used [g]"):
            facts["grams"] = float(line.split("= ")[1])
        elif line.startswith(";TYPE:"):
            in_support = line.startswith(";TYPE:Support")
    facts["support"] = np.array(support)
    return layers, pauses, facts


def nearest(lines, x, y):
    """Distance from a point to the edge of the nearest printed line."""
    p = np.array(lines)
    a, d = p[:, :2], p[:, 2:4] - p[:, :2]
    t = np.clip((((x, y) - a) * d).sum(1) / (d ** 2).sum(1), 0, 1)
    return (np.hypot(*((a + d * t[:, None]) - (x, y)).T) - p[:, 4] / 2).min()


def check(nuts, planned, zones, layers, pauses, support=()):
    """Problems of one G-code file, and the narrowest nut pocket it leaves. The nuts are those of nuts_on()."""
    bad, flats = [], []
    if [z for z, _ in pauses] != planned:
        bad.append(f"pauses at {[z for z, _ in pauses]}, planned {planned}")
    bad += [f"no nuts for the pause at {z}" for z in planned if not at_pause(nuts, z)]
    # the purge line of the start code lies outside the parts, at the front edge
    part = np.vstack([np.array(v) for z, v in layers.items() if z > L.LAYER])
    if part[:, :4].min() < 1 or part[:, :4].max() > BED - 1:
        bad.append(f"leaves the bed: {part[:, :4].min():.1f} to {part[:, :4].max():.1f}")
    if bool(zones) != bool(len(support)):
        bad.append("support missing" if zones else "support where none belongs")
    for (x0, y0, _), (x1, y1, _) in zones:
        if len(support) and (support[:, [0, 2]].min() < x0 - 1 or support[:, [0, 2]].max() > x1 + 1 or support[:, [1, 3]].min() < y0 - 1 or support[:, [1, 3]].max() > y1 + 1):
            bad.append("support outside the USB opening")
    for name, x, y, z in nuts:
        nut, top = f"{name}, nut at {x:.0f}, {y:.0f} on the bed, {z:.2f} high:", z + L.POCKET_H
        if not any(abs(top - p) < .01 for p in planned):
            bad.append(f"{nut} no pause at its top, {top:.2f}")
        inside = [v for k, v in layers.items() if z + .01 < k <= top + .01]
        if len(inside) != round(L.POCKET_H / L.LAYER):
            bad.append(f"{nut} {len(inside)} open layers")
            continue
        flat = 2 * min(nearest(v, x, y) for v in inside)
        flats.append(flat)
        if not L.NUT_AF <= flat < TURNS:
            bad.append(f"{nut} the pocket is {flat:.2f} wide")
        # over the nut the first layer leaves a slot as wide as the bolt, and the third only the bolt hole, which may be open toward one side
        roof = [v for k, v in sorted(layers.items()) if k > top + .01][:3]
        ring = [(x + 2.4 * np.cos(a), y + 2.4 * np.sin(a)) for a in np.arange(12) * np.pi / 6]
        if len(roof) < 3 or nearest(roof[0], x, y) > L.BOLT_HOLE / 2 + .4 or sum(nearest(roof[2], *p) > .1 for p in ring) > 3:
            bad.append(f"{nut} not covered")
    return bad, min(flats, default=None)


def make(number):
    project, code = OUT / f"{NAMES[number]}.3mf", OUT / f"{NAMES[number]}.gcode"
    parts, planned = placed(number), PAUSES.get(number, [])
    nuts, zones = nuts_on(parts), support_zones(number, parts)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        config = profiles(number, work)
        write_project(project, [p[:2] for p in parts], with_support(config) if zones else config, zones, [(z, len(at_pause(nuts, z))) for z in planned])
        said = run(work, "--dont-arrange", "--export-gcode", "-o", code, project)
    layers, pauses, facts = read_back(code)
    support = facts.pop("support")
    bad, narrow = check(nuts, planned, zones, layers, pauses, support)
    warning = re.search(r"print warning: (.*?)(?=\n\d+ =>)", said, re.S)
    if warning:
        bad.append(" ".join(warning[1].split()))
    return number, {**facts, "layers": len([z for z in layers if z > 0]),
                    "pauses": [{"height": z, "nuts": len(at_pause(nuts, z)), "after": f"{m // 60}h {m % 60}m"} for z, m in pauses],
                    "narrowest nut pocket": narrow and round(float(narrow), 2),
                    "support from Z": [round(float(v), 2) for v in (support[:, 4].min(), support[:, 4].max())] if len(support) else None, "problems": bad}


def save_parts(number):
    """STL as printed, and STEP as drawn, of every part of one plate. The spacers follow the plate's shape, so they are STL only."""
    folder = OUT / "parts"
    folder.mkdir(parents=True, exist_ok=True)
    for name, _ in laid_out(number):
        base = name.replace(",", "").replace(" ", "-")
        mesh(name).export(folder / f"{base}.stl")
        if not name.endswith("spacer"):
            solid(name).exportStep(str(folder / f"{base}.step"))


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    pick = [int(a) for a in sys.argv[1:]] or list(PLATES)
    known, failed = {n for parts in PLATES.values() for n in parts}, False
    strangers = (set(K.BUILD) | set(S.BUILD) | {n[0] for n in K.bracket_nuts() + S.nuts()}) - known
    if strangers:
        raise SystemExit(f"on no plate: {', '.join(sorted(strangers))}")
    if {3, 4} & set(pick):
        places()
    with ThreadPoolExecutor(2) as pool:
        for n, facts in pool.map(make, pick):
            print(NAMES[n], json.dumps(facts), flush=True)
            save_parts(n)
            failed |= bool(facts["problems"])
    sys.exit(failed)
