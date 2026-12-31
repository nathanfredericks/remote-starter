"""Write build/preview/plan.json for plan.html: the knee plate, the finished case with everything in it, and what is around it.

Run concept.py first: the case parts come from its build folder. To look at it, copy plan.html beside it as index.html and plan.json as model.json,
and serve that folder. Everything here is in the car's frame (case_plan.py).
"""
import base64
import json
from pathlib import Path

import cadquery as cq
import numpy as np
from shapely import affinity
from shapely.geometry import box

import case_plan as case
import components as C
import concept as K
import layout as L
import plate
import reach

OUT = Path(__file__).parent / 'build/preview/plan.json'
NAMES = {'waveshare': 'controller', 'can1': 'engine CAN board', 'can2': 'body CAN board', 'mcp': 'MCP2515', 'buck': 'power converter',
         'power': 'power board', 'logic': 'logic board', 'driver': 'driver board', 'fob': 'spare fob',
         **{f'relay{i + 1}': f'{n} relay' for i, n in enumerate(L.RELAYS)}}


def pack(vertices, faces):
    b64 = lambda a, t: base64.b64encode(np.asarray(a).astype(t).tobytes()).decode()
    return {'p': b64(np.round(np.asarray(vertices) * 100).ravel(), '<i2'), 'f': b64(np.asarray(faces).ravel(), '<u4')}


def in_car(p, side):
    """A point of one half, in the car's frame with the case closed."""
    x, y, z = p
    if side == 'rear':
        x, z = L.WIDTH - x, 2 * L.RIM - z
    return case.LEFT + L.WIDTH - x, y + case.BOTTOM, case.BACK - z


def solid(shape, side):
    points, faces = shape.tessellate(0.1, 0.3)
    return {'half': side, **pack([in_car(p.toTuple(), side) for p in points], faces)}


def down(shape, x, y, z):
    """A bolt that points toward the outer face of its half."""
    return shape.rotate(cq.Vector(), cq.Vector(1, 0, 0), 180).translate(cq.Vector(x, y, z))


def mount(x, y):
    """A mounting bolt, from the driver's side through plate and spacer."""
    _, length = case.bolt_length(x, y)
    points, faces = down(C.bolt(length), x, y, float(case.plate_front(x, y)) + case.WASHER).tessellate(0.1, 0.3)
    return pack([p.toTuple() for p in points], faces)


def rows():
    steel = plate.slab(plate.footprint(), plate.height, plate.back)
    yield {'group': 'plate', 'name': 'plate', 'color': '#7d4f37', **pack(case.to_case(steel.vertices), steel.faces)}
    for side in case.SPACERS:
        part = plate.slab(case.spacer_area(side), case.spacer_face, case.BACK, cell=2.0)
        yield {'group': 'plate', 'name': f'{side} spacer', **pack(part.vertices, part.faces)}
    for x, y in case.BOLTS:
        yield {'group': 'plate', 'name': 'mounting bolts', 'color': '#5c636b', **mount(x, y)}

    for name, (_, group, side) in K.BUILD.items():
        yield {'group': 'clamps' if group == 'clamps' else 'case', 'name': name, **solid(K.load(name), side)}
    side_of = {name: side for name, (_, _, side) in K.BUILD.items()}
    for side, x, y, z in K.nuts() + [(side_of[part], *at) for part, *at in K.bracket_nuts()]:
        yield {'group': 'nuts', 'name': 'nuts', 'color': '#c79a45', **solid(C.nut().rotate(cq.Vector(), cq.Vector(0, 0, 1), 30).translate(cq.Vector(x, y, z)), side)}
    for side, x, y, seat, length, _ in K.bolts():
        yield {'group': 'clamps', 'name': 'bolts', 'color': '#5c636b', **solid(down(C.bolt(length), x, y, seat), side)}
    for x, y in L.JOINTS:
        yield {'group': 'nuts', 'name': 'corner bolts', 'color': '#5c636b', **solid(C.bolt(30).translate(cq.Vector(x, y, L.JOINT_SINK)), 'front')}
    for n in L.PARTS:
        for label, shape, color in C.placed(n):
            if not any(w in label for w in ('marker', 'relay wire', 'can wires', 'waveshare wires', 'waveshare underside', 'waveshare component', 'solder ends')):
                yield {'group': 'boards', 'name': NAMES[n], 'color': color, **solid(shape, L.half(n))}

    for side in ('front', 'rear'):
        for label, shape in K.keepouts(side):
            if label in ('obd cable', 'sense cable'):
                yield {'group': 'boards', 'name': {'obd': 'OBD cable', 'sen': 'sensor cable'}[label[:3]], 'color': '#3b4048', **solid(shape, side)}
    for _, shape, color in C.antenna_leads():
        yield {'group': 'boards', 'name': 'antenna leads', 'color': color, **solid(shape, 'front')}
    x, y, long, high, thick = L.ANTENNA
    yield {'group': 'boards', 'name': 'LTE sticker', 'color': '#c8a36c', **solid(C._box(x, y + .25, -thick - .3, long, 20, .3), 'rear')}

    ends = []
    for a, b, _, pairs in reach.WIRES:
        for pair in pairs.split():
            for board, hole in zip((a, b), pair.split('-')):
                side = 'rear' if board == 'relays' else L.half(board)
                ends.append([side == 'rear', *(round(float(v), 1) for v in in_car(reach.joint(board, hole), side))])
    yield {'group': 'wires', 'name': 'wires', 'ends': ends}

    steel_edge = {'upper_left_bracket': (-12, -38), 'lower_left_bracket': (-10, -26), 'right_trim': (-8, -20)}
    window = affinity.rotate(box(-128, -110, 172, 78), plate.RIB_ANGLE, origin=(0, 0))
    for name, shape in plate.blocked().items():
        shape = shape.intersection(window)
        if name == 'right_trim':
            shape = affinity.translate(shape, -8, 0).intersection(window)  # it stands about 15 behind the plate, so it reaches in further than it looks
        part = plate.slab(shape, *steel_edge[name], cell=50)
        yield {'group': 'near', 'name': name, 'color': '#8b93a0', **pack(case.to_case(part.vertices), part.faces)}
    top = case.RECESS_TOP + case.FREE_HEIGHT
    yield {'group': 'near', 'name': 'space', 'box': [case.LEFT_LIMIT, case.RECESS_TOP, -2 - case.FREE_DEPTH, case.LEFT_LIMIT + case.FREE_WIDTH, top, -2]}


if __name__ == '__main__':
    OUT.parent.mkdir(parents=True, exist_ok=True)
    data = list(rows())
    OUT.write_text('[\n' + ',\n'.join(json.dumps(r, separators=(',', ':')) for r in data) + '\n]\n')
    print(len(data), 'rows', OUT.stat().st_size // 1000, 'kB')
