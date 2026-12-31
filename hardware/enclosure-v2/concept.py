"""Solids of the case: a front half against the knee plate, a rear half, and the clamps. All positions come from layout.py.

Every part is drawn in the frame of its own half, the way it prints: outer face down, nothing overhanging.
Nuts are printed over: the print pauses at the top of their pockets (layout.PAUSE_1 and the like).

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

W, F, RIM, GAP, SEAT = L.WALL, L.FLOOR, L.RIM, L.GAP, L.SEAT
X, Y, COVER, RING, HOLE, STEP = L.WIDTH, L.HEIGHT, L.COVER, L.RING, L.BOLT_HOLE, L.LAYER
RIGHT, TOP = X - W, Y - W                  # inner faces of the walls
STOP = SEAT + 1.0                          # stops beside a perfboard end below its top face
WAVE_LEFT_AT, CLAMP_STOP = 18.25, 22.75    # tops of the blocks under the Waveshare board's two clamps
FOAM_AT = 22.8                             # underside of those clamps: 1.2 of squeezed foam over the board and over the CAN chips
CAN_RIGHT = 157.65                         # the block right of the CAN boards starts here
CLAMP_AT = 26.6                            # top of the posts beside the relay clamp, below the relays so that the clamp presses on them
OUT = Path(__file__).with_name("build") / "concept"


def box(x0, y0, z0, x1, y1, z1):
    return cq.Workplane().box(x1 - x0, y1 - y0, z1 - z0, centered=False).translate((x0, y0, z0))


def rod(x, y, z0, z1, d):
    return cq.Workplane().circle(d / 2).extrude(z1 - z0).translate((x, y, z0))


def pocket(x, y, top=L.PAUSE_1, turn=30):
    """Six-sided room for a nut. The print pauses at its top. Flats face X, or Y with turn 0.
    The next two layers leave a strip, then a square, so that they bridge the nut in straight lines."""
    room = cq.Workplane().polygon(6, L.POCKET_AF / cos(radians(30))).extrude(L.POCKET_H).rotate((0, 0, 0), (0, 0, 1), turn)
    long, r = L.POCKET_AF / 2, HOLE / 2
    a, b = (long, r) if turn else (r, long)
    room = room.union(box(-a, -b, L.POCKET_H, a, b, L.POCKET_H + STEP)).union(box(-r, -r, L.POCKET_H, r, r, L.POCKET_H + 2 * STEP))
    return room.translate((x, y, top - L.POCKET_H))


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
    """Solid plastic round every nut at the first pause, and the cuts for nut and bolt."""
    spots = L.low_nuts(side)
    solids = [rod(x, y, 0, z, 2 * r) for x, y in spots.values() for z, r in ((COVER, RING), (L.PAUSE_1 + 1, RING + .5))]
    turn = {n: 0 if n.startswith(("relay", "power", "antenna")) else 30 for n in spots}       # these sit between a wall and a part in Y
    return solids, [c for n, (x, y) in spots.items() for c in (pocket(x, y, turn=turn[n]), rod(x, y, -1, RIM + 1, HOLE))]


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
    solids += [box(a, y1 + GAP, 0, a + 12, TOP, STOP) for a in (20, 66, 92, 138)]
    cuts += [opened_hole(x, y, 5 if x < X / 2 else -5, 0, COVER if y < lo else SEAT) for i in (0, 1, 4, 5) for x, y in [L.CLAMPS["board"][i]]]
    # Waveshare board: both ends on solid blocks, between stops on all sides. A rib along its upper edge takes the push of a USB plug
    left, low, right, high = L.WAVE_ROOM
    z = L.PARTS["waveshare"][3]
    over, back = z + C.PCB["waveshare"], y0 - GAP
    solids += [box(left, high, 0, right, back, over), box(12, W, 0, 19.9, 12.4, z), box(13.1, W, 0, 19.9, high, z), box(119.8, W, 0, right, high, z),
               box(12, W, 0, 19.9, low, over), box(119.8, W, 0, right, low, over),
               box(W, 12, 0, 13.2, 33.9, WAVE_LEFT_AT), box(W, 33.9, 0, left, back, over), box(right, W, 0, 130.9, back, CLAMP_STOP)]
    # Both CAN boards: a pocket each, open under the solder at both ends and closed under the chip
    a, b, z, _, d, _ = L.envelope("can1")
    c, z = L.envelope("can2")[3], L.PARTS["can1"][3]
    solids += [box(130.8, W, 0, RIGHT, back, z + 2.25), box(CAN_RIGHT, 12, 0, RIGHT, back, CLAMP_STOP)]
    for e, g in ((a - .4, L.envelope("can1")[3] + .4), (L.envelope("can2")[0] - .4, c + .4)):
        cuts += [box(e, b - .4, z, g, d + .4, RIM), box(e, b - .4, z - 3, g, 14.3, RIM), box(e, 25.3, z - 3, g, d + .4, RIM)]
    for words, at in (("ENG", (a + 5.6, 37.2)), ("BODY", (c - 5.6, 37.2))):
        cuts.append(cq.Workplane().text(words, 4.2, .6, font="Arial", kind="bold").translate((*at, z + 1.75)))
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
             box(x - 5, W - 1, 14, x + 8, W + 1, 30), box(x + 8, W - 1, 14, x + 16.5, W + 2, L.TAB + 1),          # room for the USB socket, and for the slide switch
             notch("sense"), notch("gps")]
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
    _, _, at, wide, z = L.EXITS["obd"]
    rib = cq.Workplane("YZ").polyline([(.5, z - 1), (.5, z), (1.3, z + .8), (2.7, z + .8), (3.5, z), (3.5, z - 1)]).close().extrude(wide + 1).translate((at - wide / 2 - .5, 0, 0))
    cuts += [notch(n).cut(rib) if n == "obd" else notch(n) for n in L.EXITS if L.EXITS[n][0] == "rear"]
    for x, y in L.JOINTS:
        cuts += [pocket(x, y, L.PAUSE_2), rod(x, y, 27, RIM + 1, HOLE)]
    return joined(solids, cuts)


def slot(x, y, z0, z1, to, d=HOLE):
    """Bolt hole open toward one side, so no thin edge is left beside it."""
    return box(x - d / 2, min(y, to), z0, x + d / 2, max(y, to), z1).union(rod(x, y, z0, z1, d))


def relay_clamp():
    """A plate over all four relays, bolted below them. Prints as drawn."""
    _, _, _, x1, y1, top = L.envelope("relay4")
    high, y1 = L.CLAMP_BOLT["relay"][0], y1 - .5
    return joined([box(12.6, W + .5, top, x1 - .3, y1, high), box(W + .5, 12.6, top, 14, y1, high)], [slot(x, y, 20, 40, 0) for x, y in L.CLAMPS["relay"]])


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
    """Carries the MCP2515 above the fob, on three printed-over nuts. The fob clamp's two bolts hold it. Its upper left end reaches over
    the edge of the power board, which is low there."""
    e, f, _, _, _, _ = L.envelope("mcp")
    z, low, right = L.PARTS["mcp"][3], FOB_ROOF, RIGHT - .5
    left, roof, spots = L.POWER_FLAT[0] + .6, low + 5, mcp_bolts()
    top = [p for p in spots if p[1] > f + 20]
    reach = min(p[0] for p in top) - RING
    solids = [box(left, 12.6, low, 164.5, f + 31.4, roof), box(129, W + .5, low, 157.4, f - GAP, L.CLAMP_BOLT["fob"][0]),
              box(reach, top[0][1] - RING, low, right, f + 31.4, roof), box(reach, f + 23.5, low, right, f + 31.4, z), box(e + 33, 12.6, low, right, f + 9, z)]
    cuts = [rod(x, y, 0, 60, HOLE) for x, y in L.CLAMPS["fob"]]
    x, y = L.CLAMPS["fob top"][0]
    cuts.append(box(x - 3.1, y - 3.1, 0, x + 3.1, 60, low + .5))            # over the head of the bolt beside the fob
    cuts += [c for x, y in spots for c in (pocket(x, y, low + L.PAUSE_SMALL), rod(x, y, 0, 60, HOLE))]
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


def wave_clamp_left():
    """Holds the upper corner of the Waveshare board's modem end, with foam between. Prints upside down."""
    x, y = L.CLAMPS["wave left"][0]
    seat, top = L.CLAMP_BOLT["wave left"][0], 27.25
    solids = [box(W + .5, 12.7, WAVE_LEFT_AT + .25, 12.6, 33.4, top), box(W + .5, 28, FOAM_AT, 12.6, 36.6, top), box(12, 31.6, FOAM_AT, 18.7, 36.6, top), box(12, 17, FOAM_AT, 13.7, 28.5, top)]
    r = HOLE / 2
    steps = [box(x - r, y - 3.3, seat - STEP, x + r, y + 3.3, seat), box(x - r, y - r, seat - 2 * STEP, x + r, y + r, seat)]          # as in head_recess, the other way up
    return joined(solids, [rod(x, y, 0, 40, HOLE), rod(x, y, seat, 40, 6.6), box(0, y - 3.3, seat, x, y + 3.3, 40), box(0, y - r, 0, x, y + r, 40), *steps])


