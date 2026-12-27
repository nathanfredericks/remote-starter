"""Outer shape of the case in the real space behind the knee plate, with its checks.

Case frame, millimetres: x along the plate's ribs (right as the driver sees it), y up, z toward the driver.
It is the plate frame turned by RIB_ANGLE, so the case sits level with the ribs, then leaned back by LEAN,
so its back is parallel to the plate's flat areas and every bolt pulls straight.
Only the outside is planned here. The parts inside are not arranged yet.

    python case_plan.py    prints the checks and fails if one is broken
"""
import numpy as np
import shapely
from shapely import affinity
from shapely.geometry import Point, box

import plate

LEAN = 4.35                                # the flat areas lean this many degrees in the plate frame
WIDTH, HEIGHT, DEPTH = 170.0, 96.0, 72.0
LEFT, BOTTOM, BACK = -68.0, -57.0, -13.7   # lower left corner, and the flat face toward the plate
WALL = FLOOR = LID = 4.0
TRAY = (DEPTH - LID) / 2                   # two equal trays, one behind the other
BOLTS = [(-61, 20), (-61, -26), (95, 20), (95, -26)]
SPACERS = {'left': (LEFT, LEFT + 28), 'right': (LEFT + WIDTH - 24, LEFT + WIDTH)}
SPACER_Y = (-37.0, 29.0)                   # between the step and the top edge of the flat areas
RELIEF, PAD = 1.5, 8.0                     # spacers touch the plate only round the bolts

# What the owner measured in the car
FREE_WIDTH, FREE_HEIGHT, FREE_DEPTH = 190.0, 100.0, 175.0
LEFT_LIMIT = -82.0                         # black trim beside the upper left bracket
RECESS_TOP = -60.0                         # upper edge of the hood release recess

# Bolt stack: washer, sheet, spacer, solid plastic, nut
WASHER, UNDER_NUT, NUT, LENGTHS = 0.36, 3.0, 2.3, (16, 20)

_TURN, _LEAN = np.radians(plate.RIB_ANGLE), np.radians(LEAN)


def level(shape):
    """A flat outline from the plate frame, turned level with the ribs."""
    return affinity.rotate(shape, -plate.RIB_ANGLE, origin=(0, 0))


def to_case(points):
    """Points from the plate frame to the case frame."""
    x, y, z = np.asarray(points, float).T
    x, y = x * np.cos(_TURN) + y * np.sin(_TURN), y * np.cos(_TURN) - x * np.sin(_TURN)
    return np.c_[x, y * np.cos(_LEAN) - z * np.sin(_LEAN), y * np.sin(_LEAN) + z * np.cos(_LEAN)]


def _surface(side, x, y):
    x, y = np.broadcast_arrays(np.asarray(x, float), np.asarray(y, float))
    at = lambda v: side(x * np.cos(_TURN) - v * np.sin(_TURN), x * np.sin(_TURN) + v * np.cos(_TURN))
    v = y
    for _ in range(12):                    # the lean is small, so this settles quickly
        v = (y + at(v) * np.sin(_LEAN)) / np.cos(_LEAN)
    return v * np.sin(_LEAN) + at(v) * np.cos(_LEAN)


def plate_back(x, y):
    return _surface(plate.back, x, y)


def plate_front(x, y):
    return _surface(plate.height, x, y)


def spacer_area(side):
    x0, x1 = SPACERS[side]
    holes = shapely.union_all([Point(b).buffer(1.7) for b in BOLTS])
    return box(x0, SPACER_Y[0], x1, SPACER_Y[1]).difference(holes)


def spacer_face(x, y):
    """Plate side of a spacer: on the plate round each bolt, RELIEF clear of it everywhere else."""
    near = np.min([np.hypot(np.asarray(x) - a, np.asarray(y) - b) for a, b in BOLTS], axis=0)
    return plate_back(x, y) - RELIEF * np.clip((near - PAD) / 4, 0, 1)


def bolt_length(x, y):
    stack = WASHER + plate.THICK + float(plate_back(x, y)) - BACK + UNDER_NUT + NUT
    return stack, next(n for n in LENGTHS if n >= stack + 0.8)


