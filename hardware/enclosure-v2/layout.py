"""Where everything sits in the case. Every other script reads positions from here.

The case is two halves that close like a book. Each half has its own frame, mm, looking into the open half:
X right, Y up as installed, Z from its outer face (0) to its rim (36).
    front   back against the knee plate, holds the controller side. Case X = 102 - x of case_plan.py
    rear    toward the firewall, holds the 12 V side. It is turned over to close: X -> 170 - X, Z -> 72 - Z
Parts are (x, y, turn, z): lower left of the turned board, turn CCW in degrees, underside of the board.
UNCONFIRMED in components.py marks numbers that nobody has measured.

    python layout.py    prints clearances and fails if one is too small
"""
from itertools import combinations
from math import dist

import case_plan as plan

WIDTH, HEIGHT = plan.WIDTH, plan.HEIGHT
RIM = plan.DEPTH / 2                       # each half is 36 deep
TANGLE = 30.0                              # the owner's thickest wire tangle, pressed lightly. It lies over the logic board
WALL = FLOOR = 4.0
GAP = 0.5                                  # least air round any part
MIN = 3.0                                  # least plastic round a nut
BETWEEN = 8.0                              # least room for wires between the two halves' parts
LAYER = 0.25                               # print layers. Heights that matter are a whole number of layers

# --- nuts and bolts ------------------------------------------------------------
NUT_AF, NUT_T = 5.5, 2.3                   # owner's calipers, black kit
POCKET_AF, POCKET_H = 5.9, 2.75            # loose on purpose: nobody measured how much the printers shrink a hole. A nut cannot turn below 6.35
KIT = {8: "black", 12: "black", 16: "black", 20: "black", 30: "black"}
STOCK = {"black": 20, "button": 30}
HEAD = {"black": (5.36, 3.1), "button": (5.4, 1.5)}
BOLT_HOLE = 3.4
PAUSE_1, PAUSE_2 = 5.75, 32.75             # the print pauses here and the nuts go in. The front half only needs the first
PAUSE_SMALL = 4.25                         # the same for the small parts, from their underside
COVER = PAUSE_1 + LAYER + MIN              # solid plastic over a low nut ends here. The first layer over the nut has a slot
RING = POCKET_AF / 2 + MIN                 # half width of the plastic round a nut
SEAT = COVER + 3.0                         # perfboards, 3 of room for solder

# --- parts -----------------------------------------------------------------------
# The soldered wires decide which boards share a half (MEASUREMENTS.md). Logic and driver sit side by side, their X edges
# together. The halves open like a book along the bottom edge: reach.py checks every wire at every angle.
FRONT = {
    "waveshare": (13.5, 5.7, -90, 20.0),   # parts up, USB edge down, modem end left. Under it: room for a battery holder
    "logic": (12.7, 40.5, 90, SEAT),       # row 1 up, A left
    "driver": (86.9, 40.5, -90, SEAT),     # row 18 up, A right. The clamp bolts pass between the two
    "can1": (131.55, 5.5, -90, 18.25),     # engine bus. Pads for the logic wires up, for the bus down
    "can2": (146.1, 5.5, -90, 18.25),      # body bus
}
# Blades up, into the open space the stiff red joint needs. 1.5 to 2 of foam between and under them,
# squeezed to 1.2 underneath. M stays beside ACC
RELAYS = ("RUN", "START", "ACC", "M")
REAR = {
    **{f"relay{i + 1}": (4.5 + i * 17.34, 13.5, 180, 4.2) for i in range(4)},
    "power": (72.4, 9.5, 180, SEAT),       # column A down, at the opening for its cables
    "fob": (126.5, 12.6, 0, 13.5),         # battery end left, its wires leave over the top edge and the right end. Above it: room for the wire tangle
    "buck": (117.5, 84.6, 0, 4.2),         # stands on a long edge, its back to the top wall
}
RAISED = {                                 # on a bracket above other parts of the rear half
    "mcp": (121.4, 16.2, 0, 33.0),         # MCP2515 on its own shelf above the fob, header left
}
PARTS = {**FRONT, **REAR, **RAISED}
SIZE = {                                   # plan size before turning, height above and below the underside
    "power": (50, 70, 20.0, 3.0), "logic": (50, 70, 13.15, 3.0),
    "driver": (50, 70, 20.85, 3.0), "buck": (40, 6.9, 20.0, 0.0),      # the buck stands: 1.0 of solder, 5.36, some air
    "mcp": (39.47, 27.59, 11.0, 2.0),
    "can": (28.31, 11.15, 3.3, 2.0),       # SN65HVD230 without screw terminal, header and yellow pins. The chip is the tallest
    "fob": (37.51, 28.95, 7.97, 3.0),
    "waveshare": (30.46, 110.02, 5.1, 15.1),       # without camera, with its battery holder underneath
    "relay": (15.34, 25.42, 23.2, 1.2),
}
BARE_STRIP = 4.0                           # bare pads under the short edges of a perfboard
F2_TERMINAL = (2.5, 14.2, 2.0)             # from the row 18 edge, and how far it hangs over column A's edge
# Bars hold the three perfboards by their bare short edges: the corner holes are too small for M3 and have solder beside them
RELAY_JOINT = 26.5                         # the longest sleeve on a blade (START 87), from the photos. Then the wire bends
RELAY_WIRE = HEIGHT - WALL - 38.92         # blade face to the top wall, 78.5 from the back of the relay. The red joint needs less than 75 (owner)
RELAY_LIP, RELAY_LIP_DEEP, RELAY_LIP_TOP = 2.0, 6.0, 16.0       # the blade face is bare this far in from each side, up to this height
POWER_LOW = (15.0, 8.0)                    # rows 1 to 5 of the power board carry nothing taller than this
POWER_FLAT = (120.0, 20.5)                 # right of this X nothing on it stands higher than this Z, so the shelf may reach over it
WAVE_HOLDER = (4.9, 16.49, 25.55, 93.54)   # its battery holder, on the board
WAVE_ROOM = (12.75, 5.2, 124.25, 36.9)     # the board lies between stops here: 111.5 x 31.7 for 110.0 x 30.5

