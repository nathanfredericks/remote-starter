"""Solids of the case: a front half against the knee plate, a rear half, and the clamps. All positions come from layout.py.

Every part is drawn in the frame of its own half, the way it prints: outer face down, nothing overhanging.
Not for printing yet. The detailed step adds pocket tapers, labels and the final check of every measurement.

Each controller board (layout.BOARD) has its own build folder, so a check never reads the other board's parts.

    python concept.py [name ...]    builds the parts and checks them against the electronics
"""
from concurrent.futures import ProcessPoolExecutor
from functools import partial
from math import cos, radians
from pathlib import Path
import sys

import cadquery as cq

import components as C
import layout as L

W, F, RIM, GAP, SEAT, CAN = L.WALL, L.FLOOR, L.RIM, L.GAP, L.SEAT, L.CAN_SEAT
X, Y, COVER, RING, HOLE, STEP = L.WIDTH, L.HEIGHT, L.COVER, L.RING, L.BOLT_HOLE, L.LAYER
RIGHT, TOP = X - W, Y - W                  # inner faces of the walls
STOP = SEAT + 1.0                          # stops beside a perfboard end below its top face
CLAMP_AT = 26.6                            # top of the posts beside the relay clamp, below the relays so that the clamp presses on them
OUT = Path(__file__).with_name("build") / {"lilygo": "concept", "waveshare": "concept-waveshare"}[L.BOARD]


def box(x0, y0, z0, x1, y1, z1):
    return cq.Workplane().box(x1 - x0, y1 - y0, z1 - z0, centered=False).translate((x0, y0, z0))


def rod(x, y, z0, z1, d):
    return cq.Workplane().circle(d / 2).extrude(z1 - z0).translate((x, y, z0))


def nut_slot(name, x, y, top=L.LOW_NUT, way=None, high=L.POCKET_H):
    """Slot for a nut that slides in from the side (layout.nut_way). It ends in a point, so the nut stops under its bolt hole.
    The next two layers leave a strip, then a square, so that they bridge the slot in straight lines."""
    (dx, dy), long = way or L.nut_way(name, x, y)
    half, r = L.POCKET_AF / 2, HOLE / 2
    room = cq.Workplane().polygon(6, L.POCKET_AF / cos(radians(30))).extrude(high).rotate((0, 0, 0), (0, 0, 1), 0 if dx else 30)
    a, b = sorted((0, dx * long)) if dx else (-half, half), sorted((0, dy * long)) if dy else (-half, half)
    room = room.union(box(a[0], b[0], 0, a[1], b[1], high))
    a, b = (r, half) if dx else (half, r)
    room = room.union(box(-a, -b, high, a, b, high + STEP)).union(box(-r, -r, high, r, r, high + 2 * STEP))
    return room.translate((x, y, top - high))


def head_recess(x, y, z0, z1, d, reach):
    """Sunk bolt head with the hole going on above it. Two layers narrow in straight lines, so the roof prints without support."""
    r = HOLE / 2
    return [rod(x, y, z0, z1, d), box(x - r, y - r, z1, x + r, y + r, z1 + 2 * STEP),
            rod(x, y, z1, z1 + STEP, d).intersect(box(x - r, y - reach, z0, x + r, y + reach, z1 + 1))]


def joined(solids, cuts=()):
    out = solids[0]
    for s in solids[1:]:
        out = out.union(s)
    for c in cuts:
        out = out.cut(c)
    return out


def shell():
    return box(0, 0, 0, X, Y, RIM).edges("|Z").fillet(5).cut(box(W, W, F, RIGHT, TOP, RIM + 1))


def corner(x, y, half=RING):
    """Solid column round a corner bolt."""
    a, b = L.JOINTS[0][0] + half, 0
    return box(b if x < X / 2 else X - a, b if y < Y / 2 else Y - a, 0, a if x < X / 2 else X, a if y < Y / 2 else Y, RIM) \
        .intersect(box(0, 0, 0, X, Y, RIM).edges("|Z").fillet(5))


def low_nuts(side):
    """Solid plastic round every nut near the outer face, and the cuts for nut and bolt."""
    spots = L.low_nuts(side)
    solids = [rod(x, y, 0, z, 2 * r) for x, y in spots.values() for z, r in ((COVER, RING), (L.LOW_NUT + 1, RING + .5))]
    return solids, [c for n, (x, y) in spots.items() for c in (nut_slot(n, x, y), rod(x, y, -1, RIM + 1, HOLE))]


def opened_hole(x, y, dx, dy, z=COVER):
    """Opens a bolt hole sideways above the plastic over its nut, where the edge beside it would be thin."""
    return box(min(x, x + dx) - (HOLE / 2 if dy else 0), min(y, y + dy) - (HOLE / 2 if dx else 0), z,
               max(x, x + dx) + (HOLE / 2 if dy else 0), max(y, y + dy) + (HOLE / 2 if dx else 0), RIM + 1)


def notch(name):
    _, side, at, wide, z = L.EXITS[name]
    a, b = at - wide / 2, at + wide / 2
    return {"left": box(-1, a, z, W + 1, b, RIM + 1), "top": box(a, TOP - 1, z, b, Y + 1, RIM + 1),
            "bottom": box(a, -1, z, b, W + 1, RIM + 1)}[side]


