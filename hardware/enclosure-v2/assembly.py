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
    text("This guide is for the Waveshare ESP32-S3-SIM7670G-4G board, version 2. Work on a table with everything unplugged and the three fuses F1, F2 and F_BOX out. "
         "The front half sits against the knee plate, the rear half faces the engine. Tighten every bolt only until it is snug."),
    text("The order", HEAD),
    text("Parts A to F need the soldering iron or free access to the boards, so they come first. Then steps 1 to 7 fill and close the case."),
    Spacer(1, 3),
    text('<font color="#c1361c"><b>Test the bare board on USB before part B.</b></font> It must find the SIM, the network, the relay and GPS. After part B you can hardly send it back. '
         'Before you plug it in the first time, set the four small switches on its back (CAM, HUB, 4G, USB) and the slide switch to OFF. <b>HUB and 4G ON together can break the board.</b> No battery and no camera.'),
    Spacer(1, 3),
    text('<font color="#c1361c"><b>Don\'t close the case until it passed the car tests with only the OBD plug in.</b></font> You can do steps 1 to 4 before them and leave it open. Join no other lead to the car before that.'),
    text("What you need", HEAD),
    grid([["Part", "How many", "Where it goes"],
          ["M3 nut", "36", "30 in the two halves, 2 in the right support, 1 in the relay clamp, 3 in the shelf"],
          ["M3 × 8", "3", "The MCP2515 on its shelf"],
          ["M3 × 12", "7", "2 for the right clamp of the Waveshare board, 1 for the CAN bar, 2 for the spacers, 2 for the antenna block"],
          ["M3 × 16", "9", "6 for the logic and driver boards, 3 for the power board"],
          ["M3 × 20", "7", "2 for the Waveshare board's clamps, 1 for the small fob clamp, 4 through the knee plate"],
          ["M3 × 30", "10", "3 for the relays, 2 for the fob clamp with the shelf, 1 for the power converter, 4 close the case"],
          ["M3 washer", "4", "Only under the 4 bolts through the knee plate"],
          ["Resistor, 4,700 or 10,000 ohm", "2", "The logic board, part D. Both the same"],
          ["Wire, 20 cm long", "13", "The two CAN boards and the MCP2515, part E. Plus one short piece"],
          ["Foam strip, 2 mm thick", "about 50 cm", "Relays, power converter and CAN bar"],
          ["Zip ties, tape", "about 10", "Cables, and tape over the nut slots"],
          ["2.5 mm hex key", "1", "Long arm. All bolts are from the black kit"]], [57, 25, 98]),
    Spacer(1, 6),
    text("<b>Printed parts that stay in the box:</b> the two controller clamps and the plain relay clamp from the file printer-4-clamps. "
         "The files waveshare-parts and extra-can-parts take their place."),
    PageBreak(),

    text("A. Measure the new board, then print its four parts", HEAD),
    text("Use calipers. The printed parts have little play, so measure before you print <b>waveshare-parts</b> (about 50 min)."),
    Spacer(1, 4),
    grid([["Measure", "It must be"],
          ["Text on the back", "VER 2.0"],
          ["Board, without the USB port", "110.0 mm long (at most 110.4), 30.45 wide (at most 30.8), 1.6 thick"],
          ["Middle of the USB port", "39.6 mm from the modem end (39.1 to 40.1), and about 3.2 above the back (at most 3.7)"],
          ["Knob of the slide switch", "2.0 mm or less past the edge"],
          ["Bare edge beside the modem, on the USB side", "at least 1.4 mm from the edge to the nearest solder"],
          ["SD card socket and the two small regulators beside it", "3.5 mm high or less"],
          ["Plastic body of your USB plug", "12.0 × 6.2 mm or less"],
          ["Lead of the LTE sticker", "120 mm or more. It is tight"],
          ["Lead of the GPS adapter (IPEX1 to SMA)", "150 mm or more, and less than 2 mm thick"]], [82, 98]),
    Spacer(1, 6),
    result("every value in the range on the right.", "don't print yet. The drawing has to be changed first."),
    Spacer(1, 6),
    text("Look at the thin lip on the left clamp after the print. Cut off any thread that hangs from its underside."),

    text("B. Take the battery holder off", HEAD),
    text("The black holder on the back must go: the CAN boards and the MCP2515 need its place. This can't be undone."),
    Spacer(1, 3),
    steps(["Check again that the bare board passed all its USB tests. Unplug it. No battery may be in the holder.",
           "Find the two gold contacts, one at each end. Cut each one where it leaves the plastic, with small cutters. Don't pry against the board.",
           "Lift the holder off. A small peg sits in a hole of the board.",
           "Cut down what is left. Nothing may stand more than 3 mm above the back.",
           "Check with the beep of your meter that the two flat metal pads are not joined. Then cover both with insulating tape. The one marked + can be live when the board has power."]),
    Spacer(1, 4),
    result("no beep between the two pads, a flat back, and both pads covered.",
           "stop if the holder doesn't lift, and look for metal that is still joined. If a pad came loose, don't use the board before somebody has looked at it."),
    PageBreak(),

    text("C. Take the old parts off", HEAD),
    steps(["Unplug USB and the OBD plug.",
           "Take the two 100 ohm test resistors off OBD wires 6 and 14, if they are still there. Keep them for the send test.",
           "<b>Old board E:</b> unsolder its 3.3 V, GND, TX and RX wires at both ends. Unsolder its two OBD wires from the board only: they stay on the OBD cable. Don't use this board again: it receives, but it can't send.",
           "<b>MCP2515:</b> take off what is left of its old wires, at both ends. Leave the 10,000 ohm resistor between CS and VCC.",
           "<b>Find the four OBD wires with the beep of your meter, never by colour.</b> Two pairs have the same colours. The pin numbers are moulded into the plug: read them, don't count. Hold one probe on pin 3 of the OBD plug and touch the four wire ends, one after the other, until it beeps. "
           "Label that wire. Do the same for pins 6, 11 and 14.",
           "Cover each of the four ends with tape at once. Pins 3 and 11 are a live bus of the car.",
           "Label the 13 wires in the table while they are still on the old board. KILL and heartbeat look the same.",
           "Unsolder them from the old board. Don't cut them, they are only just long enough."]),
    Spacer(1, 5),
    grid([["Wire", "Hole on the old board", "Wire", "Hole on the old board"],
          ["3.3 V", "DC1, the corner pad", "Brake sense", "IO9"],
          ["Ground, logic board", "GND beside IO21", "Battery sense", "IO10"],
          ["Ground, power board", "GND beside DC5", "Cabin sensor", "IO16"],
          ["5 V", "Diode pad beside USB-C", "CAN switch", "RXD (IO44)"],
          ["<b>KILL</b>", "IO48", "SDA", "IO2"],
          ["<b>Heartbeat</b>", "IO21", "SCL", "IO1"],
          ["START sense", "IO8", "", ""]], [42, 53, 36, 49]),
    Spacer(1, 6),
    result("one beep for each OBD pin, on four different wires, and 13 labels.",
           "if a pin beeps on no wire, a joint is broken. If it beeps on two, two wires touch. Find that first."),
    PageBreak(),

    text("D. Solder the wires to the new board", HEAD),
    picture("waveshare-holes.png", 158 * mm),
    Spacer(1, 2),
    steps(["<b>Two resistors on the logic board first</b>, on the solder side: one from P11 to O14, one from N11 to O15. Check the holes first: "
           "P11 and N11 are 3.3 V and beep to A2. N12 and P12 between them are ground and beep to A17, so put sleeving over all four legs. They must lie flat, 3 mm or less.",
           "Hold the board as in the picture and read the name beside each hole. From the back, left and right are swapped.",
           "Push each wire in <b>from the back</b> and solder it on the parts side. Trim the end to 1.5 mm or less.",
           "Start with both grounds, 3.3 V and 5 V. Then the other blue wires on the left, then those on the right. The orange wires come in part E.",
           "Lay the wires flat on the back. There is only 3 mm of room above it."]),
    Spacer(1, 3),
    result("every wire in the hole with its name, and no solder between two holes.",
           "take that wire out again. <b>VBAT and all gray holes stay empty.</b> A wire in the wrong hole can break the board."),
    PageBreak(),

    text("E. Get the two new CAN boards and the MCP2515 ready", HEAD),
    steps(["Measure one CAN board before you print <b>extra-can-parts</b>. It must be no bigger than 28.3 × 10.3 mm. The yellow plastic must start at least 15 mm from the end with 3.3V. If it starts sooner, take the two yellow pins off too. The two boards look the same, so write Engine on one and Body on the other.",
           "Take off the blue screw terminal and the black header of both. Cut the black plastic apart and pull one pin at a time, so the copper rings stay on. Clear the holes with solder wick.",
           "Pull the yellow cap off its two pins on both and throw it away. The pins can stay.",
           "<b>Measure CANH to CANL now</b>, before any wire is on: well above 120 ohm. About 120 ohm means the yellow cap is still on.",
           "Cut 13 new wires, 20 cm long. The four OBD wires are there already. Push all wires in from the side with the chip, solder them on the back, and trim the ends to 2 mm or less."]),
    Spacer(1, 5),
    grid([["Hole", "Engine board", "Body board"],
          ["3.3V", "Logic board W9 or W10 (switched 3.3 V)", "Logic board V11 (switched 3.3 V)"],
          ["GND", "Logic board J17 (ground)", "Logic board L17 (ground)"],
          ["TX", "Waveshare <b>IO11</b>", "This board's own 3.3V hole, with a short wire. It must never send"],
          ["RX", "Waveshare <b>IO13</b>", "MCP2515, pad 4 of the small chip that was taken off (TJA1050)"],
          ["CANH", "OBD pin 6", "OBD pin 3"],
          ["CANL", "OBD pin 14", "OBD pin 11"]], [22, 74, 84]),
    Spacer(1, 7),
    grid([["MCP2515 hole", "Goes to"],
          ["VCC", "Logic board W11 (switched 3.3 V). <b>Never 5 V</b>"],
          ["GND", "Logic board F17 (ground)"],
          ["SO", "Waveshare <b>IO7</b>"],
          ["SI", "Waveshare <b>IO12</b>"],
          ["SCK", "Waveshare <b>IO14</b>"],
          ["CS", "Waveshare <b>IO41</b>. The 10,000 ohm resistor from CS to VCC stays on"],
          ["INT and the blue screw terminal", "Nothing"]], [60, 120]),
    Spacer(1, 6),
    text("J17, L17 and F17 are the ground holes of the old boards. If one is full, any hole that beeps to A17 will do."),
    Spacer(1, 3),
    text("<b>On the MCP2515</b> the wires also go in from the parts side, with 3 mm or less standing out underneath. Pad 4 of the small chip is the last one in the row of four that starts at its pin 1 mark."),
    PageBreak(),

    text("F. Measure before anything gets power", HEAD),
    text("USB, OBD and fuses out. Meter on beep, then on ohms where the table gives a number."),
    Spacer(1, 4),
    grid([["Measure", "It must read"],
          ["Every wire from parts D and E, end to end", "Beep"],
          ["5V to IO14", "No beep"],
          ["IO4 to IO5, IO4 to 3V3, IO4 to GND", "No beep. IO4 is KILL, the emergency stop"],
          ["IO5 to IO6", "No beep"],
          ["IO1 to IO21, IO1 to IO42, IO42 to IO2", "No beep"],
          ["Each hole you soldered, to its neighbours", "No beep"],
          ["5V to GND, and 3V3 to GND", "Not near 0 ohm"],
          ["Logic board O14 to 3.3 V, and O15 to 3.3 V", "The value of your resistors: about 4,700 or 10,000 ohm, or a little less"],
          ["Logic board O14 to O15, and both to A17", "No beep"],
          ["Leg 8 of the chip to GND, on each new CAN board", "About 0 ohm. If it reads about 10,000, bridge the small resistor marked 103 with solder"],
          ["3.3V to GND, on each new CAN board", "Not near 0 ohm"],
          ["The two pads of the battery holder", "Covered with tape"]], [88, 92]),
    Spacer(1, 6),
    result("every line as in the table.", "don't plug anything in. Look for a solder bridge between two holes, or for a wire in the hole beside the right one."),
    text("Then test it on USB", HEAD),
    text("Leave the OBD plug out. The tests are in docs/checks.md. Three of them must pass before the module ever gets power from the car: "
         "the heartbeat stop, KILL, and the crash test."),
    Spacer(1, 4),
    text("The new engine board needs one more test, because old board E passed its self-test and still couldn't send. Put the two 100 ohm resistors side by side "
         "across OBD wires 6 and 14 and let the board send. The meter must show <b>1.5 V or more</b> across them. Take the resistors off afterwards."),
    Spacer(1, 4),
    text("For the car tests with only the OBD plug, put the 3 A fuse into F2. F1 and F_BOX stay out."),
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
    steps(["<b>SIM:</b> push it in the same way as in the USB test.",
           "<b>Switches on the back:</b> CAM, HUB, 4G and USB still OFF. The slide switch at the edge OFF. Never set HUB and 4G ON together.",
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
        text("7. Put it in the car", HEAD),
        text("Disconnect the battery first and wait 5 minutes."),
        Spacer(1, 3),
        steps(["Try the case behind the knee plate, from below on the pedal side. If it doesn't go in, take the antenna block off and stick that antenna somewhere else, "
               "2 cm or more from metal.",
               "Mark and drill the four holes with <b>drilling-template.pdf</b>, printed at 100%: 3 mm first, then 4.3 mm. Look behind the metal before you drill.",
               "Four M3 × 20 with washers, from your side. Start all four before you tighten any. Leave the tape on the slots.",
               "<b>GPS antenna:</b> lay it where it sees the sky through the glass. Keep its cable away from the pedals, the steering column and the airbags.",
               "Check that nothing touches the pedals or the steering column.",
               "Join the leads to the car and connect the battery again, in the order of the chapter Install in docs/build.md. The 3 A fuse goes into F2 before you plug in OBD. "
               "<b>F1 and F_BOX stay out</b> until docs/checks.md tells you to fit them."]),
        Spacer(1, 4),
        result("the module online and a GPS position, with the car at its usual parking spot.",
               "move that antenna first, further from metal. Reception in the closed case has not been tested yet."),
        Spacer(1, 5),
        text("<b>For long parks, unplug OBD.</b> Nobody has measured yet how much the module takes from the car battery while it is parked. It is probably too much for weeks.")]),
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
