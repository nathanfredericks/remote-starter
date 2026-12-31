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
| Waveshare board | 110.02 × 30.46 × 1.60, parts 3.5 above the parts side at most, 3.5 below the back at most, 15.1 with its battery holder. Without camera. Not measured on a real board | D |
| Waveshare board holes | 2.0 across, spacing 25.78 × 105.85, too small for M3 | D |
| MCP2515 | 39.47 × 27.59, 11 tall with its blue screw terminal. Bare board 1.2, 2.8 with the wires below. Holes 3.45, spacing 35.12 × 23.02, 2.10 and 2.50 from the long edges | C, S |
| CAN boards (two, the same) | 28.31 × 11.15 × 1.53, 3.5 with the solder below. No screw terminal, header or yellow pins, no holes | C |
| Cabin sensor board | 36.00 × 14.79 × 1.64, 37.73 long with the bead, 2.5 with the solder below, 13.30 from its underside to the top of the blue trimmer. No header pins | C |
| Hole in the sensor board | about 3.5 across, 7.7 from the cable end, in the middle of the width | S |
| Cabin sensor cable | 5.5 | C |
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
- **MCP2515.** The laminate round the holes is bare on both faces, with room for an M3 head.

## Bolts

Everything comes from the black kit. There is no M3×10 or M3×6. `layout.py` holds the sizes.

| | M3×8 | M3×12 | M3×16 | M3×20 | M3×30 | Nuts |
|---|---|---|---|---|---|---|
| Module case | 3 | 6 | 9 | 6 | 13 | 37 |
| Cabin sensor case | 1 | 0 | 2 | 2 | 0 | 5 |
| Together | 4 | 6 | 11 | 8 | 13 | 42 |

Plus 4 washers, only for the knee plate. A washer (6.85 across) does not fit in the recess of the Waveshare board's left clamp.

## The Waveshare board in the case

From the maker's 3D model of version 1 and the drawing of version 2. **Only version 2 ("VER 2.0" on the back) is supported, and no real board has been measured yet.**

- **Place.** Lower left of the front half, parts side up, USB port down, antenna sockets left. X 13.5 to 123.5, Y 5.7 to 36.2, back at Z 20.0, parts side at Z 21.6.
- **Under it** is room for the battery holder, which may stay on or come off. Never fit a battery.
- **What holds it.** Both ends lie on solid blocks between stops, with 111.5 × 31.7 of room. Two clamps with 2 mm foam (squeezed to 1.2) press on the bare corners:
  the left one with one M3×20, the right one with three M3×30. The right one also holds both CAN boards and the sensor cable.
- **Wires** go in from the parts side. Their ends on the back are 2 at most, and they stand 10 high at most on the parts side.
- **Not within reach once it is clamped:** SIM and the switches underneath. With the case closed, BOOT, RESET and the antenna sockets are out of reach too.

What the drawing expects of the real board:

| What | Value |
|---|---|
| Board | 110.0 × 30.45 × 1.6 |
| USB port | middle 39.6 from the end with the antenna sockets, 3.2 above the back |
| Knob of the slide switch | 0.9 to 2.0 past the edge |
| Tallest on the parts side | microSD socket, 3.5 |
| Body of the USB plug | 10.16 × 4.66, the hole is 16 × 10 |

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
- **Holders and sensor on the leads.** F1 about 45 × 38, F_BOX about 28 × 43, splices up to 12 across.

Shortest wire of each pair, joint to joint, from the photos (more likely too short than too long). The wires of the controller board were measured on an earlier controller of the same size and move over to the Waveshare board.
Wires to the two CAN boards and the MCP2515 are new and 200 long. `reach.py` checks all of them at every angle of the opening case.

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
  solid block behind the rear face (`ANTENNA` in `layout.py`), 15 off the case and about 18 from the relay nuts. The lead leaves through the antenna opening at the lower left of the front half
  and runs slanting across the bottom: about 105 of its 120. Turn the end with the cable toward the opening. Where it leaves the sticker is not measured.
