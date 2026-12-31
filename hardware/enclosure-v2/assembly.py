"""Write assembly-instructions.pdf: how to print the case for the module and the one for the cabin sensor, and how to put them together. US Letter.

Run plates.py, sensor_case.py and pictures.py first: they make the print files and the pictures. All counts and times are read from the design.
"""
from collections import Counter
from pathlib import Path

from PIL import Image as Picture
from reportlab.lib import colors
from reportlab.lib.pagesizes import letter
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.units import mm
from reportlab.platypus import Image, KeepTogether, ListFlowable, ListItem, PageBreak, Paragraph, SimpleDocTemplate, Spacer, Table, TableStyle

import concept as K
import layout as L
import plates
import sensor_case as S
from pictures import sliced

HERE = Path(__file__).parent
PICTURES = HERE / "build" / "guide"
INK, SOFT, HAIR = colors.HexColor("#10202a"), colors.HexColor("#41505a"), colors.HexColor("#b8c0c6")
BODY = ParagraphStyle("body", fontName="Helvetica", fontSize=10.5, leading=14.5, textColor=INK)
TITLE = ParagraphStyle("title", BODY, fontName="Helvetica-Bold", fontSize=20, leading=25, spaceAfter=4)
HEAD = ParagraphStyle("head", BODY, fontName="Helvetica-Bold", fontSize=14.5, leading=19, spaceBefore=10, spaceAfter=4)
WIDE = 180 * mm


def text(words, style=BODY):
    return Paragraph(words.replace("M3 × ", "M3\u00a0×\u00a0"), style)


def steps(items):
    return ListFlowable([ListItem(text(i), leftIndent=16, spaceAfter=3.5) for i in items], bulletType="1",
                        bulletFontName="Helvetica-Bold", bulletFontSize=10.5, leftIndent=16)


def picture(name, wide):
    w, h = Picture.open(PICTURES / name).size
    return Image(PICTURES / name, wide, wide * h / w)


def result(good, bad):
    rows = [[text("<b>You should see</b>"), text(good)], [text("<b>If not</b>"), text(bad)]]
    return Table(rows, colWidths=[32 * mm, WIDE - 32 * mm], style=TableStyle([
        ("VALIGN", (0, 0), (-1, -1), "TOP"), ("LINEABOVE", (0, 0), (-1, 0), .8, INK), ("LINEBELOW", (0, -1), (-1, -1), .8, INK),
        ("TOPPADDING", (0, 0), (-1, -1), 4), ("BOTTOMPADDING", (0, 0), (-1, -1), 5), ("LEFTPADDING", (0, 0), (-1, -1), 0)]))


def grid(rows, widths):
    cells = [[text(f"<b>{c}</b>" if i == 0 else c) for c in row] for i, row in enumerate(rows)]
    return Table(cells, colWidths=[w * mm for w in widths], style=TableStyle([
        ("LINEBELOW", (0, 0), (-1, 0), .8, INK), ("LINEBELOW", (0, 1), (-1, -1), .3, HAIR), ("VALIGN", (0, 0), (-1, -1), "TOP"),
        ("TOPPADDING", (0, 0), (-1, -1), 3), ("BOTTOMPADDING", (0, 0), (-1, -1), 4), ("LEFTPADDING", (0, 0), (-1, -1), 0)]))


# every bolt by length: those that go in from the open side, then spacers and antenna block, knee plate, corners
INSIDE, SMALL = Counter(b[4] for b in K.bolts()), Counter(b[3] for b in S.bolts())
CASE = INSIDE + Counter({12: len(L.SPACERS) + len(L.ANTENNA_NUTS), 20: len(L.MOUNTS), 30: len(L.JOINTS)})
HELD = {}
for bolt in K.bolts():
    HELD.setdefault(bolt[4], Counter())[bolt[5].removesuffix(" clamp")] += 1
