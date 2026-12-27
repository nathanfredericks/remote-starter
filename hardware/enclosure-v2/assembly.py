"""Write assembly-instructions.pdf: how to put the printed case together, with the pictures from pictures.py. US Letter."""
from pathlib import Path

from PIL import Image as Picture
from reportlab.lib import colors
from reportlab.lib.pagesizes import letter
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.units import mm
from reportlab.platypus import Image, KeepTogether, ListFlowable, ListItem, PageBreak, Paragraph, SimpleDocTemplate, Spacer, Table, TableStyle

HERE = Path(__file__).parent
PICTURES = HERE / "build" / "guide"
INK, SOFT, HAIR = colors.HexColor("#10202a"), colors.HexColor("#41505a"), colors.HexColor("#b8c0c6")
BODY = ParagraphStyle("body", fontName="Helvetica", fontSize=10.5, leading=14.5, textColor=INK)
TITLE = ParagraphStyle("title", BODY, fontName="Helvetica-Bold", fontSize=20, leading=25, spaceAfter=4)
HEAD = ParagraphStyle("head", BODY, fontName="Helvetica-Bold", fontSize=14.5, leading=19, spaceBefore=10, spaceAfter=4)
WIDE = 180 * mm


def text(words, style=BODY):
    return Paragraph(words, style)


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
    text("Work on a table with everything unplugged and all three fuses out. The front half sits against the knee plate, the rear half faces the engine. "
         "Tighten every bolt only until it is snug."),
    text("Before you start", HEAD),
    text("These need the soldering iron or free access to the boards, so do them first:"),
    Spacer(1, 3),
    steps(["Take off old board E.",
           "The big blue board (MCP2515) comes back. Solder its wires on again. The next page has the list.",
           "Get the two new CAN boards ready and solder their wires. The next page shows how."]),
    Spacer(1, 4),
    text('<font color="#c1361c"><b>Don\'t close the case until the car tests are done.</b></font> You can do steps 1 to 4 now and leave it open.'),
    text("What you need", HEAD),
    grid([["Part", "How many", "Where it goes"],
          ["M3 nut", "34", "30 in the two halves, 1 in the relay clamp, 3 in the shelf"],
          ["M3 × 8", "3", "The MCP2515 on its shelf"],
          ["M3 × 12", "5", "1 for the CAN bar, 2 for the spacers, 2 for the antenna block"],
          ["M3 × 16", "9", "6 for the logic and driver boards, 3 for the power board"],
          ["M3 × 20", "7", "2 for the T-SIM, 1 for the small fob clamp, 4 through the knee plate with washers"],
          ["M3 × 30", "10", "3 for the relays, 2 for the fob clamp with the shelf, 1 for the power converter, 4 close the case"],
          ["Foam strip, 2 mm thick", "about 50 cm", "Relays, power converter and CAN bar"],
          ["Zip ties, tape", "about 10", "Cables, and tape over the nut slots"],
          ["2.5 mm hex key", "1", "Long arm. All bolts are from the black kit"]], [45, 28, 107]),
    PageBreak(),

    text("Get the two new CAN boards ready", HEAD),
    text("Do this for both boards, with everything unplugged."),
    Spacer(1, 3),
    steps(["Measure one board. It must be no bigger than 28.3 × 10.3 mm. The yellow plastic must start at least 15 mm from the end with 3.3V. If it starts sooner, take the two yellow pins off too.",
           "Take off the blue screw terminal and the black header. Cut the black plastic apart and pull one pin at a time, so the copper rings stay on. Clear the holes with solder wick.",
           "Pull the yellow cap off its two pins and throw it away. The pins can stay.",
           "Cut the new wires about 20 cm long. Push them in from the side with the chip, solder them on the back, and trim the ends to 2 mm or less."]),
    Spacer(1, 5),
    grid([["Hole", "Engine board", "Body board"],
          ["3.3V", "Switched 3.3 V on the logic board: W9 or W10", "Switched 3.3 V on the logic board: V11"],
          ["GND", "Ground on the logic board, where board E had it", "Ground on the logic board, where the old body board had it"],
          ["TX", "IO11 on the T-SIM", "To this board's own 3.3V hole. It must never send"],
          ["RX", "IO13 on the T-SIM", "Pad 4 of the small chip (TJA1050) on the MCP2515"],
          ["CANH", "OBD pin 6", "OBD pin 3"],
          ["CANL", "OBD pin 14", "OBD pin 11"]], [22, 74, 84]),
    Spacer(1, 6),
    grid([["MCP2515 hole", "Goes to"],
          ["VCC", "Switched 3.3 V on the logic board: W11. <b>Never 5 V</b>"],
          ["GND", "Ground on the logic board, where it was before"],
          ["CS", "IO47 on the T-SIM, plus a 10,000 ohm resistor to VCC, which should still be there"],
          ["SO, SI, SCK", "IO18, IO17, IO14 on the T-SIM"],
          ["INT and the blue screw terminal", "Nothing"]], [60, 120]),
    Spacer(1, 6),
    text("<b>Then measure with the meter, everything unplugged:</b>"),
    Spacer(1, 3),
    steps(["CANH to CANL on each new board, before its bus wires go on: well above 120 ohm. If you read about 120 ohm, the yellow cap is still on.",
           "Leg 8 of each chip to GND: about 0 ohm. If you read about 10,000 ohm, bridge the small resistor marked 103 with solder.",
           "3.3V to GND: not near 0 ohm."]),
    Spacer(1, 4),
    result("the three readings above on both boards.", "don't plug anything in. Look for a solder bridge between two holes."),
    PageBreak(),

    text("1. Slide in the nuts", HEAD),
    steps(["Push the small support out of the front half's USB hole with a flat screwdriver.",
           "Lay each half on its flat face. Never stand the front half on its open rim, because its tabs could break.",
           "Slide in the <b>blue</b> nuts first, from the inside: three in the front half, two in the rear half. Put a corner in first and push with a hex key until it stops.",
           "Slide in the <b>red</b> and <b>green</b> nuts from outside, the same way.",
           "Two slots stay empty: the pair at the lower left of the front half, where board E was. Nuts already in there can stay.",
           "Put tape over the slots on the outer walls. Keep the cable openings free."]),
    Spacer(1, 4),
    result("the nut's hole in the middle of every bolt hole, and a bolt that turns in by hand.",
           "push the nut in further, or clean the slot with a small flat screwdriver. Don't force it."),
    Spacer(1, 6),
    picture("nuts-front-half.png", 118 * mm),
    Spacer(1, 4),
    picture("nuts-rear-half.png", 118 * mm),
    PageBreak(),

    text("2. Fill the front half", HEAD),
    text("USB hole toward you. The numbers on the bolts are their lengths."),
    Spacer(1, 4),
    picture("front-half-filled.png", 165 * mm),
    steps(["<b>Lower left corner:</b> stays empty. Board E was there.",
           "<b>T-SIM:</b> straight down, battery holder into the hollow, USB-C at the hole, wires up. Then its left and right clamps, one M3 × 20 each.",
           "<b>Logic and driver boards:</b> lay the middle clamp under the ten wires between them first. Lower both together. Logic is left with row 1 at the top. "
           "Driver is right with row 18 at the top. Column A is at the outer edge on both.",
           "<b>Outer clamps:</b> slide them in under the wires. Then put in all six M3 × 16."]),
    Spacer(1, 4),
    result("nothing rocks, and no wire lies under a board or a clamp.",
           "loosen that clamp, move the wire and try again. Never bend a board to make it fit."),
    PageBreak(),

    text("3. Fill the rear half", HEAD),
    text("Wide cable opening toward you."),
    Spacer(1, 4),
    picture("rear-half-first.png", 140 * mm),
    steps(["<b>Relay foam:</b> cut strips 3 to 4 mm wide. Stick one along each end of every relay's underside, the narrow side beside blade 30 (the outer copper blade). "
           "Do the same on one broad side of START, ACC and M. Leave the middle free for the air slots.",
           "<b>Relays:</b> RUN, START, ACC, M from the left. Blades point away from you, blade 30 at the bottom. Slide one nut into the slot in the edge of the <b>new</b> relay clamp. "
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

    text("4. Put on the CAN boards and the MCP2515", HEAD),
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
          ["GPS cable and thin LTE lead", "Front half, slot at the lower right"]], [75, 105]),
    Spacer(1, 5),
    steps(["Put a zip tie round each thick jacket, just inside the wall.",
           "Tie the red leads and the brown lead to the OBD cable, 2 to 3 cm below the case. A pull then never reaches the solder.",
           "Put the wire tangle over the logic board, beside the shelf. Keep it off the tall capacitor on the power board."]),
    text("6. Close it, after the car tests", HEAD),
    steps(["Swing the halves shut and look all the way round for a trapped wire.",
           "Put four M3 × 30 into the corner holes on the flat side of the front half.",
           "Plug in USB and check that everything still answers.",
           "<b>Spacers:</b> hold the case flat front toward you, USB hole down. Wide spacer left, narrow one right, shaped side toward you. They only line up one way. "
           "One M3 × 12 in the sunk hole of each.",
           "<b>Antenna block:</b> on the back at the bottom, two M3 × 12. Stick the LTE antenna on it with its cable end toward the thick relay leads, "
           "and lead the cable along the bottom to the GPS slot."]),
    Spacer(1, 4),
    result("no gap before you tighten, and nothing rattles when you shake it gently.",
           "open it and look for a wire on the rim. Never pull the halves together with the bolts."),
    KeepTogether([
        text("7. Put it in the car", HEAD),
        text("Disconnect the battery first and wait 5 minutes."),
        Spacer(1, 3),
        steps(["Try the case behind the knee plate, from below on the pedal side. If it doesn't go in, take the antenna block off and stick that antenna somewhere else, "
               "2 cm or more from metal.",
               "Mark and drill the four holes with <b>drilling-template.pdf</b>, printed at 100%: 3 mm first, then 4.5 mm. Look behind the metal before you drill.",
               "Four M3 × 20 with washers, from your side. Start all four before you tighten any. Leave the tape on the slots.",
               "Check that nothing touches the pedals or the steering column."])]),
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