def front_half():
    solids, cuts = low_nuts("front")
    solids = [shell(), *solids, *(corner(*j, L.HEAD_HOLE / 2 + 3) for j in L.JOINTS)]
    # Logic and driver boards: rails under their short edges, away from the solder at the corners. Stops outside the edges
    x0, y0, _, x1, y1, _ = L.envelope("logic")
    x2, _, _, x3, _, _ = L.envelope("driver")
    lo, hi, strip = y0 + 9.2, y1 - 9.2, L.BARE_STRIP - .2
    solids += [box(a, lo, 0, b, hi, SEAT) for a, b in ((W, x0 + strip), (x1 - strip, x2 + strip), (x3 - strip, RIGHT))]
    solids += [box(a, y0, 0, b, Y - 11.9, STOP) for a, b in ((W, x0 - GAP), (x3 + GAP, RIGHT))]
    solids += [box(a, 34.5, 0, a + 12, y0 - GAP, STOP) for a in (16, 100, 140)]
    solids += [box(a, y1 + GAP, 0, a + 12, TOP, STOP) for a in (20, 66, 92, 138)]
    cuts += [opened_hole(x, y, 5 if x < X / 2 else -5, 0, COVER if y < lo else SEAT) for i in (0, 1, 4, 5) for x, y in [L.CLAMPS["board"][i]]]
    # CAN board: a solid shelf, open under the soldered edge
    a, b, _, c, d, _ = L.envelope("sn")
    solids.append(box(a - 6, b - .6, 0, c + .6, d - C.SN_PADS - .5, CAN))
    # T-SIM: bare corners on solid blocks, which also stop the board's ends
    left = L.envelope("sn")[3] + .6
    a, b, _, c, d, _ = L.envelope("tsim")
    z = L.PARTS["tsim"][3]
    (hx, hy), (gx, gy) = C.TSIM_UNDER["header"], C.TSIM_UNDER["gps"]
    end = d + GAP
    solids += [box(left, W, 0, a - GAP, end, z + .8), box(c + GAP, W, 0, RIGHT, end - .3, z + .8)]
    solids.append(box(a - 1, b - .1, 0, a + hy, b + hx, z))          # not at the DC1 corner: 3.3 V solder
    for lo, hi in ((b - .1, b + gx), (d - gx, d + .1)):
        solids.append(box(c - gy, lo, 0, c + 1, hi, z))
    # Tabs that close the rear half's openings down to the cables
    for n in L.EXITS:
        if n.startswith("heavy"):
            _, _, at, wide, _ = L.EXITS[n]
            solids.append(box(RIGHT + .2, at - wide / 2 + .3, RIM - 6, X, at + wide / 2 - .3, RIM + 3.5))
    _, _, at, wide, _ = L.EXITS["power"]
    # Over the green fuse terminal this tab is short, so that the case can swing shut about its bottom edge
    lo, hi, short = X - at - wide / 2 + .3, X - at + wide / 2 - .3, X - 106.7
    tab = cq.Workplane("YZ").polyline([(0, 30), (4, 30), (5.2, 31.2), (5.2, L.TAB), (0, L.TAB)]).close().extrude(hi - short)
    solids += [tab.translate((short, 0, 0)), box(lo, 0, 30, short + 1, 4, RIM + 6)]

    x, z, w, h = L.USB
    cuts += [box(x - w / 2, -1, z - h / 2, x + w / 2, W + 3, z + h / 2),
             box(x - 5, W - 1, L.PARTS["tsim"][3], x + 12.2, W + 1, RIM + 1),        # the USB socket sticks out, the power switch up to 3
             box(a + 25, b + 5.5, 3, a + 103, b + 27.4, F + 1), notch("sense"), notch("gps")]
    for x, y in L.JOINTS:
        cuts += [*head_recess(x, y, -1, L.JOINT_SINK, L.HEAD_HOLE, Y), rod(x, y, L.JOINT_SINK, RIM + 1, HOLE)]
    return joined(solids, cuts)


