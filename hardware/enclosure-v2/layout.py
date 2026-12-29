"""Where everything sits in the case. Every other script reads positions from here.

The case is two halves that close like a book. Each half has its own frame, mm, looking into the open half:
X right, Y up as installed, Z from its outer face (0) to its rim (36).
    front   back against the knee plate, holds the controller side. Case X = 102 - x of case_plan.py
    rear    toward the firewall, holds the 12 V side. It is turned over to close: X -> 170 - X, Z -> 72 - Z
Parts are (x, y, turn, z): lower left of the turned board, turn CCW in degrees, underside of the board.
UNCONFIRMED in components.py marks numbers that nobody has measured.

RSTART_CASE_BOARD chooses the controller board: "lilygo" (the default) or "waveshare". The printed halves are the same for both.

    python layout.py    prints clearances and fails if one is too small
"""
from itertools import combinations
from math import dist
import os

import case_plan as plan

BOARD = os.environ.get("RSTART_CASE_BOARD") or "lilygo"
CONTROLLER = {"lilygo": "tsim", "waveshare": "waveshare"}[BOARD]          # its name in every table of parts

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
LOW_NUT, RIM_NUT = 5.75, 32.75             # top of the slots: near the outer face, and in the rear half's rim. No print pauses
COVER = LOW_NUT + LAYER + MIN              # solid plastic over a low nut ends here. The first layer over the nut has a slot
RING = POCKET_AF / 2 + MIN                 # half width of the plastic round a nut
SEAT = COVER + 3.0                         # perfboards, 3 of room for solder
CAN_SEAT = 12.0                            # the CAN board, 3 of room for solder

# --- parts -----------------------------------------------------------------------
# The soldered wires decide which boards share a half (MEASUREMENTS.md). Logic and driver sit side by side, their X edges
# together. The halves open like a book along the bottom edge: reach.py checks every wire at every angle.
CONTROLLERS = {
    "tsim": (43.1, 6.1, 90, 18.5),         # LilyGO: USB edge down, GPS end right. The front half is drawn from this place for both boards
    "waveshare": (24.0, 6.5, -90, 24.1),   # parts face down, USB edge down, modem end right
}
FLIPPED = {"waveshare"}                    # lies with its parts toward the outer face
FRONT = {
    CONTROLLER: CONTROLLERS[CONTROLLER],
    "logic": (12.7, 39.7, 90, SEAT),       # row 1 up, A left
    "driver": (86.9, 39.7, -90, SEAT),     # row 18 up, A right. The clamp bolts pass between the two
    "sn": (13.45, 4.6, 180, CAN_SEAT),     # a shelf for a CAN board, printed in the front half and empty. The Waveshare board's left support stands on it
}
EMPTY = {"sn"} | (CONTROLLERS.keys() - {CONTROLLER})
EMPTY_SLOTS = {"lilygo": ("sn 1", "sn 2"), "waveshare": ("sn 1", "tsim clamp 1")}[BOARD]          # printed nut slots that get no nut
# Blades up, into the open space the stiff red joint needs. 1.5 to 2 of foam between and under them,
# squeezed to 1.2 underneath. M stays beside ACC
RELAYS = ("RUN", "START", "ACC", "M")
REAR = {
    **{f"relay{i + 1}": (4.5 + i * 17.34, 13.5, 180, 4.2) for i in range(4)},
    "power": (72.4, 9.5, 180, SEAT),       # column A down, at the opening for its cables
    "fob": (126.5, 12.6, 0, 13.5),         # battery end left, its wires leave over the top edge and the right end. Above it: room for the wire tangle
    "buck": (117.5, 84.6, 0, 4.2),         # stands on a long edge, its back to the top wall
}
RAISED = {                                 # on brackets above other parts of the rear half. They may stand past its rim
    "can1": (38.5, 12.8, 0, 31.4),         # engine bus, on the relay clamp. Pads for the logic wires left, for the bus right
    "can2": (38.5, 25.8, 0, 31.4),         # body bus
    "mcp": (123.0, 16.2, 0, 33.0),         # MCP2515 on its own shelf above the fob, header left
}
PARTS = {"tsim": CONTROLLERS["tsim"], **FRONT, **REAR, **RAISED}
SIZE = {                                   # plan size before turning, height above and below the underside
    "power": (50, 70, 20.0, 3.0), "logic": (50, 70, 13.15, 3.0),
    "driver": (50, 70, 20.85, 3.0), "buck": (40, 6.9, 20.0, 0.0),      # the buck stands: 1.0 of solder, 5.36, some air
    "sn": (15.37, 13.5, 3.0, 2.5), "mcp": (39.47, 27.59, 11.0, 3.5),
    "can": (28.0, 10.0, 10.1, 2.0),        # SN65HVD230 with screw terminal and header taken off (seller's sizes). The yellow pins are the tallest
    "fob": (37.51, 28.95, 7.97, 3.0), "tsim": (32.9, 110.5, 7.44, 15.0),
    "waveshare": (30.46, 110.02, 5.1, 3.5),        # without camera and battery holder
    "relay": (15.34, 25.42, 23.2, 1.2),
}
BARE_STRIP = 4.0                           # bare pads under the short edges of a perfboard
F2_TERMINAL = (2.5, 14.2, 2.0)             # from the row 18 edge, and how far it hangs over column A's edge
# Bars hold the three perfboards by their bare short edges: the corner holes are too small for M3 and have solder beside them
RELAY_JOINT = 26.5                         # the longest sleeve on a blade (START 87), from the photos. Then the wire bends
RELAY_WIRE = HEIGHT - WALL - 38.92         # blade face to the top wall, 78.5 from the back of the relay. The red joint needs less than 75 (owner)
RELAY_LIP, RELAY_LIP_DEEP, RELAY_LIP_TOP = 2.0, 6.0, 16.0       # the blade face is bare this far in from each side, up to this height
POWER_LOW = (15.0, 8.0)                    # rows 1 to 5 of the power board carry nothing taller than this
TSIM_FEET = {"gps": (3.3, 3.3), "header": (4.8, 4.4)}         # the only clear corners on top