- **GPS** antenna, active, on an adapter lead. Only the thin lead goes through the antenna opening, 7.6 square, together with the LTE lead. The SMA joint stays outside:
  it is about 9 across the corners, too thick for the opening. `ANTENNA_LEADS` in `components.py` holds the way of both leads. The antenna's own cable is tied to the OBD cable outside.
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
| Hole shrinkage of the printers | not measured | nut pockets 5.9 wide and 2.75 high for nuts of 5.5 × 2.3 |
| Filament | generic PETG settings | 240 or 245, bed 85 |

- **Fob, other face.** Bare except the battery clip in one corner (about 9 × 8, about 3 high) and a flat gold bar in the middle, 10 to 17 from the
  battery end. Both carry the fob's 3 V: no metal and no pressure there. The battery wires (white, dark blue) leave over the long edge without the clip, about 17 from the battery end.
  The four button wires leave at the other end, at the corner of the same long edge. The plus joint sits on the clip's long edge, 7 to 8 from the battery end.
- **F_BOX lead.** Its fuse holder would sit right at the case wall, with 14 free to the black trim. The white wire from START blade 30 to the sleeve is therefore about 40 longer. The holder's thickness and how far its leads turn are not measured.

## Printing (PrusaSlicer 2.9.6)

`plates.py` writes one project and one G-code file for each of four Prusa MINI+ printers into `print/` and reads every file back. STL and STEP of every part are in `print/parts/`.
0.4 nozzle, 0.25 layers, PETG. It fails on any slicer warning.

| File | Pauses | Nuts |
|---|---|---|
| `printer-1-front-half` | 5.75 | 16 |
| `printer-2-rear-half` | 5.75 and 32.75 | 12 and 4 |
| `printer-3-parts-without-nuts` | none | none |
| `printer-4-parts-with-nuts` | 4.25 | 10 |

- **Nuts are printed over.** The print pauses at the top of the pockets, the nuts go in, and the next layers close them in. A nut lies 0.45 below the edge of its pocket and cannot turn.
- **Roof over a nut.** The first layer leaves a slot, the second a square, the third the round bolt hole, so every line is a short straight bridge.
- **Support** only inside the USB opening. Push it out after the print.
- **Settings.** Small parts: 4 outlines of 0.45, 240. The two halves: 3 outlines of 0.55, 4 top layers, adaptive cubic, 245 (`FASTER` in `plates.py`).
- Use 0.4 nozzles: the halves need accurate nut pockets.

## CAN boards

Two SN65HVD230 modules and the MCP2515.

- **CAN boards:** in two pockets marked ENG and BODY at the lower right of the front half, 0.4 of play all round, chip up. The 3.3V end points to the logic board, CANH and CANL to the bottom edge.
  The arm of the Waveshare board's right clamp presses on both chips, with foam between. Where the chip sits was read off the seller's picture (`UNCONFIRMED` in `components.py`).
- **MCP2515:** on a shelf above the fob, on the fob clamp's two bolts (M3×30), held by three M3×8 into nuts in the shelf. Its blue screw terminal may stay on. The hole beside VCC gets no bolt.

## Cabin sensor

- **Its case** (`sensor_case.py`) is 65.5 × 31 × 23.75. One M3×8 holds the board by its own hole, away from the solder. The bead sits between air slots at the other end.
- **Its cable** is held at both ends: by a ribbed saddle in the sensor case (two M3×16), and by the cable saddle on the right clamp in the module (two M3×12). It is squeezed by 0.8 in the sensor case. About 65 of the jacket lies between the cable saddle and the logic board.
- **In the car** the case goes on double-sided tape or on two zip ties, less than 5.5 wide, through tunnels in its base.

## Still unknown

- How much the printers shrink holes. The nut pockets are loose for that reason.
- The plate's exact scale (checked over the whole likely range).
- The nine logic to driver wires that cannot be followed in the photos (`reach.py` uses 85).
- The real Waveshare board: every size of it comes from the maker's 3D model and drawing.
- Where the cable leaves the LTE sticker. The sticker can be turned round on its block, so it does not matter for the print.
- Antenna reception, heat and vibration. Only the real case in the car can show them.