def rear_half():
    solids, cuts = low_nuts("rear")
    solids = [shell(), *solids, *(corner(*j) for j in L.JOINTS)]
    # Relays: a step behind them, posts for the clamp, and lips at the bare edges of the blade face
    _, y0, _, _, y1, _ = L.envelope("relay1")
    ends = [(L.envelope(f"relay{i}")[0], L.envelope(f"relay{i}")[3]) for i in (1, 2, 3, 4)]
    y0, y1, high, lip, deep, last = y0 - GAP, y1 + GAP, 12.5, L.RELAY_LIP, L.RELAY_LIP_DEEP, ends[3][1]
    solids += [box(W, W, 0, last, y0, high), box(last + GAP, W, 0, last + 5, y1 + deep, 8.1), box(last - lip, y1, 0, last + 5, y1 + deep, 8.1)]
    solids += [box(x - RING, W, 0, x + RING, y, z) for x, _ in L.CLAMPS["relay"] for y, z in ((y0, CLAMP_AT), (6.2, CLAMP_AT + .65))]       # the clamp tips on the strip along the wall
    solids += [box(a, y1, 0, b, y1 + deep, high) for a, b in ((W, ends[0][0] + lip), *((ends[i][1] - lip, ends[i + 1][0] + lip) for i in range(3)))]
    cuts.append(box(W, y0, F - 1, last + GAP, y1, F + .01))
    cuts += [box(a + lip, y1 - 1, F - 1, b - lip, y1 + deep + .01, F + .01) for a, b in ends] + [box(W, y1 + deep, F - 1, last, 66, F + .01)]       # room under the wires on blade 30
    # The left wall ends at the deep opening for the F_BOX lead: a thick end, so that it cannot be snapped off
    _, _, at, wide, low = L.EXITS["heavy deep"]
    solids.append(box(0, 66, 0, 10, at - wide / 2, L.EXITS["heavy"][4]))
    # Power board: rails under the bare parts of its short edges, stops outside them
    a, b, _, c, d, _ = L.envelope("power")
    strip = L.BARE_STRIP - .2
    solids += [box(c - hi, W, 0, c - lo, b + strip, SEAT) for lo, hi in ((3.7, 13.3), (31.2, 40.8))]
    (p, v), (q, w) = L.EXITS["obd"][2:4], L.EXITS["power"][2:4]
    solids.append(box(p + v / 2, 0, 0, q - w / 2, b - 1, RIM))              # a strong post between the OBD and power openings
    solids += [box(a + 9.2, d - strip, 0, c - 9.2, TOP, SEAT), box(a + 1.6, W, 0, c - 31.2, b - GAP, STOP), box(a + 1.6, d + GAP, 0, c - 9.2, TOP, STOP),
               box(a - 4.4, 66, 0, a - GAP, 80, STOP)]
    cuts.append(opened_hole(*L.CLAMPS["power"][0], 0, 5))
    # Fob: ledges under its bare edges, clear of the battery clip at the lower left. Its wires leave over the top edge and the right end
    k, m, _, n, q, _ = L.envelope("fob")
    z, edge = L.PARTS["fob"][3], 1.5
    e, f, g = L.CLAMPS["fob top"][0][0] - 6.2, L.CLAMPS["fob top"][0][0] + 6.2, q + 9.2          # block under the upper clamp
    solids += [box(k + 11, W, 0, 157.4, m + edge, z), box(c + GAP, m + 11, 0, k + edge, q - 1, z), box(n - edge, m, 0, RIGHT, q, z), box(e, q - edge, 0, f, g, z)]
    solids += [box(c + GAP, W, 0, RIGHT, m - GAP, z + .6), box(c + GAP, W, 0, k - GAP, q - 1, z + .6), box(n + GAP, m - 1, 0, RIGHT, q, z + .6), box(e, q + GAP, 0, f, g, z + .6)]
    cuts += [opened_hole(x, y, 0, -5) for x, y in L.CLAMPS["fob"]] + [box(RIGHT - 1, m, z + .6, RIGHT + .8, q + 5, RIM + 1)]       # and room for the button wires
    # Buck: stands on the floor between a stop and the corner column, with a curb in front and one block for its clamp
    a, b, _, _, _, _ = L.envelope("buck")
    x, y = L.CLAMPS["buck"][0]
    solids += [box(c - 9.4, b - 1.1, 0, a - GAP, TOP, 12), box(a - 4.5, b - 4.6, 0, RIGHT, b - GAP, 9), box(x - 6.9, y - 5.6, 0, RIGHT, b - GAP, 12.5)]
    cuts += [box(x, y, -1, x + w, y + h, F + 1) for x, y, w, h in L.VENTS]
    cuts += [notch(n) for n in L.EXITS if L.EXITS[n][0] == "rear"]
    for x, y in L.JOINTS:
        cuts += [nut_slot("corner", x, y, L.RIM_NUT), rod(x, y, 27, RIM + 1, HOLE)]
    return joined(solids, cuts)


def slot(x, y, z0, z1, to, d=HOLE):
    """Bolt hole open toward one side, so no thin edge is left beside it."""
    return box(x - d / 2, min(y, to), z0, x + d / 2, max(y, to), z1).union(rod(x, y, z0, z1, d))


def relay_clamp(plain=False):
    """A plate over all four relays, bolted below them. Two small CAN boards lie in pockets on it, held down by can_bar(). Prints as drawn.
    The plain one, without the CAN boards, is in the print file of the clamps."""
    _, _, _, x1, y1, top = L.envelope("relay4")
    high, y1 = L.CLAMP_BOLT["relay"][0], y1 - .5
    solids = [box(12.6, W + .5, top, x1 - .3, y1, high), box(W + .5, 12.6, top, 14, y1, high)]
    cuts = [slot(x, y, 20, 40, 0) for x, y in L.CLAMPS["relay"]]
    if plain:
        return joined(solids, cuts)
    play, (x, y), (low, _) = .4, L.BAR_BOLT, L.BAR
    e, _, floor = L.PARTS["can1"][0], *L.PARTS["can1"][2:]
    wide, deep = L.SIZE["can"][:2]
    f, g = L.PARTS["can1"][1], L.PARTS["can2"][1] + deep          # both boards together
    # The post for the bar's bolt, and a wall with a window for its other end. The wall leans on a wide foot, and its top is bevelled so that
    # the driver board clears it while the case swings shut
    back, face = g + play, g + play + 3
    wall = cq.Workplane("YZ").polyline([(back, top), (face + 3.8, top), (face + 3.8, top + 4), (face, top + 9.5), (face, 41.15), (face - 2, 43.15), (back, 43.15)]).close()
    solids += [box(x - 5, W + .5, top, x + 5, f - .5, low), wall.extrude(20).translate((x - 10, 0, 0))]
    cuts += [box(x - 5.4, back - 1, low, x + 5.4, face + 1, 39.4), slot(x, y, 0, 60, 0), nut_slot("bar", x, y, low - 3)]
    cuts += [box(e - play, b - play, floor, e + wide + play, b + deep + play, high + .01) for b in (f, L.PARTS["can2"][1])]
    cuts += [box(e - play, f - play, 0, e + 4.2, g + play, high + .01)]                                         # room for solder under the pads
    cuts += [box(e + 14.8, b + 1, 0, e + wide - .8, b + deep - 1, floor + .01) for b in (f, L.PARTS["can2"][1])]
    return joined(solids, cuts)


