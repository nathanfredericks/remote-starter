"""Print files for four Prusa MINI+ printers: one 3MF project and one G-code file per printer, in print/.
Every part also goes to print/parts/ as STL, in print position, and as STEP.

Every G-code file is read back: the slicer must have no warnings, it must never pause, every nut slot in the halves and in the Waveshare board's support must be open, big enough and covered, and it must stay on the bed. Nothing is sent to a printer.

    python plates.py [1 2 3 4 5]
    RSTART_CASE_BOARD=waveshare python plates.py 6
"""
from concurrent.futures import ThreadPoolExecutor
from math import dist
from pathlib import Path
import json
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

import cadquery as cq
import numpy as np
import trimesh

import case_plan as plan
import concept as K
import layout as L
import plate

CLI = "/Applications/PrusaSlicer.app/Contents/MacOS/PrusaSlicer"
PROFILES = Path.home() / "Library/Application Support/PrusaSlicer"
OUT = Path(__file__).with_name("print")
BED = 180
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
TURN = {"fob clamp": 180, "buck clamp": 180, "waveshare clamp, right": 180, "waveshare clamp, left": -90}          # degrees about X, for what does not print as drawn

# printer: {part: (left, front edge on the bed, quarter turns)}
PLATES = {
    1: {"front half": (5, 42, 0)},
    2: {"rear half": (5, 42, 0)},
    3: {"antenna block": (35, 120, 0), "left spacer": (55, 40, 0), "right spacer": (97, 40, 0)},
    4: {"plain relay clamp": (15, 112, 0), "fob clamp": (138, 85, 0), "board clamp, logic": (30, 58, 0), "board clamp, middle": (50, 62, 0),
        "board clamp, driver": (69, 58, 0), "controller clamp, left": (90, 66, 0), "controller clamp, right": (117, 66, 0),
        "buck clamp": (30, 30, 0), "power clamp, upper": (72, 32, 0), "power clamp, lower": (122, 36, 0), "fob top clamp": (143, 34, 0)},
    5: {"relay clamp": (30, 95, 0), "CAN bar": (112, 95, 0), "shelf": (50, 45, 0)},             # for the CAN boards. This relay clamp takes the place of the plain one
    6: {"relay clamp": (20, 100, 0), "waveshare clamp, right": (95, 100, 0), "CAN bar": (140, 100, 0),          # the Waveshare board's parts with those of plate 5
        "waveshare support, right": (20, 55, 0), "shelf": (75, 48, 0), "waveshare support, left": (124, 55, 0), "waveshare clamp, left": (147, 60, 0)},
}
NAMES = {1: "printer-1-front-half", 2: "printer-2-rear-half", 3: "printer-3-spacers-antenna-block", 4: "printer-4-clamps", 5: "extra-can-parts",
         6: "waveshare-and-can-parts"}

SPACER_BOLT = 5.75                         # plastic under the head of the M3x12 that holds a spacer on the case


def spacer(side):
    """Solid block between the case and the plate, flat side down. The head of its own bolt is sunk below the plate."""
    block = plate.slab(plan.spacer_area(side), plan.spacer_face, plan.BACK, cell=1.0)
    x, y = next((plan.LEFT + plan.WIDTH - a, b + plan.BOTTOM) for a, b in L.SPACERS
                if plan.SPACERS[side][0] < plan.LEFT + plan.WIDTH - a < plan.SPACERS[side][1])
    tools = [trimesh.creation.cylinder(d / 2, segment=((x, y, plan.BACK + z0), (x, y, plan.BACK + 40)), sections=64)
             for d, z0 in ((L.BOLT_HOLE, -1), (6.6, SPACER_BOLT))]
    return trimesh.boolean.difference([block, *tools], engine="manifold")


def ours(name):
    """Whether this part belongs to the chosen controller board. The spacers and the plain relay clamp are not in concept.BUILD."""
    return name in K.BUILD or name.endswith("spacer") or name == "plain relay clamp"


def solid(name):
    return K.relay_clamp(plain=True).val() if name == "plain relay clamp" else K.load(name)


def mesh(name):
    """The part as it lies on the bed, its lower left corner at 0, 0."""
    if name.endswith("spacer"):
        m = spacer(name.split()[0])
    else:
        shape = solid(name)
        if name in TURN:
            shape = shape.rotate(cq.Vector(), cq.Vector(1, 0, 0), TURN[name])
        points, faces = shape.tessellate(.01, .1)
        m = trimesh.Trimesh([p.toTuple() for p in points], faces)
    m.apply_translation(-m.bounds[0])
    if not m.is_watertight:
        raise ValueError(f"{name} is not watertight")
    return m


def laid_out(number):
    """[(name, mesh)] of one plate, on the bed."""
    out = []
    for name, (x, y, turns) in PLATES[number].items():
        m = mesh(name)
        m.apply_transform(trimesh.transformations.rotation_matrix(turns * np.pi / 2, (0, 0, 1)))
        m.apply_translation((x, y, 0) - m.bounds[0])
        out.append((name, m))
    return out


def support_zones(number):
    """Boxes (low corner, high corner) on the bed that get support: only the roof of the USB opening, 13 wide. Nothing may end up in a nut slot."""
    if number != 1:
        return []
    ox, oy, _ = PLATES[1]["front half"]
    x, z, w, h = L.USB
    return [((ox + x - w / 2 - 1, oy - 1, z), (ox + x + w / 2 + 1, oy + L.WALL + 1, z + h / 2 + 1))]


