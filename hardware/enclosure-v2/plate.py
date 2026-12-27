"""Reference model of the car's steel knee plate, measured from photos and LiDAR scans.

Plate frame, millimetres: x right as the driver sees it, y up along the plate, z toward the driver.
The space for the case is behind the plate (negative z). `height` is the driver side; the back is THICK lower.

The numbers below are as read from the photos, which came out a little small. The scans say by 2%, the tape
in one photo by 2.7%, and the owner's tape across the two slots (134 mm) by 4.7%. SCALE is the weighted middle.
case_plan.py checks the case over SCALE_RANGE, so it does not depend on which one is right.

    python plate.py    writes build/plate/plate.stl
"""
from pathlib import Path

import numpy as np
import shapely
from shapely.geometry import LineString, Polygon

SCALE = 1.025
SCALE_RANGE = (1.01, 1.047)
THICK = 1.5  # measured by the owner
RIB_ANGLE = 4.2  # the ribs climb to the right by this many degrees in this frame

# Flat areas as z = a + b*x + c*y, from the fit to both sides
LEFT, RIGHT, BOW = (-0.675, 0.0074, -0.0785), (0.883, -0.0102, -0.0720), (4.644, -0.0030, 0.0775)
LOWER, CORNER = (-9.854, -0.0172, -0.0975), (-18.214, -0.0412, -0.1208)
RAMP_LEFT, RAMP_RIGHT = (-50.7, -0.6, -0.39), (46.3, 88.8, 0.08)  # start, end, lean with height
RIB1 = dict(y=(43.9, 53.1), at=(-60, 95), low=16.0, up=15.4, depth=((-55, 15, 85), (-5.0, -5.2, -1.0)), ends=(-66, -52, 86, 100))
RIB2 = dict(y=(-5.7, 4.1), at=(-88, 112), low=14.8, up=11.5, depth=((-80, 10, 100), (-2.5, -1.9, -5.0)), ends=(-92, -78, 100, 114))
STEP_X = (-90, -60, -30, 0, 30, 52, 66, 85, 120)
STEP_Y, STEP_WIDTH = (-47.2, -46.4, -42.6, -40.1, -36.8, -34.0, -39.5, -50.5, -50.6), 10.7
TAB = dict(y=(-83.0, -78.5), at=(35, 121), rise=4.3, width=7.0, start=(28, 38))  # lowest panel, closer to the driver
RECESS = Polygon([(-56, -62), (13, -55), (20, -64), (29, -90), (36, -118), (36, -140), (-72, -140), (-68, -120), (-60, -100), (-58, -70)])
RECESS_WALL, RECESS_Y = 11.0, ((-140, -127, -113, -104, -93, -84, -70, -50), (-33.0, -32.8, -31.8, -22.3, -17.8, -15.8, -13.3, -12.0))

OUTLINE = [(-119, 28), (-118, 34), (-115.5, 41), (-113, 47), (-109, 51.5), (-104, 52), (-100, 49.5), (-90, 48.8), (-80, 48.8), (-70, 51), (-60, 52.5), (-50, 53.6),
    (-40, 55), (-30, 56.7), (-20, 58.2), (-10, 59.6), (0, 60.7), (10, 61.6), (20, 62.4), (30, 63.3), (40, 64.3), (50, 65.6), (60, 67), (70, 67.3), (80, 66.8), (87, 66), (97, 64.6),
    (108, 62), (110.5, 63), (112, 67), (115, 68), (119, 65), (124, 58.5), (129, 56.8), (138, 58.5), (150, 58.5), (158, 57.5), (163, 54), (167, 49), (168.5, 43), (168, 36), (167, 28),
    (170, 22), (169.5, 15), (161.5, 14), (163.5, 4), (164, -10), (163, -17), (160, -21), (156, -22.6), (140, -24), (139.5, -34), (133, -34.2), (127, -36.5), (124, -41), (123.6, -45),
    (125.5, -50), (124.4, -57), (124.2, -76), (125.8, -82), (126.5, -92), (125.5, -100), (122, -105), (116, -107), (60, -110.5), (45, -112), (40, -113.5), (35, -117), (30, -120), (24, -121.5),
    (-20, -123.5), (-60, -124), (-70, -121), (-75, -113), (-80, -100), (-83, -92), (-86, -83), (-90, -78), (-95, -75.5), (-107, -73.5), (-112, -70), (-114, -55), (-117, -20), (-118.5, -8)]
SLOTS = [((50.2, -51.3), (50.8, -63.7), 8.6), ((-75.1, -78.2), (-74.3, -90.4), 8.6)]  # end centres, width
BOLTS = dict(upper_left=(-109, 37), lower_left=(-107, -62), upper_right=(138, 50), right=(152, -3))

# What sits against or near the back of the plate, traced from the photos taken behind it
BLOCKED = dict(
    upper_left_bracket=[(-130, 60), (-85.5, 60), (-85.5, 48), (-84, 30), (-84.5, 16), (-88, 8), (-95, 3), (-105, 0.5), (-130, -1)],
    lower_left_bracket=[(-130, -33), (-99, -34), (-97, -42), (-94, -58), (-92, -70), (-92, -98), (-130, -98)],
    right_trim=[(121, 75), (113, 60), (112, 50), (115, 41), (128, 22), (142, 0), (146, -8), (148, -45), (141, -58), (146, -78), (190, -80), (190, 75)])


def _ease(t):
    t = np.clip(t, 0, 1)
    return t * t * (3 - 2 * t)


def _plane(p, x, y):
    return p[0] + p[1] * x + p[2] * y


def _line(ys, xs, x):
    return ys[0] + (ys[1] - ys[0]) * (x - xs[0]) / (xs[1] - xs[0])