def can_bar():
    """The bar across both small CAN boards, with foam between it and their chips. A tongue at one end, a bolt at the other.
    Its bolt hole is open toward the case wall, which stops the bar from sliding out."""
    (x, y), (low, top) = L.BAR_BOLT, L.BAR
    end = L.PARTS["can2"][1] + L.SIZE["can"][1] + .4
    return joined([box(x - 5, W + .5, low, x + 5, end - .4, top), box(x - 5, W + .5, low, x + 5, end + 2.8, top - 1)], [slot(x, y, 0, 60, 0)])


def board_clamp(i):
    """Bars over the short edges of the logic and driver boards: outside left, between them, outside right."""
    x0, y0, _, x1, y1, _ = L.envelope("logic")
    x2, _, _, x3, _, _ = L.envelope("driver")
    z, top, grip = L.PARTS["logic"][3] + C.PCB["logic"], L.CLAMP_BOLT["board"][0], C.TOP_STRIP - .3
    solids = [[box(W + .5, y0 + 1.3, z, x0 + 1.5, 83.4, top), box(W + .5, 58.5, z, x0 + grip, 71, top)],        # clear of the START surge part and C2
              [box(x1 - grip, 53, z, x2 + grip, y1 - 1.3, top)],
              [box(x3 - 1.2, y0 + 1.3, z, RIGHT - .5, 83.4, top), box(x3 - grip, 52, z, RIGHT - .5, 83.4, top)]][i]         # clear of the M transistor
    return joined(solids, [rod(x, y, 0, 40, HOLE) for x, y in L.CLAMPS["board"][2 * i:2 * i + 2]])


def power_clamp(i):
    """Bars over the power board's short edges. The lower one only holds the corner away from the cables."""
    a, b, _, c, d, _ = L.envelope("power")
    z, top, grip = L.PARTS["power"][3] + C.PCB["power"], L.CLAMP_BOLT["power"][0], C.TOP_STRIP - .3
    if i:
        return joined([box(a + 1.3, d - grip, z, c - 9.4, TOP - .5, top)], [rod(x, y, 0, 40, HOLE) for x, y in L.CLAMPS["power"][1:]])
    return joined([box(a + 1.3, W + .5, z, c - 35.4, b + grip, top)], [slot(*L.CLAMPS["power"][0], 0, 40, 0)])


FOB_ROOF = 25.75


def fob_clamp():
    """Holds the fob's lower edge, with a roof that keeps loose wires off its buttons. Prints on the roof."""
    k, m, _, n, q, _ = L.envelope("fob")
    z, seat, top = L.PARTS["fob"][3] + C.PCB["fob"], L.FOB_SEAT, FOB_ROOF
    solids = [box(k + 11, W + .5, z, 157.4, m + 1.3, top), box(k + 6, W + .5, z, 157.4, m - GAP, top), box(k + 1.3, W + .5, 22, 157.4, q - 1.8, top), box(157, m, 22, n - 1, q - 1.8, top)]
    return joined(solids, [c for x, y in L.CLAMPS["fob"] for c in (slot(x, y, 0, 40, 0), slot(x, y, seat, 40, 0, 6.6))])


def fob_top_clamp():
    """Holds the fob's upper edge, between its battery wires and its button wires."""
    q, (x, y) = L.envelope("fob")[4], L.CLAMPS["fob top"][0]
    z, top = L.PARTS["fob"][3] + C.PCB["fob"], L.CLAMP_BOLT["fob top"][0]
    return joined([box(x - 5.7, q - 1.3, z, x + 5.7, q + 8.7, top)], [rod(x, y, 0, 40, HOLE)])


def buck_clamp():
    """A block beside the standing buck, with an arm over its upper edge and foam between. Prints upside down."""
    _, b, _, _, _, t = L.envelope("buck")
    x, y = L.CLAMPS["buck"][0]
    top = L.CLAMP_BOLT["buck"][0]
    return joined([box(x - 6.4, y - 5.1, 12.7, 157.4, b - .7, top), box(131, y - 5.1, t + 1.2, 157.4, TOP - .5, top)], [rod(x, y, 0, 40, HOLE)])


def shelf():
    """Carries the MCP2515 above the fob. The fob clamp's two bolts hold it. Its three nuts go in from the ends, before it goes on."""
    e, f, _, _, _, _ = L.envelope("mcp")
    z, low = L.PARTS["mcp"][3], FOB_ROOF
    left, right, roof = e - .4, e + 40.6, low + 3.5
    solids = [box(left, 12.6, low, right, f + 31.5, roof), box(129, W + .5, low, 157.4, f - GAP, L.CLAMP_BOLT["fob"][0]),
              box(left, f + 23.8, low, right, f + 31.5, z), box(e + 33, 12.6, low, right, f + 9, z)]
    cuts = [rod(x, y, 0, 60, HOLE) for x, y in L.CLAMPS["fob"]]
    x, y = L.CLAMPS["fob top"][0]
    cuts.append(box(x - 3.1, y - 3.1, 0, x + 3.1, 60, low + .5))            # over the head of the bolt beside the fob
    for x, y in mcp_bolts():
        a, b = (left - 1, x) if x < e + 20 else (x, right + 1)
        way = ((-1, 0), x - a) if x < e + 20 else ((1, 0), b - x)
        cuts += [rod(x, y, 0, 60, HOLE), nut_slot("mcp", x, y, roof, way, 4.5), box(a, y - HOLE / 2, 0, b, y + HOLE / 2, 60)]
        if y > f + 20:                     # no sharp points between the hole and the edge of the strip
            cuts.append(box(min(a, x - 1.6), f + 23, roof, max(b, x + 1.6), y, 60))
    return joined(solids, cuts)


