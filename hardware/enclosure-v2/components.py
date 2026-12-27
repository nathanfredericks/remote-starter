"""Solids of every electronic part, for designing and collision-checking the case.

mm. Local frame: XY origin at the lower left of the bare board or relay body,
components up, Z=0 at the board underside. placed() moves a part into the case
frame. Positions, overall sizes and reserves come from layout.py, the rest from
MEASUREMENTS.md. PHOTO marks what was read off build/photos for this file, about
0.5. Whatever nobody has measured is in UNCONFIRMED and is read from there.

Labels tell what a solid is:
  "... envelope", "... allowance"   block up to the tallest measured point. It is
                                    open where the board is known to be bare, so
                                    plastic or a bolt head that cuts it is wrong
  "... marker"                      flush dot showing a position only
  "... (unconfirmed)"               guessed shape, draw it see-through
  anything else                     the real shape

Local directions:
  power, logic, driver  column A at the Y=70 edge, row 18 at the X=0 edge
  tsim   GPS end at Y=0, USB on the X=0 edge
  sn     pin pads at the Y=0 edge, 3V3 at X=0
  can    3V3, GND, RX, TX at the X=0 edge, 3V3 at the high Y side. CANH and CANL at the other end
  mcp    header pads at the X=0 edge, VCC at Y=0, screw terminal at the other end
  buck   VOUT end at X=0, inductor at the Y=0 edge
  fob    buttons up, chip end at X=0, battery clip under the corner at 0, 0
  relay  blades leave the Y=0 face toward -Y, blade 30 lowest, 86 at low X

Blades can carry more than one wire, only one is drawn. Use layout.reserves() for
clearance, not the drawn joints. The F2 holder is outside the case, not modelled.
"""
from math import sqrt

import cadquery as cq

import layout
from layout import MOUNTING, bolt_holes, holes, shift, to_case, turned

SIZE = layout.SIZE

# name: (value used, what to measure)
UNCONFIRMED = {
    "board thickness": ({"sn": 1.6, "buck": 1.6, "mcp": 1.6, "can": 1.6}, "bare thickness of the CAN and buck boards"),
    "f2 terminal top": (SIZE["power"][2], "height of the green terminal (used: the tallest "
                        "part of the board)"),
    "mcp terminal": ((1.5, 8.7, 19.0), "how far the blue screw terminal sticks out past the "
                     "board (PHOTO, 0.5 to 2.5), and its two sides"),
    "can layout": ({"chip": (7.5, 13.5, 3.35), "yellow pins": (15.5, 18.0, 10.1), "pads": (4.0, 20.0)},
                   "where things sit along the board from the 3V3 end, and their tops. Seller's picture"),
    "usb shell": ((1.35, 9.0, 3.2), "USB-C shell: how far it sticks out (owner), width, height"),
    "usb centre z": (2.96, "board underside to the middle of the USB-C port (owner: 4.56 to its top)"),
    "tsim edge parts": ({"power switch": (2.44, 48.0, 52.5), "micro-USB": (1.0, 16.5, 24.7)},
                        "how far each sticks out past the USB edge (switch: owner, micro-USB: PHOTO), and its height"),
    "fob bare edge": ((1.5, (10.5, 9.0)), "bare band round the wired fob, and the size of the "
                      "battery clip corner underneath (owner's photos)"),
    "heavy joint": ((1.75, 18.0), "heat-shrink on blades 30 and 87: thickness added, and its "
                    "end from the relay body"),
    "relay reach": (layout.RELAY_WIRE, "relay body to the end of the wire bend"),
    "wire diameters": ((4.06, 1.2), "outside of the 14 AWG wire (owner) and of a coil wire"),
    "diode": ((2.7, 5.2, 0.8), "1N4007 on the coil blades: where it sits, body and lead sizes"),
    "relay foam": (SIZE["relay"][3], "foam pad thickness"),
}


def _u(name):
    return UNCONFIRMED[name][0]


PCB = {"tsim": 1.17, "logic": 1.36, "driver": 1.36, "power": 1.36, "fob": 0.90,
       **_u("board thickness")}
