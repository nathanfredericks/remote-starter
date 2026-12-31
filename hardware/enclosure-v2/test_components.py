"""Check components.py and layout.py against the owner's measurements.

Run: .venv/bin/python test_components.py
The numbers are typed in again from MEASUREMENTS.md and the Waveshare board's 3D model, on purpose. Shapes are checked in the part's own frame, so a new layout keeps the tests.
"""
import unittest
from itertools import combinations, product
from math import dist

import components as c
import concept
import layout
import reach

TOL = 1e-3
# plan size, top above and depth below the board's underside
MEASURED = {
    "waveshare": (30.46, 110.02, 5.1, 15.1), "logic": (50, 70, 13.15, 3), "driver": (50, 70, 20.85, 3), "power": (50, 70, 20, 3),
    "mcp": (39.47, 27.59, 11, 2.0), "can": (28.31, 11.15, 3.3, 2.0), "buck": (40, 20, 5.36, 1), "fob": (37.51, 28.95, 2.97+5, 3),
}
THICK = {"waveshare": 1.60, "logic": 1.36, "driver": 1.36, "power": 1.36, "mcp": 1.2, "can": 1.53, "fob": 0.90}
SPACING = {
    "waveshare": (25.78, 105.85), "logic": (45.7, 65.70), "driver": (45.7, 65.70), "power": (45.7, 65.70), "mcp": (35.12, 23.02),
}
# The only solids allowed past the edge of their part: which side (index in a box) and how far
OVERHANGS = {
    "power F2 terminal allowance": (4, 2.0), "mcp screw terminal allowance": (3, 1.5),
    "waveshare USB-C shell": (3, 1.19), "waveshare switch knob allowance": (3, 2.0), "waveshare SIM card allowance": (0, .3),
}
WIRES = ("waveshare wires", "can wires")           # they stand higher than their board's envelope


# pieces of a relay's blades and wires, past its face
def blades(label):
    return label.startswith(("relay blade", "relay joint", "relay wire", "relay 1N4007"))


def box(shape):
    b = shape.BoundingBox()
    return b.xmin, b.ymin, b.zmin, b.xmax, b.ymax, b.zmax


def inside(a, b):
    return all(a[i] >= b[i]-TOL and a[i+3] <= b[i+3]+TOL for i in range(3))


def merged(boxes):
    return (*(min(b[i] for b in boxes) for i in range(3)),
            *(max(b[i] for b in boxes) for i in range(3, 6)))


def block(x0, y0, z0, x1, y1, z1):
    return c._box(x0, y0, z0, x1-x0, y1-y0, z1-z0)


class Case(unittest.TestCase):
    def near(self, a, b, msg=None, tol=TOL):
        self.assertEqual(len(a), len(b), msg)
        for p, q in zip(a, b):
            self.assertAlmostEqual(p, q, delta=tol, msg=f"{msg}: {a} is not {b}")