def wave_clamp_right():
    """One plate, with foam under it: both corners of the Waveshare board's WiFi end, and an arm across the chips of both CAN boards.
    The sensor cable lies in a groove in that arm, under cable_saddle(). Prints as drawn, with two printed-over nuts."""
    low, top = FOAM_AT, L.CLAMP_BOLT["wave right"][0]
    x, _, thick = L.SENSE_CABLE
    y0, y1 = 17.3, 29.3
    solids = [box(124.4, W + .5, low, 131, 39.4, top), box(119.2, W + .5, low, 125, 16.8, top), box(119.2, 32.1, low, 125, 39.4, top), box(124.4, y0, low, RIGHT - .5, y1, top)]
    half, floor = thick / 2 + .15, L.SENSE_CABLE[1] - thick / 2
    groove = box(x - half, 0, floor, x + half, 50, 40)
    for y in (20.3, 26.3):
        groove = groove.cut(cq.Workplane("YZ").polyline([(y - 1.4, floor - 1), (y - 1.4, floor), (y - .7, floor + .5), (y + .7, floor + .5), (y + 1.4, floor), (y + 1.4, floor - 1)]).close().extrude(20).translate((x - 10, 0, 0)))
    cuts = [groove, *(rod(*p, 0, 40, HOLE) for p in L.CLAMPS["wave right"] + L.SADDLE_BOLTS), *(pocket(*p, low + L.PAUSE_SMALL) for p in L.SADDLE_BOLTS)]
    return joined(solids, cuts)


