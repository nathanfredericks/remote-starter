"""Pictures for the guides: where the nuts slide in, what goes where in each half, and for the LilyGO board the four print beds,
for the Waveshare board its holes and how it goes in.

Every picture is drawn from the finished parts (concept.py's build folder) and layout.py. Run concept.py first, for the LilyGO board also plates.py.

    python pictures.py                                  into build/guide/
    RSTART_CASE_BOARD=waveshare python pictures.py      into build/guide-waveshare/, for assembly.py
"""
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
import trimesh
from PIL import Image, ImageDraw, ImageFont

import components as C
import concept as K
import layout as L
import reach
from raster import raster

OUT = Path(__file__).with_name("build") / {"lilygo": "guide", "waveshare": "guide-waveshare"}[L.BOARD]
CELL, EDGE, HEAD = .125, 40, 110                # mm per pixel, margin and title height in pixels
INK, SOFT, LINE = "#10202a", "#41505a", "#0c1e2a"
PLASTIC, CLAMP, SUPPORT, BRASS, STEEL = "#c3cbd3", "#e39aa0", "#e6bd5c", "#e0a83a", "#3c4650"
COLOUR = {"tsim": "#5b9bd5", "waveshare": "#5b9bd5", "logic": "#5fb58a", "driver": "#4aa3a0", "can": "#8a86d6", "mcp": "#6f9fd8", "power": "#8fbf57", "fob": "#d79ad0", "buck": "#e2a765", "relay": "#8d99a6"}
NAMES = {"tsim": "T-SIM", "waveshare": "Waveshare board", "logic": "Logic board", "driver": "Driver board", "can1": "Engine CAN", "can2": "Body CAN", "mcp": "MCP2515", "power": "Power board", "fob": "Spare fob", "buck": "Power converter",
         **{f"relay{i + 1}": n for i, n in enumerate(L.RELAYS)}}
BOLT = {8: "#8a5a00", 12: "#7a3fb0", 16: "#0b6fb8", 20: "#c1361c", 30: "#1c7a3e"}
FACE = "/System/Library/Fonts/Helvetica.ttc"


def font(size, bold=False):
    return ImageFont.truetype(FACE, size, index=1 if bold else 0)


def rgb(colour):
    return np.array([int(colour[i:i + 2], 16) for i in (1, 3, 5)], float)


def holder(name):
    """Colour of a loose part."""
    return SUPPORT if "support" in name else CLAMP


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


def cut(shape, z):
    """The part as printed so far."""
    return shape.intersect(K.box(-5, -5, -30, L.WIDTH + 5, L.HEIGHT + 5, z).val())


def arrow(d, tip, way, colour, long=62):
    """Arrow that ends at tip and points against way, the direction the slot leads out."""
    (x, y), (dx, dy) = tip, (way[0], -way[1])
    d.line((x + dx * long, y + dy * long, x + dx * 18, y + dy * 18), fill=colour, width=9)
    d.polygon([(x, y), (x + dx * 24 - dy * 14, y + dy * 24 - dx * 14), (x + dx * 24 + dy * 14, y + dy * 24 + dx * 14)], fill=colour)