HEAD = max(d for d, _ in layout.HEAD.values())
# Perfboard: hole centres from column A and row 18. Pads: 24 columns A to X and 18
# rows at 2.54. Row 18 is 3.96 from its long edge (PHOTO, perfboard-scan, 0.1).
PERF_GRID = {"columns": 24, "rows": 18, "pitch": 2.54, "column A": 5.68, "row 18": 3.96}
# T-SIM
TSIM_SOLDER = 3.0
HOLDER = (20.94, 77.02, 8.0)                       # width, length, from the GPS end
NOTCH = (19.0, 6.0)                                # centred (PHOTO)
# Bare corners as (X from the long edge, Y from the end), PHOTO. On top a resistor
# starts 3.5 from the long edge at the GPS end, the first header pad 4.6 from the
# header end. Underneath: 3 and 4 from the ends, open in the middle.
TSIM_TOP = {"gps": (3.3, 3.3), "header": (4.8, 4.4)}
TSIM_UNDER = {"gps": (12.0, 3.0), "header": (6.9, 4.0)}
USB_XYZ = (-_u("usb shell")[0], 59.2, _u("usb centre z"))   # middle of the port mouth
BOOT_XY, LTE_XY, GPS_XY = (3.25, 33.2), (1.5, 14.0), (24.7, 1.5)
USB_PLUG = (10.16, 4.66, 14.6)                     # width, height, length
# Others
SN_PADS = 3.0                                      # solder only this near the pin edge, PHOTO
BUCK = (40, 20, 5.36, 1.0)                         # lying flat. In the case it stands on a long edge
BUCK_ENDS = 3.5                                    # pads underneath, both short ends
BUCK_PADS = {"VOUT": (1.6, 16.9), "GND out": (1.6, 3.1),    # middle of each pair, PHOTO
             "VIN": (38.4, 16.9), "GND in": (38.4, 3.1)}
INDUCTOR = (7.4, 0.6, 18.7, 11.5)                  # x0, y0, x1, y1, tallest part, PHOTO
# Short edges of the perfboards without solder underneath, and without parts on top (wires can lie over the clamps).
# From, to along the edge from row 18's side. The corners have solder close to their holes.
PERF_BARE = {"logic": {"A": ([(9, 41)], [(1, 49)]), "X": ([(9, 41)], [(1, 49)])},
             "driver": {"A": ([(9, 41)], [(1, 49)]), "X": ([(9, 41)], [(1, 49)])},
             "power": {"A": ([(3.5, 13.5), (31, 41)], [(31, 49)]), "X": ([(9, 41)], [(1, 49)])}}
TOP_STRIP = 3.5                                    # depth of the bare strip on top, PHOTO
FOB_TOP = 2.97                                     # chip; above it is wire allowance
CABLES = {"obd": 6.6, "tv coax": 6.8, "antenna": 1.1, "f2": 3.45}
# Relay blades: width, thickness, and centre (X, Z from the blade 30 end). 30 is
# measured, the others PHOTO.
BLADE = 12.0
COPPER, SILVER = (6.32, 0.76), (4.81, 0.72)
BLADES = {"30": (7.67, 3.7), "87": (7.67, 11.7),
          "86": (3.17, 17.5), "87a": (7.67, 17.5), "85": (12.17, 17.5)}
COIL_JOINT, SPARE_JOINT = (0.5, 1.4, 18.0), (0.5, 0.5, 14.0)    # added to width and
                                                   # thickness, end from the body. PHOTO


F2_CORNER = MOUNTING['power'][1][2]                            # column A, row 18, no head fits

_BOARD = {"tsim": "#244655", "logic": "#346858", "driver": "#305D55", "power": "#42644B",
          "sn": "#386C77", "can": "#2B6C9A", "mcp": "#355572", "buck": "#544E68", "fob": "#456653"}
_PARTS, _SOLDER, _WIRE, _STEEL = "#53646E", "#9DA8AD", "#B98456", "#C1C9CA"
_COPPER, _SHRINK, _DARK, _FOAM = "#C8804C", "#C8463C", "#303D46", "#677479"
_GREEN, _BLUE, _YELLOW = "#5FA777", "#2F6FC0", "#D9B93B"


def _box(x, y, z, w, d, h):
    return cq.Solid.makeBox(w, d, h, cq.Vector(x, y, z))


def _slab(x0, y0, x1, y1):
    """Full-height cutting block over a plan rectangle."""
    return _box(x0, y0, -30, x1-x0, y1-y0, 60)


def _rod(dia, start, axis, length):
    return cq.Solid.makeCylinder(dia/2, length, cq.Vector(*start), cq.Vector(*axis))


def _discs(dia, centres):
    return [_rod(dia, (x, y, -30), (0, 0, 1), 60) for x, y in centres]