class Parts(Case):
    """Each part in its own frame: board from 0 to its size, underside at 0."""

    def size(self, kind):
        return (15.34, 25.42, 23.20, layout.SIZE["relay"][3]) if kind == "relay" else MEASURED[kind]

    def solid(self, kind, label):
        return {l: s for l, s, _ in c.parts(kind)}[label]

    def free(self, kind, probe):
        for label, shape, _ in c.parts(kind):
            self.assertLess(shape.intersect(probe).Volume(), 1e-3, (kind, label))

    def test_sizes(self):
        for kind, size in MEASURED.items():
            self.near(c.BUCK if kind == "buck" else layout.SIZE[kind], size, kind)
        self.near(layout.SIZE["relay"][:3], (15.34, 25.42, 23.20), "relay")

    def test_every_part_fills_its_box(self):
        for kind in (*MEASURED, "relay"):
            w, d, top, deep = self.size(kind)
            room = (0, 0, -deep, w, d, top)
            within = [box(s) for l, s, _ in c.parts(kind) if l not in (*OVERHANGS, *WIRES) and not blades(l)]
            self.near(merged(within), room, kind)
            for label, shape, _ in c.parts(kind):
                if label in OVERHANGS:
                    side, far = OVERHANGS[label]
                    more = list(room)
                    more[side] += far if side > 2 else -far
                    self.assertFalse(inside(box(shape), room), label)
                    self.assertTrue(inside(box(shape), more), label)
            if kind in THICK:
                board = box(self.solid(kind, f"{kind} PCB"))
                self.assertAlmostEqual(board[5]-board[2], THICK[kind], delta=TOL)

    def test_small_can_board(self):
        # owner: 28.31 x 11.15 x 1.53, 3.5 with the solder underneath. No screw terminal, header or yellow pins
        b = {l: box(s) for l, s, _ in c.parts("can")}
        self.near(b["can PCB"], (0, 0, 0, 28.31, 11.15, 1.53), "can")
        chip = b["can chip (unconfirmed)"]
        self.assertTrue(4 < chip[0] < chip[3] < 20)
        self.assertNotIn("can yellow pins (unconfirmed)", b)

    def test_shapes_valid(self):
        for shape in (c.bolt(8), c.nut(), c.usb_plug()):
            self.assertTrue(shape.isValid() and shape.Volume() > 0)
        for kind in (*MEASURED, "relay"):
            for label, shape, colour in c.parts(kind):
                self.assertTrue(shape.isValid() and shape.Volume() > 0, label)
                self.assertRegex(colour, r"^#[0-9A-F]{6}$")

    def test_bare_undersides(self):
        # rails go under both short edges, away from the solder at the corners
        for kind in ("power", "logic", "driver"):
            for y0, y1 in ((0, layout.BARE_STRIP), (70-layout.BARE_STRIP, 70)):
                self.free(kind, block(*((9.5, y0) if kind != "power" or y0 == 0 else (31.5, y0)), -3, 40.5, y1, 0))

    def test_waveshare_bare_places(self):
        # modem end at low Y, USB edge at high X. The clamps and supports touch the board only here
        for x0, y0, x1, y1 in ((0, 0, 4.7, 6.2), (24.8, 0, 30.46, 4.2), (28.8, 6.3, 30.46, 31.1), (0, 105.4, 4.35, 110.02), (19, 105.5, 30.46, 110.02)):
            self.free("waveshare", block(x0, y0, 1.6, x1, y1, 6))
        for y0, y1 in ((0, 7.3), (105.5, 110.02)):
            self.free("waveshare", block(0, y0, -4, 30.46, y1, 0))

    def test_relay_blades(self):
        b = {n: box(self.solid("relay", f"relay blade {n}")) for n in ("30", "87", "87a", "85", "86")}
        # they point toward low Y, 12 long. The coppers stand 6.32 across the body
        for n, (dx, dz) in {"30": (6.32, .76), "87": (6.32, .76), "87a": (.72, 4.81), "85": (.72, 4.81), "86": (.72, 4.81)}.items():
            p = b[n]
            self.near((p[1], p[4], p[3]-p[0], p[5]-p[2]), (-12, 0, dx, dz), n)
        self.near(((b["30"][2]+b["30"][5])/2,), (3.7,), "blade 30 height")
        self.near((b["30"][0], 15.34-b["30"][3]), (4.51, 4.51), "bare beside 30")
        self.assertLess(b["30"][5], b["87"][2])
        self.assertLess(b["87"][5], b["87a"][2])
        self.assertTrue(b["86"][3] < b["87a"][0] and b["87a"][3] < b["85"][0])
        lip, high = layout.RELAY_LIP, layout.RELAY_LIP_TOP-layout.PARTS["relay1"][3]
        for x0, x1 in ((0, lip), (15.34-lip, 15.34)):
            self.free("relay", block(x0, -4.6, 0, x1, 0, high))

    def test_perfboard_grid(self):
        # the far rows and columns land inside the board, at the scan's edges
        g = c.PERF_GRID
        self.assertEqual((g["columns"], g["rows"], g["column A"]), (24, 18, 5.68))
        self.near((70-g["column A"]-23*2.54, 50-g["row 18"]-17*2.54), (5.9, 2.86), "grid", .01)
        self.assertLess(layout.BARE_STRIP, g["column A"]-1)

    def test_hardware(self):
        for long in (12, 16, 20, 30):
            self.near(box(c.bolt(long)), (-2.68, -2.68, -3.1, 2.68, 2.68, long), "cap head")
        b = box(c.nut())
        self.near((b[1], b[2], b[4], b[5]), (-2.75, 0, 2.75, 2.3), "nut")


