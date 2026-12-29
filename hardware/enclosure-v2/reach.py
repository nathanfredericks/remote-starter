"""Do the soldered wires reach, with the case closed and at every angle while it opens?

Each wire as it was found on the finished boards (MEASUREMENTS.md), hole to hole in a straight line, against the shortest
wire seen between those two boards. The halves open like a book, along the bottom or the left edge. Run it for a report.
"""
from math import cos, dist, radians, sin

import components as C
import layout as L

PITCH, COL_A, ROW_18 = 2.54, 5.68, 3.41     # first hole from the board's edges
USED = 1.0                                  # share of the shortest wire that a straight line may use
VSYS_EDGE = "VSYS GND IO21 IO47 IO48 IO45 IO0 IO35 IO36 IO37 RXD TXD IO2 IO1 DC1 DC1b".split()       # from USB-C to the header end
USB_EDGE = "DC5 GNDb IO14 IO13 IO12 IO11 IO10 IO9 IO46 IO3 IO8 IO18 IO17 IO16 GNDc DC1c".split()
WAVE_LEFT = "3V3 3V3b GND IO4 IO5 IO6 IO46 IO15 IO16 IO7 IO8 IO9 IO10 IO11 IO12 IO13 IO14 5V GNDb".split()      # from the WiFi end
WAVE_RIGHT = "GNDc TXD RXD IO41 IO40 IO39 IO45 IO2 IO42 IO1 IO21 IO3 IO19 IO20 IO0 RX1 TX1 VBAT GNDd".split()            # on the USB side
MCP_PINS = "VCC GND CS SO SI SCK INT".split()

CONTROLLER_WIRES = {
    "lilygo": [
        ("logic", "tsim", 105, "A7-IO21 D10-IO8 I15-IO9 O14-IO1 O15-IO2 W13-IO48 X8-RXD V16-IO16 A2-DC1"),
        ("logic", "can1", 200, "J17-in V11-in"), ("tsim", "can1", 200, "IO11-in IO13-in"),         # new wires, 200 long
        ("logic", "mcp", 110, "F17-GND W11-VCC"), ("tsim", "mcp", 130, "IO47-CS IO18-SO IO17-SI IO14-SCK"),
        ("tsim", "power", 125, "5V-E12 IO10-D7 GNDb-W9"),
    ],
    "waveshare": [                          # the old wires of the T-SIM, moved over, and new ones, 200 long, for the CAN boards and the MCP2515
        ("logic", "waveshare", 105, "A2-3V3 A17-GND A7-IO6 D10-IO8 I15-IO9 O14-IO1 O15-IO42 W13-IO4 X8-IO39 V16-IO5"),
        ("logic", "can1", 200, "J17-in W10-in"), ("waveshare", "can1", 200, "IO11-in IO13-in"),
        ("logic", "mcp", 200, "F17-GND W11-VCC"), ("waveshare", "mcp", 200, "IO41-CS IO7-SO IO12-SI IO14-SCK"),
        ("waveshare", "power", 125, "5V-E12 IO10-D7 GNDb-W9"),
    ],
}
WIRES = [                                   # boards, shortest path seen, pairs of holes
    # 85 is a guess on the short side: the blue one measures 170 to 260, the other nine cannot be followed in the photos
    ("logic", "driver", 85, "T10-A7 T9-F7 T8-K7 T7-P7 T6-U7 T5-D16 T4-I16 O3-N16 O7-S16 M18-W10"),
    *CONTROLLER_WIRES[L.BOARD],
    ("logic", "can2", 200, "J17-in V11-in"), ("mcp", "can2", 200, "SO-in"),
    ("power", "buck", 140, "X2-in X9-in X12-out"),
    ("power", "relays", 135, "S2-RUN T2-ACC U2-M V2-START"), ("driver", "relays", 190, "B2-M G2-RUN L1-ACC Q2-START"),
    ("logic", "fob", 150, "U6-wires W17-wires"), ("driver", "fob", 200, "E11-wires J11-wires O11-wires T11-wires"),
    ("power", "can1", 200, "A13-bus"), ("power", "can2", 200, "A10-bus"),       # from the OBD cable
]


