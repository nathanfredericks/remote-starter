# Measurements

For the module with the Waveshare ESP32-S3-SIM7670G-4G board. Everything known about the parts, in mm. The car is a 2009 Ford Focus SE sedan. The owner built the module and measured it and the car.

Sources: C = calipers, S = 600 dpi scan, D = maker's drawing or 3D model, P = read from photos, about ±0.5. The photos, scans and reports in `build/` are not in the repository.

| Part | Value | Source |
|---|---|---|
| Perfboards (power, logic, driver) | 50 × 70 × 1.36 | C |
| Perfboard corner holes | 2.80 across as bought, M3 needs them drilled to 3.2. Spacing 65.7 × 45.7. Centres 2.05 from the column A short edge, 2.50 from the row 18 long edge | S |
| Perfboard hole grid | 24 × 18 at 2.54, first hole 5.68 from the column A short edge | S |
| Tallest part from the board's underside | power 20, logic 13.15, driver 20.85 | C |
| Solder underneath | 3 on every board | C |
| Waveshare board | 110.02 × 30.46 × 1.60, parts 3.5 above the parts side at most, 3.5 below the back at most, without camera and battery holder. Not measured on a real board | D |
| Waveshare board holes | 2.0 across, spacing 25.78 × 105.85, too small for M3 | D |
| LilyGO T-SIM7080G-S3, the board the front half was drawn for | 110.5 × 32.9 × 1.17, tallest 7.44 from the underside, battery holder 77.02 × 20.94 to 15.0 below it, 8 from the GPS end. Holes 2.0 across, spacing 27.71 × 105.59 | C, D |
| MCP2515 | 39.47 × 27.59, 11 tall, 3.5 below. Holes 3.45, spacing 35.12 × 23.02, 2.10 and 2.50 from the long edges | C, S |
| Older small CAN boards (two, not used) | 15.37 × 13.5, 3 tall, 2.5 below. Two holes each, 3.50, 10.90 apart, 2.68 from the long edge opposite the pins | C, S |
| Buck | 40 × 20, 5.36 tall, 1 below, no holes | C |
| Fob | the 5-button copy is exactly the size of the original. Bare board 37.51 × 28.95 × 0.90, 2.97 with its chip, allow 5 above and 3 below, wires leave the top, no holes | C |
| Relay | 23.20 × 15.34 × 25.42, blades 12 long. Copper 6.32 × 0.76, silver 4.81 × 0.72 | C |
| F2 holder | 35.31 × 41 × 11.54, outside the case, leads 3.45 across and at most 60 long | C |
| M3 nuts, black kit (used) | 5.5 across the flats, 2.3 thick. 120 in the kit | C |
| M3 nuts, button head kit (spare) | 5.40 across the flats, 2.3 thick | C |
| Black M3 cap screws | thread 2.87, head 5.36 × 3.10. Lengths 4, 8, 12, 16, 20, 30, 20 of each on the label | C |
| M3 button heads | thread 2.85, head 5.40 × 1.5. Lengths 8, 12, 16, 20, 30 of each on the label | C |
| M3 washers | black kit 6.85 × 0.36, button head kit 7.0 × 0.5 | C |
| Cables | OBD 6.6, TV coax 6.8, antenna leads 1.1. USB-C plug 10.16 × 4.66 × 14.6 | C |
| LTE sticker | 110 × 20 on 120 of cable | C |
| GPS antenna | active, about 3 m of cable with an SMA plug, on an IPEX1 to SMA adapter lead of 150 to 200. Not measured | seller |

## What the photos settle

- **Perfboard short edges.** Each has a column of flat, plated pads with no holes, up to about 4.3 in from the edge.
  They are unsoldered on the power and logic boards, so a flat rail may carry the board there. Plastic does not short them.
  A few joints in the first hole column bulge toward the edge, so keep rails to 4.0 under the board.
- **Power board terminal.** The green F2 terminal is soldered in column A, 2nd and 4th hole from the row 18 long edge,
  so it covers about 3.9 to 14.2 from that edge (row 18 is 3.96 from it on the scan; the photo alone gave 3.4 to 13.6) and overhangs the short edge by about 2. Its wires leave over the short edge.
  An M3 head (5.5 across) does not fit on the corner hole beside it. **Use three bolts, and only support that corner.**
- **Relay blades.** Blade 30 (copper) is about 3.7 from the narrow end of the body. The two copper blades leave about 4.5 bare
  on each side. The three silver blades sit at the other end and carry the thick red heat-shrink. Put the blade 30 end down:
  up to about 16 high, retainers may reach 2 over each side of the blade face without meeting a blade or heat-shrink.