def nuts(side):
    """One half cut open at its nut slots, with an arrow for every nut."""
    outside, inside, high = "#c1361c", "#0b6fb8", "#1c7a3e"
    level = L.LOW_NUT - .2
    unused = [L.low_nuts("front")[n] for n in L.EMPTY_SLOTS] if side == "front" else []
    here = [n for n in K.nuts() if n[0] == side and n[1:3] not in unused]
    low = [n for n in here if n[3] < 10]
    solids = [(meshed(cut(K.load(f"{side} half"), level)), PLASTIC)]
    for _, x, y, z, (dx, _) in low:
        solids.append((meshed(C.nut().rotate(K.cq.Vector(), K.cq.Vector(0, 0, 1), 0 if dx else 30).translate(K.cq.Vector(x, y, z))), BRASS))
    wide = 80
    body = view(solids, deep=12)
    img = Image.new("RGB", (body.width + 2 * (EDGE + wide), body.height + HEAD + 2 * wide + 70), "white")
    img.paste(body, (EDGE + wide, HEAD + wide))
    d = ImageDraw.Draw(img)
    d.text((EDGE, 22), f"{'Front' if side == 'front' else 'Rear'} half: {len(here)} nuts", font=font(38, True), fill=INK)
    d.text((EDGE, 68), "Cut open to show the slots. The flat face lies on the table." + (" Two slots stay empty." if side == "front" else ""), font=font(27), fill=SOFT)
    for x, y in unused:
        tag(d, (EDGE + wide + x / CELL + (30 if y < 10 else -8), HEAD + wide + (L.HEIGHT - y) / CELL - 62), "Empty", 24)
    from_inside = set(L.FROM_INSIDE)
    names = {p: n for n, p in L.low_nuts(side).items()}
    for _, x, y, z, way in here:
        px, py = EDGE + wide + x / CELL, HEAD + wide + (L.HEIGHT - y) / CELL
        if z > 10:
            d.regular_polygon((px, py, 24), 6, rotation=30, outline=high, width=4)
            arrow(d, (EDGE + wide + (0 if way[0] < 0 else body.width) + way[0] * 4, py), way, high)
        elif names[(x, y)] in from_inside:
            arrow(d, (px + way[0] * 34, py - way[1] * 34), way, inside)
        else:
            edge = {(-1, 0): (EDGE + wide - 4, py), (1, 0): (EDGE + wide + body.width + 4, py), (0, -1): (px, HEAD + wide + body.height + 4), (0, 1): (px, HEAD + wide - 4)}[way]
            arrow(d, edge, way, outside)
    count = {outside: sum(n[3] < 10 and names[n[1:3]] not in from_inside for n in here), inside: sum(n[3] < 10 and names[n[1:3]] in from_inside for n in here), high: sum(n[3] > 10 for n in here)}
    x, y = EDGE, img.height - 42
    for colour, words in ((outside, "from outside"), (inside, "from inside, before the boards"), (high, "from outside, higher up, near the open edge")):
        if count[colour]:
            d.rectangle((x, y - 14, x + 28, y + 14), fill=colour)
            text = f"{count[colour]} {words}"
            d.text((x + 40, y), text, font=font(27), fill=INK, anchor="lm")
            x += 80 + int(d.textlength(text, font=font(27)))
    img.save(OUT / f"nuts-{side}-half.png")
    return side


