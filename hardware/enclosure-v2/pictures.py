"""Pictures for assembly.py: where the nuts go at each print pause, the four print beds, what goes where in each half, and how the Waveshare board goes in.

Every picture is drawn from the finished parts (concept.py's build folder) and layout.py. Run concept.py first, and plates.py for the print times.
sensor_case.py draws the picture of the cabin sensor's case.

    python pictures.py      into build/guide/
"""
from concurrent.futures import ProcessPoolExecutor
from functools import cache
from pathlib import Path
import re

import numpy as np
import shapely
import trimesh
from PIL import Image, ImageDraw, ImageFont

import components as C
import concept as K
import layout as L
import plates
from raster import raster
from sensor_case import section

OUT = Path(__file__).with_name("build") / "guide"
CELL, EDGE, HEAD = .125, 40, 110                # mm per pixel, margin and title height in pixels
INK, SOFT, LINE = "#10202a", "#41505a", "#0c1e2a"
PLASTIC, CLAMP, SADDLE, BRASS, STEEL = "#c3cbd3", "#e39aa0", "#e6bd5c", "#e0a83a", "#3c4650"
COLOUR = {"waveshare": "#5b9bd5", "logic": "#5fb58a", "driver": "#4aa3a0", "can": "#8a86d6", "mcp": "#6f9fd8", "power": "#8fbf57", "fob": "#d79ad0", "buck": "#e2a765", "relay": "#8d99a6"}
NAMES = {"waveshare": "Waveshare board", "logic": "Logic board", "driver": "Driver board", "can1": "Engine CAN", "can2": "Body CAN", "mcp": "MCP2515", "power": "Power board", "fob": "Spare fob", "buck": "Power converter",
         **{f"relay{i + 1}": n for i, n in enumerate(L.RELAYS)}}
BOLT = {8: "#8a5a00", 12: "#7a3fb0", 16: "#0b6fb8", 20: "#c1361c", 30: "#1c7a3e"}
FACE = "/System/Library/Fonts/Helvetica.ttc"


def font(size, bold=False):
    return ImageFont.truetype(FACE, size, index=1 if bold else 0)


def rgb(colour):
    return np.array([int(colour[i:i + 2], 16) for i in (1, 3, 5)], float)


def holder(name):
    """Colour of a loose part."""
    return SADDLE if name == "cable saddle" else CLAMP


def meshed(shape):
    points, faces = shape.tessellate(.03, .15)
    return trimesh.Trimesh([p.toTuple() for p in points], faces)


def view(solids, wide=L.WIDTH, tall=L.HEIGHT, deep=L.RIM):
    """Picture of [(mesh, colour)] from above. Higher is lighter, edges are dark."""
    high, top = raster([m for m, _ in solids], wide, tall, CELL)
    out = np.full((*top.shape, 3), 255.0)
    for n, (_, colour) in enumerate(solids):
        on = top == n
        light = np.clip(high[on] / deep, 0, 1)[:, None]
        out[on] = rgb(colour) * (.72 + .28 * light) + 255 * .10 * light
    z = np.where(top < 0, -20, high)
    edge = np.zeros(top.shape, bool)
    edge[1:] |= (abs(np.diff(z, axis=0)) > .7) | (np.diff(top, axis=0) != 0)
    edge[:, 1:] |= (abs(np.diff(z, axis=1)) > .7) | (np.diff(top, axis=1) != 0)
    out[edge] = rgb(LINE)
    return Image.fromarray(np.clip(out, 0, 255).astype("uint8")[::-1])


def page(picture, title, line, below=60):
    img = Image.new("RGB", (picture.width + 2 * EDGE, picture.height + HEAD + below), "white")
    img.paste(picture, (EDGE, HEAD))
    d = ImageDraw.Draw(img)
    d.text((EDGE, 22), title, font=font(38, True), fill=INK)
    d.text((EDGE, 68), line, font=font(27), fill=SOFT)
    return img, d


def spot(x, y):
    return EDGE + x / CELL, HEAD + (L.HEIGHT - y) / CELL


