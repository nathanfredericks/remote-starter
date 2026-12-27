"""Write drilling-template.pdf: the four mounting holes in the knee plate at full size, as the driver sees them. US Letter, on its side.

The plate bows toward the driver between the two upper holes, so the paper is cut to a U that only touches flat metal.
Positions come from case_plan.py. The two slots are drawn as wide as the uncertainty of the plate model allows.
"""
from pathlib import Path

import numpy as np
import shapely
from reportlab.lib.pagesizes import landscape, letter
from reportlab.lib.units import mm
from reportlab.pdfgen.canvas import Canvas

import case_plan as plan
import plate

SCALES = np.linspace(1.025, 1.047, 3)      # the slots 134 apart (owner's tape) mean 1.047
DRILL = 4.5
MID = 139.7 - (plan.LEFT + plan.WIDTH / 2) + 8, 112.0        # where the case frame's 0, 0 lies on the paper


def slots():
    """Left and right slot at the middle of the likely scale: (x0, y0, x1, y1) in the case frame."""
    keep, plate.SCALE = plate.SCALE, float(np.mean(SCALES))
    out = [plan.level(plate.real(shapely.LineString([a, b]).buffer(w / 2))).bounds for a, b, w in plate.SLOTS]
    plate.SCALE = keep
    return sorted(out)


def main():
    c = Canvas(str(Path(__file__).with_name("drilling-template.pdf")), pagesize=landscape(letter))

    def at(x, y):
        return (MID[0] + x) * mm, (MID[1] + y) * mm

    def line(x0, y0, x1, y1, width=.6, dash=None):
        c.setLineWidth(width)
        c.setDash(*(dash or ()))
        c.line(*at(x0, y0), *at(x1, y1))
        c.setDash()

    def text(x, y, words, size=9, bold=False, centre=False):
        c.setFont("Helvetica-Bold" if bold else "Helvetica", size)
        (c.drawCentredString if centre else c.drawString)(*at(x, y), words)

    left, right, bottom, top = plan.LEFT, plan.LEFT + plan.WIDTH, plan.BOTTOM, plan.BOTTOM + plan.HEIGHT
    xs, ys = sorted({x for x, _ in plan.BOLTS}), sorted({y for _, y in plan.BOLTS})
    # the paper: a U, 14 round the holes, cut out where the plate bows
    a, b, d, e = left - 6, right + 4, ys[0] - 14, ys[1] + 14
    p = c.beginPath()
    p.moveTo(*at(a, d))
    for q in ((b, d), (b, e), (xs[1] - 14, e), (xs[1] - 14, ys[0] + 14), (xs[0] + 20, ys[0] + 14), (xs[0] + 20, e), (a, e)):
        p.lineTo(*at(*q))
    p.close()
    c.setLineWidth(1.2)
    c.drawPath(p)
    text(18, ys[0] + 40, "Cut along the thick line and throw this middle away.", 9, centre=True)
    text(18, ys[0] + 35, "The metal bows toward you here.", 9, centre=True)
    # holes
    for x, y in plan.BOLTS:
        c.setLineWidth(.8)
        c.circle(*at(x, y), DRILL / 2 * mm)
        line(x - 8, y, x + 8, y, .4)
        line(x, y - 8, x, y + 8, .4)
        text(x + (3.5 if x < 0 else -13), y + 3.5, f"{DRILL} mm", 7.5)
    for x in (xs[0] - 8, xs[1] - 8.5):     # which way up
        line(x, ys[1] - 26, x, ys[1] - 12, 1.4)
        for side in (-2.2, 2.2):
            line(x, ys[1] - 12, x + side, ys[1] - 15.5, 1.4)
        text(x, ys[1] - 31, "UP", 10, True, centre=True)
    # lines to line it up with
    line(xs[0] + 9, ys[0], xs[1] - 9, ys[0], .4, (4, 3))
    text(17, ys[0] + 2, f"{xs[1] - xs[0]:.0f} mm between the holes. This line runs level with the plate's two long ribs.", 8.5, centre=True)
    (l0, _, l1, lt), (r0, _, r1, rt) = slots()
    for x0, x1, y1, words in ((l0, l1, lt, "left slot"), (r0, r1, rt, "right slot")):
        c.setLineWidth(.8)
        c.setDash(3, 2)
        c.roundRect(*at(x0, y1 - 21), (x1 - x0) * mm, 21 * mm, 4 * mm)
        c.setDash()
        text((x0 + x1) / 2, y1 - 26, words, 8.5, centre=True)
    line(l1, lt, l1, d, .4, (1, 2))
    line(r1, rt, r1, d, .4, (1, 2))
    # words
    text(-95, 82, "Drilling template for the knee plate, seen from the driver's seat", 13, True)
    text(18, ys[0] + 27, "Open side up, toward the steering wheel. Slots below.", 9, True, centre=True)
    text(-95, 76, "Print at 100%, not \"fit to page\". This line must measure 100 mm:")
    line(20, 77, 120, 77, 1)
    for x in (20, 120):
        line(x, 75.5, x, 78.5, 1)
    steps = (f"1. Hold the U on the metal so that the dotted lines meet the right edges of the two slots: the left hole is {xs[0] - l1:.0f} mm right of",
             f"    the left slot and {ys[0] - lt:.0f} mm above its top, the right hole {xs[1] - r1:.0f} mm right of the right slot and {ys[0] - rt:.0f} mm above its top. Up to 3 mm off is fine.",
             f"2. Keep the long line level with the ribs. Check with a stiff ruler, held straight: {xs[1] - xs[0]:.0f} mm left to right, {ys[1] - ys[0]:.0f} mm down, {np.hypot(xs[1] - xs[0], ys[1] - ys[0]):.0f} mm corner to corner.",
             f"3. Punch the four crosses. Drill 3 mm first, then {DRILL} mm, with a stop on the drill: cables and hoses may lie behind the metal.",
             "4. Smooth the edges on both sides and pick up the metal chips.")
    for i, words in enumerate(steps):
        text(-95, 67 - 5 * i, words, 9)
    c.save()
    print("holes", plan.BOLTS, "slots", [tuple(round(float(v), 1) for v in s) for s in slots()])


if __name__ == "__main__":
    main()