def with_support(config):
    """The settings with support switched on, but only where a zone asks for it. A gap of one layer, so that PETG lets go of it."""
    on = {"support_material": 1, "support_material_auto": 0, "dont_support_bridges": 0, "support_material_contact_distance": L.LAYER,
          "support_material_interface_layers": 2, "support_material_interface_spacing": .4}
    return [f"{key} = {on.get(key, value)}" for key, value in (line.split(" = ", 1) for line in config)]


def write_project(path, parts, config, zones=()):
    """A PrusaSlicer project: the parts where they lie, the settings, and the support zones as part of the first object."""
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
    """Layers of a G-code file as {top z: [(x0, y0, x1, y1, width)] of printed lines}, the number of pauses, and the slicer's own numbers.
    Support is kept apart, as facts["support"]."""
    layers, support, pauses, facts = {}, [], 0, {}
    in_support = False
    x = y = z = 0.0
    for line in path.open():
        if line.startswith(";Z:"):
            z = float(line[3:])
        elif line.startswith("M601"):
            pauses += 1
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


def check(number, layers, pauses, support=()):
    """Problems of one G-code file, and the narrowest nut slot it leaves."""
    bad, narrow = [], None
    if pauses:
        bad.append(f"{pauses} pauses")
    lines = np.vstack([np.array(v) for z, v in layers.items() if z > 0])
    # the purge line of the start code lies outside the parts, at the front edge
    part = np.vstack([np.array(v) for z, v in layers.items() if z > L.LAYER])
    if part[:, :4].min() < 1 or part[:, :4].max() > BED - 1:
        bad.append(f"leaves the bed: {part[:, :4].min():.1f} to {part[:, :4].max():.1f}")
    zones = support_zones(number)
    if bool(zones) != bool(len(support)):
        bad.append("support missing" if zones else "support where none belongs")
    for (x0, y0, _), (x1, y1, _) in zones:
        if len(support) and (support[:, [0, 2]].min() < x0 - 1 or support[:, [0, 2]].max() > x1 + 1 or support[:, [1, 3]].min() < y0 - 1 or support[:, [1, 3]].max() > y1 + 1):
            bad.append("support outside the USB opening")
    holder = {1: "front half", 2: "rear half", 6: "waveshare support, right"}.get(number)
    if holder:
        side, nuts = ("rear" if number == 2 else "front"), (K.bracket_nuts() if number == 6 else K.nuts())
        low, (ox, oy, _) = K.load(holder).BoundingBox(), PLATES[number][holder]
        ox, oy = ox - low.xmin, oy - low.ymin
        spots = [(x + ox, y + oy, z - low.zmin) for s, x, y, z, _ in nuts if s == side]
        flats = []
        for x, y, z in spots:
            inside = [v for k, v in layers.items() if z + .01 < k <= z + L.POCKET_H + .01]
            if len(inside) != round(L.POCKET_H / L.LAYER):
                bad.append(f"nut at {x:.0f}, {y:.0f}: {len(inside)} open layers")
            flats.append(2 * min(nearest(v, x, y) for v in inside))
            roof = [v for k, v in layers.items() if z + L.POCKET_H + .01 < k <= z + L.POCKET_H + L.LAYER + .01]
            if nearest(roof[0], x, y) > L.POCKET_AF / 2:
                bad.append(f"nut at {x:.0f}, {y:.0f} is not covered")
        narrow = min(flats)
        if narrow < L.NUT_AF:
            bad += [f"the nut slot at {x - ox:.0f}, {y - oy:.0f}, {z} is only {f:.2f} wide" for (x, y, z), f in zip(spots, flats) if f < L.NUT_AF]
    return bad, narrow, len(lines)


def make(number):
    project, code = OUT / f"{NAMES[number]}.3mf", OUT / f"{NAMES[number]}.gcode"
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        config, zones = profiles(number, work), support_zones(number)
        write_project(project, laid_out(number), with_support(config) if zones else config, zones)
        said = run(work, "--dont-arrange", "--export-gcode", "-o", code, project)
    layers, pauses, facts = read_back(code)
    support = facts.pop("support")
    bad, narrow, _ = check(number, layers, pauses, support)
    warning = re.search(r"print warning: (.*?)(?=\n\d+ =>)", said, re.S)
    if warning:
        bad.append(" ".join(warning[1].split()))
    return number, {**facts, "layers": len([z for z in layers if z > 0]), "narrowest nut slot": narrow and round(narrow, 2),
                    "support from Z": [round(float(v), 2) for v in (support[:, 4].min(), support[:, 4].max())] if len(support) else None, "problems": bad}


def save_parts(number):
    """STL as printed, and STEP as drawn, of every part of one plate. The spacers follow the plate's shape, so they are STL only."""
    folder = OUT / "parts"
    folder.mkdir(parents=True, exist_ok=True)
    for name in PLATES[number]:
        base = name.replace(",", "").replace(" ", "-")
        mesh(name).export(folder / f"{base}.stl")
        if not name.endswith("spacer"):
            solid(name).exportStep(str(folder / f"{base}.step"))


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    whole = [n for n, parts in PLATES.items() if all(map(ours, parts))]
    pick = [int(a) for a in sys.argv[1:]] or whole
    if not set(pick) <= set(whole):
        raise SystemExit(f"for {L.BOARD} there are only plates {sorted(whole)}")
    with ThreadPoolExecutor(2) as pool:
        for n, facts in pool.map(make, pick):
            print(NAMES[n], json.dumps(facts), flush=True)
            save_parts(n)