- **Buck.** The underside is flat and bare except for pads within 3.5 of each short end. On top, parts reach every edge,
  so hold it down with foam on the square grey inductor, its tallest part.
- **Fob (the original 4-button board, not the one in the module).** A bare band runs round both faces, but the outline has shallow notches, and a battery clip sits on one underside corner.
- **MCP2515 and small CAN boards.** The laminate round the holes is bare on both faces, with room for an M3 head.

## Bolts

Everything comes from the black kit: 3 M3×8, 7 M3×12, 9 M3×16, 7 M3×20, 10 M3×30 and 36 nuts, plus 4 washers for the knee plate. There is no M3×10 or M3×6. `layout.py` holds the sizes.

Not under the left bolt of the Waveshare board: a washer, 6.85 across, does not fit beside the corner column there.

## The Waveshare board in the case

From the maker's 3D model of version 1 and the drawing of version 2. **Only version 2 ("VER 2.0" on the back) is supported, and no real board has been measured yet.**

- **Place.** It lies parts side down with the modem end to the right, X 24.0 to 134.0 and Y 6.5 to 37.0 in the front half, parts side at Z 22.5, back at Z 24.1.
  The USB port meets the opening that is printed already. The front half was drawn for a LilyGO T-SIM7080G-S3, and its shape is the same for both boards.
- **What holds it.** Two supports and two clamps from `print/waveshare-and-can-parts.gcode`. The left support stands on the shelf in the lower left corner, the right one on the floor.
  M3×20 at (15.54, 7.28) and (160.85, 21.9), M3×12 at (142.3, 28.2) and (142.3, 10.45) into nuts in the right support. The heads of both M3×20 rest on little plastic (6 to 7 mm²): tighten them gently.
- **Where it may be touched.** Both ends of the back, and on the parts side the corners and the outer 1.4 of the edge beside the modem. The modem's solder pads begin right after that.
- **The battery holder comes off.** With it on, the board would overlap the MCP2515 by 11 and the CAN boards by 9. What is left of it may be 3 high.
- **Wires** go in from the back. Their ends on the parts side are 1.5 at most, and on the back they lie 3 high at most.
- **Not within reach when mounted:** SIM, antenna sockets, BOOT, RESET.

Measure on the real board before printing:

| What | Value to expect | Limit |
|---|---|---|
| Board | 110.0 × 30.45 × 1.6 | 110.4 × 30.8 |
| USB port | middle 39.6 from the modem end, 3.22 above the back | ±0.5 |
| Knob of the slide switch | 0.9 to 2.0 past the edge | 2.0 |
| Bare edge beside the modem, USB side | about 1.7 | at least 1.4 |
| SD socket, regulators H5 and H6 | 3.5 and 1.7 high | 3.5 |
| Body of the USB plug | 10.16 × 4.66 | 12.0 × 6.2 |

## The space in the car (tape measure)

Seen from the driver's seat, looking forward.

| Free space behind the knee plate | Value |
|---|---|
| Left to right | 190 |
| Height above the hood release recess | about 100 |
| Depth from the back of the plate | about 175 |
| Straight ruler across the back | touches about 30 on the left, 10 on the right |
| Steel thickness | about 1.5 |
| Left edge of the left slot to left edge of the right slot | 134 |
| Each slot | 8 wide, roughly 30 tall (the photos show about 21 tall, nothing depends on it) |
| Room for bolt heads behind the dash trim | about 5, the heads need 3.5 |
| Taking the plate off | fairly easy, but the owner prefers to leave it on |

## The knee plate (model in `plate.py`)