def mcp_bolts():
    """The MCP2515's holes that get a bolt. Not the VCC corner: a resistor leg, 3.3 V solder and a loose wire lie beside its hole."""
    return [h[:2] for h in C.holes("mcp")][1:]


def antenna_block():
    """A solid block behind the rear face. The LTE sticker goes on its flat back, 15 away from the case. Prints on that side."""
    x, y, long, high, thick = L.ANTENNA
    seat = -5.5                            # the head of an M3x12 from outside, in the rear half's frame
    cuts = [c for a, b in L.ANTENNA_NUTS for c in (rod(a, b, -thick - 1, 1, HOLE), *head_recess(a, b, -thick - 1, seat, L.HEAD_HOLE + .4, high))]
    return joined([box(x, y, -thick, x + long, y + high, 0).edges("|Z").fillet(3)], cuts)


def tsim_clamp(i):
    """A solid block past one end of the board, with a foot on each clear corner (not on DC1)."""
    a, b, _, c, d, _ = L.envelope("tsim")
    z, seat, top = L.PARTS["tsim"][3] + C.PCB["tsim"], L.CLAMP_BOLT["tsim"][0], 26.0
    x, y = L.CLAMPS["tsim"][i]
    if i == 0:
        fx, fy = L.TSIM_FEET["header"]
        solids = [box(L.envelope("sn")[3] + .8, b + .2, z, a - GAP, d - .1, top)]
        feet, wall = [box(a - 1, b + .2, z, a + fy, b + fx, top)], 0
    else:
        fx, fy = L.TSIM_FEET["gps"]
        solids = [box(c + GAP, 12.6, z, RIGHT - .5, d - .1, top), box(c + GAP, b + .2, z, 157.4, 13, top)]
        feet, wall = [box(c - fy, lo, z, c + 1, hi, top) for lo, hi in ((b + .2, b + fx), (d - fx, d - .1))], X
    head = box(min(x, wall), y - 3.3, seat, max(x, wall), y + 3.3, 40).union(rod(x, y, seat, 40, 6.6))
    return joined(solids + feet, [head, rod(x, y, 0, 40, HOLE)])


def open_corner(x, y):
    """A bolt hole open toward the corner column of the case, so that no thin plastic is left between the two."""
    return [rod(x, y, 0, 40, HOLE), box(0, 0, 0, x, y + HOLE / 2, 40), box(0, 0, 0, x + HOLE / 2, y, 40)]


def wave_support_left():
    """Carries the Waveshare board's WiFi end. It stands on the empty CAN shelf and reaches back over the stop of the logic board. Prints as drawn."""
    back = L.PARTS["waveshare"][3]
    face = back - C.PCB["waveshare"]
    solids = [box(12.7, 4.5, CAN, 28.2, 16.4, 17.5), box(24, 9, CAN, 28.2, 16.4, face), box(16, 16.3, CAN, 28.2, 34.2, 17.5),
              box(16, 33.2, CAN, 28.2, 39.2, face), box(16, 33.2, CAN, 23.7, 39.2, back), box(23.7, 37.2, CAN, 28.2, 39.2, back)]
    slope = cq.Workplane("YZ").polyline([(34.2, 0), (34.2, 13.4), (40.2, 19.4), (40.2, 0)]).close().extrude(40)
    return joined(solids, [slope, box(24.5, 0, 0, 30, 9, 17.6), *open_corner(*L.WAVE_BOLTS[0])])


def wave_clamp_left():
    """Holds the low corner of the WiFi end, with a lip that takes the pull of a USB plug. Prints on its Y 15.5 side, so the seat of the bolt head is a wall and hangs over nothing."""
    back, seat, top = L.PARTS["waveshare"][3], L.WAVE_BOLT[0], 28.5
    solids = [box(12.7, 4.5, 17.75, 23.7, 15.5, top), box(23.6, 4.5, back, 28, 15.5, top), box(23.6, 4.5, 22.75, 28, 6.2, top)]
    return joined(solids, [box(0, 0, seat, 19.2, 10.9, 40), *open_corner(*L.WAVE_BOLTS[0])])


def beside_leads(z0, z1):
    """Bevels in the two inner corners beside the antenna leads. They leave 3 of plastic round the nuts and bolts there."""
    corners = [(136.4, 13), (140, 13), (140, 16.2), (139.4, 16.2), (136.4, 13.4)], [(136.4, 24.4), (140, 24.4), (140, 22.4), (139.4, 22.4), (136.4, 24)]
    return [cq.Workplane().polyline(c).close().extrude(z1 - z0).translate((0, 0, z0)) for c in corners]


def wave_support_right():
    """Carries the Waveshare board's modem end and the edge beside the USB port. It stands on the floor. Prints as drawn.
    Beside the modem the rail touches only the outer 1.4 of the board: next to it are the modem's solder pads."""
    face, low = L.PARTS["waveshare"][3] - C.PCB["waveshare"], 19
    solids = [box(139.4, 4.5, F, 150.1, 34.2, face), box(136.4, 4.5, F, 150.1, 13.4, face), box(136.4, 24, F, 150.1, 34.2, face),
              box(130.1, 4.5, F, 137, 11.5, face), box(126.8, 4.5, F, 131, 11.5, low),
              box(103.5, 4.5, F, 126.9, 11.5, low), box(103.5, 4.5, F, 126.9, 7.9, face),
              box(128.1, 33.2, F, 139.5, 39.2, face), box(136.4, 30, F, 139.5, 34, face), *beside_leads(F, face)]
    cuts = [c for x, y in L.SUPPORT_BOLTS for c in (rod(x, y, 0, 40, HOLE), nut_slot("support", x, y, L.SUPPORT_NUT, ((1, 0), 150.1 - x + 1)))]
    return joined(solids, cuts)