def joint(board, name):
    """Where a wire is soldered, in the frame of its half. Good to a few mm on the small boards."""
    if board == "relays":
        x0, _, z0, x1, y1, _ = L.envelope(f"relay{L.RELAYS.index(name) + 1}")
        return (x0 + x1) / 2, y1 + 8, z0 + 17.5
    x0, y0, _, x1, y1, _ = L.envelope(board)
    turn, z = L.PARTS[board][2:]
    if board in ("logic", "driver", "power"):
        c, r = COL_A + PITCH * (ord(name[0]) - 65), ROW_18 + PITCH * (18 - int(name[1:]))
        return {90: (x0 + c, y0 + r), -90: (x1 - c, y1 - r), 180: (x1 - r, y0 + c), 0: (x0 + r, y1 - c)}[turn] + (z + 1.6,)
    if board == "tsim":
        middle = (y0 + y1) / 2
        if name == "5V":
            return x1 - 63.5, middle - 11, z + 1.6
        row, y = (VSYS_EDGE, middle + 15.1) if name in VSYS_EDGE else (USB_EDGE, middle - 15.1)
        return x1 - 67 - PITCH * row.index(name), y, z + 1.6
    if board == "waveshare":                # wires go in from its underside, which faces up
        row = WAVE_LEFT if name in WAVE_LEFT else WAVE_RIGHT
        return L.to_case(board, C.WAVE_ROWS[row is WAVE_RIGHT], C.WAVE_PIN_1 - PITCH * row.index(name), 0)
    if board == "buck":
        return x0 + 2 if name == "in" else x1 - 2, y1 - 3, z + 10
    if board == "fob":
        return x0 + 17, y1, z + 1
    if board == "mcp":
        return x0 + 1.3, y0 + 13.8 + (3 - MCP_PINS.index(name)) * PITCH, z + 1.6
    return x0 + 1.3 if name == "in" else x1 - 4, (y0 + y1) / 2, z + 1.6           # a small CAN board


def opened(p, angle, edge):
    """A point of the rear half in the front half's frame, with the case opened by angle about one edge."""
    x, y, z = L.WIDTH - p[0], p[1], 2 * L.RIM - p[2] - L.RIM
    c, s = cos(radians(angle)), sin(radians(angle))
    if edge == "bottom":
        return x, y * c - z * s, L.RIM + y * s + z * c
    return x * c - z * s, y, L.RIM + x * s + z * c


def stretch(angle=0, edge="bottom"):
    """[(share of the wire used, straight line, wire, name)], worst first."""
    out = []
    for a, b, length, pairs in WIRES:
        for pair in pairs.split():
            i, j = pair.split("-")
            p, q = joint(a, i), joint(b, j)
            sides = [L.half(n) if n != "relays" else "rear" for n in (a, b)]
            if sides[0] != sides[1]:
                p, q = [opened(v, angle, edge) if side == "rear" else v for v, side in ((p, sides[0]), (q, sides[1]))]
            d = dist(p, q)
            out.append((d / length, d, length, f"{a} {i} to {b} {j}"))
    return sorted(out, reverse=True)


def widest(edge):
    """How far the case can open about this edge before a wire is stretched."""
    angle = 0
    while angle < 180 and stretch(angle + 5, edge)[0][0] <= USED:
        angle += 5
    return angle


if __name__ == "__main__":
    for title, angle in (("closed", 0), ("open at a right angle, bottom edge", 90), ("flat, bottom edge", 180)):
        print(title)
        for used, d, length, name in stretch(angle)[:5]:
            print(f"  {used:4.0%}  {d:4.0f} of {length}  {name}")
    print("opens about the bottom edge to", widest("bottom"), "degrees, about the left edge to", widest("left"))
    raise SystemExit(widest("bottom") < 180)