Rebuilt from 14 photos (nine from the driver's side, five from behind) and two LiDAR scans. About 296 × 197 overall.

- **Shape.** Flat at the left and right. The middle bows about 11 toward the driver. The two long ribs bulge backward by 2 to 5.
  Below a step near the bottom, the plate stands about 9 further back. The hood release recess sticks out about 35 behind.
- **Accuracy.** Flat areas and bow about 1, edges, slots and ribs about 2, overall size about 2%.
- **Scale.** The photo solution came out small: by 2% in the scans, 2.7% against a tape in one photo and 4.7% against the 134 between
  the slots. `plate.SCALE` uses 1.025, and `case_plan.py` checks the case from 1.01 to 1.047.
- **Raw LiDAR check.** The scans are noisy: half of the points lie within 2.5 (first scan) and 3.9 (second scan) of the model. On average the
  flats and the bow match within 1.6. Both scans put the lower panel 3.5 closer to the driver than the model does. The photos
  don't show that, and it would only give the case more room.
- **What limits the case.** Black trim and a bracket on the left, black trim on the right, the recess below.
- **Flat spots for bolts.** The flat areas all lean 4.35 degrees in the plate frame, so the case leans with them. On the right, flat metal
  starts near x 95 in the case frame. A bolt at x 90 would sit on the foot of the bow.
- **Behind the case.** The nearest metal is two hanging strips, about 33 behind the lid. A soft taped hose at the upper left is about 10 away,
  give or take 10. Estimated from photos.
- **Getting it in.** The plate stays on. The case (170 × 96 × 83 with spacers) goes in from below, on the pedal side. The gap above the mounted plate is too small, about 45 to 60.

`case_plan.py` holds the outside, 170 × 96 × 72, and its checks.

## The soldered build (from photos)

- **Wire lengths:** most are about 15, 20, 30 or 45 cm.
- **Tangled:** the wires are knotted and may not come apart. No step may untangle them or push one through a closed hole. Every board
  goes in from the open side, every lead lies in an open slot at the seam, and the middle of the case stays free for the slack.
- Only what two independent readings of the photos agree on is listed as settled.

Settled (holes in parts-side letters):

- **MCP2515.** No pin header: wires go straight into the holes. A bare strand repairs SO and a resistor lies along the header edge, so nothing
  may press there. The corner hole beside VCC is not clear.
- **OBD cable.** Orange pair in A13, green pair in A10. The four bus wires are lengthened with red joints about 40 long, right at the jacket.
  After the joints both pairs are blue and white/blue.
- **Driver board.** Nine IRLZ44N, tabs toward row 1. Relay wires leave over row 1, fob wires over row 18, nothing over the X edge. Smallest gap
  between tabs about 1.5. The ground solder at X18 reaches about 2.3 to 2.7 from the hole's centre.
- **Corner holes** of the logic, driver and power boards are still 2.8 to 3.0 wide. Solder lies 1.1 to 2.4 from the centre at logic A1, X1 and A18
  (solder side) and at driver X18. At power A18 the green terminal leans over the hole.
- **Logic board.** The fob's 1N4007 is on the board (U2 to U5, band at U5) and the fob plus wire is in U6. Fob minus W17. Brake lead E9. CAN grounds F17,
  J17, L17. The sensor's black jacket ends 2 to 13 from the X edge, on short wires in X15, X17 and L7.
- **Power board.** F2 leads leave over edge A, centred 3.5 to 7 above the board (the two readings differ, so the opening takes both). The green terminal
  is 17.7 to 19.5 high and hangs 0.5 to 2 over edge A. The brown ground lead (3.2) leaves over edge A on the solder side at row 9 and stands 3.2 to
  4.5 off that face. Live solder may sit right at edge A near A13. The OBD jacket ends about 31 from edge A.
- **Relays.** M 87 and ACC 30 meet in a stiff red joint (45 long, 11.5 across), which goes on to RUN 30. Blade 30 is the outer copper one, 87 is 8 further in.
  Largest distance between blades: M to ACC 20, ACC to START 40, M or ACC to RUN 90. From START 30 it is 99 to 110 to the F_BOX fuse holder.
  Sleeves stand out up to 26 (START 87). The red joint turns 50 to 60 degrees at most, so it needs about 50 in front of the blades.
- **Holders and sensor on the leads.** F1 about 45 × 38, F_BOX about 28 × 43, sensor board about 38 × 15, splices up to 12 across.

Shortest wire of each pair, joint to joint, from the photos (more likely too short than too long). The wires of the controller board were measured on the T-SIM and move over to the Waveshare board.
Wires to the two CAN boards and the MCP2515 are new and 200 long. The tightest one on the Waveshare board is the ground wire from power W9: 90% of its length.

| Pair | Shortest |
|---|---|
| Logic to driver | not measurable. Blue (T10 or W13 to A7) 170 to 260. The other nine cannot be followed |
| Logic to controller board | 105 to 130 |
| Controller board to power | 125 to 150 |
| Power to buck | 140 to 155 |
| Power to relays | 135 to 165 |
| Logic to fob | 150 to 165 |
| Driver to relays | 190 to 300 |
| Driver to fob | 200 to 250 |

## Antennas

- **LTE sticker** 110 × 20 on 120 of cable. Antenna makers ask for about 20 to the nearest metal. Inside the case that is impossible, so it goes on a
  solid block behind the rear face (`ANTENNA` in `layout.py`), 15 off the case and about 18 from the relay nuts. The lead comes up past the modem end of the board,
  leaves through the GPS opening and runs along the bottom: 107 to 117 of its 120. Turn the end with the cable toward the opening. Where it leaves the sticker is not measured.
- **GPS** antenna, active, on an adapter lead. Only the thin lead goes through the GPS opening, 7.6 square, together with the LTE lead. About 50 of it stays inside. The SMA joint stays outside:
  it is about 9 across the corners, too thick for the opening, and inside it would hit the driver board. `ANTENNA_LEADS` in `components.py` holds the way of both leads,
  0.6 or more from plastic and 1.5 or more from the bolt heads. The antenna's own cable is tied to the OBD cable outside.
- Neither is proven until a signal test in the car.

## Last measurements

| What | Value | In the case |
|---|---|---|
| Red relay joint | under 75 from the back of the relay before it can bend | 78.5 to the top wall |
| Thickest wire tangle, pressed lightly | 30 | 43 high over 43 × 40 above the logic board's left part, 26 beside it |
| Black sleeve on the F_BOX lead | 11.5 | 12.5 wide opening down to the floor, so that it can slant toward the engine |
| One thick relay lead | 4.06 | 5.0 high opening |
| Buck at its thickest, wires included | 4.96 | 6.9 |
| Foam | 2 | squeezed to 1.2 under the relays and over the buck, 2 between relays |
| Hole shrinkage of the printers | not measured | nut slots 5.9 wide and 2.75 high for nuts of 5.5 × 2.3 |
| Filament | generic PETG settings | 240 or 245, bed 85 |

- **Fob, other face.** Bare except the battery clip in one corner (about 9 × 8, about 3 high) and a flat gold bar in the middle, 10 to 17 from the
  battery end. Both carry the fob's 3 V: no metal and no pressure there. The battery wires (white, dark blue) leave over the long edge without the clip, about 17 from the battery end.
  The four button wires leave at the other end, at the corner of the same long edge. The plus joint sits on the clip's long edge, 7 to 8 from the battery end.
- **F_BOX lead.** Its fuse holder would sit right at the case wall, with 14 free to the black trim. The white wire from START blade 30 to the sleeve is therefore about 40 longer. The holder's thickness and how far its leads turn are not measured.

## Printing (PrusaSlicer 2.9.6)

`plates.py` writes one project and one G-code file for each of four Prusa MINI+ printers, one for the CAN brackets alone and one for the CAN brackets with the Waveshare board's supports and clamps, into `print/` and reads every file back. There are no print pauses: every nut slides into its own slot, 27 from the outer walls and 5 from inside. STL and STEP
of every part are in `print/parts/`. 0.4 nozzle, 0.25 layers. One small support, only inside the USB opening, because its
13 wide roof gave a "Long bridging extrusions" warning. `plates.py` fails on any slicer warning. Spacers and clamps: 4 outlines of 0.45, 240. The two
halves: 3 outlines of 0.55, 4 top layers, adaptive cubic, 245 (`FASTER` in `plates.py`). Front half 4 h 51, rear half 4 h 31, spacers and antenna block 1 h 31, clamps 1 h 27, Waveshare and CAN parts 1 h 35 (38 g). The two controller clamps and the plain relay clamp in `printer-4-clamps` are not used.
Use 0.4 nozzles: the two halves need accurate nut slots.

## CAN boards

Two SN65HVD230 modules (seller: 28 × 10, 11 tall with the screw terminal, no holes) and the MCP2515. The screw terminals and headers are taken off the two modules.

- **Small boards:** in two pockets on the relay clamp, 0.4 of play all round. One bar with 2 mm foam presses on both chips (about 1.4 between chip and bar). It hooks into a window at
  one end, one M3×12 holds the other. Where the chip and the yellow pins sit was read off the seller's picture (`UNCONFIRMED` in `components.py`): measure one board before printing.
- **MCP2515:** on a shelf above the fob, on the fob clamp's two bolts (M3×30), held by three M3×8. The hole beside VCC gets no bolt.
- **The corner made for an older small CAN board** in the front half carries the left support of the Waveshare board. One of its two nut slots is used, the one nearest the corner.
- **Print file:** relay clamp, bar and shelf are in `print/waveshare-and-can-parts.gcode`. `extra-can-parts` holds the same three alone. The plain relay clamp in `printer-4-clamps` is not used.
- The wire tangle has 32 on average beside the shelf and needs 30.

## Still unknown

- How much the printers shrink holes. The nut slots are loose for that reason.
- The plate's exact scale (checked over the whole likely range).
- The nine logic to driver wires that cannot be followed in the photos (`reach.py` uses 85).
- The real Waveshare board: every size of it comes from drawings.
- Where the cable leaves the LTE sticker. The sticker can be turned round on its block, so it does not matter for the print.
- Antenna reception, heat and vibration. Only the real case in the car can show them.