def wave_clamp_right():
    """Holds both corners of the modem end and stops it on three sides. The antenna leads come up between its arms. Prints upside down."""
    back, seat, top, low = L.PARTS["waveshare"][3], L.WAVE_BOLT[0], L.SUPPORT_BOLT[0], 22.75
    solids = [box(154.4, 12.8, 19.5, 165.5, 39, top), box(157.2, 12.8, low, 165.5, 39, top), box(139.4, 4.5, low, 157.3, 39, top),
              box(136.4, 4.5, low, 140, 13.4, top), box(136.4, 24, low, 140, 39, top), box(134.3, 4.5, low, 137, 12, top), box(134.3, 28, low, 137, 39, top),
              box(128, 4.5, back, 134.4, 12, top), box(128, 28, back, 134.4, 39, top), box(128, 4.5, low, 134.4, 6.2, top), box(128, 37.2, low, 134.4, 39, top), *beside_leads(low, top)]
    x, y = L.WAVE_BOLTS[1]
    r = HOLE / 2
    head = box(x, y - 3.3, seat, X, y + 3.3, 40).union(rod(x, y, seat, 40, 6.6))
    steps = [box(x - r, y - 3.3, seat - STEP, x + r, y + 3.3, seat), box(x - r, y - r, seat - 2 * STEP, x + r, y + r, seat)]          # as in head_recess, the other way up
    return joined(solids, [head, *steps, *(rod(*p, 0, 40, HOLE) for p in [(x, y), *L.SUPPORT_BOLTS])])


HOLDERS = {                                # what holds the controller board
    "lilygo": {f"controller clamp, {n}": (partial(tsim_clamp, i), "clamps", "front") for i, n in enumerate(("left", "right"))},
    "waveshare": {"waveshare support, left": (wave_support_left, "clamps", "front"), "waveshare support, right": (wave_support_right, "clamps", "front"),
                  "waveshare clamp, left": (wave_clamp_left, "clamps", "front"), "waveshare clamp, right": (wave_clamp_right, "clamps", "front")},
}
BUILD = {                                  # name: (function, group, half)
    "front half": (front_half, "front", "front"), "rear half": (rear_half, "rear", "rear"),
    "relay clamp": (relay_clamp, "clamps", "rear"),
    **{f"board clamp, {n}": (partial(board_clamp, i), "clamps", "front") for i, n in enumerate(("logic", "middle", "driver"))},
    **{f"power clamp, {n}": (partial(power_clamp, i), "clamps", "rear") for i, n in enumerate(("lower", "upper"))},
    "fob clamp": (fob_clamp, "clamps", "rear"), "fob top clamp": (fob_top_clamp, "clamps", "rear"), "CAN bar": (can_bar, "clamps", "rear"), "shelf": (shelf, "clamps", "rear"), "buck clamp": (buck_clamp, "clamps", "rear"), "antenna block": (antenna_block, "clamps", "rear"),
    **HOLDERS[L.BOARD],
}


def nuts():
    """(half, x, y, underside of its slot, direction it slides in from) of every nut slot in the halves."""
    out = [(side, x, y, L.LOW_NUT - L.POCKET_H, L.nut_way(n, x, y)[0]) for side in ("front", "rear") for n, (x, y) in L.low_nuts(side).items()]
    return out + [("rear", x, y, L.RIM_NUT - L.POCKET_H, L.nut_way("corner", x, y)[0]) for x, y in L.JOINTS]


def bracket_nuts():
    """The same for the nuts in the relay clamp, the shelf and the Waveshare board's right support."""
    support = [("front", x, y, L.SUPPORT_NUT - L.POCKET_H, (1, 0)) for x, y in L.SUPPORT_BOLTS] if L.BOARD == "waveshare" else []
    return [("rear", *L.BAR_BOLT, L.BAR[0] - 3 - L.POCKET_H, (0, -1))] + [("rear", x, y, FOB_ROOF + 3.5 - L.NUT_T, (-1 if x < 143 else 1, 0)) for x, y in mcp_bolts()] + support


def fitted_nuts():
    """The same for every nut that goes into the finished case. Some printed slots stay empty."""
    empty = [L.low_nuts("front")[n] for n in L.EMPTY_SLOTS]
    return [n for n in nuts() if n[1:3] not in empty] + bracket_nuts()


def bolts():
    """(half, x, y, underside of the head, length, what it holds) of every bolt that goes in from the open side."""
    out = [("rear", *L.BAR_BOLT, L.BAR[1], 12, "CAN bar")] + [("rear", x, y, L.PARTS["mcp"][3] + C.PCB["mcp"], 8, "mcp") for x, y in mcp_bolts()]
    for kind, spots in L.CLAMPS.items():
        if kind != "tsim" or L.BOARD == "lilygo":
            out += [(L.CLAMP_SIDE[kind], x, y, *L.CLAMP_BOLT[kind], f"{kind} clamp") for x, y in spots]
    if L.BOARD == "waveshare":
        out += [("front", *p, *L.WAVE_BOLT, "controller clamp") for p in L.WAVE_BOLTS] + [("front", *p, *L.SUPPORT_BOLT, "controller support") for p in L.SUPPORT_BOLTS]
    return out