def _relay():
    w, d, h, _ = SIZE["relay"]
    foam, reach = _u("relay foam"), _u("relay reach")
    out = [("relay foam", _box(0, 0, -foam, w, d, foam), _FOAM),
           ("relay body", _box(0, 0, 0, w, d, h), _DARK)]

    # diode across the two coil blades, past their edges at the end of the body
    dia, body, lead = _u("diode")
    x1, x2, edge = BLADES["86"][0], BLADES["85"][0], BLADES["86"][1]+SILVER[0]/2
    y, z = -8.0, edge+COIL_JOINT[0]+dia/2+.01
    diode = _rod(lead, (x1-lead/2, y, z), (1, 0, 0), x2-x1+lead).fuse(
        _rod(dia, ((x1+x2-body)/2, y, z), (1, 0, 0), body),
        *(_rod(lead, (x, y, edge), (0, 0, 1), z-edge) for x in (x1, x2)))
    out.append(("relay 1N4007 (unconfirmed)", diode, _DARK))

    for name, (x, z) in BLADES.items():
        heavy, tail = name in ("30", "87"), " allowance"
        # coppers stand across the body, silvers along it
        dx, dz = COPPER if heavy else SILVER[::-1]
        if heavy:
            add, end = _u("heavy joint")
            gx = gz = add
            tail += " (unconfirmed)"
        else:
            gz, gx, end = SPARE_JOINT if name == "87a" else COIL_JOINT
        blade = _box(x-dx/2, -BLADE, z-dz/2, dx, BLADE, dz)
        joint = _box(x-dx/2-gx, -end, z-dz/2-gz, dx+2*gx, end, dz+2*gz)
        inside = [blade, diode]
        out.append((f"relay blade {name}", blade, _COPPER if heavy else _STEEL))
        if name != "87a":                          # 87a is only insulated
            wire = _rod(_u("wire diameters")[0 if heavy else 1],
                        (x, -BLADE, z), (0, -1, 0), reach-BLADE)
            inside.append(wire)
            out.append((f"relay wire {name} (unconfirmed)", wire, _WIRE))
        out.append((f"relay joint {name}{tail}", joint.cut(*inside), _SHRINK))
    return out


def _can():
    """A small CAN board without its terminal and header: wires go in from the top, their ends stand out below."""
    w, d, _, deep = SIZE["can"]
    pcb, spots = PCB["can"], _u("can layout")
    a, b = spots["pads"]
    out = [("can PCB", _box(0, 0, 0, w, d, pcb), _BOARD["can"]),
           ("can solder", _box(0, .3, -deep, a, d-.6, deep), _SOLDER),
           ("can solder", _box(15, 1.1, -deep, 12, d-2.2, deep), _SOLDER)]
    for label, y0, colour in (("chip", 2, _DARK), ("yellow pins", 2.5, _YELLOW)):
        x0, x1, top = spots[label]
        out.append((f"can {label} (unconfirmed)", _box(x0, y0, pcb, x1-x0, d-2*y0+(label != "chip"), top-pcb), colour))
    for x0, x1 in ((-10, a), (b, w+5.4)):
        out.append(("can wires", _box(x0, 0, pcb, x1-x0, d, 6), _WIRE))
    return out


def _corners(w, d, spots):
    out = []
    for end, (x, y) in spots.items():
        y0, y1 = (-1, y) if end == "gps" else (d-y, d+1)
        out.append(_slab(-1, y0, x, y1))
        if end == "gps":                       # at the other end, 3.3 V solder sits at the second corner (DC1)
            out.append(_slab(w-x, y0, w+1, y1))
    return out


def _bare(name):
    """Cutters for the places without parts: (on top, underneath)."""
    w, d = (BUCK if name == "buck" else SIZE[name])[:2]
    heads = _discs(HEAD, [p for p in MOUNTING.get(name, (0, []))[1]
                          if (name, p) != ("power", F2_CORNER)])
    if name in PERF_BARE:
        def strips(face, deep):
            return [_slab(lo, *((d-deep, hi, d+1) if edge == "A" else (-1, hi, deep)))
                    for edge, faces in PERF_BARE[name].items() for lo, hi in faces[face]]
        return strips(1, TOP_STRIP), strips(0, layout.BARE_STRIP)
    if name == "tsim":
        return _corners(w, d, TSIM_TOP), _corners(w, d, TSIM_UNDER)
    if name == "mcp":
        return heads, heads
    if name == "sn":
        return heads, [_slab(-1, SN_PADS, w+1, d+1)]
    if name == "buck":
        return [], [_slab(BUCK_ENDS, -1, w-BUCK_ENDS, d+1)]
    band, (cx, cy) = _u("fob bare edge")
    ring = _slab(-1, -1, w+1, d+1).cut(_slab(band, band, w-band, d-band))
    return [ring], [ring.cut(_slab(-2, -2, cx, cy))]