def filled(job):
    """One half with everything in it. The rear half first without the shelf and the CAN boards, then with them."""
    side, done = job
    parts = [n for n in L.PARTS if L.half(n) == side and n not in L.EMPTY and (done or n not in L.RAISED)]
    late = {"CAN bar", "shelf"}
    bolts = [b for b in K.bolts() if b[0] == side and (done or b[5] not in ("CAN bar", "mcp", "fob clamp"))]
    solids = [(meshed(K.load(f"{side} half")), PLASTIC)]
    for n in parts:
        solids += [(meshed(s), COLOUR[L.kind(n)]) for label, s, _ in C.placed(n) if "marker" not in label and "wire" not in label and "allowance" not in label and not (n == "waveshare" and label.endswith(("rest", "envelope"))) or label.startswith("mcp screw")]
    solids += [(meshed(K.load(n)), holder(n)) for n, b in K.BUILD.items() if b[2] == side and n not in ("front half", "rear half", "antenna block") and (done or n not in late)]
    solids += [(meshed(s), colour) for _, s, colour in C.antenna_leads() if side == "front"]
    solids += [(meshed(K.rod(x, y, seat, seat + 3, 5.4).val()), STEEL) for _, x, y, seat, _, _ in bolts]
    names = {n: ((e[0] + e[3]) / 2, (e[1] + e[4]) / 2) for n, e in ((n, L.envelope(n)) for n in parts)}
    img, d = page(view(solids), f"{'Front' if side == 'front' else 'Rear'} half, looking into it",
                  ("Held against the knee plate. Clamps are pink" + (", supports are yellow." if L.BOARD == "waveshare" else ".")) if side == "front" else "With the CAN boards and the shelf on." if done else
                  "Faces the engine. Clamps are pink. The fob clamp's two bolts come later, with the shelf.", 110)
    for n, (x, y) in names.items():
        if done and n == "fob" or done and n in ("relay3", "relay4"):
            continue                       # under the shelf and the CAN boards
        x, y = x + {"can1": 5, "can2": 5}.get(n, 0), y + {"fob": 3}.get(n, 0)      # clear of a bolt and the bar
        tag(d, spot(x, y), NAMES[n], 28)
    if side == "front" and L.BOARD == "lilygo":
        tag(d, spot(16.5, 14), "Empty", 26)
    if side == "front" and L.BOARD == "waveshare":
        for at, words in (((150, 3.5), "Antenna leads"), ((149, 34.6), "Right clamp"), ((21, 13.2), "Left clamp"), ((20, 24), "Left support")):
            tag(d, spot(*at), words, 24)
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
    """The front half's lower part from above and in front, with everything that holds the Waveshare board pulled apart upward."""
    tilt, cell, deep = np.radians(48), .11, 46
    layers = [(0, [("front half", PLASTIC)]), (34, [(n, SUPPORT) for n in K.BUILD if "support" in n]), (66, []), (92, [(n, CLAMP) for n in K.BUILD if n.startswith("waveshare clamp")])]
    solids = []
    for lift, names in layers:
        for n, colour in names:
            shape = K.load(n)
            solids.append((shape.intersect(K.box(-1, -1, -1, L.WIDTH + 1, deep, 60).val()) if n == "front half" else shape, colour, lift))
    solids += [(s, COLOUR["waveshare"] if "PCB" in n else c, 66) for n, s, c in C.placed("waveshare") if not any(w in n for w in ("allowance", "envelope", "rest"))]
    held = [b for b in K.bolts() if b[5].startswith("controller")]
    solids += [(K.rod(x, y, seat - long, seat, 3).union(K.rod(x, y, seat, seat + 3.1, 5.4)).val(), STEEL, 116) for _, x, y, seat, long, _ in held]
    c, s = np.cos(tilt), np.sin(tilt)

    def flat(x, y, z):
        return x + 3, y * c + z * s + 2, z * c - y * s

    meshes = []
    for shape, _, lift in solids:
        m = meshed(shape)
        meshes.append(trimesh.Trimesh(np.c_[flat(*(m.vertices + (0, 0, lift)).T)], m.faces, process=False))
    high, top = raster(meshes, L.WIDTH + 6, 138, cell)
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
    d.text((EDGE, 22), "How the Waveshare board goes in", font=font(38, True), fill=INK)
    d.text((EDGE, 68), "Pulled apart. The USB hole faces you. Everything goes straight down, from 1 to 3.", font=font(27), fill=SOFT)

    def at(x, y, z):
        u, v, _ = flat(x, y, z)
        return EDGE + u / cell, HEAD + body.height - v / cell

    for _, x, y, seat, long, _ in held:
        px, py = at(x, y, seat + 116 + 3)
        d.ellipse((px - 74, py - 16, px - 30, py + 28), fill=BOLT[long], outline="white", width=3)
        d.text((px - 52, py + 6), str(long), font=font(25, True), fill="white", anchor="mm")
    for x, y in L.SUPPORT_BOLTS:
        arrow(d, at(151, y, 34 + 17), (1, 0), "#c1361c")
    d.text(at(151, 19.3, 34 + 17), "2 nuts", font=font(26, True), fill="#c1361c", anchor="lm")
    for where, words in (((58, 24, 34 + 12), "1  Supports"), ((79, 21, 66 + 24), "2  Board, parts side down"), ((79, 21, 92 + 26), "3  Clamps and bolts"), ((66, 24, 4), "Front half")):
        tag(d, at(*where), words, 30)
    for where, words in (((22, 22, 34 + 17), "Left"), ((145, 20, 34 + 22), "Right"), ((24, 13, 92 + 28), "Left"), ((150, 33, 92 + 27), "Right"), ((40, 21, 66 + 24), "WiFi end"), ((123, 21, 66 + 24), "Modem end")):
        tag(d, at(*where), words, 24, bold=False)
    img.save(OUT / "board-goes-in.png")
    return "board goes in"


# what each hole of the Waveshare board gets. A new wire: True
HOLES = {
    "3V3": ("3.3 V, from logic A2", False), "GND": ("Ground, from logic A17", False), "IO4": ("KILL, from logic W13", False), "IO5": ("Cabin sensor, from logic V16", False),
    "IO6": ("Heartbeat, from logic A7", False), "IO7": ("MCP2515, SO", True), "IO8": ("START sense, from logic D10", False), "IO9": ("Brake sense, from logic I15", False),
    "IO10": ("Battery sense, from power D7", False), "IO11": ("Engine CAN board, TX", True), "IO12": ("MCP2515, SI", True), "IO13": ("Engine CAN board, RX", True),
    "IO14": ("MCP2515, SCK", True), "5V": ("5 V, from power E12", False), "GNDb": ("Ground, from power W9", False),
    "IO41": ("MCP2515, CS", True), "IO39": ("CAN switch, from logic X8", False), "IO42": ("SDA, from logic O15", False), "IO1": ("SCL, from logic O14", False),
}