def load(name):
    return cq.Shape.importBrep(str(OUT / f"{name}.brep"))


# MCP2515 solder joints underneath, from the lower left of the board. Read off build/photos/mcp-underside-scan.jpg
MCP_SOLDER = [(0, 4.7, 2.6, 23.0), (21.2, 15.4, 24.0, 23.3), (27.9, 11.0, 31.0, 16.6), (27.1, .9, 32.8, 3.9), (34.7, 9.5, 38.2, 18.2)]


def keepouts(side):
    """[(label, solid)] that no plastic may enter: every part with its solder, and the room for the relay wires."""
    out = []
    for n in L.PARTS:
        if L.half(n) != side or n in L.EMPTY:
            continue
        x, y, _, z = L.PARTS[n]
        for label, s, _ in C.placed(n):
            if "marker" in label or "relay wire" in label or "foam" in label or label == "mcp underside envelope":
                continue
            out.append((label.replace(L.kind(n), n), s))
        if n == "mcp":
            out += [("mcp solder", box(x + a, y + b, z - 3.5, x + c, y + d, z).val()) for a, b, c, d in MCP_SOLDER]
        if n == "fob":                     # where its wires leave, from the owner's photos
            x1, y1 = L.envelope("fob")[3:5]
            out += [("fob battery wires", box(x + 13, y1 - 3, z + 1, x + 20.5, y1 + 6, z + 4).val()), ("fob button wires", box(x1 - 5, y1 - 6, z + 1, x1 + 1.5, y1 + 4, z + 4).val())]
        if L.kind(n) == "relay":
            x0, _, _, x1, face, z1 = L.envelope(n)
            room = box(x0, face, F, x1, face + L.RELAY_JOINT, z1)
            for a, b in ((x0, x0 + L.RELAY_LIP), (x1 - L.RELAY_LIP, x1)):
                room = room.cut(box(a, face, 0, b, face + L.RELAY_LIP_DEEP + .6, L.RELAY_LIP_TOP))
            out.append((f"{n} wire room", room.val()))
    # The cables as they lie in their openings: the TV coax with its joint, and the end of the OBD jacket
    _, _, at, _, z = L.EXITS["gps" if side == "front" else "obd"]
    lying = [("gps coax", 6.8, -6, 14), ("gps coax joint", 8.5, 14, 28)] if side == "front" else [("obd cable", 6.6, -6, 35)]
    out += [(n, cq.Solid.makeCylinder(d / 2, b - a, cq.Vector(at, a, z + 3.6), cq.Vector(0, 1, 0))) for n, d, a, b in lying]
    if side == "rear":
        face = L.envelope("relay1")[4] + L.RELAY_JOINT
        out.append(("room for the red joint and the bends", box(12.2, face, F, 67.4, TOP - .1, RIM).val()))
    return out


def power_parts():
    """The power board as it really is: low, but for the green terminal and two capacitors (photo reports). keepouts() has a full block."""
    x0, y0, z, x1, y1, _ = L.envelope("power")
    return [("power board", box(x0, y0, z, x1, y1, 20.5).val()), ("fuse terminal", box(108, y0 - 2, z, 119.9, 20, 33).val()),
            ("large capacitor", rod(99.4, 53.3, z, 32, 10).val()), ("small capacitor", rod(101.9, 63.4, z, 25, 6).val())]


def meet(a, b):
    p, q = a.BoundingBox(), b.BoundingBox()
    if any(getattr(p, k + "min") >= getattr(q, k + "max") or getattr(q, k + "min") >= getattr(p, k + "max") for k in "xyz"):
        return 0, None
    hit = a.intersect(b)
    v = hit.Volume()
    return v, hit.BoundingBox() if v > .05 else None


def where(b):
    return tuple(round(v, 1) for v in (b.xmin, b.xmax, b.ymin, b.ymax, b.zmin, b.zmax))


def make(name):
    """Build one part, save it, and list its overlaps with the electronics."""
    build, _, side = BUILD[name]
    shape = build().val()
    shape.exportBrep(str(OUT / f"{name}.brep"))
    b, bad = shape.BoundingBox(), []
    for label, part in keepouts(side):
        v, hit = meet(shape, part)
        if hit:
            bad.append((round(v, 1), label, where(hit)))
    return f"{name:24} {b.xlen:6.1f} {b.ylen:5.1f} {b.zlen:5.1f}  {shape.Volume() / 1000:6.1f} cm3  pieces {len(shape.Solids())}  valid {shape.isValid()}", bad


def turned(shape):
    """From the rear half's frame to the front half's, with the case closed."""
    return shape.rotate(cq.Vector(), cq.Vector(0, 1, 0), 180).translate(cq.Vector(X, 0, 2 * RIM))


def plastic_check():
    """Plastic against plastic, with the case closed."""
    parts = {n: load(n) if b[2] == "front" else turned(load(n)) for n, b in BUILD.items()}
    names = list(parts)
    bad = []
    for i, n in enumerate(names):
        for m in names[i + 1:]:
            v, hit = meet(parts[n], parts[m])
            if hit:
                bad.append((round(v, 1), n, m, where(hit)))
    return bad


