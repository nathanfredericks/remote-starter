"""Check components.py and layout.py against the owner's measurements.

Run: .venv/bin/python test_components.py
The numbers are typed in again from MEASUREMENTS.md, on purpose. Shapes are checked in the part's own frame, so a new layout keeps the tests.
"""
import unittest
from itertools import combinations
from math import dist

import components as c
import layout
import reach

TOL = 1e-3
# plan size, top above and depth below the board's underside
MEASURED = {
    "tsim": (32.9, 110.5, 7.44, 15.0), "logic": (50, 70, 13.15, 3),
    "driver": (50, 70, 20.85, 3), "power": (50, 70, 20, 3),
    "sn": (15.37, 13.5, 3, 2.5), "mcp": (39.47, 27.59, 11, 3.5),
    "buck": (40, 20, 5.36, 1), "fob": (37.51, 28.95, 2.97+5, 3),
}
THICK = {"tsim": 1.17, "logic": 1.36, "driver": 1.36, "power": 1.36, "fob": 0.90}
SPACING = {
    "tsim": (27.71, 105.59), "logic": (45.7, 65.70), "driver": (45.7, 65.70),
    "power": (45.7, 65.70), "sn": (10.90,), "mcp": (35.12, 23.02),
}
# The only solids allowed past the edge of their part: which side (index in a box) and how far
OVERHANGS = {
    "power F2 terminal allowance": (4, 2.0), "mcp screw terminal allowance": (3, 1.5),
    "tsim USB-C shell": (0, 1.35), "tsim power switch allowance": (0, 2.44), "tsim micro-USB allowance": (0, 1.0),
}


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


class Parts(unittest.TestCase):
    """Each part in its own frame: board from 0 to its size, underside at 0."""

    def size(self, kind):
        return (15.34, 25.42, 23.20, layout.SIZE["relay"][3]) if kind == "relay" else MEASURED[kind]

    def solid(self, kind, label):
        return {l: s for l, s, _ in c.parts(kind)}[label]

    def near(self, a, b, msg=None, tol=TOL):
        self.assertEqual(len(a), len(b), msg)
        for p, q in zip(a, b):
            self.assertAlmostEqual(p, q, delta=tol, msg=f"{msg}: {a} is not {b}")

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
            within = [box(s) for l, s, _ in c.parts(kind) if l not in OVERHANGS and not blades(l)]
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
        # seller: 28 x 10. Pads for the logic wires at low X, the chip in the middle third, the yellow pins past it
        b = {l: box(s) for l, s, _ in c.parts("can")}
        self.near(b["can PCB"], (0, 0, 0, 28, 10, 1.6), "can")
        chip, pins = b["can chip (unconfirmed)"], b["can yellow pins (unconfirmed)"]
        self.assertTrue(4 < chip[0] < chip[3] < pins[0])
        bar = [layout.BAR_BOLT[0]+s*5-layout.PARTS["can1"][0] for s in (-1, 1)]
        self.assertTrue(bar[0] < chip[0] and chip[3] < bar[1] < pins[0], "the bar lies on the chip, clear of the pins")

    def test_shapes_valid(self):
        for shape in (c.bolt(8), c.nut(), c.usb_plug()):
            self.assertTrue(shape.isValid() and shape.Volume() > 0)
        for kind in (*MEASURED, "relay", "can"):
            for label, shape, colour in c.parts(kind):
                self.assertTrue(shape.isValid() and shape.Volume() > 0, label)
                self.assertRegex(colour, r"^#[0-9A-F]{6}$")

    def test_bare_undersides(self):
        # rails go under both short edges, away from the solder at the corners
        for kind in ("power", "logic", "driver"):
            for y0, y1 in ((0, layout.BARE_STRIP), (70-layout.BARE_STRIP, 70)):
                self.free(kind, block(*((9.5, y0) if kind != "power" or y0 == 0 else (31.5, y0)), -3, 40.5, y1, 0))

    def test_tsim_corners(self):
        # GPS end at low Y, USB edge at low X. 3.3 is clear both ways at the GPS end, 4.4 at the header
        for a, b in ((0, 3.3), (29.6, 32.9)):
            self.free("tsim", block(a, 0, 1.17, b, 3.3, 7.44))
            self.free("tsim", block(a, 0, -3, b, 3, 0))
        self.free("tsim", block(0, 106.1, 1.17, 4.4, 110.5, 7.44))
        self.free("tsim", block(0, 106.5, -3, 4.4, 110.5, 0))          # not at the DC1 corner, there is solder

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


class Placed(unittest.TestCase):
    """The parts where the layout puts them."""

    @classmethod
    def setUpClass(cls):
        cls.placed = {n: c.placed(n) for n in layout.PARTS}

    def test_layout_has_no_problems(self):
        self.assertEqual(layout.check()[0], [])

    def test_every_wire_reaches(self):
        self.assertEqual(reach.widest("bottom"), 180)

    def test_parts_fill_their_envelopes(self):
        for name, solids in self.placed.items():
            env = layout.envelope(name)
            got = merged([box(s) for l, s, _ in solids if l not in OVERHANGS and not blades(l) and l != "can wires"])
            self.assertTrue(inside(got, env), (name, got, env))
            if name != "buck":                 # it stands on its edge with some air behind it
                self.assertTrue(inside(env, got), (name, got, env))

    def test_no_overlaps(self):
        flat = [(n, l, s, box(s)) for n, solids in self.placed.items() for l, s, _ in solids if "relay wire" not in l]
        for (n, l, a, p), (m, k, b, q) in combinations(flat, 2):
            if layout.half(n) == layout.half(m) and all(p[i] < q[i+3]-TOL and q[i] < p[i+3]-TOL for i in range(3)):
                self.assertLess(a.intersect(b).Volume(), 1e-3, (n, l, m, k))

    def test_holes(self):
        for name in layout.PARTS:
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
        self.assertEqual([len(c.bolt_holes(n)) for n in ("sn", "power", "logic", "driver", "tsim")], [2, 0, 0, 0, 0])

    def test_usb_plug_fits_its_opening(self):
        b, (x, z, w, h) = box(c.usb_plug()), layout.USB
        self.assertTrue(x-w/2 < b[0] and b[3] < x+w/2 and z-h/2 < b[2] and b[5] < z+h/2)
        self.assertTrue(b[1] < 0 < b[4], "the plug goes through the bottom wall")


if __name__ == "__main__":
    unittest.main()