def tag(d, at, words, size=26, fill="white", ink=INK, bold=True):
    x, y = at
    w = d.textlength(words, font=font(size, bold))
    d.rounded_rectangle((x - w / 2 - 9, y - size * .72, x + w / 2 + 9, y + size * .72), 7, fill=fill, outline=LINE, width=2)
    d.text((x, y), words, font=font(size, bold), fill=ink, anchor="mm")


@cache
def sliced(number):
    """Time, grams and the minutes from the start to each pause of one print file. None if plates.py has not written it yet."""
    path = plates.OUT / f"{plates.NAMES[number]}.gcode"
    if not path.exists():
        return None
    start, left, pauses, facts = None, 0, [], {}
    for line in path.open():
        if line.startswith("M73 P"):
            left = int(re.search(r" R(\d+)", line)[1])
            start = left if start is None else start
        elif line.startswith("M601"):
            pauses.append(start - left)
        elif line.startswith("; estimated printing time (normal"):
            facts["time"] = clock(sum(int(n) * {"d": 1440, "h": 60, "m": 1, "s": 0}[u] for n, u in re.findall(r"(\d+)([dhms])", line.split("= ")[1])))
        elif line.startswith("; filament used [g]"):
            facts["grams"] = round(float(line.split("= ")[1]))
    return {**facts, "pauses": [clock(m) for m in pauses]} if len(pauses) == len(plates.PAUSES.get(number, [])) else None


def clock(minutes):
    return f"{minutes // 60} h {minutes % 60} min" if minutes >= 60 else f"{minutes} min"


def pause(job):
    """What lies on the bed at one pause: the part as printed so far, and the nuts in their pockets."""
    number, z, name, title = job
    parts = plates.placed(number)
    spots = plates.at_pause(plates.nuts_on(parts), z)
    corner = np.array([0, 0, 0]) if number > 2 else parts[0][1].bounds[0]
    wide, tall = (plates.BED, max(m.bounds[1][1] for _, m, _ in parts) + 5) if number > 2 else (L.WIDTH, L.HEIGHT)
    solids, holds = [], {n for n, *_ in spots}
    for n, m, _ in parts:
        below = trimesh.creation.box(bounds=[(-5, -5, -5), (plates.BED + 5, plates.BED + 5, z - .01)])
        low = trimesh.boolean.intersection([m, below], engine="manifold")
        solids.append((low.apply_translation(-corner), PLASTIC if n in holds else "#e4e8eb"))
    outlines = {n: section(m, 2, z - 1) for n, m, _ in parts if n in holds}
    for n, x, y, under in spots:
        turns = [C.nut().rotate(K.cq.Vector(), K.cq.Vector(0, 0, 1), t) for t in (0, 30)]
        flat = [shapely.Polygon([(x + 3.17 * np.cos(np.radians(60 * i + t)), y + 3.17 * np.sin(np.radians(60 * i + t))) for i in range(6)]) for t in (0, 30)]
        best = min((0, 1), key=lambda i: flat[i].intersection(outlines[n]).area)
        solids.append((meshed(turns[best].translate(K.cq.Vector(x - corner[0], y - corner[1], under))), BRASS))
    body = view(solids, wide, tall, 12)
    img = Image.new("RGB", (body.width + 2 * EDGE, body.height + HEAD + 25), "white")
    img.paste(body, (EDGE, HEAD))
    d = ImageDraw.Draw(img)
    d.text((EDGE, 22), f"{title}: {len(spots)} nuts", font=font(38, True), fill=INK)
    d.text((EDGE, 68), "Seen from above, as it lies on the printer. Every red ring gets one nut.", font=font(27), fill=SOFT)
    for _, x, y, _ in spots:
        px, py = EDGE + (x - corner[0]) / CELL, HEAD + (tall - y + corner[1]) / CELL
        d.ellipse((px - 40, py - 40, px + 40, py + 40), outline="#c1361c", width=6)
    if number > 2:
        for n, m, _ in parts:
            if n in holds:
                (x0, y0, _), (x1, _, _) = m.bounds
                tag(d, (EDGE + (x0 + x1) / 2 / CELL, HEAD + (tall - y0) / CELL - 24), NAMES.get(n, n.capitalize()), 26)
    img.save(OUT / f"{name}.png")
    return name