def closing_check():
    """Electronics and clamps of each half against everything of the other half."""
    bad = []
    front = [(n, load(n)) for n, b in BUILD.items() if b[2] == "front"] + keepouts("front")
    rear = [(n, turned(load(n))) for n, b in BUILD.items() if b[2] == "rear"] + [(n, turned(s)) for n, s in keepouts("rear")]
    for n, a in front:
        for m, b in rear:
            if n in BUILD and m in BUILD:
                continue
            v, hit = meet(a, b)
            if hit:
                bad.append((round(v, 1), n, m, where(hit)))
    return bad


def bolt_check():
    """Heads, the key above them, and how far each thread reaches."""
    bad = []
    case = {s: [(n, load(n)) for n, b in BUILD.items() if b[2] == s] for s in ("front", "rear")}
    low = L.LOW_NUT - L.POCKET_H
    for side, x, y, seat, size, what in bolts():
        dia, high = L.HEAD[L.KIT[size]]
        head, key = rod(x, y, seat + .05, seat + high, dia + .6).val(), rod(x, y, seat + high, RIM + 20, 4.4).val()
        # The shelf with its board goes on last, but for its own bolts. Cables come after the bolts
        later = ("gps", "obd") if what in ("mcp", "fob clamp") else ("gps", "obd", "mcp", "shelf")
        for n, s in [k for k in case[side] + keepouts(side) if not k[0].startswith((L.kind(what), *later)) and (what, k[0]) != ("mcp", "shelf")]:
            for tool, t in (("head", head), ("key", key)):
                v, hit = meet(s, t)
                if hit:
                    bad.append((round(v, 2), what, tool, n, where(hit)))
        floor, nut = {"CAN bar": (L.envelope("relay4")[5] + .5, bracket_nuts()[0][3]), "mcp": (FOB_ROOF + .5, bracket_nuts()[1][3]),
                      "controller support": (F + .5, L.SUPPORT_NUT - L.POCKET_H)}.get(what, (0, low))
        if not floor <= seat - size <= nut - .2:
            bad.append((what, "thread ends at", round(seat - size, 2)))
    tip = 2 * RIM - L.JOINT_SINK - 30      # corner bolts, in the rear half's frame
    if not 27.5 <= tip <= L.RIM_NUT - L.POCKET_H - .5:
        bad.append(("corner bolts end at", tip))
    used = {8: 0, 12: 4, 16: 0, 20: len(L.MOUNTS), 30: len(L.JOINTS)}
    for b in bolts():
        used[b[4]] += 1
    bad += [(f"M3x{n}", used[n], "needed") for n in used if used[n] > L.STOCK[L.KIT[n]]]
    return bad, used


SWING = (1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 15, 20, 30, 45, 60, 75)


def swing_at(angle):
    """The case almost shut: the front half's plastic against everything hard in the rear half, and all of the front half against
    whatever stands past the rear half's rim. The halves turn about their bottom edge at the seam."""
    bad, front = [], load("front half")
    upper = front.intersect(box(-1, -1, RIM - 8, X + 1, Y + 1, 60).val())
    low = [(n, turned(s)) for n, s in keepouts("rear") + power_parts() if not any(w in n for w in ("room", "wires", "cable", "power component"))]
    high = [(n, turned(load(n))) for n in ("relay clamp", "CAN bar", "shelf")] + [(n, s) for n, s in low if n.startswith(("can", "mcp"))]
    high += [(f"bolt of {b[5]}", turned(rod(b[1], b[2], b[3], b[3] + 3.1, 5.4).val())) for b in bolts() if b[3] > 30]
    whole = [(n, load(n)) for n, b in BUILD.items() if b[2] == "front"] + keepouts("front")
    for moving, still in (([("front half", upper)], low), (whole, high)):
        for m, s in moving:
            tilted = s.rotate(cq.Vector(0, 0, RIM), cq.Vector(1, 0, RIM), -angle)
            for n, t in still:
                v, hit = meet(tilted, t)
                if hit:
                    bad.append((angle, round(v, 1), m, n, where(hit)))
    return bad


def swing_check():
    with ProcessPoolExecutor(4) as pool:
        return [b for bad in pool.map(swing_at, SWING) for b in bad]


def drop_check():
    """Everything that sticks out of a part, moved straight up out of its half with 0.2 round it."""
    bad = []
    half = {s: load(f"{s} half") for s in ("front", "rear")}
    for n in [*L.FRONT, *L.REAR]:
        for label, s, _ in C.placed(n):
            if any(w in label for w in ("wire", "joint", "blade", "1N4007", "underside", "foam")):
                continue
            b = s.BoundingBox()
            v, hit = meet(half[L.half(n)], box(b.xmin - .2, b.ymin - .2, b.zmax - .1, b.xmax + .2, b.ymax + .2, RIM + 5).val())
            if hit:
                bad.append((round(v, 1), label, where(hit)))
    return bad


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    pick = [n for n in BUILD if not sys.argv[1:] or any(a in n for a in sys.argv[1:])]
    with ProcessPoolExecutor(4) as pool:
        for line, bad in pool.map(make, pick):
            print(line, *bad, sep="\n    ", flush=True)
        jobs = {"plastic against plastic": pool.submit(plastic_check), "closing the case": pool.submit(closing_check),
                "boards dropping straight in": pool.submit(drop_check)}
        bolt = pool.submit(bolt_check)
        for k, job in jobs.items():
            print(f"{k}:", *(job.result() or ["none in the way"]), sep="\n    ")
        bad, used = bolt.result()
        print("bolt heads, keys and threads:", *(bad or ["all fit"]), f"bolts by length {used}, nuts {len(nuts())}", sep="\n    ")