def _rib(rib, x, y):
    t = y - _line(rib['y'], rib['at'], x)
    t = np.where(t < 0, t / rib['low'], t / rib['up'])
    a, b, c, d = rib['ends']
    return np.interp(x, *rib['depth']) * (0.5 + 0.5 * np.cos(np.pi * np.clip(t, -1, 1))) * _ease((x - a) / (b - a)) * _ease((d - x) / (d - c))


def height(x, y):
    """Driver side of the plate at x, y."""
    x, y = np.broadcast_arrays(np.asarray(x, float) / SCALE, np.asarray(y, float) / SCALE)
    side = _ease((x + 20) / 100)
    left, right = x - RAMP_LEFT[2] * (y - 15), x - RAMP_RIGHT[2] * (y - 15)
    bow = _ease((left - RAMP_LEFT[0]) / (RAMP_LEFT[1] - RAMP_LEFT[0])) * (1 - _ease((right - RAMP_RIGHT[0]) / (RAMP_RIGHT[1] - RAMP_RIGHT[0])))
    upper = (_plane(LEFT, x, y) * (1 - side) + _plane(RIGHT, x, y) * side) * (1 - bow) + _plane(BOW, x, y) * bow
    upper = upper + _rib(RIB1, x, y) + _rib(RIB2, x, y)
    ear = _ease((x - (114 + np.clip(34 - y, 0, 8) * 1.5)) / 14) * _ease((y - 26) / 12)
    upper = upper * (1 - ear) + _plane((-7.24, -0.0111, -0.18), x, y) * ear

    tab = _ease(0.5 + (_line(TAB['y'], TAB['at'], x) - y) / TAB['width']) * _ease((x - TAB['start'][0]) / (TAB['start'][1] - TAB['start'][0]))
    lower = _plane(LOWER, x, y) + TAB['rise'] * tab
    ux, uy = np.array([37.0, -22.0]) / np.hypot(37, 22)
    corner = 1 / (1 + np.exp(-np.clip(4 * (np.minimum((x + 95) * uy - (y + 45) * ux, -57 - x) - 1.5) / 6.4, -40, 40)))
    lower = lower * (1 - corner) + _plane(CORNER, x, y) * corner
    step = 1 / (1 + np.exp(-np.clip(4 * (np.interp(x, STEP_X, STEP_Y) - y) / STEP_WIDTH, -40, 40)))
    z = upper * (1 - step) + lower * step
    inside = np.where(shapely.contains_xy(RECESS, x, y), shapely.distance(shapely.points(x, y), RECESS.exterior), 0)
    z = z + (np.interp(y, *RECESS_Y) - z) * _ease(inside / RECESS_WALL)
    return z * SCALE


def back(x, y):
    """Firewall side of the plate, the side the case faces."""
    return height(x, y) - THICK


def real(shape):
    """A shape from the numbers above, in real millimetres."""
    return shapely.transform(shape, lambda p: p * SCALE)


def footprint():
    holes = [LineString([a, b]).buffer(w / 2) for a, b, w in SLOTS]
    return real(Polygon(OUTLINE).difference(shapely.union_all(holes)))


def blocked():
    return {name: real(Polygon(points)) for name, points in BLOCKED.items()}


def slab(area, top, bottom, cell=2.5):
    """Watertight mesh between two height functions over a flat shape."""
    import trimesh
    x0, y0, x1, y1 = area.bounds
    points, faces, seen = [], [], {}

    def corner(p):
        key = (round(p[0], 4), round(p[1], 4))
        if key not in seen:
            seen[key] = len(points)
            points.append(key)
        return seen[key]

    shapely.prepare(area)
    for x in np.arange(x0, x1, cell):
        for y in np.arange(y0, y1, cell):
            square = shapely.box(x, y, x + cell, y + cell)
            if area.contains(square):
                a, b, c, d = (corner(p) for p in ((x, y), (x + cell, y), (x + cell, y + cell), (x, y + cell)))
                faces += [(a, b, c), (a, c, d)]
                continue
            piece = shapely.intersection(square, area)
            for part in shapely.get_parts(piece):
                if part.geom_type == 'Polygon' and part.area > 1e-6:
                    for t in shapely.constrained_delaunay_triangles(part).geoms:
                        t = [corner(p) for p in shapely.geometry.polygon.orient(t).exterior.coords[:3]]
                        if len(set(t)) == 3:
                            faces.append(tuple(t))
    flat, faces = np.array(points), np.array(faces)
    n = len(flat)
    edges = np.vstack([faces[:, [0, 1]], faces[:, [1, 2]], faces[:, [2, 0]]])
    inner = {tuple(e) for e in edges[:, ::-1].tolist()}
    rim = np.array([e for e in edges.tolist() if tuple(e) not in inner])
    walls = np.vstack([np.c_[rim[:, 0], rim[:, 0] + n, rim[:, 1] + n], np.c_[rim[:, 0], rim[:, 1] + n, rim[:, 1]]])
    z = lambda f: np.broadcast_to(f(*flat.T) if callable(f) else float(f), n)
    return trimesh.Trimesh(np.vstack([np.c_[flat, z(top)], np.c_[flat, z(bottom)]]), np.vstack([faces, faces[:, ::-1] + n, walls]), process=False)


if __name__ == '__main__':
    out = Path(__file__).parent / 'build/plate'
    out.mkdir(parents=True, exist_ok=True)
    part = slab(footprint(), height, back)
    part.export(out / 'plate.stl')
    print('watertight', part.is_watertight, 'size', part.extents.round(1), 'steel volume cm3', round(part.volume / 1000, 1))