def cable_saddle():
    """Presses the sensor cable into the groove of the right clamp, so that a pull never reaches the logic board."""
    (a, y), (b, _) = L.SADDLE_BOLTS
    return joined([box(a - 4.7, y - 5, 30.5, b + 4.7, y + 5, L.SADDLE_BOLT[0])], [rod(*p, 0, 40, HOLE) for p in L.SADDLE_BOLTS])


BUILD = {                                  # name: (function, group, half)
    "front half": (front_half, "front", "front"), "rear half": (rear_half, "rear", "rear"),
    "relay clamp": (relay_clamp, "clamps", "rear"),
    **{f"board clamp, {n}": (partial(board_clamp, i), "clamps", "front") for i, n in enumerate(("logic", "middle", "driver"))},
    **{f"power clamp, {n}": (partial(power_clamp, i), "clamps", "rear") for i, n in enumerate(("lower", "upper"))},
    "fob clamp": (fob_clamp, "clamps", "rear"), "fob top clamp": (fob_top_clamp, "clamps", "rear"), "shelf": (shelf, "clamps", "rear"), "buck clamp": (buck_clamp, "clamps", "rear"), "antenna block": (antenna_block, "clamps", "rear"),
    "waveshare clamp, left": (wave_clamp_left, "clamps", "front"), "waveshare clamp, right": (wave_clamp_right, "clamps", "front"),
    "cable saddle": (cable_saddle, "clamps", "front"),
}


def nuts():
    """(half, x, y, underside of its pocket) of every nut in the two halves."""
    out = [(side, x, y, L.PAUSE_1 - L.POCKET_H) for side in ("front", "rear") for x, y in L.low_nuts(side).values()]
    return out + [("rear", x, y, L.PAUSE_2 - L.POCKET_H) for x, y in L.JOINTS]


def bracket_nuts():
    """(part, x, y, underside of its pocket) of the nuts in the small parts, in the frame of their half."""
    under = L.PAUSE_SMALL - L.POCKET_H
    return [("shelf", x, y, FOB_ROOF + under) for x, y in mcp_bolts()] + [("waveshare clamp, right", x, y, FOAM_AT + under) for x, y in L.SADDLE_BOLTS]


def bolts():
    """(half, x, y, underside of the head, length, what it holds) of every bolt that goes in from the open side."""
    out = [("rear", x, y, L.PARTS["mcp"][3] + C.PCB["mcp"], 8, "mcp") for x, y in mcp_bolts()] + [("front", *p, *L.SADDLE_BOLT, "cable saddle") for p in L.SADDLE_BOLTS]
    for kind, spots in L.CLAMPS.items():
        out += [(L.CLAMP_SIDE[kind], x, y, *L.CLAMP_BOLT[kind], f"{kind} clamp") for x, y in spots]
    return out


def load(name):
    return cq.Shape.importBrep(str(OUT / f"{name}.brep"))


# MCP2515 solder joints underneath, from the lower left of the board. Read off build/photos/mcp-underside-scan.jpg
MCP_SOLDER = [(0, 4.7, 2.6, 23.0), (21.2, 15.4, 24.0, 23.3), (27.9, 11.0, 31.0, 16.6), (27.1, .9, 32.8, 3.9), (34.7, 9.5, 38.2, 18.2)]


