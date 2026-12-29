"""Write assembly-instructions.pdf: how to put the printed case together with the Waveshare board. US Letter.

Run RSTART_CASE_BOARD=waveshare python pictures.py first: it draws the pictures.
"""
from pathlib import Path

from PIL import Image as Picture
from reportlab.lib import colors
from reportlab.lib.pagesizes import letter
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.units import mm
from reportlab.platypus import Image, KeepTogether, ListFlowable, ListItem, PageBreak, Paragraph, SimpleDocTemplate, Spacer, Table, TableStyle

HERE = Path(__file__).parent
PICTURES = HERE / "build" / "guide-waveshare"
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


STORY = [
    text("Putting the case together", TITLE),
    text("This guide is only for the printed case. It is for the Waveshare ESP32-S3-SIM7670G-4G board, version 2. The front half sits against the knee plate, "
         "the rear half faces the engine. Tighten every bolt only until it is snug."),
    text("Before you start", HEAD),
    steps(["The soldering, the wiring and the USB tests in docs/build.md and docs/checks.md are done. In the case you can't reach most joints.",
           "The battery holder is off the Waveshare board, and nothing stands more than 3 mm above its back.",
           "The two new CAN boards have no screw terminal and no black header.",
           "USB and OBD are unplugged, and the three fuses F1, F2 and F_BOX are out."]),
    Spacer(1, 3),
    text('<font color="#c1361c"><b>Don\'t close the case until the module passed the car tests with only the OBD plug in.</b></font> You can do steps 1 to 4 before them and leave it open.'),
    text("What you need", HEAD),
    grid([["Part", "How many", "Where it goes"],
          ["M3 nut", "36", "30 in the two halves, 2 in the right support, 1 in the relay clamp, 3 in the shelf"],
          ["M3 × 8", "3", "The MCP2515 on its shelf"],
          ["M3 × 12", "7", "2 for the right clamp of the Waveshare board, 1 for the CAN bar, 2 for the spacers, 2 for the antenna block"],
          ["M3 × 16", "9", "6 for the logic and driver boards, 3 for the power board"],
          ["M3 × 20", "7", "2 for the Waveshare board's clamps, 1 for the small fob clamp, 4 through the knee plate"],
          ["M3 × 30", "10", "3 for the relays, 2 for the fob clamp with the shelf, 1 for the power converter, 4 close the case"],
          ["M3 washer", "4", "Only under the 4 bolts through the knee plate"],
          ["Foam strip, 2 mm thick", "about 50 cm", "Relays, power converter and CAN bar"],
          ["Zip ties, tape", "about 10", "Cables, and tape over the nut slots"],
          ["2.5 mm hex key", "1", "Long arm. All bolts are from the black kit"]], [57, 25, 98]),
    Spacer(1, 6),
    text("<b>Printed parts that stay in the box:</b> the two controller clamps and the plain relay clamp from the file printer-4-clamps. "
         "The files waveshare-parts and extra-can-parts take their place."),
    PageBreak(),

    text("Measure, then print", HEAD),
    text("Do this page when the boards arrive, before any soldering. Use calipers: the printed parts have little play. Measure the Waveshare board before you print <b>waveshare-parts</b> (about 50 min), "
         "and one new CAN board before you print <b>extra-can-parts</b>."),
    Spacer(1, 4),
    grid([["Measure", "It must be"],
          ["Text on the back of the Waveshare board", "VER 2.0"],
          ["Waveshare board, without the USB port", "110.0 mm long (at most 110.4), 30.45 wide (at most 30.8), 1.6 thick"],
          ["Middle of the USB port", "39.6 mm from the modem end (39.1 to 40.1), and about 3.2 above the back (at most 3.7)"],
          ["Knob of the slide switch", "2.0 mm or less past the edge"],
          ["Bare edge beside the modem, on the USB side", "at least 1.4 mm from the edge to the nearest solder"],
          ["SD card socket and the two small regulators beside it", "3.5 mm high or less"],
          ["Plastic body of your USB plug", "12.0 × 6.2 mm or less"],
          ["Lead of the LTE sticker", "120 mm or more. It is tight"],
          ["Lead of the GPS adapter (IPEX1 to SMA)", "150 mm or more, and less than 2 mm thick"],
          ["New CAN board", "28.3 × 10.3 mm or less"],
          ["Yellow plastic on the CAN board", "starts at least 15 mm from the end with 3.3V. If it starts sooner, take its two pins off"]], [82, 98]),
    Spacer(1, 6),
    result("every value in the range on the right.", "don't print yet. The drawing has to be changed first."),
    Spacer(1, 6),
    text("Look at the thin lip on the left clamp after the print. Cut off any thread that hangs from its underside."),

    PageBreak(),

    text("1. Slide in the nuts", HEAD),
    steps(["Push the small support out of the front half's USB hole with a flat screwdriver.",
           "Lay each half on its flat face. Never stand the front half on its open rim, because its tabs could break.",
           "Slide in the <b>blue</b> nuts first, from the inside: two in the front half, two in the rear half. Put a corner in first and push with a hex key until it stops.",
           "Slide in the <b>red</b> and <b>green</b> nuts from outside, the same way. The lower left corner of the front half now gets one, in the slot nearest the corner.",
           "Two slots stay empty, both at the lower left of the front half. A nut that is already in there can stay.",
           "Put tape over the slots on the outer walls. Keep the cable openings free."]),
    Spacer(1, 4),
    result("the nut's hole in the middle of every bolt hole, and a bolt that turns in by hand.",
           "push the nut in further, or clean the slot with a small flat screwdriver. Don't force it."),
    Spacer(1, 5),
    picture("nuts-front-half.png", 113 * mm),
    Spacer(1, 3),
    picture("nuts-rear-half.png", 113 * mm),
    PageBreak(),

    text("2. Put in the Waveshare board", HEAD),
    text("<b>You can't reach the SIM, the antenna sockets or the BOOT and RESET buttons afterwards.</b> So do these three first:"),
    Spacer(1, 2),
    steps(["<b>SIM:</b> put it in the same way as for the USB tests.",
           "<b>Switches on the back:</b> CAM, HUB, 4G and USB still OFF. The slide switch at the edge OFF. "
           "Only if your computer needs HUB ON to find the board, leave HUB ON, with 4G OFF. <b>Never set HUB and 4G ON together.</b>",
           "<b>Antenna leads:</b> LTE on the socket MAIN, the GPS adapter on the socket GNSS. Press each straight down until it clicks. Put a small piece of tape across both. The socket at the WiFi end stays empty."]),
    Spacer(1, 3),
    picture("board-goes-in.png", 130 * mm),
    steps(["Slide two nuts into the right side of the right support.",
           "<b>Supports:</b> the left one stands on the shelf in the lower left corner, the right one on the floor at the right end.",
           "<b>Board:</b> parts side down, modem end right, USB-C at its hole. Lower it straight down. Both leads come up past its right end.",
           "<b>Clamps:</b> right one with both leads in the gap between its arms. Left one with its lip between the board and the wall.",
           "Start all four bolts by hand. Tighten the two M3 × 12, then the right M3 × 20, then the left one. <b>No washers. Only light force on the two M3 × 20:</b> little plastic is under their heads."]),
    Spacer(1, 3),
    result("the board doesn't rock, a USB plug goes in straight, and both antenna leads still move freely.",
           "take the clamps off and look for a wire or a lead under the board. Never bend the board."),
    PageBreak(),

    text("3. Put in the logic and driver boards", HEAD),
    text("USB hole toward you. The numbers on the bolts are their lengths."),
    Spacer(1, 4),
    picture("front-half-filled.png", 165 * mm),
    steps(["Lay the middle clamp under the ten wires between the two boards first. Then lower both boards together.",
           "Logic is left with row 1 at the top. Driver is right with row 18 at the top. Column A is at the outer edge on both.",
           "<b>Outer clamps:</b> slide them in under the wires. Then put in all six M3 × 16.",
           "Lay the wires on the Waveshare board flat, 3 mm high at most. The MCP2515 and the CAN boards will be right above them."]),
    Spacer(1, 4),
    result("nothing rocks, and no wire lies under a board or a clamp.",
           "loosen that clamp, move the wire and try again. Never bend a board to make it fit."),
    PageBreak(),

    text("4. Fill the rear half", HEAD),
    text("The long side with the two cable openings toward you."),
    Spacer(1, 4),
    picture("rear-half-first.png", 140 * mm),
    steps(["<b>Relay foam:</b> cut strips 3 to 4 mm wide. Stick one along each end of every relay's underside, the narrow side beside blade 30 (the outer copper blade). "
           "Do the same on one broad side of START, ACC and M. Leave the middle free for the air slots.",
           "<b>Relays:</b> RUN, START, ACC, M from the left. Blades point away from you, blade 30 at the bottom. Slide one nut into the slot in the edge of the relay clamp from <b>extra-can-parts</b>. "
           "Then the clamp, three M3 × 30.",
           "<b>Power converter:</b> move its loose wire off the gray block. Foam on its back and on its top edge. Stand it on its long edge at the far wall, "
           "solder side to the wall, VOUT end and all wires to the left. Clamp, one M3 × 30.",
           "<b>Fob:</b> buttons up, battery clip end to the left. Button wires go up at the right end, the two battery wires up at the far edge, none under the board. "
           "Lay the clamp with the roof on it, without bolts for now. Then the small clamp, one M3 × 20.",
           "<b>Power board:</b> green terminal at the lower right. Red leads and brown lead go in the wide opening. Upper clamp under the converter's wires, two M3 × 16. "
           "Small lower clamp, one M3 × 16."]),
    Spacer(1, 4),
    result("the fob's buttons are free, and no clamp touches solder, a wire or the battery clip.",
           "take that clamp off again. A pressed fob button would work the car."),
    PageBreak(),

    text("Then the CAN boards and the MCP2515", HEAD),
    picture("can-boards.png", 112 * mm),
    steps(["Stick a strip of foam, 10 mm wide, along the flat underside of the bar.",
           "Lay both new boards in the pockets, chips up, with CANH and CANL toward the power board. Engine board nearest the case wall, body board behind it.",
           "Push the thin end of the bar into the window. Lower the other end onto its post. One M3 × 12.",
           "On the table: hold three nuts in the shelf's slots from below and bolt the MCP2515 on with three M3 × 8. Leave the hole beside VCC empty.",
           "Lay the shelf on the fob clamp's roof, screw terminal toward the case wall. Two M3 × 30 go through the shelf and the fob clamp together."]),
    Spacer(1, 4),
    picture("rear-half-filled.png", 104 * mm),
    Spacer(1, 4),
    result("neither CAN board moves when you pull lightly on a wire, and the fob's buttons are still free.",
           "check that the bar lies flat on its post, and that no wire is under a board."),
    PageBreak(),

    text("5. Lay in the cables", HEAD),
    text("Lay both halves open with their bottom edges together. Every cable lies in an opening at the edge. Nothing is threaded."),
    Spacer(1, 4),
    grid([["Cable", "Opening"],
          ["OBD cable", "Rear half, narrow slot at the bottom. It crosses over the small lower clamp"],
          ["Thick relay leads, brake, START sense and bypass wires", "Rear half, wide opening on the left, side by side"],
          ["Fuse-box lead", "Far end of that same opening. Its stiff black sleeve slants back, toward the engine"],
          ["Two red fuse leads, brown ground lead", "Rear half, wide opening at the bottom"],
          ["Cabin sensor cable", "Front half, slot beside the USB hole"],
          ["The two thin antenna leads, GPS and LTE", "Front half, slot at the lower right. They pass between the bolt heads, not over them"]], [75, 105]),
    Spacer(1, 5),
    steps(["Put a zip tie round each thick jacket, just inside the wall. No zip tie on the thin antenna leads: it would crush them.",
           "Tie the red leads and the brown lead to the OBD cable, 2 to 3 cm below the case. A pull then never reaches the solder.",
           "Put the wire tangle over the logic board, beside the shelf. Keep it off the tall capacitor on the power board.",
           "<b>LTE lead:</b> lay it in with no loop inside. Outside it is only just long enough.",
           "<b>GPS lead:</b> only the thin lead of the adapter goes through the slot, about 5 cm of it stays inside. The gold screw joint stays outside. It is too thick for the slot, and there is no room for it inside."]),
    Spacer(1, 4),
    result("about 10 cm of the GPS lead outside the case, and no lead across a bolt head or on the rim.",
           "lift the lead out of the slot and lay it in again. Don't pull on it: the socket on the board is tiny."),
    PageBreak(),

    text("6. Close it, after the car tests with only the OBD plug", HEAD),
    steps(["Swing the halves shut and look all the way round for a trapped wire. The antenna leads are the easiest to trap.",
           "Put four M3 × 30 into the corner holes on the flat side of the front half.",
           "Unplug OBD, then plug in USB and check that everything still answers.",
           "<b>Spacers:</b> hold the case flat front toward you, USB hole down. Wide spacer left, narrow one right, shaped side toward you. They only line up one way. "
           "One M3 × 12 in the sunk hole of each.",
           "<b>Antenna block:</b> on the back at the bottom, two M3 × 12.",
           "<b>LTE sticker:</b> hold it on the block before you peel it, with its cable end toward the thick relay leads. Lead the cable along the bottom to the slot. "
           "It is tight: about 11 of its 12 cm are used. Stick it on only when it reaches without a pull.",
           "<b>GPS antenna:</b> screw it onto the adapter, only with your fingers. Wrap the joint in tape, because it is bare metal. Leave the thin lead in a small loose loop. "
           "Tie the antenna's thick cable to the OBD cable below the case, so that a pull never reaches the board."]),
    Spacer(1, 4),
    result("no gap before you tighten, and nothing rattles when you shake it gently.",
           "open it and look for a wire on the rim. Never pull the halves together with the bolts."),
    KeepTogether([
        text("7. Mount it behind the knee plate", HEAD),
        text("Stop here until the chapter Check your car in docs/build.md is done. Then disconnect the battery and wait 5 minutes."),
        Spacer(1, 3),
        steps(["Try the case behind the knee plate, from below on the pedal side. If it doesn't go in, take the antenna block off and stick that antenna somewhere else, "
               "2 cm or more from metal.",
               "Mark and drill the four holes with <b>drilling-template.pdf</b>, printed at 100%: 3 mm first, then 4.3 mm. Look behind the metal before you drill.",
               "Four M3 × 20 with washers, from your side. Start all four before you tighten any. Leave the tape on the slots.",
               "<b>GPS antenna:</b> lay it where it sees the sky through the glass. Keep its cable away from the pedals, the steering column and the airbags.",
               "Check that nothing touches the pedals or the steering column.",
               "The case is finished. Go on with the chapter Install in docs/build.md: it joins the leads, the battery and the fuses."]),
        Spacer(1, 4),
        result("a case that doesn't move when you push it, and pedals that move freely.",
               "take the case off and find what it touches. Don't drive before that is solved.")]),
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