def shown(part):
    """[(solid, colour)] of one part, without the blocks that only keep room free."""
    out = []
    for label, s, colour in C.placed(part):
        if any(w in label for w in ("marker", "wire", "solder ends")) or label.startswith("waveshare") and "envelope" in label:
            continue
        if "allowance" in label and not label.startswith(("mcp screw", "waveshare", "power F2")):
            continue
        out.append((s, colour if "chip" in label or part == "waveshare" and "PCB" not in label else COLOUR[L.kind(part)]))
    return out


def sensor_cable():
    return dict(K.keepouts("front"))["sense cable"]


def filled(job):
    """One half with everything in it. The rear half first without the shelf, then with it."""
    side, done = job
    parts = [n for n in L.PARTS if L.half(n) == side and (done or n not in L.RAISED)]
    bolts = [b for b in K.bolts() if b[0] == side and (done or b[5] not in ("mcp", "fob clamp"))]
    solids = [(meshed(K.load(f"{side} half")), PLASTIC)]
    solids += [(meshed(s), colour) for n in parts for s, colour in shown(n)]
    solids += [(meshed(K.load(n)), holder(n)) for n, b in K.BUILD.items() if b[2] == side and n not in ("front half", "rear half", "antenna block") and (done or n != "shelf")]
    if side == "front":
        solids += [(meshed(s), colour) for _, s, colour in C.antenna_leads()] + [(meshed(sensor_cable()), STEEL)]
    solids += [(meshed(K.rod(x, y, seat, seat + 3, 5.4).val()), STEEL) for _, x, y, seat, _, _ in bolts]
    names = {n: ((e[0] + e[3]) / 2, (e[1] + e[4]) / 2) for n, e in ((n, L.envelope(n)) for n in parts)}
    line = {"front": "It goes against the knee plate. Clamps are pink, the cable saddle is yellow.",
            "rear": "With the shelf on." if done else "It faces the engine. Clamps are pink. The fob clamp's two bolts come later, with the shelf."}[side]
    img, d = page(view(solids), f"{'Front' if side == 'front' else 'Rear'} half, looking into it", line, 110)
    names.update({"can1": (137.1, 9.5), "can2": (151.7, 12.6)} if side == "front" else {"fob": (145, 30)})
    for n, at in names.items():
        if done and n == "fob":
            continue                       # under the shelf
        tag(d, spot(*at), {"can1": "ENG", "can2": "BODY"}.get(n, NAMES[n]), 22 if n.startswith("can") else 28)
    if side == "front":
        for at, words in (((23, 3.4), "Antenna leads"), ((149, 3.4), "Sensor cable"), ((13.5, 34.3), "Left clamp"), ((130, 37.7), "Right clamp")):
            tag(d, spot(*at), words, 22)
    for _, x, y, _, long, _ in bolts:
        px, py = spot(x, y)
        d.ellipse((px - 20, py - 20, px + 20, py + 20), fill=BOLT[long], outline="white", width=3)
        d.text((px, py), str(long), font=font(24, True), fill="white", anchor="mm")
    x = EDGE
    for long in sorted({b[4] for b in bolts}):
        count = sum(b[4] == long for b in bolts)
        y = img.height - 50
        d.ellipse((x, y - 20, x + 40, y + 20), fill=BOLT[long])
        d.text((x + 20, y), str(long), font=font(24, True), fill="white", anchor="mm")
        words = f"M3 × {long}, {count} here"
        d.text((x + 52, y), words, font=font(27), fill=INK, anchor="lm")
        x += 90 + int(d.textlength(words, font=font(27)))
    img.save(OUT / f"{side}-half-{'filled' if done or side == 'front' else 'first'}.png")
    return side