NUTS = {(n, z): 0 for n, zs in plates.PAUSES.items() for z in zs}
for side, _, _, z in K.nuts():
    NUTS[1 if side == "front" else 2, z + L.POCKET_H] += 1
SHELF_NUTS = sum(n[0] == "shelf" for n in K.bracket_nuts())
SADDLE_NUTS = len(K.bracket_nuts()) - SHELF_NUTS
NUTS[4, L.PAUSE_SMALL] = len(K.bracket_nuts()) + len(S.nuts())


def say(n):
    """A small number as a word, because it stands before a bolt size."""
    return ("no", "one", "two", "three", "four", "five", "six", "seven", "eight")[n]


def bolt_rows():
    """The parts list: how many of each bolt, and what they hold."""
    h, words = HELD, {b[4]: b[3] for b in S.bolts()}
    assert set(CASE) == {8, 12, 16, 20, 30} and set(words) == {"board", "saddle", "lid"}
    where = {
        8: f"{h[8]['mcp']} for the MCP2515",
        12: f"{h[12]['cable saddle']} for the cable saddle, {len(L.SPACERS)} for the spacers, {len(L.ANTENNA_NUTS)} for the antenna block",
        16: f"{h[16]['board']} for the logic and driver boards, {h[16]['power']} for the power board",
        20: f"{h[20]['wave left']} for the left clamp of the Waveshare board, {h[20]['fob top']} for the small fob clamp, {len(L.MOUNTS)} through the knee plate",
        30: f"{h[30]['wave right']} for the right clamp, {h[30]['relay']} for the relays, {h[30]['fob']} for the shelf and the fob clamp, {h[30]['buck']} for the power converter, {len(L.JOINTS)} close the case"}
    small = {long: f"{SMALL[long]} for the sensor's {what}" for what, long in words.items()}
    return [[f"M3 × {n} bolt", str(CASE[n] + SMALL[n]), where[n] + (f", {small[n]}" if n in small else "")] for n in sorted(CASE)]


def print_rows():
    """One row for each print file: what is in it, how long it takes and its pauses."""
    what = {1: "Front half", 2: "Rear half", 3: "Clamps, spacers, antenna block, cable saddle, and the sensor case's lid and saddle", 4: "Right clamp, shelf, and the base of the sensor case"}
    rows = [["File", "What it prints", "Time", "Pauses for nuts"]]
    for n, name in plates.NAMES.items():
        facts, heights = sliced(n), plates.PAUSES.get(n, [])
        stops = [f"{NUTS[n, z]} nuts" + (f" after about {facts['pauses'][i]}" if facts else "") for i, z in enumerate(heights)]
        rows.append([name, what[n], f"{facts['time']}, {facts['grams']} g" if facts else "See the printer", ", then ".join(stops) or "None"])
    return rows