def keepouts(side):
    """[(label, solid)] that no plastic may enter: every part with its solder, and the room for the relay wires."""
    out = []
    for n in L.PARTS:
        if L.half(n) != side:
            continue
        x, y, _, z = L.PARTS[n]
        for label, s, _ in C.placed(n):
            if "marker" in label or "relay wire" in label or "foam" in label or label == "mcp underside envelope":
                continue
            out.append((label.replace(L.kind(n), n), s))
        if n == "mcp":
            out += [("mcp solder", box(x + a, y + b, z - L.SIZE["mcp"][3], x + c, y + d, z).val()) for a, b, c, d in MCP_SOLDER]
        if n == "fob":                     # where its wires leave, from the owner's photos
            x1, y1 = L.envelope("fob")[3:5]
            out += [("fob battery wires", box(x + 13, y1 - 3, z + 1, x + 20.5, y1 + 6, z + 4).val()), ("fob button wires", box(x1 - 5, y1 - 6, z + 1, x1 + 1.5, y1 + 4, z + 4).val())]
        if L.kind(n) == "relay":
            x0, _, _, x1, face, z1 = L.envelope(n)
            room = box(x0, face, F, x1, face + L.RELAY_JOINT, z1)
            for a, b in ((x0, x0 + L.RELAY_LIP), (x1 - L.RELAY_LIP, x1)):
                room = room.cut(box(a, face, 0, b, face + L.RELAY_LIP_DEEP + .6, L.RELAY_LIP_TOP))
            out.append((f"{n} wire room", room.val()))
    # The cables as they lie in their openings: the end of the sensor cable and of the OBD jacket
    lying = [("sense cable", L.SENSE_CABLE[0], L.SENSE_CABLE[1], L.SENSE_CABLE[2] - 2, -6, 36)] if side == "front" else [("obd cable", L.EXITS["obd"][2], L.EXITS["obd"][4] + 3.7, 5.6, -6, 35)]
    out += [(n, cq.Solid.makeCylinder(d / 2, b - a, cq.Vector(x, a, z), cq.Vector(0, 1, 0))) for n, x, z, d, a, b in lying]
    if side == "front":
        out += [(n, s) for n, s, _ in C.antenna_leads()]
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
    solid = keepouts(side)
    if name == "shelf":                    # it reaches over the low edge of the power board
        solid = [k for k in solid if k[0] != "power component envelope"] + power_parts()
    for label, part in solid:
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
    low = L.PAUSE_1 - L.POCKET_H
    for side, x, y, seat, size, what in bolts():
        dia, high = L.HEAD[L.KIT[size]]
        head, key = rod(x, y, seat + .05, seat + high, dia + .6).val(), rod(x, y, seat + high, RIM + 20, 4.4).val()
        # The shelf with its board goes on last, but for its own bolts. Cables come after the bolts
        later = ("gps", "lte", "obd", "sense") if what in ("mcp", "fob clamp", "cable saddle") else ("gps", "lte", "obd", "sense", "mcp", "shelf", "cable saddle")
        for n, s in [k for k in case[side] + keepouts(side) if not k[0].startswith((L.kind(what), *later)) and (what, k[0]) != ("mcp", "shelf")]:
            for tool, t in (("head", head), ("key", key)):
                v, hit = meet(s, t)
                if hit:
                    bad.append((round(v, 2), what, tool, n, where(hit)))
        floor, nut = {"mcp": (FOB_ROOF + .4, bracket_nuts()[0][3]), "cable saddle": (FOAM_AT - .25, bracket_nuts()[-1][3])}.get(what, (0, low))
        if not floor <= seat - size <= nut - .2:
            bad.append((what, "thread ends at", round(seat - size, 2)))
    tip = 2 * RIM - L.JOINT_SINK - 30      # corner bolts, in the rear half's frame
    if not 27.5 <= tip <= L.PAUSE_2 - L.POCKET_H - .5:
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
    high = [(n, turned(load(n))) for n in ("relay clamp", "shelf")] + [(n, s) for n, s in low if n.startswith("mcp")]
    high += [(f"bolt of {b[5]}", turned(rod(b[1], b[2], b[3], b[3] + 3.1, 5.4).val())) for b in bolts() if b[0] == "rear" and b[3] > 30]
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
        print("bolt heads, keys and threads:", *(bad or ["all fit"]), f"bolts by length {used}, nuts {len(nuts()) + len(bracket_nuts())}", sep="\n    ")