# --- bolts of the case --------------------------------------------------------------
# corner bolts close the case: M3x30, heads sunk 13 into the front half, nuts in the rear rim
JOINTS = [(x, y) for x in (6.1, WIDTH - 6.1) for y in (6.1, HEIGHT - 6.1)]
JOINT_SINK, HEAD_HOLE = 13.0, 6.2
MOUNTS = [(plan.LEFT + WIDTH - x, y - plan.BOTTOM) for x, y in plan.BOLTS]       # through the plate, M3x20
SPACERS = [(7.0, 66.0), (163.0, 66.0)]     # hold the spacers on the case, M3x12
CLAMPS = {
    "tsim": [(35.5, 21.0), (160.85, 21.9)],
    "board": [(9.5, 46.0), (9.5, 56.0), (84.7, 59.0), (84.7, 74.5), (160.5, 46.0), (160.5, 56.0)],        # logic and driver
    "relay": [(18.5, 7.0), (40.0, 7.0), (63.0, 7.0)],
    "power": [(80.4, 7.0), (80.0, 85.9), (101.0, 85.9)],
    "fob": [(139.7, 9.1), (151.0, 9.1)],
    "fob top": [(152.7, 45.45)],
    "buck": [(150.8, 77.8)],
}
CLAMP_SIDE = {"tsim": "front", "board": "front", "relay": "rear", "power": "rear", "fob": "rear", "fob top": "rear", "buck": "rear"}
FOB_SEAT = 22.7                            # head seat in the fob clamp when the shelf is not on it (M3x20)
BAR_BOLT, BAR = (48.5, 7.5), (36.15, 40.15)                    # M3x12 of the bar over the two CAN boards, and the bar's faces
CLAMP_BOLT = {"tsim": (22.7, 20), "board": (18.75, 16), "relay": (32.65, 30), "power": (18.75, 16),
              "fob": (32.65, 30), "fob top": (22.7, 20), "buck": (32.65, 30)}     # head seat, length. The fob clamp's bolts also hold the shelf
# The Waveshare board's clamps: two M3x20 into printed slots (the shelf's second, the right T-SIM one), two M3x12 into nuts in the right support
WAVE_BOLTS = [(15.54, 7.28), CLAMPS["tsim"][1]]
WAVE_BOLT = (22.7, 20)
SUPPORT_BOLTS = [(142.3, 28.2), (142.3, 10.45)]
SUPPORT_BOLT, SUPPORT_NUT = (27.25, 12), 19.0                  # head seat and length, top of the nut slots
ANTENNA = (5.0, -3.5, 110.0, 20.5, 15.0)   # block behind the rear face that keeps the LTE sticker off the metal: X, Y, length, height, thickness
ANTENNA_NUTS = [(29.2, 7.0), (51.5, 7.0)]  # between the relay clamp's nuts, bolts from outside

# --- openings -----------------------------------------------------------------------
# half, wall, centre along the wall, width, lowest Z. All are open to the rim, so closing the case shuts them
EXITS = {
    "heavy": ("rear", "left", 61.75, 44.5, 27.5),          # all relay leads, the brake, START sense and bypass leads side by side
    "heavy deep": ("rear", "left", 77.75, 12.5, FLOOR),    # the end for the F_BOX lead: its stiff sleeve is 11.5 thick and must slant back toward the engine
    "power": ("rear", "bottom", 106.9, 27.2, 6.5),         # ground lead below the board, F2 leads above it
    "obd": ("rear", "bottom", 83.8, 7.6, 28.4),
    "sense": ("front", "bottom", 86.2, 7.6, 28.4),         # lies on the OBD cable, in the same gap
    "gps": ("front", "bottom", 150.0, 7.6, 28.4),          # takes the 6.8 coax, with the 1.1 LTE lead in a corner
}
TAB = 48.5                                 # the front half's tab closes the power opening down to here
USB = (94.4, 21.46, 13.2, 7.7)             # bottom wall of the front half: X, Z, width, height
VENTS = [(4.5 + 8.67 * i + 5.17, 17.0, 5.0, 18.0) for i in range(7)] + \
    [(x, y, 5.0, h) for x in (12.0, 22.0, 32.0, 42.0, 52.0, 62.0) for y, h in ((46.5, 11.0), (61.0, 23.0))]     # in the rear face: behind, between and above the relays