def goes_in():
    """The front half's lower part from above and in front, with everything that lies in it pulled apart upward."""
    tilt, cell, deep, boards, clamps, top_part = np.radians(48), .11, 41, 32, 60, 122
    solids = [(K.load("front half").intersect(K.box(-1, -1, -1, L.WIDTH + 1, deep, 60).val()), PLASTIC, 0)]
    solids += [(s, colour, boards) for n in ("waveshare", "can1", "can2") for s, colour in shown(n)]
    solids += [(K.load(n), CLAMP, clamps) for n in K.BUILD if n.startswith("waveshare clamp")]
    solids += [(K.load("cable saddle"), SADDLE, top_part), (sensor_cable(), STEEL, top_part - 14)]
    held = [(b, clamps + 32) for b in K.bolts() if b[5].startswith("wave")] + [(b, top_part + 13) for b in K.bolts() if b[5] == "cable saddle"]
    solids += [(K.rod(x, y, seat - long, seat, 3).union(K.rod(x, y, seat, seat + 3.1, 5.4)).val(), STEEL, lift) for (_, x, y, seat, long, _), lift in held]
    c, s = np.cos(tilt), np.sin(tilt)

    def flat(x, y, z):
        return x + 3, y * c + z * s + 2, z * c - y * s

    meshes = []
    for shape, _, lift in solids:
        m = meshed(shape)
        meshes.append(trimesh.Trimesh(np.c_[flat(*(m.vertices + (0, 0, lift)).T)], m.faces, process=False))
    high, top = raster(meshes, L.WIDTH + 6, 152, cell)
    solid = np.where(top < 0, -60, high)
    slope = np.gradient(solid, cell)
    light = np.clip((1 + .35 * slope[0] - .25 * slope[1]) / np.sqrt(1 + slope[0] ** 2 + slope[1] ** 2), 0, 1.2)[..., None]
    out = np.full((*top.shape, 3), 255.0)
    for n, (_, colour, _) in enumerate(solids):
        on = top == n
        out[on] = rgb(colour) * (.62 + .38 * light[on])
    edge = np.zeros(top.shape, bool)
    edge[1:] |= (abs(np.diff(solid, axis=0)) > .8) | (np.diff(top, axis=0) != 0)
    edge[:, 1:] |= (abs(np.diff(solid, axis=1)) > .8) | (np.diff(top, axis=1) != 0)
    out[edge] = rgb(LINE)
    body = Image.fromarray(np.clip(out, 0, 255).astype("uint8")[::-1])
    img = Image.new("RGB", (body.width + 2 * EDGE, body.height + HEAD + 20), "white")
    img.paste(body, (EDGE, HEAD))
    d = ImageDraw.Draw(img)
    d.text((EDGE, 22), "How the Waveshare board and the CAN boards go in", font=font(38, True), fill=INK)
    d.text((EDGE, 68), "Pulled apart. The USB hole faces you. Everything goes straight down, from 1 to 3.", font=font(27), fill=SOFT)

    def at(x, y, z):
        u, v, _ = flat(x, y, z)
        return EDGE + u / cell, HEAD + body.height - v / cell

    for (_, x, y, seat, long, _), lift in held:
        px, py = at(x, y, seat + lift + 3)
        d.ellipse((px - 74, py - 16, px - 30, py + 28), fill=BOLT[long], outline="white", width=3)
        d.text((px - 52, py + 6), str(long), font=font(25, True), fill="white", anchor="mm")
    for where, words in (((68, 21, boards + 24), "1  Boards, parts side up"), ((66, 21, clamps + 31), "2  Clamps with foam under them"), ((92, 23, top_part + 33), "3  Sensor cable and saddle"), ((85, 24, 4), "Front half")):
        tag(d, at(*where), words, 30)
    for where, words in (((22, 9, boards + 23), "Modem end"), ((112, 9, boards + 23), "WiFi end"), ((137, 9, boards + 21), "ENG"), ((153, 9, boards + 21), "BODY")):
        tag(d, at(*where), words, 24, bold=False)
    img.save(OUT / "board-goes-in.png")
    return "board goes in"