# --- bolts of the case --------------------------------------------------------------
# corner bolts close the case: M3x30, heads sunk 13 into the front half, nuts in the rear rim
JOINTS = [(x, y) for x in (6.1, WIDTH - 6.1) for y in (6.1, HEIGHT - 6.1)]
JOINT_SINK, HEAD_HOLE = 13.0, 6.2
MOUNTS = [(plan.LEFT + WIDTH - x, y - plan.BOTTOM) for x, y in plan.BOLTS]       # through the plate, M3x20
SPACERS = [(7.0, 66.0), (163.0, 66.0)]     # hold the spacers on the case, M3x12
CLAMPS = {
    "wave left": [(7.4, 21.0)],
    "wave right": [(127.5, 8.8), (127.5, 32.4), (161.7, 20.5)],           # holds both CAN boards too
    "board": [(9.5, 46.0), (9.5, 56.0), (84.7, 59.0), (84.7, 74.5), (160.5, 46.0), (160.5, 56.0)],        # logic and driver
    "relay": [(18.5, 7.0), (40.0, 7.0), (63.0, 7.0)],
    "power": [(80.4, 7.0), (80.0, 85.9), (101.0, 85.9)],
    "fob": [(139.7, 9.1), (151.0, 9.1)],
    "fob top": [(152.7, 45.45)],
    "buck": [(150.8, 77.8)],
}
CLAMP_SIDE = {"wave left": "front", "wave right": "front", "board": "front", "relay": "rear", "power": "rear", "fob": "rear", "fob top": "rear", "buck": "rear"}
FOB_SEAT = 22.7                            # head seat in the fob clamp when the shelf is not on it (M3x20)
CLAMP_BOLT = {"wave left": (22.75, 20), "wave right": (30.25, 30), "board": (18.75, 16), "relay": (32.65, 30), "power": (18.75, 16),
              "fob": (32.65, 30), "fob top": (22.7, 20), "buck": (32.65, 30)}     # head seat, length. The fob clamp's bolts also hold the shelf
# The sensor cable is clamped on top of the right clamp: bolts into nuts in that clamp, middle of the cable, its thickness
SADDLE_BOLTS, SADDLE_BOLT = [(130.3, 23.3), (148.1, 23.3)], (35.25, 12)
SENSE_CABLE = (139.2, 28.75, 5.5)          # X, Z, thickness
ANTENNA = (5.0, -3.5, 110.0, 20.5, 15.0)   # block behind the rear face that keeps the LTE sticker off the metal: X, Y, length, height, thickness
ANTENNA_NUTS = [(29.2, 7.0), (51.5, 7.0)]  # between the relay clamp's nuts, bolts from outside