def holes():
    """The Waveshare board's two rows of holes, parts side facing the reader and WiFi end up, with what goes where."""
    pitch, left, right, top = 50, 640, 1150, 330
    moved, new, none = "#0b6fb8", "#b4530a", "#9aa4ac"
    img = Image.new("RGB", (1790, top + 19 * pitch + 160), "white")
    d = ImageDraw.Draw(img)
    d.text((EDGE, 22), "The holes of the Waveshare board", font=font(38, True), fill=INK)
    d.text((EDGE, 68), "Parts side facing you, WiFi end up. The names are printed beside the holes. Gray holes stay empty.", font=font(27), fill=SOFT)
    x = EDGE
    for colour, words in ((moved, "13 wires that move from the old board"), (new, "6 new wires")):
        d.rectangle((x, 118, x + 28, 146), fill=colour)
        d.text((x + 40, 132), words, font=font(27), fill=INK, anchor="lm")
        x += 90 + int(d.textlength(words, font=font(27)))
    d.rounded_rectangle((left - 40, 190, right + 40, img.height - 30), 40, fill="#dbe8f4", outline=LINE, width=3)
    d.rectangle((left - 43, img.height - 70, right + 43, img.height), fill="white")
    d.text(((left + right) / 2, 235), "WiFi antenna", font=font(26), fill=SOFT, anchor="mm")
    d.text(((left + right) / 2, img.height - 145), "USB-C is further down,", font=font(26), fill=SOFT, anchor="mm")
    d.text(((left + right) / 2, img.height - 108), "on the right edge", font=font(26), fill=SOFT, anchor="mm")
    for row, x, side in ((reach.WAVE_LEFT, left, -1), (reach.WAVE_RIGHT, right, 1)):
        for i, name in enumerate(row):
            y = top + i * pitch
            words, fresh = HOLES.get(name, ("", False))
            colour = none if not words else new if fresh else moved
            d.ellipse((x - 15, y - 15, x + 15, y + 15), fill="white", outline=colour, width=8 if words else 4)
            label = name.rstrip("bcd") if name.startswith(("GND", "3V3")) else name
            d.text((x - side * 28, y), label, font=font(27, bool(words)), fill=INK if words else SOFT, anchor="lm" if side < 0 else "rm")
            if words:
                d.line((x + side * 18, y, x + side * 62, y), fill=colour, width=5)
                d.text((x + side * 72, y), words, font=font(28, True), fill=colour, anchor="rm" if side < 0 else "lm")
    img.save(OUT / "waveshare-holes.png")
    return "holes"