def can_boards():
    """The lower right corner of the front half from above: the two CAN boards in their pockets, then the clamp with the sensor cable on them."""
    cell, x0, wide, tall = .06, 114, 56, 41
    half = K.load("front half").intersect(K.box(x0 - 1, -1, -1, L.WIDTH + 1, tall + 1, 60).val())
    first = [(half, PLASTIC), *(p for n in ("waveshare", "can1", "can2") for p in shown(n))]
    bolts = [K.rod(x, y, seat, seat + 3, 5.4).val() for side, x, y, seat, _, what in K.bolts() if what in ("wave right clamp", "cable saddle")]
    then = [*first, (K.load("waveshare clamp, right"), CLAMP), (sensor_cable(), STEEL), (K.load("cable saddle"), SADDLE), *((s, STEEL) for s in bolts)]
    frames = []
    for items in (first, then):
        meshes = [meshed(s).apply_translation((-x0, 0, 0)) for s, _ in items]
        high, top = raster(meshes, wide, tall, cell)
        out = np.full((*top.shape, 3), 255.0)
        for n, (_, colour) in enumerate(items):
            on = top == n
            out[on] = rgb(colour) * (.72 + .28 * np.clip(high[on] / L.RIM, 0, 1)[:, None])
        z = np.where(top < 0, -20, high)
        edge = np.zeros(top.shape, bool)
        edge[1:] |= (abs(np.diff(z, axis=0)) > .35) | (np.diff(top, axis=0) != 0)
        edge[:, 1:] |= (abs(np.diff(z, axis=1)) > .35) | (np.diff(top, axis=1) != 0)
        out[edge] = rgb(LINE)
        frames.append(Image.fromarray(np.clip(out, 0, 255).astype("uint8")[::-1]))
    a, b = frames
    img = Image.new("RGB", (2 * a.width + 3 * EDGE, a.height + 190), "white")
    d = ImageDraw.Draw(img)
    d.text((EDGE, 22), "The two CAN boards, lower right corner of the front half", font=font(40, True), fill=INK)
    for left, frame, words in ((EDGE, a, "First the boards in their pockets, chip up"), (2 * EDGE + a.width, b, "Then the right clamp, the sensor cable and its saddle")):
        img.paste(frame, (left, 140))
        d.text((left, 92), words, font=font(30), fill=SOFT)

    def at(frame, x, y):
        return EDGE + frame * (a.width + EDGE) + (x - x0) / cell, 140 + (tall - y) / cell

    for frame, x, y, words in ((0, 144.6, 31.2, "3.3 V end"), (0, 144.6, 7.6, "CANH and CANL"), (0, 119, 20, "Waveshare"), (1, 135.6, 23.3, "Saddle"), (1, 135.6, 3, "Sensor cable"), (1, 157, 27, "Clamp")):
        tag(d, at(frame, x, y), words, 28)
    img.save(OUT / "can-boards.png")
    return "can boards"


def bed(number):
    """One print bed from above."""
    return view([(m, "#6fa3bd") for _, m in plates.laid_out(number)], plates.BED, plates.BED).resize((720, 720))


BEDS = {1: "Printer 1: front half", 2: "Printer 2: rear half", 3: "Printer 3: parts without nuts", 4: "Printer 4: parts with nuts"}


def beds(pictures):
    img = Image.new("RGB", (1530, 1680), "white")
    d = ImageDraw.Draw(img)
    for (number, title), picture, (x, y) in zip(BEDS.items(), pictures, ((30, 90), (780, 90), (30, 920), (780, 920))):
        img.paste(picture, (x, y))
        d.rectangle((x, y, x + 720, y + 720), outline="#8a939a", width=2)
        d.text((x, y - 74), title, font=font(32, True), fill=INK)
        facts = sliced(number)
        d.text((x, y - 36), f"{facts['time']}, {facts['grams']} g" if facts else "not sliced yet", font=font(26), fill=SOFT)
    img.save(OUT / "four-beds.png")


PAUSES = [(1, L.PAUSE_1, "nuts-front-half", "Front half, the only pause"), (2, L.PAUSE_1, "nuts-rear-half", "Rear half, first pause"),
          (2, L.PAUSE_2, "nuts-rear-corners", "Rear half, second pause, near the end"), (4, L.PAUSE_SMALL, "nuts-small-parts", "Printer 4, the only pause")]


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    with ProcessPoolExecutor(2) as pool:
        jobs = [*(pool.submit(pause, j) for j in PAUSES), *(pool.submit(filled, j) for j in (("front", True), ("rear", False), ("rear", True))), pool.submit(can_boards), pool.submit(goes_in)]
        beds(list(pool.map(bed, BEDS)))
        print(*(j.result() for j in jobs))