# --- openings -----------------------------------------------------------------------
# half, wall, centre along the wall, width, lowest Z. All are open to the rim, so closing the case shuts them
EXITS = {
    "heavy": ("rear", "left", 61.75, 44.5, 27.5),          # all relay leads, the brake, START sense and bypass leads side by side
    "heavy deep": ("rear", "left", 77.75, 12.5, FLOOR),    # the end for the F_BOX lead: its stiff sleeve is 11.5 thick and must slant back toward the engine
    "power": ("rear", "bottom", 106.9, 27.2, 6.5),         # ground lead below the board, F2 leads above it
    "obd": ("rear", "bottom", 83.8, 7.6, 29.4),             # with a rib across it: closing the case squeezes the 6.6 jacket to 5.8
    "sense": ("front", "bottom", SENSE_CABLE[0], 6.5, 25.75),            # the cabin sensor's cable
    "gps": ("front", "bottom", 27.5, 7.6, 28.4),           # both antenna leads
}
TAB = 48.5                                 # the front half's tab closes the power opening down to here
USB = (53.12, 23.22, 16.0, 10.0)            # bottom wall of the front half: X, Z, width, height
VENTS = [(4.5 + 8.67 * i + 5.17, 17.0, 5.0, 18.0) for i in range(7)] + \
    [(x, y, 5.0, h) for x in (12.0, 22.0, 32.0, 42.0, 52.0, 62.0) for y, h in ((46.5, 11.0), (61.0, 23.0))]     # in the rear face: behind, between and above the relays

# --- mounting holes of the boards ------------------------------------------------
PERF_HOLE = 2.8                            # not drilled wider, so no M3


def _four(x, y, pitch_x, pitch_y):
    return [(x + i * pitch_x, y + j * pitch_y) for j in (0, 1) for i in (0, 1)]


# diameter, centres on the board. The pitch is always the measured one
_PERF = (PERF_HOLE, _four(2.50, SIZE["power"][1] - 2.05 - 65.7, 45.7, 65.7))
MOUNTING = {
    "waveshare": (2.0, _four(2.34, 2.07, 25.78, 105.85)),
    "logic": _PERF, "driver": _PERF, "power": _PERF,
    "mcp": (3.45, _four(2.30, SIZE["mcp"][1] - 2.10 - 23.02, 35.12, 23.02)),
}


def half(name):
    return "rear" if name in REAR or name in RAISED else "front"


def kind(name):
    return name.rstrip("1234") if name.startswith(("relay", "can")) else name


def envelope(name):
    """(x0, y0, z0, x1, y1, z1) of the part with its solder and tallest piece, in its own half."""
    x, y, turn, z = PARTS[name]
    w, h, up, down = SIZE[kind(name)]
    if turn % 180:
        w, h = h, w
    return x, y, z - down, x + w, y + h, z + up


def turned(x, y, degrees):
    c, s = {0: (1, 0), 90: (0, 1), 180: (-1, 0), 270: (0, -1)}[degrees % 360]
    return x * c - y * s, x * s + y * c


def shift(name):
    """Move that puts the turned board's lower left at its place."""
    x, y, turn, z = PARTS[name]
    w, h = SIZE[kind(name)][:2]
    corners = [turned(a, b, turn) for a in (0, w) for b in (0, h)]
    return x - min(c[0] for c in corners), y - min(c[1] for c in corners), z


def to_case(name, x, y, z=None):
    """A point of the part, in the frame of its half."""
    dx, dy, dz = shift(name)
    x, y = turned(x, y, PARTS[name][2])
    return (x + dx, y + dy) if z is None else (x + dx, y + dy, z + dz)


def holes(name):
    """[(x, y, diameter)] of every mounting hole. Empty for the buck, fob and relays."""
    dia, centres = MOUNTING.get(kind(name), (0, []))
    return [(*to_case(name, x, y), dia) for x, y in centres]


def bolt_holes(name):
    """The holes that get an M3 bolt: only those it passes through."""
    return [h for h in holes(name) if h[2] >= 3.2]


def closed(b):
    """A box of the rear half, moved to the front half's frame with the case closed."""
    x0, y0, z0, x1, y1, z1 = b
    return WIDTH - x1, y0, 2 * RIM - z1, WIDTH - x0, y1, 2 * RIM - z0


def gap(a, b):
    d = [max(b[i] - a[i + 3], a[i] - b[i + 3]) for i in range(3)]
    pos = [v for v in d if v > 0]
    return sum(v * v for v in pos) ** .5 if pos else max(d)