def parts(name):
    """[(label, shape, colour)] in local coordinates."""
    if name in ("relay", "can"):
        return _relay() if name == "relay" else _can()
    w, d, top, deep = BUCK if name == "buck" else SIZE[name]
    pcb, below = PCB[name], TSIM_SOLDER if name == "tsim" else deep
    chips = FOB_TOP if name == "fob" else top
    through = _discs(*MOUNTING.get(name, (0, [])))
    if name == "tsim":
        through.append(_slab((w-NOTCH[0])/2, d-NOTCH[1], (w+NOTCH[0])/2, d+1))
    over, beneath = _bare(name)

    def layer(z0, z1, *cuts):
        block, cuts = _box(0, 0, z0, w, d, z1-z0), [*through, *cuts]
        return block.cut(*cuts) if cuts else block

    upper, under, extra = layer(pcb, chips, *over), layer(-below, 0, *beneath), []
    if name == "power":
        x0, x1, out = layout.F2_TERMINAL       # the part of the terminal past the board
        extra.append(("power F2 terminal allowance",
                      _box(x0, d, pcb, x1-x0, out, _u("f2 terminal top")-pcb), _GREEN))
    elif name == "mcp":
        out, y0, y1 = _u("mcp terminal")
        extra.append(("mcp screw terminal allowance", _box(w, y0, pcb, out, y1-y0, top-pcb), _BLUE))
    elif name == "buck":
        x0, y0, x1, y1 = INDUCTOR
        block = _box(x0, y0, pcb, x1-x0, y1-y0, top-pcb)
        upper = upper.cut(block)
        extra.append(("buck inductor", block, _FOAM))
    elif name == "fob":
        extra.append(("fob wire allowance", layer(chips, top, *over), _WIRE))
    elif name == "tsim":
        hw, hl, start = HOLDER
        holder = _box((w-hw)/2, start, -deep, hw, hl, deep)
        under = under.cut(holder)
        extra.append(("tsim battery holder", holder, _DARK))
        out, sw, sh = _u("usb shell")
        x, y, z = USB_XYZ
        extra.append(("tsim USB-C shell", _box(x, y-sw/2, z-sh/2, out, sw, sh), _STEEL))
        for part, (out, y0, y1) in _u("tsim edge parts").items():
            extra.append((f"tsim {part} allowance",
                          _box(-out, y0, pcb, out, y1-y0, top-pcb), _STEEL))
        for label, (x, y), r, colour in (("BOOT", BOOT_XY, 1.5, "#B96E51"),
                                         ("LTE", LTE_XY, 1.0, "#C8A36C"),
                                         ("GPS", GPS_XY, 1.0, "#C8A36C")):
            dot = _rod(2*r, (x, y, top-.2), (0, 0, 1), .2)
            upper = upper.cut(dot)
            extra.append((f"tsim {label} marker", dot, colour))
    return [(f"{name} PCB", layer(0, pcb), _BOARD[name]),
            (f"{name} component envelope", upper, _PARTS),
            (f"{name} underside envelope", under, _SOLDER), *extra]


def _stood(shape):
    """The buck on its long edge, solder side toward the top wall."""
    return shape.rotate(cq.Vector(), cq.Vector(1, 0, 0), 90).translate(cq.Vector(0, SIZE["buck"][1]-BUCK[3], 0))


def _place(shape, name):
    if name == "buck":
        shape = _stood(shape)
    turn, move = layout.PARTS[name][2], cq.Vector(*shift(name))
    return shape.rotate(cq.Vector(), cq.Vector(0, 0, 1), turn).translate(move)


def placed(name):
    """parts() of a layout.PARTS entry (relay1, sn, tsim...) in case coordinates."""
    return [(label, _place(shape, name), colour)
            for label, shape, colour in parts(layout.kind(name))]


def features():
    """Case coordinates. usb is the middle of the port mouth, buck_pads the middle
    of each pair of pads."""
    return {"usb": to_case("tsim", *USB_XYZ), "boot": to_case("tsim", *BOOT_XY),
            "lte": to_case("tsim", *LTE_XY), "gps": to_case("tsim", *GPS_XY),
            "buck_pads": {k: to_case("buck", x, SIZE["buck"][1]-BUCK[3], y) for k, (x, y) in BUCK_PADS.items()}}


def usb_plug():
    """Plug body in case coordinates, against the port. No metal tip. The photo
    shows it stopping about 1.5 short of the port."""
    w, h, length = USB_PLUG
    x, y, z = USB_XYZ
    return _place(_box(x-length, y-w/2, z-h/2, length, w, h), "tsim")


def _hex(flats, z, height):
    return (cq.Workplane("XY", origin=(0, 0, z))
            .polygon(6, 2*flats/sqrt(3)).extrude(height).val())


def bolt(length):
    """M3 bolt from the kit that length comes from. Head underside at Z=0, shank to Z=+length."""
    kit = layout.KIT[length]
    dia, high = layout.HEAD[kit]
    key, deep = (2.5, 1.8) if kit == "black" else (2.0, 1.0)
    return (_rod(dia, (0, 0, -high), (0, 0, 1), high).cut(_hex(key, -high-1, deep+1))
            .fuse(_rod(3, (0, 0, 0), (0, 0, 1), length)))


def nut():
    """M3 nut, Z=0 to its thickness, corners on the X axis and flats facing Y."""
    flats, thick = layout.NUT_AF, layout.NUT_T
    return _hex(flats, 0, thick).cut(_rod(3, (0, 0, -1), (0, 0, 1), thick+2))