# --- mounting holes of the boards ------------------------------------------------
PERF_HOLE = 2.8                            # not drilled wider, so no M3


def _four(x, y, pitch_x, pitch_y):
    return [(x + i * pitch_x, y + j * pitch_y) for j in (0, 1) for i in (0, 1)]


# diameter, centres on the board. The pitch is always the measured one
_PERF = (PERF_HOLE, _four(2.50, SIZE["power"][1] - 2.05 - 65.7, 45.7, 65.7))
MOUNTING = {
    "tsim": (2.0, _four((SIZE["tsim"][0] - 27.71) / 2, 2.3, 27.71, 105.59)),
    "waveshare": (2.0, _four(2.34, 2.07, 25.78, 105.85)),
    "logic": _PERF, "driver": _PERF, "power": _PERF,
    "mcp": (3.45, _four(2.30, SIZE["mcp"][1] - 2.10 - 23.02, 35.12, 23.02)),
    "sn": (3.50, [(x, SIZE["sn"][1] - 2.68) for x in (2.38, 2.38 + 10.90)]),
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
    if name in FLIPPED:
        up, down = down, up
    return x, y, z - down, x + w, y + h, z + up


def turned(x, y, degrees):
    c, s = {0: (1, 0), 90: (0, 1), 180: (-1, 0), 270: (0, -1)}[degrees % 360]
    return x * c - y * s, x * s + y * c


def turned_on(name, x, y):
    """A point of the board, turned the way the part lies. A flipped board turns over about its X axis first."""
    return turned(x, -y if name in FLIPPED else y, PARTS[name][2])


def shift(name):
    """Move that puts the turned board's lower left at its place."""
    x, y, _, z = PARTS[name]
    w, h = SIZE[kind(name)][:2]
    corners = [turned_on(name, a, b) for a in (0, w) for b in (0, h)]
    return x - min(c[0] for c in corners), y - min(c[1] for c in corners), z


def to_case(name, x, y, z=None):
    """A point of the part, in the frame of its half."""
    dx, dy, dz = shift(name)
    x, y = turned_on(name, x, y)
    return (x + dx, y + dy) if z is None else (x + dx, y + dy, dz - z if name in FLIPPED else dz + z)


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


# Nuts slide in from the nearest outer wall. These five are too far from one, so they slide in from inside, before the boards
FROM_INSIDE = {"tsim clamp 1": (-1, 0), "board clamp 3": (-1, 0), "board clamp 4": (-1, 0), "fob top clamp 1": (0, 1), "buck clamp 1": (0, -1)}
RUN_IN = 14.0                              # length of an inside slot from the bolt, its start is a groove in the floor


def nut_way(name, x, y):
    """Where a nut's slot leads: direction as (x, y), and its length from the bolt."""
    if name in FROM_INSIDE:
        return FROM_INSIDE[name], RUN_IN
    sides, ends = [(x, (-1, 0)), (WIDTH - x, (1, 0))], [(y, (0, -1)), (HEIGHT - y, (0, 1))]
    away, way = min(sides if name == "corner" else sides + ends)
    return way, away + 1


def low_nuts(side):
    """name -> (x, y) of every nut near the outer face."""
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
    """name -> box of what reaches below the plastic over the low nuts. Of the T-SIM that is only its battery holder, whose pocket is printed."""
    out = {n: envelope(n) for n in [*FRONT, *REAR] if half(n) == side and n != "tsim" and envelope(n)[2] < COVER}
    if side == "front":
        x0, y0, z0, x1, y1, _ = envelope("tsim")
        mid = (y0 + y1) / 2
        out["battery holder"] = (x1 - 85.02, mid - 10.47, z0, x1 - 8, mid + 10.47, z0 + 15)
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
            way, _ = nut_way(n, x, y)
            walls = {(-1, 0): x, (1, 0): WIDTH - x, (0, -1): y, (0, 1): HEIGHT - y}
            need("plastic to the outside, beside the slot", min(v for k, v in walls.items() if k != way) - POCKET_AF / 2, MIN, f"{side}: {n}")
            for m, b in low_parts(side).items():
                if not n.startswith(m):
                    away = dist((x, y), (min(max(x, b[0]), b[3]), min(max(y, b[1]), b[4])))
                    need("plastic between a nut and a low part", away - GAP - POCKET_AF / 2, MIN, f"{n} to {m}")
            if side == "front":
                need("nut to a sunk head", min(dist((x, y), j) for j in JOINTS) - POCKET_AF / 3 ** .5 - HEAD_HOLE / 2, MIN, n)
    for n in RAISED:
        for m in [*REAR, *RAISED]:
            if n != m:
                need("raised part to the rest", gap(envelope(n), envelope(m)), GAP, f"{n} to {m}")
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