def low_nuts(side):
    """name -> (x, y) of every nut at the first pause."""
    out = {f"{n} {i + 1}": h[:2] for n in PARTS if half(n) == side and n not in RAISED
           for i, h in enumerate(bolt_holes(n))}
    out.update({f"{k} clamp {i + 1}": p for k in CLAMPS if CLAMP_SIDE[k] == side for i, p in enumerate(CLAMPS[k])})
    if side == "front":
        out.update({f"mount {i + 1}": p for i, p in enumerate(MOUNTS)})
        out.update({f"spacer {i + 1}": p for i, p in enumerate(SPACERS)})
    else:
        out.update({f"antenna {i + 1}": p for i, p in enumerate(ANTENNA_NUTS)})
    return out


def low_parts(side):
    """name -> box of what reaches below the plastic over the low nuts. Of the Waveshare board that is only its battery holder."""
    out = {n: envelope(n) for n in [*FRONT, *REAR] if half(n) == side and n != "waveshare" and envelope(n)[2] < COVER}
    if side == "front":
        a, b, c, d = WAVE_HOLDER
        (x0, y1), (x1, y0) = to_case("waveshare", a, b), to_case("waveshare", c, d)
        out["battery holder"] = (x0, y0, envelope("waveshare")[2], x1, y1, PARTS["waveshare"][3])
    return out


def tall_parts():
    """[(name, box)] of the rear half's parts. The power board counts as two: its low strip and the rest."""
    x0, y0, z0, x1, y1, z1 = envelope("power")
    wide, high = POWER_LOW
    return [(n, envelope(n)) for n in REAR if n != "power"] + [
        ("power's low rows", (x0, y0, z0, x0 + wide, y1, PARTS["power"][3] + 1.6 + high)), ("power", (x0 + wide, y0, z0, x1, y1, z1))]


def check():
    """[(what, value, least)] of everything closer than allowed, and the tightest of each kind."""
    bad, tight = [], {}

    def need(kind_, value, least, what):
        if value < tight.get(kind_, (1e9,))[0]:
            tight[kind_] = (value, what)
        if value < least - 1e-6:
            bad.append((what, round(value, 2), least))

    for side, parts in (("front", FRONT), ("rear", REAR)):
        env = {n: envelope(n) for n in parts}
        for (n, a), (m, b) in combinations(env.items(), 2):
            need("part to part", gap(a, b), GAP, f"{n} to {m}")
        for n, (x0, y0, z0, x1, y1, z1) in env.items():
            need("part to wall", min(x0 - WALL, WIDTH - WALL - x1, y0 - WALL, HEIGHT - WALL - y1), GAP, f"{n} to a wall")
            need("part under the rim", RIM - z1, GAP, f"{n} under the rim")
        nuts = low_nuts(side)
        for (n, a), (m, b) in combinations(nuts.items(), 2):
            need("plastic between nuts", dist(a, b) - 2 * POCKET_AF / 3 ** .5, 2.5, f"{side}: {n} to {m}")
        for n, (x, y) in nuts.items():
            need("plastic to the outside", min(x, y, WIDTH - x, HEIGHT - y) - POCKET_AF / 2, MIN, f"{side}: {n}")
            for m, b in low_parts(side).items():
                if not n.startswith(m):
                    away = dist((x, y), (min(max(x, b[0]), b[3]), min(max(y, b[1]), b[4])))
                    need("plastic between a nut and a low part", away - GAP - POCKET_AF / 2, MIN, f"{n} to {m}")
            if side == "front":
                need("nut to a sunk head", min(dist((x, y), j) for j in JOINTS) - POCKET_AF / 3 ** .5 - HEAD_HOLE / 2, MIN, n)
    for n in RAISED:
        for m in [*REAR, *RAISED]:
            if n != m:
                b = envelope(m)
                if m == "power" and envelope(n)[0] >= POWER_FLAT[0]:
                    b = (*b[:5], POWER_FLAT[1])
                need("raised part to the rest", gap(envelope(n), b), GAP, f"{n} to {m}")
    for n in FRONT:
        for m, b in tall_parts():
            a, b = envelope(n), closed(b)
            if gap((*a[:2], 0, *a[3:5], 1), (*b[:2], 0, *b[3:5], 1)) < 0:
                need("room for wires between halves", b[2] - a[5], BETWEEN, f"{n} under {m}")
    return bad, tight


if __name__ == "__main__":
    bad, tight = check()
    for k, (v, what) in tight.items():
        print(f"{k:32s} {v:5.1f}  {what}")
    print("problems:", *(bad or ["none"]), sep="\n  ")
    raise SystemExit(bool(bad))