class Placed(Case):
    """The parts where the layout puts them."""

    @classmethod
    def setUpClass(cls):
        cls.parts = list(layout.PARTS)
        cls.placed = {n: c.placed(n) for n in cls.parts}

    def test_layout_has_no_problems(self):
        self.assertEqual(layout.check()[0], [])

    def test_every_wire_reaches(self):
        self.assertEqual(reach.widest("bottom"), 180)

    def test_parts_fill_their_envelopes(self):
        for name, solids in self.placed.items():
            env = layout.envelope(name)
            got = merged([box(s) for l, s, _ in solids if l not in (*OVERHANGS, *WIRES) and not blades(l)])
            self.assertTrue(inside(got, env), (name, got, env))
            if name != "buck":                 # it stands on its edge with some air behind it
                self.assertTrue(inside(env, got), (name, got, env))

    def test_no_overlaps(self):
        flat = [(n, l, s, box(s)) for n, solids in self.placed.items() for l, s, _ in solids if "relay wire" not in l]
        for (n, l, a, p), (m, k, b, q) in combinations(flat, 2):
            if {l, k} == {"power component envelope", "mcp underside envelope"}:
                continue                       # the MCP2515 reaches over the edge of the power board, which is low there (layout.POWER_FLAT)
            if layout.half(n) == layout.half(m) and all(p[i] < q[i+3]-TOL and q[i] < p[i+3]-TOL for i in range(3)):
                self.assertLess(a.intersect(b).Volume(), 1e-3, (n, l, m, k))

    def test_antenna_leads_have_room(self):
        # the leads lie in the closed case without touching plastic, a board or a bolt head of either half
        leads = c.antenna_leads()
        own = {label for label, _, _ in leads}
        front = [(n, concept.load(n)) for n, b in concept.BUILD.items() if b[2] == "front"]
        front += [k for k in concept.keepouts("front") if k[0] not in own and "antenna plug" not in k[0]]
        rear = [(n, concept.load(n)) for n, b in concept.BUILD.items() if b[2] == "rear"] + concept.keepouts("rear")
        for side, x, y, seat, _, what in concept.bolts():
            (front if side == "front" else rear).append((what, concept.rod(x, y, seat, seat+3.1, 5.4).val()))
        self.assertEqual(len(leads), 2)
        for (label, lead, _), (n, s) in product(leads, front + [(n, concept.turned(s)) for n, s in rear]):
            self.assertGreater(lead.distance(s), .2, (label, n))

    def test_holes(self):
        for name in self.parts:
            kind, got = layout.kind(name), c.holes(name)
            if kind not in SPACING:
                self.assertEqual(got, [], name)
                continue
            want = list(SPACING[kind])
            if len(want) == 2:                     # sides twice, diagonals twice
                want = sorted(2*want+2*[dist((0, 0), want)])
            pairs = sorted(dist(a[:2], b[:2]) for a, b in combinations(got, 2))
            for p, q in zip(pairs, want, strict=True):
                self.assertAlmostEqual(p, q, delta=TOL, msg=name)
            # the hole goes through the board solid at that very place
            pcb, z = {l: s for l, s, _ in self.placed[name]}[f"{kind} PCB"], layout.PARTS[name][3]
            for x, y, d in got:
                self.assertLess(pcb.intersect(c._rod(d-.02, (x, y, z-1), (0, 0, 1), 4)).Volume(), 1e-6, name)
                self.assertGreater(pcb.intersect(c._rod(d+.02, (x, y, z-1), (0, 0, 1), 4)).Volume(), 1e-3, name)

    def test_bolts_only_through_holes_that_take_m3(self):
        for name in layout.PARTS:
            for x, y, d in c.bolt_holes(name):
                self.assertGreaterEqual(d, 3.4, name)
        self.assertEqual([len(c.bolt_holes(n)) for n in ("waveshare", "power", "logic", "driver", "mcp")], [0, 0, 0, 0, 4])

    def test_usb_plug_fits_its_opening(self):
        b, (x, z, w, h) = box(c.usb_plug()), layout.USB
        self.assertTrue(x-w/2 < b[0] and b[3] < x+w/2 and z-h/2 < b[2] and b[5] < z+h/2)
        self.assertTrue(b[1] < 0 < b[4], "the plug goes through the bottom wall")

    def test_usb_mouth(self):
        self.near(c.features()["usb"], (53.12, 4.51, 23.22), "usb")

    def test_waveshare_has_room(self):
        left, low, right, high = layout.WAVE_ROOM
        x0, y0, _, x1, y1, _ = layout.envelope("waveshare")
        self.assertTrue(left < x0 and x1 < right and low < y0 and y1 < high)
        self.assertGreaterEqual(right-left-(x1-x0), 1.2)
        self.assertGreaterEqual(high-low-(y1-y0), 1.2)

    def test_knee_plate_holes(self):
        self.near([v for p in layout.MOUNTS for v in p], (163, 77, 163, 31, 7, 77, 7, 31), "mounts")

    def test_nuts_and_bolts(self):
        nuts, small = concept.nuts(), concept.bracket_nuts()
        self.assertEqual((len(nuts), len(small)), (32, 5))
        for side, x, y, seat, _, what in concept.bolts():               # a nut waits under every one
            if what in ("mcp", "cable saddle"):
                under = [n for n in small if dist(n[1:3], (x, y)) < TOL and n[3] < seat]
            else:
                under = [n for n in nuts if n[0] == side and dist(n[1:3], (x, y)) < TOL and n[3] < seat]
            self.assertEqual(len(under), 1, (what, x, y))

if __name__ == "__main__":
    unittest.main()