def can_boards():
    """The two small CAN boards on the relay clamp: from above without the bar, and cut through the engine board with it."""
    cell, (x0, wide) = .06, (2, 72)
    clamp, behind = (K.load("relay clamp"), CLAMP), K.box(-5, 18, 0, 90, 60, 60).val()          # what lies behind the cut
    foam = (K.box(L.BAR_BOLT[0] - 5, 12.6, L.PARTS["can1"][3] + 3.35, L.BAR_BOLT[0] + 5, 36, L.BAR[0]).val(), "#4d5963")
    boards = [(s, "#8a86d6" if "PCB" in n else c) for b in ("can1", "can2") for n, s, c in C.placed(b) if "wires" not in n]
    frames = []
    for items, side in ((([clamp, *boards]), False), ([(s.intersect(behind), c) for s, c in (clamp, *boards, foam, (K.load("CAN bar"), "#d0606a")) if s.BoundingBox().ymax > 18.1], True)):
        meshes, colours = [], []
        for shape, colour in items:
            m = meshed(shape)
            v = m.vertices
            v = np.c_[v[:, 0] - x0, v[:, 2] - 26, 60 - v[:, 1]] if side else np.c_[v[:, 0] - x0, v[:, 1] - 3, v[:, 2]]
            m = trimesh.Trimesh(v, m.faces, process=False)
            if m.volume < 0:
                m.invert()
            meshes.append(m)
            colours.append(colour)
        high, top = raster(meshes, wide, 19 if side else 42, cell)
        out = np.full((*top.shape, 3), 255.0)
        for n, colour in enumerate(colours):
            out[top == n] = rgb(colour)
        z = np.where(top < 0, -20, high)
        edge = np.zeros(top.shape, bool)
        edge[1:] |= (abs(np.diff(z, axis=0)) > .3) | (np.diff(top, axis=0) != 0)
        edge[:, 1:] |= (abs(np.diff(z, axis=1)) > .3) | (np.diff(top, axis=1) != 0)
        out[edge] = rgb(LINE)
        frames.append(Image.fromarray(out.astype("uint8")[::-1]))
    a, b = frames
    img = Image.new("RGB", (a.width + 470, a.height + b.height + 270), "white")
    d = ImageDraw.Draw(img)
    img.paste(a, (EDGE, 150))
    img.paste(b, (EDGE, 230 + a.height))
    d.text((EDGE, 22), "The two CAN boards on the relay clamp", font=font(38, True), fill=INK)
    d.text((EDGE, 84), "From above, before the bar goes on", font=font(29), fill=SOFT)
    d.text((EDGE, 170 + a.height), "Cut through the engine board, with the bar bolted down", font=font(29), fill=SOFT)
    right = EDGE + a.width + 24

    def at(x, y):
        return EDGE + (x - x0) / cell, 150 + (45 - y) / cell

    def side_at(x, z):
        return EDGE + (x - x0) / cell, 230 + a.height + (45 - z) / cell

    for tip, words in ((at(66, 31), "Body board"), (at(66, 18), "Engine board"), (at(58.3, 40.5), "Window for the bar"), (at(53, 8), "Post, one M3 × 12"),
                       (side_at(53.3, 38.6), "Bar"), (side_at(53.3, 35.6), "Foam on the chip"), (side_at(66, 32.6), "Board"), (side_at(71, 29), "Relay clamp")):
        d.line((*tip, right - 10, tip[1]), fill=LINE, width=3)
        d.text((right, tip[1]), words, font=font(29, True), fill=INK, anchor="lm")
    x, y = at(37.6, 0)
    for z, words in ((30.8, "3.3 V, GND, RX, TX"), (17.8, "3.3 V, GND, RX, TX")):
        d.text((x - 16, at(0, z)[1]), words, font=font(27, True), fill=INK, anchor="rm")
    d.text((at(62.3, 0)[0], at(0, 24.3)[1]), "CANH, CANL", font=font(24, True), fill=INK, anchor="mm")
    img.save(OUT / "can-boards.png")
    return "can boards"


def bed(number):
    """One print bed from above."""
    import plates
    return view([(m, "#6fa3bd") for _, m in plates.laid_out(number)], plates.BED, plates.BED).resize((720, 720))


BEDS = {1: ("Printer 1: front half", "4 h 51 min, 146 g"), 2: ("Printer 2: rear half", "4 h 31 min, 134 g"),
        3: ("Printer 3: spacers, antenna block", "1 h 31 min, 42 g"), 4: ("Printer 4: clamps", "1 h 27 min, 40 g")}


def beds(pictures):
    img = Image.new("RGB", (1530, 1680), "white")
    d = ImageDraw.Draw(img)
    for (title, line), picture, (x, y) in zip(BEDS.values(), pictures, ((30, 90), (780, 90), (30, 920), (780, 920))):
        img.paste(picture, (x, y))
        d.rectangle((x, y, x + 720, y + 720), outline="#8a939a", width=2)
        d.text((x, y - 74), title, font=font(32, True), fill=INK)
        d.text((x, y - 36), line, font=font(26), fill=SOFT)
    img.save(OUT / "four-beds.png")


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    with ProcessPoolExecutor(2) as pool:
        jobs = [pool.submit(nuts, "front"), pool.submit(nuts, "rear"), *(pool.submit(filled, j) for j in (("front", True), ("rear", False), ("rear", True))), pool.submit(can_boards)]
        if L.BOARD == "waveshare":
            jobs += [pool.submit(goes_in), pool.submit(holes)]
        else:
            beds(list(pool.map(bed, BEDS)))
        print(*(j.result() for j in jobs))