def seat(side, x, y, radius):
    """How far the metal under a round seat leans, in degrees, and how much it bends."""
    turn, r = np.meshgrid(np.linspace(0, 2 * np.pi, 24, endpoint=False), np.linspace(0.2, 1, 4) * radius)
    u, v = (r * np.cos(turn)).ravel(), (r * np.sin(turn)).ravel()
    z, plane = side(x + u, y + v), np.c_[u, v, np.ones(u.size)]
    fit = np.linalg.lstsq(plane, z, rcond=None)[0]
    return np.degrees(np.arctan(np.hypot(*fit[:2]))), np.abs(plane @ fit - z).max()


def grid(x0, y0, x1, y1, step=1.0):
    return [a.ravel() for a in np.meshgrid(np.arange(x0, x1 + step, step), np.arange(y0, y1 + step, step))]


def steel_points():
    """The back of the plate as points, in the case frame."""
    x, y = grid(*plate.footprint().bounds)
    on = shapely.contains_xy(plate.footprint(), x, y)
    return to_case(np.c_[x[on], y[on], plate.back(x[on], y[on])])


def checks():
    steel = steel_points()
    right, top = LEFT + WIDTH, BOTTOM + HEIGHT
    low, high = np.array([LEFT, BOTTOM, BACK - DEPTH]), np.array([right, top, BACK])
    away = np.linalg.norm(np.maximum(np.maximum(low - steel, steel - high), 0), axis=1)
    x, y, z = steel[away.argmin()]
    yield 'case clear of the plate and the recess', away.min() >= 1.5, f'closest {away.min():.1f} at x {x:.0f}, y {y:.0f}, z {z:.0f}'
    side = (LEFT - LEFT_LIMIT, LEFT_LIMIT + FREE_WIDTH - right)
    yield 'free at the sides', min(side) >= 6, f'{side[0]:.0f} left, {side[1]:.0f} right'
    spare = RECESS_TOP + FREE_HEIGHT - top
    yield 'under the measured height', spare >= 0, f'{spare:.0f} to spare'
    edge = min(steel[abs(steel[:, 0] - a) < 1, 1].max() for a in range(int(LEFT), int(right)))
    yield 'hidden behind the plate', top < edge, f'top edge of the plate is {edge - top:.0f} higher'
    gap = float(np.median(plate_back(*np.array(BOLTS).T))) - BACK
    yield 'depth', DEPTH + gap <= FREE_DEPTH - 60, f'uses {DEPTH + gap:.0f} of {FREE_DEPTH:.0f}'
    yield 'printer', max(WIDTH, HEIGHT, TRAY) <= 170, f'largest part {WIDTH:.0f} x {HEIGHT:.0f} x {TRAY:.0f}'
    for name in SPACERS:
        thick = spacer_face(*grid(*spacer_area(name).bounds)) - BACK
        yield f'{name} spacer', thick.min() >= 4, f'{thick.min():.1f} to {thick.max():.1f} thick'
    slots = [level(plate.real(shapely.LineString([a, b]).buffer(w / 2))) for a, b, w in plate.SLOTS]
    for bx, by in BOLTS:
        (lean, bend), (head, _) = seat(plate_back, bx, by, PAD), seat(plate_front, bx, by, 3.5)
        stack, length = bolt_length(bx, by)
        clear = min(a.distance(Point(bx, by)) for a in slots) > 12
        yield f'bolt at {bx}, {by}', max(lean, head) < 3.5 and bend < 0.5 and clear, f'metal leans {max(lean, head):.1f} degrees, bends {bend:.2f}, stack {stack:.1f}, use M3 x {length}'
    ring = min(min(bx - LEFT, right - bx, by - BOTTOM, top - by) for bx, by in BOLTS) - 3.3
    yield 'plastic round the mounting nuts', ring >= 3, f'{ring:.1f}'


if __name__ == '__main__':
    fine = True
    for scale in (plate.SCALE, *plate.SCALE_RANGE):
        plate.SCALE = scale
        print(f'plate scale {scale}')
        for name, ok, detail in checks():
            fine &= bool(ok)
            print('  ok  ' if ok else '  FAIL', f'{name}: {detail}')
    raise SystemExit(not fine)