STORY = [
    text("Putting the case together", TITLE),
    text("This guide is only for the two printed cases: the big one for the module with the Waveshare ESP32-S3-SIM7670G-4G board, version 2, and the small one for the cabin sensor. "
         "Soldering, wiring and tests are in docs/build.md and docs/checks.md. The front half of the big case sits against the knee plate, the rear half faces the engine."),
    text("The order of work", HEAD),
    steps(["Print everything, with the nuts inside (pages 2 to 4).",
           "When the Waveshare board arrives, lay it in the printed front half <b>before you solder anything to it</b> (page 5).",
           "Solder, wire and test on USB with docs/build.md and docs/checks.md. In the case you can't reach most joints.",
           "Fill both halves (steps 1 to 5), then do the car tests with only the OBD plug in.",
           "Close the case and mount it (steps 6 and 8)."]),
    Spacer(1, 3),
    text('<font color="#c1361c"><b>Don\'t close the case until the module passed the car tests with only the OBD plug in.</b></font> You can fill both halves before them and leave the case open.'),
    text("What you need", HEAD),
    grid([["Part", "How many", "Where it goes"],
          ["M3 nut", str(sum(NUTS.values())), f"All go in while the parts print: {NUTS[1, L.PAUSE_1]} in the front half, {NUTS[2, L.PAUSE_1] + NUTS[2, L.PAUSE_2]} in the rear half, "
           f"{SHELF_NUTS} in the shelf, {SADDLE_NUTS} in the right clamp, {len(S.nuts())} in the sensor case"],
          *bolt_rows(),
          ["M3 washer", str(len(L.MOUNTS)), "Only under the bolts through the knee plate"],
          ["Foam strip, 2 mm thick", "about 50 cm", "Both clamps of the Waveshare board, relays, power converter"],
          ["Small zip ties", "about 10", "Cables. Two of them, under 5 mm wide, can hold the sensor case"],
          ["Double-sided tape", "a strip", "The sensor case, if you don't use zip ties"],
          ["2.5 mm hex key", "1", "Long arm. All bolts and nuts are from the black kit"]], [42, 32, 106]),
    Spacer(1, 5),
    text("Tighten every bolt only until it is snug. A bolt that you force can break the plastic round its nut."),
    PageBreak(),

    text("Print the parts", TITLE),
    text("Four files, one for each printer. You can also print them one after the other on one printer. Each is there as .gcode, ready to print on a Prusa MINI+, and as .3mf to look at in PrusaSlicer."),
    Spacer(1, 4),
    grid(print_rows(), [51, 52, 33, 44]),
    Spacer(1, 6),
    picture("four-beds.png", 92 * mm),
    Spacer(1, 5),
    steps(["Clean the print sheet. Check that the printer has PETG and a 0.4 mm nozzle.",
           "<b>Be there at the pauses.</b> Lay the nuts for that print beside the printer before you start. The printer waits for you.",
           "Let the sheet cool down before you take a part off. Hold the front half by its walls, never by the thin tabs on its open edge.",
           "Push the small support out of the front half's USB hole with a flat screwdriver.",
           "Look at the thin arms of the clamps. Cut off any thread that hangs from their underside."]),
    PageBreak(),

    text("The pauses: put in the nuts", TITLE),
    text("The printer stops by itself when the nut pockets are open at the top. You drop the nuts in, and the next layers close them in for good. You can't add a nut later."),
    Spacer(1, 3),
    steps(["Wait until the nozzle has moved away and stands still. It and the bed stay hot. Don't touch them.",
           "<b>Don't move the print, the sheet or the bed.</b> If the print shifts, the rest won't line up.",
           "Drop one nut in every six-sided pocket, <b>flat</b>. Use tweezers. The pockets are a little loose, so nothing needs force.",
           "Press each nut down with the end of a hex key. It must lie flat on the bottom and stay <b>below the edge</b> of its pocket. You should see about half a millimeter of wall above it.",
           "Count them against the picture. Run a fingernail or a card over the pockets: nothing may stick out, or the nozzle hits it.",
           "Pull away any loose thread, then choose Resume on the printer. Watch the next two layers.",
           "Don't leave it waiting for long. A print that cools down can come loose from the sheet."]),
    Spacer(1, 4),
    result("a flat layer that closes over every nut, with only the bolt hole left open.",
           "stop the print if a nut is dragged along or stands up. Take the nuts out and start that file again."),
    Spacer(1, 6),
    picture("nuts-front-half.png", 160 * mm),
    PageBreak(),

    text("The rear half pauses twice", HEAD),
    text(f"First {NUTS[2, L.PAUSE_1]} nuts near the start. Much later {NUTS[2, L.PAUSE_2]} more, one in each corner. The corner nuts hold the case shut, so don't miss the second pause."),
    Spacer(1, 4),
    picture("nuts-rear-half.png", 88 * mm),
    Spacer(1, 3),
    picture("nuts-rear-corners.png", 88 * mm),
    Spacer(1, 3),
    text(f"Printer 4 pauses once, for {NUTS[4, L.PAUSE_SMALL]} nuts. Printer 3 doesn't pause."),
    Spacer(1, 3),
    picture("nuts-small-parts.png", 130 * mm),
    PageBreak(),

    text("When the Waveshare board arrives", TITLE),
    text("Do this page before any soldering. The case was drawn from the maker's 3D model, not from a real board, so the first real board has to prove it."),
    Spacer(1, 4),
    steps(["Read the text on the back. It must say <b>VER 2.0</b>. Version 1 doesn't work.",
           "The battery holder on the back may stay on or come off. There is room for it. <b>Never put a battery in it.</b>",
           "Lay the front half on its flat face, USB hole toward you. Lower the bare board in at the lower left: parts side up, USB port at its hole, the two antenna sockets to the left.",
           "Lay both clamps on without foam, and look from the side."]),
    Spacer(1, 4),
    grid([["Look at", "It must be"],
          ["The board in its place", "flat on both ends, with a little play all round. It never needs force"],
          ["USB port", "in the middle of its hole. Your USB plug goes in and out freely"],
          ["Slide switch at the lower edge", "free in its gap in the wall"],
          ["Antenna sockets MAIN and GNSS", "not covered by the left clamp"],
          ["Left and right clamp", "resting on the plastic, about 1 mm above the board, touching no part on it"],
          ["One CAN board in each pocket at the lower right", "flat, chip up, with a little play. Its terminal, header and yellow pins are off"]], [72, 108]),
    Spacer(1, 6),
    text("If you have calipers, compare these too. The drawing expects:"),
    Spacer(1, 3),
    grid([["Measure", "It should be"],
          ["Waveshare board", "110.0 × 30.5 mm and 1.6 thick. Room for 111.5 × 31.7"],
          ["Middle of the USB port", "39.6 mm from the end with the antenna sockets"],
          ["Tallest part on the parts side", "3.5 mm, the memory card socket"],
          ["Underneath, battery holder included", "15.1 mm"],
          ["Plastic body of your USB plug", "15 × 9 mm or less"],
          ["Lead of the LTE sticker", "120 mm or more. It is tight"],
          ["Lead of the GPS adapter (IPEX1 to SMA)", "150 mm or more, and less than 2 mm thick"]], [72, 108]),
    Spacer(1, 6),
    result("a board that lies flat and a USB plug that goes in straight.",
           "stop before you solder. Note what touches. The drawing has to be changed and that part printed again."),
    PageBreak(),

    text("1. Put in the Waveshare board and the CAN boards", HEAD),
    text("<b>You can't reach the SIM or the small switches on the back once the board is clamped.</b> So do these three first:"),
    Spacer(1, 2),
    steps(["<b>SIM:</b> put it in, the same way as for the USB tests.",
           "<b>Switches on the back:</b> CAM, HUB, 4G and USB OFF. The slide switch at the edge OFF. "
           "Only if your computer needs HUB ON to find the board, leave HUB ON, with 4G OFF. <b>Never set HUB and 4G ON together.</b>",
           "<b>Antenna leads:</b> LTE on the socket MAIN, the GPS adapter on GNSS. Press each straight down until it clicks, then put a small piece of tape across both. The socket at the WiFi end stays empty."]),
    Spacer(1, 3),
    picture("board-goes-in.png", 122 * mm),
    Spacer(1, 2),
    steps(["<b>Foam:</b> stick a 2 mm strip under each clamp, where it lies over a board. On the right clamp also under the wide arm, over the chips of the CAN boards.",
           "<b>Waveshare board:</b> parts side up, USB-C at its hole, antenna sockets left. Lower it straight down. Lead both antenna leads out through the slot at the lower left.",
           f"<b>Left clamp:</b> {say(HELD[20]['wave left'])} M3 × 20, no washer. Tighten until the clamp rests on the plastic.",
           "<b>CAN boards:</b> engine board in the pocket marked ENG, body board in BODY. Chip up, 3.3V end toward the logic board, CANH and CANL toward the open bottom edge.",
           f"<b>Right clamp:</b> {say(HELD[30]['wave right'])} M3 × 30. Start all of them by hand, then tighten in turns.",
           "Lead the CAN bus wires across the right clamp just above its lower bolt, not over a bolt head."]),
    Spacer(1, 3),
    result("no board rocks, a USB plug goes in straight, and no wire lies under a clamp.",
           "take the clamp off and look for a wire under it or under the board. Never bend a board."),
    PageBreak(),

    text("2. Put in the logic and driver boards", HEAD),
    text("USB hole toward you. The numbers on the bolts are their lengths. The cable saddle comes last, in step 3."),
    Spacer(1, 3),
    picture("front-half-filled.png", 112 * mm),
    Spacer(1, 2),
    steps(["Lay the middle clamp under the ten wires between the two boards. Tape it to the inner edge of the logic board, so that it stays there. Then lower both boards together and take the tape off.",
           "Logic is left with row 1 at the top. Driver is right with row 18 at the top. Column A is at the outer edge on both.",
           f"<b>Outer clamps:</b> slide them in under the wires. Then put in all {say(HELD[16]['board'])} M3 × 16.",
           "Lay the wires on the Waveshare board flat, 10 mm high at most. The rear half comes right above them."]),
    text("3. Hold the sensor cable", HEAD),
    picture("can-boards.png", 126 * mm),
    Spacer(1, 2),
    steps(["Lay the cabin sensor's cable in the slot at the bottom right and in the groove of the right clamp. About 65 mm of its black jacket goes past the saddle, over the lower edge of the driver board to the logic board.",
           f"Lay the cable saddle over it and put in {say(HELD[12]['cable saddle'])} M3 × 12. Tighten both in turns until the cable can't slide. Don't crush it.",
           "<b>No wire may cross the saddle.</b> With the case closed, only 1 mm is free above its bolt heads."]),
    Spacer(1, 3),
    result("nothing rocks, the sensor cable doesn't move when you pull on it, and no wire lies under a board or a clamp.",
           "loosen that clamp, move the wire and try again. Never bend a board to make it fit."),
    PageBreak(),

    text("4. Fill the rear half", HEAD),
    text("The long side with the two cable openings toward you."),
    Spacer(1, 4),
    picture("rear-half-first.png", 140 * mm),
    steps(["<b>Relay foam:</b> cut strips 3 to 4 mm wide. Stick one along each end of every relay's underside, the narrow side beside blade 30 (the outer copper blade). "
           "Do the same on one broad side of START, ACC and M. Leave the middle free for the air slots.",
           f"<b>Relays:</b> RUN, START, ACC, M from the left. Blades point away from you, blade 30 at the bottom. Then the relay clamp, {say(HELD[30]['relay'])} M3 × 30.",
           "<b>Power converter:</b> move its loose wire off the gray block. Foam on its back and on its top edge. Stand it on its long edge at the far wall, "
           f"solder side to the wall, VOUT end and all wires to the left. Clamp, {say(HELD[30]['buck'])} M3 × 30.",
           "<b>Fob:</b> buttons up, battery clip end to the left. Button wires go up at the right end, the two battery wires up at the far edge, none under the board. "
           f"Lay the clamp with the roof on it, without bolts for now. Then the small clamp, {say(HELD[20]['fob top'])} M3 × 20.",
           "<b>Power board:</b> green terminal at the lower right. Red leads and brown lead go in the wide opening. Upper clamp under the converter's wires, two M3 × 16. "
           "Small lower clamp, one M3 × 16."]),
    Spacer(1, 4),
    result("the fob's buttons are free, and no clamp touches solder, a wire or the battery clip.",
           "take that clamp off again. A pressed fob button would work the car."),
    PageBreak(),

    text("Then the MCP2515 on its shelf", HEAD),
    steps([f"On the table: lay the MCP2515 on the shelf, parts up, with its row of wires to the left. Its blue screw terminal may stay on. Bolt it on with {say(HELD[8]['mcp'])} M3 × 8. The nuts are in the shelf already. Leave the hole beside VCC empty.",
           f"Lay the shelf on the fob clamp's roof, screw terminal toward the case wall. Put {say(HELD[30]['fob'])} M3 × 30 through the shelf and the fob clamp together."]),
    Spacer(1, 3),
    picture("rear-half-filled.png", 112 * mm),
    Spacer(1, 3),
    result("the MCP2515 doesn't rock, and the fob's buttons are still free.",
           "check that no wire is caught under the shelf."),
    text("5. Lay in the cables", HEAD),
    text("Lay both halves open with their bottom edges together. Every cable lies in an opening at the edge. Nothing is threaded."),
    Spacer(1, 3),
    grid([["Cable", "Opening"],
          ["OBD cable", "Rear half, narrow slot at the bottom. It crosses over the small lower clamp"],
          ["Thick relay leads, brake, START sense and bypass wires", "Rear half, wide opening on the left, side by side"],
          ["Fuse-box lead", "Far end of that same opening. Its stiff black sleeve slants back, toward the engine"],
          ["Two red fuse leads, brown ground lead", "Rear half, wide opening at the bottom"],
          ["Cabin sensor cable", "Front half, slot at the lower right, under its saddle"],
          ["The two thin antenna leads, GPS and LTE", "Front half, slot at the lower left"]], [75, 105]),
    PageBreak(),

    text("Secure the cables", HEAD),
    steps(["<b>OBD cable:</b> put a zip tie round its jacket, just inside the wall. The slot has a rib that squeezes the jacket and holds it when the case closes. No zip tie on the thin antenna leads: it would crush them.",
           "Tie the red leads and the brown lead to the OBD cable, 2 to 3 cm below the case. A pull then never reaches the solder.",
           "Put the wire tangle over the logic board, beside the shelf. Keep it off the tall capacitor on the power board.",
           "<b>LTE lead:</b> lay it in with no loop inside. Outside it is only just long enough.",
           "<b>GPS lead:</b> only the thin lead of the adapter goes through the slot. The gold screw joint stays outside. It is too thick for the slot."]),
    Spacer(1, 3),
    result("about 10 cm of the GPS lead outside the case, and no lead across a bolt head or on the edge.",
           "lift the lead out of the slot and lay it in again. Don't pull on it: the socket on the board is tiny."),
    text("6. Close it, after the car tests with only the OBD plug", HEAD),
    steps(["Swing the halves shut and look all the way round for a trapped wire. The antenna leads are the easiest to trap.",
           f"Put {say(len(L.JOINTS))} M3 × 30 into the corner holes on the flat side of the front half.",
           "Unplug OBD, then plug in USB and check that everything still answers.",
           "<b>Spacers:</b> hold the case flat front toward you, USB hole down. Wide spacer left, narrow one right, shaped side toward you. They only line up one way. "
           "One M3 × 12 in the sunk hole of each.",
           f"<b>Antenna block:</b> on the back at the bottom, {say(len(L.ANTENNA_NUTS))} M3 × 12.",
           "<b>LTE sticker:</b> only now, with the case closed. Hold it on the block before you peel it, with its cable end toward the slot of the antenna leads. Lead the cable slanting across the bottom, the shortest way. "
           "It is tight: about 105 of its 120 mm are used. Stick it on only when it reaches without a pull.",
           "<b>GPS antenna:</b> screw it onto the adapter, only with your fingers. Wrap the joint in tape, because it is bare metal. Leave the thin lead in a small loose loop. "
           "Tie the antenna's thick cable to the OBD cable below the case, so that a pull never reaches the board."]),
    Spacer(1, 3),
    result("no gap before you tighten, and nothing rattles when you shake it gently.",
           "open it and look for a wire on the edge. Never pull the halves together with the bolts."),
    PageBreak(),

    text("7. The cabin sensor's case", HEAD),
    text("A base, a lid and a small saddle that holds the cable. The sensor board has no header pins any more: its wires are soldered on, straight toward the cable."),
    Spacer(1, 4),
    picture("sensor-case.png", 150 * mm),
    Spacer(1, 4),
    steps([f"<b>Board:</b> lay it in the base, blue block up, with the bead at the end with the air slots. Put {say(SMALL[8])} M3 × 8 through the hole in the board. Bend the wires away from the bolt first. Stop as soon as the board can't turn.",
           "<b>Cable:</b> lay it in the slot at the other end. The black jacket must reach past the saddle's place, and the thin wires behind it stay a little loose.",
           f"<b>Saddle:</b> ribs down on the cable, {say(SMALL[16])} M3 × 16. Tighten both in turns until the cable can't slide. It holds the pull, so the solder never does.",
           "Pull on the cable, gently at first. Nothing may move at the board.",
           "<b>Lid:</b> its tab closes the slot over the cable. " + f"Put in {say(SMALL[20])} M3 × 20. The bead must not touch the plastic."]),
    text("Fix it in the car", HEAD),
    text("In open cabin air, 30 cm or more from the module, away from the heater vents, the sun and the pedals. Then choose one:"),
    Spacer(1, 3),
    steps(["<b>Double-sided tape</b> on the flat back. Clean both sides with alcohol first, and press for half a minute.",
           "<b>Two zip ties</b> through the two tunnels in the base, round something that doesn't move. Never round a steering part or an airbag cable."]),
    Spacer(1, 4),
    result("a case that doesn't move when you pull lightly on the cable, and air slots that are free.",
           "clean the place again or use the zip ties. A loose box must not fall between the pedals."),
    PageBreak(),

    text("8. Mount the big case behind the knee plate", HEAD),
    text("Stop here until the chapter Check your car in docs/build.md is done. Then disconnect the battery and wait 5 minutes."),
    Spacer(1, 3),
    text("The holes are in the same four places as for every version of this case. If they are in the plate already, don't drill again."),
    Spacer(1, 3),
    steps(["Try the case behind the knee plate, from below on the pedal side. If it doesn't go in, take the antenna block off and stick that antenna somewhere else, "
           "2 cm or more from metal.",
           "Mark and drill the four holes with <b>drilling-template.pdf</b>, printed at 100%: 3 mm first, then 4.3 mm. Look behind the metal before you drill.",
           f"Put in {say(len(L.MOUNTS))} M3 × 20 with washers, from your side. Start all four before you tighten any.",
           "<b>GPS antenna:</b> lay it where it sees the sky through the glass. Keep its cable away from the pedals, the steering column and the airbags.",
           "Lead the sensor cable the same way, and tie it down so that it can't hang near the pedals.",
           "Check that nothing touches the pedals or the steering column.",
           "The case is finished. Go on with the chapter Install in docs/build.md: it joins the leads, the battery and the fuses."]),
    Spacer(1, 4),
    result("a case that doesn't move when you push it, and pedals that move freely.",
           "take the case off and find what it touches. Don't drive before that is solved."),
]


def footer(canvas, doc):
    canvas.setFont("Helvetica", 9)
    canvas.setFillColor(SOFT)
    canvas.drawRightString(letter[0] - 18 * mm, 10 * mm, f"Page {doc.page}")


if __name__ == "__main__":
    out = HERE / "assembly-instructions.pdf"
    SimpleDocTemplate(str(out), pagesize=letter, leftMargin=18 * mm, rightMargin=18 * mm, topMargin=13 * mm, bottomMargin=16 * mm,
                      title="Putting the case together").build(STORY, onFirstPage=footer, onLaterPages=footer)
    print(out)
