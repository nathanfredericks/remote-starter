# Build guide

How to build the module, check your car and install it. The firmware and hardware were designed for a 2009 Ford Focus SE sedan with an automatic transmission. The app and relay server are generic.

**This guide is for the Waveshare ESP32-S3-SIM7670G-4G board, version 2.** For the LilyGO T-SIM7080G-S3, use [the guide on the main branch](https://github.com/nathanfredericks/remote-starter/blob/main/docs/build.md). The pins differ.

## 1. Read this first

A remote starter runs an engine with nobody watching. A mistake can injure or kill someone, start a fire or damage the car.

- **Automatic transmission only.** Never fit this to a manual car. It can drive off when it cranks.
- **Never start the car in a garage** or any enclosed space, even with the door open. Exhaust contains carbon monoxide, which you cannot see or smell and which kills.
- **There is no hood switch.** The module can start the engine while someone has their hands in the engine bay. Unplug the module before anyone works on the car.
- **A key is hidden in the car.** The immobilizer bypass box holds a coded spare key. This weakens theft protection, and that key itself starts the car. Your insurer may care.
- **12 V can start a fire.** A car battery delivers hundreds of amps into a short. Fuse every lead as described. Never fit a bigger fuse than the sizing rule allows.
- **It has not been run in a car, and not on the Waveshare board either.** The software passes its tests on a computer. What this guide says about the Waveshare board comes from the maker's drawings. The pass values here for car power, the fob, the sense leads, the CAN (controller area network) buses and the first start are expected values, not proven ones. The cryptography has not been independently reviewed.

Do not build this if any of these is true:

- You cannot use a multimeter, solder and crimp with confidence.
- Your car has a manual transmission or a push-button start.
- You park in a garage or other enclosed space.
- Local law, your warranty, your lease or your insurer forbids it.
- You have a different car and are not ready to measure every wire, fuse and CAN message again.

Rules while you build:

- Work outdoors. Selector in P, parking brake on. Keep tools and wires clear of the pedals.
- Never touch airbag wiring (yellow plugs, sleeves or tape). Do not unplug anything at the steering wheel and do not remove the wheel.
- Never push a probe into the OBD (on-board diagnostics) socket. Never unplug a car connector.
- Never pull the airbag, ABS, engine computer (PCM, powertrain control module), anti-theft, body module or instrument cluster fuses.
- Unplug the OBD cable and USB before you solder or change a wire.
- Work on cardboard or wood, not on car metal or a seat. Keep bare ends of heavy leads taped.
- Leave the key in RUN with the engine off for 15 minutes at most. Then run the engine for 10 minutes.
- If a test fails and no fix is given, stop that part and write down what you saw.

## 2. How it works

![Wiring overview](images/wiring.svg)

1. A Waveshare board with an ESP32-S3, LTE and GPS talks to your phone through your own relay server.
2. It plugs into the OBD port for power and for the two CAN buses of the car.
3. It listens to the body bus (doors, locks) and never transmits on it.
4. It listens to the engine bus and also sends requests on it (engine speed, road speed, fuel).
5. Four relays feed the ignition wires: a master relay M, then RUN, ACC (accessory) and START.
6. A bypass box holding a coded key satisfies the immobilizer during a remote start.
7. A spare key fob inside the module locks, unlocks, opens the trunk and sounds the panic alarm.
8. An I/O expander switches everything. A heartbeat circuit resets it, and so turns every output off, if the firmware stops.
9. The firmware can also reset it at once (KILL). Pressing the brake is a KILL.
10. Three perfboards (power, logic, driver), the CAN boards and the Waveshare board make up the module.

The software design is in [architecture.md](architecture.md).

## 3. Parts and tools

### Modules

| Part | Qty | Notes |
| --- | --- | --- |
| Waveshare ESP32-S3-SIM7670G-4G, version 2 (ESP32-S3R8, 16 MB flash, 8 MB PSRAM) | 1 | "VER 2.0" is printed on its back. Version 1 does not work with this firmware. Buy no 18650 cell and no camera |
| MCP23017 I/O expander, DIP package | 1 | |
| 5 V buck converter module (TPS54360 class) | 1 | 4.75 to 5.25 V out from 12 V. Input capacitor rated 35 V or more, 63 V preferred |
| SN65HVD230 CAN transceiver board | 2 | 3.3 V type. The printed case is drawn for boards of 28.31 x 11.15 x 1.53 mm with no screw terminal, header or jumper pins |
| MCP2515 CAN controller board (with TJA1050) | 1 | Firmware default is an 8 MHz crystal |
| KY-028 thermistor board | 1 | Cabin temperature |
| Automotive relay, 12 V 40 A SPDT (blades 30, 85, 86, 87, 87a) | 4 | Coil about 60 to 100 ohm |
| Spare factory key fob | 1 | Sits inside the module |
| Key-in-box bypass box with loop, and a spare coded key | 1 | A box triggered by grounding its black lead |
| LTE antenna with an IPEX1 plug | 1 | The printed case has a place for a sticker of 110 x 20 mm with a lead of 120 mm or more. A small antenna is fine for the first tests |
| Active GPS antenna, 3 to 5 V, with an SMA plug | 1 | |
| Adapter from IPEX1 to SMA | 1 | For the GPS antenna. A thin lead (under 2 mm), 150 mm or longer |
| OBD-II plug kit (shell, spring, 16-pin insert) | 1 | |
| Nano SIM card | 1 | The plan must allow LTE Cat 1 where you live, with roaming if the card needs it. Its provider names the APN (access point name), which the firmware needs as `RSTART_APN` |

### Components

9 IRLZ44N N-channel MOSFETs (output channels). 3 AO3401A P-channel MOSFETs, SOT-23 (heartbeat, CAN power, cabin sensor power). 8 1N4007 diodes (2 heartbeat, 4 relay coils, 1 bypass, 1 fob supply). 2 SR560 diodes or similar 5 A Schottky (reverse polarity, 5 V back-feed). 3 1.5KE20CA two-way surge clamps (12 V input, START sense, brake sense). Resistors: 9 of 100 ohm, 2 of 1 kohm, 3 of 4.7 kohm, 15 of 10 kohm, 1 of 51 kohm, 1 of 470 kohm, 6 of 100 kohm. Spares that this guide uses: two of 100 ohm for the CAN send test and one of 10 kohm for your meter probe (section 9). Capacitors: 5 of 100 nF, 3 of 10 uF electrolytic, 1 of 1000 uF electrolytic. A 1 uF electrolytic is worth having in case the heartbeat stops too slowly (5.2).

Two of the 4.7 kohm resistors are for the I2C lines. Two of 10 kohm do as well, but use the same value for both.

A diode's band marks the cathode. An electrolytic capacitor's striped leg is negative; fitted backwards it can burst. The 1.5KE20CA works either way round.

### Wire and hardware

Three 5 x 7 cm perfboards. 14 AWG stranded copper wire for the heavy leads (12 AWG also works). About 2.1 m of copper Ethernet patch cable, not CCA (copper-clad aluminium), for the OBD, sensor and sense leads. Thin hookup wire. Three inline blade-fuse holders for F2, F1 and F_BOX; F1's holder must have copper leads. 3 A fuses and your F1 rating (section 6), with spares. One 2-pin screw terminal, heat-shrink, glue-lined heat-shrink butt connectors (blue 16-14 AWG, yellow 12-10 AWG), zip ties, foam strip, electrical tape, thin sleeving, aluminium foil, jumper wires. The printed case needs its own bolts, nuts and foam. Its guide lists them.

### Tools

Multimeter (DC volts, ohms, continuity, diode test), calipers if you print the case, soldering iron, solder, wick or pump, flush cutters, wire stripper, butt-connector crimper with colour dies, heat gun, two sewing pins, fuse puller, wheel chocks, trim tool, 7 mm and 10 mm sockets, household thermometer, USB-C data cable, ELM327-type OBD adapter, a fused 12 V bench supply if you can get one, and a computer with this repository and `espflash`.

### Order of work

Each step must pass before the next one. A step that fails is much easier to find while little is connected.

1. [Look at the Waveshare board](#look-at-it-before-you-plug-it-in), set its switches and measure it. If you print the case, measure one CAN board too, and print only after that.
2. [Test the bare board on USB](#test-it-before-you-solder). Solder nothing to it before it has passed.
3. If you want the [antenna wire](#optional-antenna-wire-on-io2), fit it now. Then build the power board, the logic board, the driver board with the relays, the fob, the sense inputs, the CAN boards and the cabin sensor (section 5). Solder the wires to the Waveshare board as you go. If the car is your only 12 V supply, make the OBD cable (section 6) first.
4. Make the rest of the OBD cable and the leads (section 6).
5. Do the [meter check](#58-meter-check-before-power), then the USB tests in [checks.md](checks.md).
6. Test in the car with only the OBD plug in. No other lead touches the car.
7. Put everything in the case (section 8), up to step 6 of its guide. Do not drill or mount yet.
8. Check your car (section 9). Then install, which includes the drilling (section 10).

## 4. The Waveshare board

### Look at it before you plug it in

Do all of this with nothing connected to the board.

1. Turn it over and find "VER 2.0". If it is not there, stop: this guide and the firmware are only for version 2.
2. Set the four small switches on the back, CAM, HUB, 4G and USB, to **OFF**. Set the slide switch at the edge to OFF.
3. Put no battery in the holder, no camera in its socket and no SD card in its slot. The module uses the same pins.
4. Ignore the maker's sheet where it says to fit a battery or to switch these switches on.
5. Measure these, on ohms. If a value looks too low, swap the probes. The higher reading counts.

| Measure | Pass | If not |
| --- | --- | --- |
| 5V to GND, and 3V3 to GND | Not near 0 ohm | Stop. The board has a short |
| IO1 to GND | Not about 67 kohm | About 67 kohm: this board has an extra part (R86) on the I2C clock. Stop |
| IO4 to 3V3 | Much more than 10 kohm | **About 10 kohm: stop. A resistor there (R38) could keep the outputs on when the firmware hangs** |
| IO5 to 3V3, and IO6 to 3V3 | Much more than 10 kohm | Stop. The cabin sensor or the heartbeat would not work as designed |

If you print the case, measure the board now. The page "When the Waveshare board arrives" of the [case guide](../hardware/enclosure-v2/assembly-instructions.pdf) says what and how much is allowed.

### Switches

| Switch | Set to | Why |
| --- | --- | --- |
| CAM | OFF | It powers a camera. There is none |
| HUB | OFF | Only if your computer finds no port: unplug USB, set HUB to ON, keep 4G OFF. If that is what your board needs, leave it so |
| 4G | OFF | The firmware switches the modem itself. With 4G ON it cannot switch it off |
| USB | OFF | It would join the modem's own USB to the USB-C socket |
| Slide switch at the edge | OFF | It joins the battery holder to the board |

**Never have HUB and 4G ON together. That puts 5 V on a pin of the ESP32 and can destroy it.** Check the switches again before every first plug-in and before the board goes into the case.

### Pins

![The holes of the Waveshare board](images/waveshare-pins.svg)

Hold the board with the parts side toward you and the Wi-Fi antenna at the top. L is the left row, R the right row. Count from the antenna end. The wires go in from this side and are soldered on the back. Seen from the back, left and right are swapped, so always read the name beside the hole.

IO4 is GPIO 4 of the ESP32, and so on. "Other end" names the signal. In brackets is the hole on the boards in the photos: the letter is printed on the board, and the rows count from the top of the photo. On your own boards go by the signal.

| Signal | Hole | Count | Other end |
| --- | --- | --- | --- |
| 3.3 V | 3V3 | L1 | 3V3 of the logic board (A2) |
| Ground | GND | L3 | GND of the logic board (A17) |
| **KILL** | **IO4** | L4 | Expander pin 18 (W13). An input, or driven low to kill. Never driven high |
| Cabin sensor | IO5 | L5 | Cabin sensor circuit (V16). Analog, never driven |
| **Heartbeat** | **IO6** | L6 | 1 kohm of the heartbeat circuit (A7). Toggled at 20 Hz |
| MCP2515 SO | IO7 | L10 | MCP2515 board, SO |
| START sense | IO8 | L11 | START sense circuit (D10). Analog |
| Brake sense | IO9 | L12 | Brake sense circuit (I15). Analog |
| Battery sense | IO10 | L13 | Battery divider on the power board (power D7). Analog |
| Engine bus transmit | IO11 | L14 | Engine CAN board, TX. 500 kbit/s |
| MCP2515 SI | IO12 | L15 | MCP2515 board, SI |
| Engine bus receive | IO13 | L16 | Engine CAN board, RX |
| MCP2515 SCK | IO14 | L17 | MCP2515 board, SCK |
| 5 V | 5V | L18 | SR560 number 2 on the power board, band end (power E12) |
| Ground | GND | L19 | GND of the power board (power W9) |
| MCP2515 CS | IO41 | R4 | MCP2515 board, CS |
| CAN power switch | IO39 | R6 | Gate of the CAN power switch (X8). Low is on |
| I2C data (SDA) | IO42 | R9 | Expander pin 13 (O15) |
| I2C clock (SCL) | IO1 | R10 | Expander pin 12 (O14) |
| Antenna supply (optional) | IO2 | R8 | Empty, or the [antenna wire](#optional-antenna-wire-on-io2). High during a satellite search, low otherwise |

**Leave every hole that is not in this table empty, above all VBAT.** The board uses some of those pins itself, for the modem and the serial chip. IO2 also stays empty unless you fit the antenna wire. **Never connect IO2 to the antenna while R69 is in place.**

The cabin sensor sits between KILL and the heartbeat on purpose. A driven signal there could defeat both stops if solder joined two holes.

### Voltage limits

- **3.3 V is the most that any IO hole can take.** Never put 5 V on one, or on the MCP2515 and CAN boards: their signals go straight to the ESP32.
- The 5V hole gets its power only from the power board, through SR560 number 2, and only after the buck output test in 5.1 has passed.
- On car power with USB out, the 5V hole must read at least 4.6 V with the modem off and at least 4.5 V with it on. [The car tests](checks.md#in-the-car-with-only-the-obd-plug) say when to measure. The board's own regulator is made for 4.5 V or more.
- Leave SR560 number 2 in. Without it USB would feed the buck converter.
- The board does not separate USB power from the 5V hole. When you need both, plug in USB first, then OBD. After a test with USB out: unplug OBD, plug in USB, then plug in OBD. Otherwise the computer may refuse the port.

### Test it before you solder

Do the [bare-board test](checks.md#bare-board-test-before-any-soldering) now. The board must find the SIM, the network, your relay and its position. **If it cannot, send it back.** After you solder to it, that is hardly possible.

### The battery holder

It may stay on the board or come off: the printed case has room for both. **Never fit a battery.** If the holder is off, check that its two flat metal pads do not beep to each other, then cover both with insulating tape. The one marked + can be live when the board has power.

### Solder the wires

1. Label both ends of each wire. KILL and the heartbeat are easy to swap.
2. Push each wire in **from the parts side** and solder it on the back. Trim the end on the back to 2 mm or less.
3. Begin with both grounds, then 3.3 V. Solder 5 V only after the buck output test. Then the rest of the left row, then the right row. The CAN wires come last.
4. Lead the wires over the parts side. In the printed case the board lies parts side up, and no wire may stand more than 10 mm above it. Make the wire from logic A2 to 3V3 about 20 cm long, and the ones from A7 to IO6 and from A17 to GND about 15 cm: in the case their ends lie far apart. The wires from the engine CAN board to IO11 and IO13 can be as short as 12 cm.

You should see each wire in the hole with its name, and on the back no solder between two holes. If not, take that wire out before you plug anything in. Then do the [meter check](#58-meter-check-before-power).

### Optional: antenna wire on IO2

As the board comes, it feeds the GPS antenna all the time through R69, a 10 ohm resistor. With this change the firmware feeds it from IO2, and only during a search. It should save about 4.5 mA of the parked current. That is calculated, and nobody has tried it on this board.

**Do it only if** the board has passed every "Must pass" row of its [bare-board test](checks.md#bare-board-test-before-any-soldering), and R69 showed 70 mV or more there. Otherwise leave the board as it is: the firmware works without the wire.

**Take R69 out first, then fit the wire. Never have both.** IO2 is low between searches, so R69 would push about 0.3 A into the pin and destroy it.

1. Unplug USB, OBD and both antennas.
2. Find R69 with the meter, not by its printed place, which is not confirmed. It is near the GNSS socket and the coil L10. It reads about 10 ohm. One end beeps to 3V3, the other to the centre of the GNSS socket.
3. Take it out. Now nothing may join 3V3 to the centre of the GNSS socket.
4. Solder a thin insulated wire from the hole IO2 to the pad of R69 on the antenna side, toward L10 and C77. It is the pad that still beeps to the centre of the GNSS socket. Keep the wire short and away from the socket MAIN.
5. Fix the wire with a drop of glue or tape, so that it cannot pull on the pad.

| Check | Pass |
| --- | --- |
| No power: IO2 to IO45, IO42, 3V3 and GND, no antenna on | No beep |
| No power: IO2 to the centre of the GNSS socket | Beep |
| No power: 3V3 to GND | Not near 0 ohm |
| On USB, GPS antenna on: volts at the hole IO2 | 0 V at rest, 3.0 V or more during a search |
| Log during a search | No `gnss: antenna cable shorted` |
| Outdoors, three searches | A place within 90 s each time |

**To make it search:** the module looks for satellites soon after a start only while it knows no place. The bare-board test has stored one, so a restart alone does nothing. Erase the stored data with step 3 of [the first install](checks.md#first-install-only-erase). **Do that only before the module is in service.** Measure the volts indoors: as long as it finds no place, it searches again after every restart. Outdoors it stores the place, so erase again before each further search. In the car it searches after every drive.

If a check fails, unplug the board and take the wire off. **To undo it:** take the wire off first, then put R69 back or bridge its two pads. The antenna then has power all the time again.

With the wire, a shorted antenna cable makes the firmware switch the supply off after about 1 ms, and it finds no place.

### Optional: take R88 out

R88 feeds 5 V to the USB supply pin of the modem, which this module does not use. It may cost 2.5 to 3 mA. **Leave it unless** row 3 of [Parked current](checks.md#parked-current) shows 6 mA or more for the modem. Do it only after the module works, and before the case is closed.

1. Unplug USB and OBD.
2. Find R88 with the meter. It is a 0 ohm part on the back, beside the minus end of the battery holder or of its place. One end beeps to pin 24 of the modem (USB_VBUS). If you are not certain, leave it.
3. Take it out. Nothing goes in its place.

| Check | Pass |
| --- | --- |
| Volts on the modem's side of R88 | Near 0 V |
| 10 cold starts | The modem finds the network each time |
| One search outdoors ([how](#optional-antenna-wire-on-io2)) | A place |
| Row 3 of the current table again | About 3 mA less |

Without R88 the modem cannot be updated over USB. **To undo it:** a solder bridge.

### MCP23017 (address 0x20)

The names in the second column match the bench commands. A firmware test reads this table, so keep its form.

| Port | Output | Chip pin | Drives |
| --- | --- | --- | --- |
| GPA0 | M | 21 | Relay M coil (pin 85) |
| GPA1 | RUN | 22 | Relay RUN coil |
| GPA2 | ACC | 23 | Relay ACC coil |
| GPA3 | START | 24 | Relay START coil |
| GPA4 | BYPASS | 25 | Bypass box black wire |
| GPA5 | LOCK | 26 | Fob lock button |
| GPA6 | UNLOCK | 27 | Fob unlock button |
| GPB0 | TRUNK | 1 | Fob trunk button |
| GPB4 | HORN | 5 | Fob panic button |

"Drives" means through a MOSFET on the driver board.

Wire the rest of the chip like this. Put the notch up; pin 1 is top left. Count down the left side and up the right.

Pin 9 (VDD): 3V3, with 100 nF to GND at the chip. Pins 10, 15, 16, 17: GND. Pin 12 (SCL): GPIO 1. Pin 13 (SDA): GPIO 42. Each of these two also has a resistor to 3V3 (5.2). Pin 18 (RESET): heartbeat circuit output and GPIO 4. Pin 4 (port B bit 3): cabin sensor power switch gate, low is on. Pins 2, 3, 6, 7, 8, 11, 14, 19, 20, 28: nothing.

## 5. The boards

Build and test in this order. Relay and fob tests, the second sense test and the bus test need 12 V power as well as USB: a fused bench supply, or the car through the OBD cable (build it first, section 6).

**Do not use the car as that supply yet.** Once the Waveshare board is wired, car power comes only after the [meter check](#58-meter-check-before-power), `hb stop`, `kill` and the [crash test](checks.md#2-do-these-first) have passed on USB. Without a bench supply, skip the tests that need 12 V now and do them in [the car tests with only the OBD plug](checks.md#in-the-car-with-only-the-obd-plug). The one exception is the power board by itself (5.1), with no Waveshare board on it.

The tests use the bench build of the firmware (section 7). Commands are typed as `python3 scripts/bench.py <command>`. Each output switches itself off after 30 s, START after 5 s. If `start` or `out <name> on` answers busy, run `sense`, wait for its answer and try again.

**These bench commands bypass the safety rules.** `out` skips the rule that RUN, ACC and START need relay M, and the brake does not cancel it. Use them only while no car wire is connected to the relay leads, except where [checks.md](checks.md) says to, with the starter fuse out.

All boards share one module ground (GND).

### 5.1 Power board

![Power board](images/power-board.jpg)

In order from OBD pin 16:

1. F2, 3 A, in an inline holder on a screw terminal. Everything on the 12 V side is behind it. Do not fit a bigger fuse: the OBD lead is thin wire. The stretch from OBD pin 16 to F2 is protected only by the car's own fuse, so sleeve it and secure it against chafing.
2. A 1.5KE20CA from the fused line to GND.
3. Battery divider: 470 kohm from the fused line to a node called VBAT, 51 kohm from VBAT to GND, 100 nF from VBAT to GND. VBAT goes to GPIO 10, **not** to the hole that is marked VBAT. Use these exact values; the firmware assumes them.
4. SR560 number 1 in series, band toward the output. After it the rail is PROT_12V.
5. PROT_12V goes to pin 86 of all four relays and to the buck's VIN. The buck's GND to GND; if your board has separate input and output GND pads, join both. Leave EN open.
6. Buck VOUT: 1000 uF and 10 uF to GND (stripes to GND). Then SR560 number 2, band toward the 5V hole of the Waveshare board. **Do not connect the 5V hole until the buck output test passes.**
7. OBD pin 4 to module GND. At install a second wire goes from module GND to a chassis bolt.

| Test | Pass |
| --- | --- |
| Unpowered, ohms: 12 V input to GND, and PROT_12V to GND | Neither near 0 ohm. The reading climbs as capacitors charge |
| 12 V on the input (OBD cable in the car, or a fused bench supply): PROT_12V | About 0.5 V below the supply |
| Buck output, before SR560 number 2 | 4.75 to 5.25 V |

If the buck output fails, never connect the Waveshare board.

Take the 12 V away and wait until the buck output reads under 0.5 V. Then connect SR560 number 2 to the 5V hole (L18) and GND to GND (L19). Do the [meter check](#58-meter-check-before-power) for the wires that are on so far, above all 5V to IO14 and 5V to GND. Only then plug in USB. The board still has the bench build from its [bare-board test](checks.md#bare-board-test-before-any-soldering).

- `help` prints a line that starts `commands: sense`. If the computer cannot see the board, try another cable. Then unplug it, set HUB to ON with 4G OFF, and try again.
- The 5V hole on car power is measured later, in row 1 of [the car tests](checks.md#in-the-car-with-only-the-obd-plug).

### 5.2 Logic board: expander and heartbeat

![Heartbeat and KILL circuit](images/power-heartbeat.svg)

![Logic board](images/logic-board.jpg)

The photo does not show the two I2C resistors described below. This board needs them.

The heartbeat circuit holds the expander's RESET pin high only while GPIO 6 toggles. With RESET low, every output is off. The sense circuits (5.5) also go on this board.

"Node X" and "node H" are two junctions. C1 and C2 are the two 10 uF capacitors.

| From | Through | To | Note |
| --- | --- | --- | --- |
| Waveshare hole IO6 (GPIO 6) | 1 kohm, then C1 | Node X | C1's + leg toward X |
| X | D1, 1N4007 | 3V3 | Band on 3V3. **Never to GND:** H then stays near 0.9 V and RESET never falls |
| H | D2, 1N4007 | X | Band on X |
| H | 100 kohm | 3V3 | |
| H | C2 | 3V3 | C2's + leg on 3V3 |
| AO3401A source | | 3V3 | |
| AO3401A gate | | H | |
| AO3401A drain | 4.7 kohm | Expander pin 18 | |
| Expander pin 18 | 100 kohm | GND | |
| Expander pin 18 | direct | Waveshare hole IO4 (GPIO 4) | KILL |

- AO3401A, marking up: pin 1 gate (bottom left), pin 2 source (bottom right), pin 3 drain (top). Check the datasheet for your part.
- Solder a fine stranded wire to each leg. Stiff offcuts break the legs.
- Diode test after soldering: red on drain and black on source reads 500 to 800. Reversed reads open. Gate to either leg reads open both ways.
- Keep node H clear of every other leg and wire. A short there can stop the cut-off.
- Keep 3V3 away from the driver MOSFET gate wires. 3V3 touching one turns that output on.

**The two I2C resistors.** The Waveshare board has no pull-up resistors on these two lines. Without them the expander may not answer, and then nothing switches on. Use 4.7 kohm, or 10 kohm, for both.

1. Solder one from 3V3 to expander pin 12 (SCL) and one from 3V3 to pin 13 (SDA). On the board in the photo their place is the solder side: one from P11 to O14, one from N11 to O15. Look first whether that spot is free.
2. First check these holes on that board. P11 and N11 are 3.3 V and beep to A2. N12 and P12 beside them are ground and beep to A17. So put sleeving over all four legs.
3. For the printed case they must lie flat, 3 mm or less.

| Test, with everything unplugged | Pass |
| --- | --- |
| Ohms, pin 12 to 3V3 and pin 13 to 3V3 | The value of your resistor, or a little less |
| Continuity, pin 12 to pin 13, and each to GND | No beep |

A voltage reading does not prove them. The ESP32 pulls both lines to about 3.3 V by itself, only too weakly.

| Command | Pass |
| --- | --- |
| `sense` | `expander: answers`, `reset line (pin 18): high`, and pin 18 reads about 3.1 V |
| `hb stop` (then `hb start`) | Pin 18 falls to 0 V within 3.5 s |
| `kill` (then `release`) | Pin 18 falls to 0 V at once |
| `hb stop` and `hb start`, five times | Each under 3500 ms. If not, make C1 1 uF |
| `sense` afterwards | Longest supervisory gap under 500 ms |

**Do not go on to car power unless both `hb stop` and `kill` drop pin 18 and the [crash test](checks.md#2-do-these-first) has passed.** It needs only USB: an output counts as on when its expander pin reads about 3.3 V. Repeat `hb stop` and `kill` after any soldering on this board.

### 5.3 Driver board and relays

![One driver channel](images/driver-channel.svg)

Nine identical channels:

- Expander output, 100 ohm, IRLZ44N gate.
- 10 kohm soldered straight across that MOSFET's gate and source legs.
- Source to GND. Drain to the load.
- IRLZ44N legs, text facing you, legs down: gate, drain, source. The tab is the drain. No tab may touch another tab or part.

| Channel | Drain goes to | Protection |
| --- | --- | --- |
| M, RUN, ACC, START | That relay's pin 85 | 1N4007 across the coil |
| BYPASS | Bypass box black wire | 1N4007 at the module end (section 6) |
| LOCK, UNLOCK, TRUNK, HORN | Fob button input pad | None |

![Relay undersides](images/relays.jpg)

The blade numbers are often hard to read or missing. Find the blades with a meter on ohms, relay unpowered, measuring every pair:

| Reading | Blades |
| --- | --- |
| About 60 to 100 ohm | 85 and 86 (coil), either way round |
| 0 ohm | 30 and 87a (closed at rest) |
| Open to every other blade | 87 |

To tell 30 from 87a, wire the coil first and switch that relay on with its own output (`out m on`, `out run on`, `out acc on` or `out start on`; START stays on for only 5 s). Keep one probe on 87 and touch each blade of the 30 and 87a pair. The one that beeps is 30. Mark it. Check every relay.

86 to PROT_12V. 85 to its MOSFET drain. A 1N4007 soldered across 85 and 86, band on 86. 87a to nothing. Cover it with heat-shrink: it is joined to 30 at rest, so on relay M it is live whenever the constant lead is. 30 and 87 take the heavy wire (section 6).

Solder to the bare blades or use relay sockets.

| Test | Pass |
| --- | --- |
| Continuity between neighbouring MOSFET tabs | No beep |
| Each gate to source | About 10 kohm |
| `out m on`, `out run on`, `out acc on`, `out start on` | Each relay clicks |
| Relay on: volts from that MOSFET's drain to source | Under 50 mV is good. 50 to 250 mV is usable on relay coil channels only. Over 250 mV: replace the MOSFET |
| `out bypass on` | BYPASS drain beeps to GND, and stops when off |
| `out m on`, `out run on`, `out acc on`, then paste `python3 scripts/bench.py --wait 0.5 out start on && python3 scripts/bench.py hb stop` (afterwards `hb start`) | All four relays drop within 3.5 s. **Do not continue until this works** |

The gates are driven from 3.3 V, which is marginal for some IRLZ44N parts. That is why the drain voltage matters. Do not test LOCK, UNLOCK, TRUNK or HORN yet.

### 5.4 Spare fob

The module presses the fob's buttons, so no lock, trunk or horn wire in the car is used. It presses lock once, unlock twice (all doors), trunk once and panic once.

**Never fit a coin cell while the fob is wired to the module.** Never switch two fob channels on at once: holding two buttons changes the car's unlock setting.

1. Open the fob. Take the coin cell out and note which holder contact touched the cell's minus side (the side without the + mark). That contact is battery minus.
2. With no cell fitted, put one probe on battery minus and check continuity to both sides of each button (lock, unlock, trunk, panic). One side beeps. The silent side is the input pad. Mark it.
3. Refit the cell for one measurement only. Each input pad reads about 3 V against battery minus. Take the cell out again.
4. If neither side beeps, or an input pad reads 0 V, stop. This fob cannot be driven this way.
5. With the cell out for good, solder a thin wire to each input pad and to both battery contacts. Use little solder and do not bridge to the next pad.

Wire the lock, unlock and trunk input pads to the LOCK, UNLOCK and TRUNK drains, and the panic pad to the HORN drain. Battery minus goes to module GND. Battery plus goes to 3V3 through a 1N4007 about 3 cm from the fob, band toward the fob.

The fob must be programmed to your car. If it does nothing, follow the owner's manual. On the 2009 sedan this was designed for: car unlocked, foot off the brake, turn the key from OFF to ON 8 times within 10 s, ending in ON. After the locks cycle, press a button on one fob within 20 s. After they cycle again, do the next fob within 20 s. Then turn to OFF. **Have every fob you want to keep with you: fobs not presented are erased.** The car holds up to four.

Test at the car, powered from the OBD port, key out:

| Test | Pass |
| --- | --- |
| Volts, fob side of the diode to fob minus | 2.6 to 3.1 V. Above 3.1 V: unplug at once and check the diode. 0 V: the diode is reversed |
| `out lock on`, then `out lock off`. Same for unlock | Doors lock. Unlock opens at least the driver's door |
| `out trunk on`, `off`, as many times as your keyring fob needs | Trunk opens. If your fob needs two presses, change `trunk_presses` in `crates/rstart-core/src/config.rs` |
| `out horn on`, `off`, then again | Panic sounds, then stops |

Trunk and panic work only with the key out, OFF or in ACC. If the alarm will not stop, press panic on your keyring fob or turn the key to ON.

### 5.5 Sense inputs (brake and START)

The module reads the brake wire and the START wire through two identical circuits:

Car wire, then 100 kohm (5 cm from the car end of the lead), then a thin lead to the logic board. On the board: a 1.5KE20CA from that lead to GND, then 100 kohm from the lead to the GPIO (8 for START, 9 for brake, holes IO8 and IO9), then 10 kohm and 100 nF from the GPIO to GND.

12 V on the wire gives about 0.57 V at the pin. START reads high from about 3.15 V on the wire, the brake from about 5.25 V.

- Each sense lead is one twisted pair from the Ethernet cable, both wires used as one. Do not use heavy wire.
- START: cut a 1 cm window in the insulation of the module's heavy START lead, 5 cm from its car end, without cutting the wire. Solder one leg of the 100 kohm there and the sense pair to the other leg. Heat-shrink it and tape the window.
- Brake: solder the 100 kohm into the sense lead 5 cm from its car end and cover it. The car end is crimped to the brake wire at install.

Before power, check with a meter: the board end of each sense lead to GND reads about 110 kohm; each GPIO node to GND about 10 kohm; the START node to the brake node does not beep; 3V3 to GND does not beep.

On USB, tape the loose lead ends apart first. A 3V3 jumper that touches ground shorts the supply. Put the jumper on the board side of the 100 kohm at the car end: from the car end, the pin reads only half as much.

| Test | Pass |
| --- | --- |
| `sense` | `start sense: low`, `brake: released` |
| Jumper from 3V3 to where the START lead lands on the logic board, `sense` | `start sense: high`, about 300 mV |
| Jumper from 3V3 to where the brake lead lands on the logic board, `sense` | `brake: pressed`, about 300 mV |

Then on car power, with the leads still not joined to any car wire, hold a jumper from PROT_12V to the car end of each lead during `sense`. Pass: START high, brake pressed, battery about 12 V. The logged battery voltage must be within 0.3 V of the meter. If not, set the six `VBAT_CAL_*` build variables from three points near 11.5, 12.6 and 14.4 V.

### 5.6 CAN power switch and CAN boards

![MCP2515 board before the changes](images/can-board.jpg)

Power switch: AO3401A source to 3V3, gate to GPIO 39, 10 kohm from gate to 3V3. The drain is the 3V3_CAN rail that feeds all three CAN boards (W9, W10, W11 and V11 on the pictured logic board). Test it over USB before the boards go on:

| Test | Pass |
| --- | --- |
| Ohms, gate to 3V3 | About 10 kohm |
| Continuity, source to 3V3 | Beep |
| Continuity, drain to 3V3, gate and GND | No beep |
| Diode test, red on drain, black on source | 500 to 800. Reversed: open |
| `can on` (lasts 2 minutes) | 3V3_CAN about 3.3 V |
| `can off` | Near 0 V within about 1 minute. A short blip every 5 s is normal |

**Get the two SN65HVD230 boards ready.** They look the same, so write Engine on one and Body on the other.

1. For the printed case, take off the screw terminal, the pin header and the two pins under the yellow cap, on both boards. Cut the header's black plastic apart and pull one pin at a time, so that the copper rings stay on. Clear the holes with solder wick.
2. Throw the yellow caps away, also if you keep the pins. A cap switches on a 120 ohm resistor, and the car's buses already have theirs. If your boards have no such cap, unsolder the 120 ohm resistor.
3. Before any wire is on, measure CANH to CANL. Pass: well above 120 ohm, or open. About 120 ohm: the resistor is still connected.
4. Measure leg 8 of the chip to GND. Pass: about 0 ohm. If it reads about 10 kohm, bridge the small resistor marked 103 with solder. With 10 kohm there the board sends too slowly for the engine bus.

**Get the MCP2515 board ready.**

1. Read the crystal: 8 or 16 MHz.
2. Cut the legs of the TJA1050 at its body and remove the chip. You need its pad 4. It is the last one in the row of four that starts at pin 1. In the photo that should be the pad at the top left. Proof: it beeps to leg 2 of the MCP2515 chip, in the photo the second leg from the left in its lower row. Leave pad 1 empty. If pad 4 is lifted or does not beep, solder the body board's RX wire straight to leg 2 of the MCP2515 chip (RXCAN) instead.
3. Solder 10 kohm from CS to VCC.
4. For the printed case, take the pin header off. The wires go straight into the holes. The blue screw terminal may stay.

**Wire them** with wires of about 20 cm. Before you solder a bus wire, find its OBD pin by beeping to the plug, never by colour. Pins 3 and 11 are a live bus of the car, so cover the ends until you use them.

| Hole | Engine board | Body board |
| --- | --- | --- |
| 3.3V | 3V3_CAN (W9 or W10) | 3V3_CAN (V11) |
| GND | Module GND (J17) | Module GND (L17) |
| TX (also D or CTX) | Waveshare **IO11**, but only after the send test below | Its own 3.3V hole, with a short wire. **It must never send** |
| RX (also R or CRX) | Waveshare **IO13** | Pad 4 of the removed TJA1050 on the MCP2515 board |
| CANH | OBD 6 | OBD 3 |
| CANL | OBD 14 | OBD 11 |

| MCP2515 hole | Goes to |
| --- | --- |
| VCC | 3V3_CAN (W11). **Never 5 V** |
| GND | Module GND (F17) |
| SO | Waveshare **IO7** |
| SI | Waveshare **IO12** |
| SCK | Waveshare **IO14** |
| CS | Waveshare **IO41**. The 10 kohm from CS to VCC stays |
| INT and the screw terminal | Nothing |

If one of these ground holes is full on your board, use any other that beeps to GND.

The body bus defaults are 125 kbit/s and an 8 MHz crystal. Change them with `RSTART_MS_CAN_BITRATE` and `RSTART_MCP2515_CRYSTAL_HZ`. A wrong crystal value looks like a sleeping bus.

**Prove that the engine board can send.** A board with a dead output still receives, and can still pass a self-test. Only a voltage under load shows it. Do this before its TX wire is on IO11.

1. **Take the OBD plug out of the car.** This test would block the car's engine bus.
2. Plug in USB. Join CANH and CANL of the engine board through two 100 ohm resistors side by side. That makes 50 ohm.
3. Join the TX hole, or the free end of the wire in it, to GND with a jumper wire. The board now sends all the time while it has power.
4. Type `can on`. Within two minutes, measure DC volts across the resistors.
5. Type `can off`. Take the jumper off, then the resistors. Then solder TX to IO11.

You should see **1.5 V or more**. If not, first check that the board has 3.3 V and that the jumper touches. Then replace the board. If TX is already on IO11, take that wire off first: a jumper to GND would short the pin.

Then test over USB: `can on` prints `body bus: MCP2515 answers`. It prints this line only when the answer changes, so it may have come at boot. If it says `no answer`, check SO, SI, SCK and CS.

Test the buses after the OBD cable (section 6) is built. In the car, engine idling on the key, P, parking brake on, outdoors: `can on`, then `sense`. Pass: an engine RPM value, and frame counts above zero on both buses.

### 5.7 Cabin sensor

3V3 to AO3401A source. Gate to expander pin 4, with 10 kohm from gate to 3V3. Drain to KY-028 +. KY-028 GND to module GND. DO is not used. KY-028 A to GPIO 5 through 1 kohm, with 100 nF from GPIO 5 to GND.

Pin order varies between boards; read the labels. Before wiring, + to A reads about 8 to 15 kohm at room temperature and falls when you breathe on the bead. If A to GND reads far above 10 kohm, the board has no resistor: solder 10 kohm from A to GND at the sensor. For the printed case, take the pin header off first and solder the resistor and the three wires straight to the holes. It then reads a little under 10 kohm. Pass: `sense` shows a temperature within 2 C of a household thermometer.

Thermistors differ. The firmware assumes that yours measures 10 kohm at 25.0 C. To set it for your sensor, do this before wiring it: leave the board next to the thermometer, warm or cool both until + to A reads 10.0 kohm, and note the temperature. Do not touch the bead while you measure. Build with `RSTART_NTC_REF_C_X10` set to that temperature in tenths of a degree, for example `230` for 23.0 C. The reading is only shown to you. No safety rule uses it.

### 5.8 Meter check before power

Do this after you have soldered to the Waveshare board, and again after any later change. USB, OBD and all fuses are out. Use the beep, or ohms where the table gives a number.

| Measure | Pass |
| --- | --- |
| Each wire, from the Waveshare hole to its other end | Beep |
| Each used hole to the holes beside it | No beep. Only the two 3V3 holes, L1 and L2, beep to each other |
| Above all 5V to IO14 | No beep. A bridge would put 5 V on the ESP32 |
| IO4 to IO5, to 3V3 and to GND | No beep. IO4 is KILL |
| IO5 to IO6 | No beep |
| IO1 to IO21, IO1 to IO42, and IO42 to IO2 | No beep |
| Only with the antenna wire: IO2 to IO45, 3V3 and GND, antenna unplugged. 3V3 to the centre of the GNSS socket | No beep. If 3V3 beeps or reads about 10 ohm there, R69 is still in place: **do not power the board** |
| 5V to GND, and 3V3 to GND | Not near 0 ohm |
| Expander pin 12 to 3V3, and pin 13 to 3V3 | The value of your I2C resistors, or a little less |
| Expander pin 12 to pin 13, and each to GND | No beep |
| Leg 8 of each SN65HVD230 chip to GND | About 0 ohm |
| 3.3V to GND on each CAN board | Not near 0 ohm |
| Only with the battery holder off: its two pads | Covered with tape |

If a line differs, plug nothing in. Look for solder between two holes, or for a wire in the hole beside the right one.

Then do the USB tests in [checks.md](checks.md#3-board-checks-on-usb). **Three of them must pass before the module gets power from the car: `hb stop`, `kill` and the [crash test](checks.md#2-do-these-first).** `hb stop` must also pass while the cabin sensor is on.

## 6. OBD cable, bypass box, fuses and leads

### OBD cable

About 50 cm of Ethernet cable into the plug insert. Read the pin numbers moulded on the insert; do not count. Heat each pin for under 2 s. Slide the spring and shell on before you solder. The shell clamps the jacket.

Orange and white-orange to pin 16 (+12 V). Green to pin 4 (chassis ground). White-green to pin 5 (signal ground). Blue to pin 6 and white-blue to pin 14 (engine bus high and low). Brown to pin 3 and white-brown to pin 11 (body bus high and low).

Pass: each pin beeps to its wire, no neighbouring pins beep, and pins 4 and 5 are not joined at the plug. Inside the module both go to module GND. On the pictured power board they share one hole (A10). The body bus pins (3 and 11) are Ford's; check your car.

### Bypass box

The box has two wires: red is +12 V, black is ground and also the trigger (it runs only while black is grounded). Red goes to F_BOX. Black goes to the BYPASS drain only, never to ground. A second 2-pin plug is for the loop. Check your box's label: a box that needs a +12 V trigger does not fit this wiring.

Fit a 1N4007 at the module end of the two leads, between a stripped window on each: plain end on the BYPASS lead, band end on the red lead, on the box side of the F_BOX holder.

### Fuses

| Fuse | Where | Rating |
| --- | --- | --- |
| F2 | OBD 12 V feed, at the power board | 3 A. Never bigger |
| F_BOX | Bypass box supply | 3 A |
| F1 | Module's feed from the car's constant wire, close to the tap | Sizing rule below |

**F1 has no proven rating.** The current the car's ignition wires draw has not been measured. Size it like this:

1. No more than the smallest of these factory fuses: ignition, starter, the one feeding the constant wire, and any on a circuit that RUN, ACC or START feeds or could back-feed.
2. No more than the holder lead and your wire can carry, and never above 25 A.
3. At least the current of a running session.
4. Take the largest standard fuse that meets rules 1 and 2. If it blows in use, do not fit a bigger one.
5. If you cannot find which fuse feeds the constant wire, or no rating meets all the rules, do not use the start function.

On the 2009 sedan this was designed for, the rule gives 15 A: ignition 15 A (engine bay 29), starter 30 A (engine bay 11), constant wire feed 20 A (cabin panel 27). The fuses on the circuits that RUN, ACC and START feed were not compared; check them against rule 1. Read your own covers and owner's manual. A blown F1 fails safe: the module cannot start the car and your key still works.

**F1 and F_BOX stay empty until a step tells you to fit them.**

### Leads

All are 14 AWG copper except the sense leads.

Constant: car constant wire, through F1, to M blade 30. M blade 87 to RUN 30, ACC 30, START 30 and F_BOX. RUN, ACC, START: each relay's blade 87 to the car's RUN, ACC and START wire. Box red: F_BOX to bypass box +12 V. Box black: BYPASS drain to bypass box black. Brake sense: logic board to the car's brake wire. START sense: logic board to the 100 kohm on the heavy START lead. Ground: module GND to a chassis bolt.

So RUN, ACC and START reach the car only when M and that relay are both on. The bypass box is powered whenever M is on.

### Interlock check

Do not skip this. It finds swapped relay blades. Without a bench supply, do it in [the car tests](checks.md#in-the-car-with-only-the-obd-plug), after row 4.

Module powered from the bench supply or the OBD port, with USB plugged in first. **No lead spliced to the car.** Fit any 3 A fuse in F1 (not your final rating) and the 3 A F_BOX fuse, for this check only. Never type `start` alone here: that is a full remote start. Tape the loose car ends apart. Set the meter to continuity, from the constant lead's car end to the car end of RUN, ACC, START and the F_BOX output. START turns off after 5 s, so test one lead per command.

| Outputs on | Pass |
| --- | --- |
| None (`out off`) | No beep on any lead |
| `out run on`, `out acc on` or `out start on`, one alone | No beep anywhere |
| `out m on` alone | Beep on the F_BOX output only |
| `out m on` and `out run on` | Beep on F_BOX and RUN only |
| `out m on` and `out acc on` | Beep on F_BOX and ACC only |
| `out m on` and `out start on` | Beep on F_BOX and START only |

A wrong beep means wrong 30 or 87 wiring. **Take both fuses out afterwards.** Before the first start, fit F1 at its final rating and F_BOX, at the step where [checks.md](checks.md) has you fit F1. Without F_BOX the bypass box has no power and the engine cannot start.

## 7. Firmware

Build, configure and flash by following the [firmware README](../crates/firmware-esp32s3/README.md). Device keys are covered in [PROVISIONING.md](../crates/firmware-esp32s3/PROVISIONING.md).

- The build command for this board is `cargo +esp waveshare`, with `--features bench` for the bench build. **`cargo +esp build` without more words builds for the LilyGO board.**
- **Never flash an image or a backup of the other board.** Nothing checks this over USB. The first boot line must end in `RSTART-BOARD:waveshare`.
- Use the **bench** build for every test in section 5 and until the checks tell you to change it. No bench or test build stays in the car. A Wi-Fi build may for a while, after [its checks](checks.md#the-wi-fi-build-in-the-car).
- Before the first flash of a board that held other data, erase the two data partitions as the firmware README shows. **Never erase a module in service:** it wipes the command counter, latched faults, trips and the offline log.
- By the maker's drawing, the board feeds 3.3 V to the GPS antenna all the time, not only during a search. The firmware can switch it only after you have fitted the [antenna wire](#optional-antenna-wire-on-io2). Never fit an antenna that reads near 0 ohm from centre to shield, and do not crush its lead.
- **Do not burn production eFuses** until everything has worked for a long time. It locks the chip for good.

## 8. Case

Bench tests need no case. **Do not install the bare boards in a car.** They need a closed case that:

- covers every contact and joint, so nothing metal in the car can touch them;
- holds the boards, relays and fuses firmly, and relieves the strain on every wire;
- is made of a material that keeps its shape in a parked car in summer (not PLA);
- leaves the fuses within reach, and is fixed clear of the pedals, the steering column and airbags.

`hardware/enclosure-v2` holds such a case for this board: two halves in PETG, bolted behind the knee plate, and a second small case for the cabin sensor (`sensor_case.py`). The sensor case holds its cable with a screwed saddle and is fixed with double-sided tape or zip ties. The nuts are printed over: the print pauses, you put them in, and it goes on. The case for the LilyGO board is on the [main branch](https://github.com/nathanfredericks/remote-starter/tree/main/hardware/enclosure-v2). The case for this board fits the boards, wire lengths and car listed in its [measurements](../hardware/enclosure-v2/MEASUREMENTS.md). Measure yours before you print. Fit and strength were checked on a computer. Heat, vibration and antenna reception have not been tested in the car.

- [assembly-instructions.pdf](../hardware/enclosure-v2/assembly-instructions.pdf): measuring, printing, nuts, boards, cables and mounting. It is only about the case, so finish the soldering and the USB tests first.
- [drilling-template.pdf](../hardware/enclosure-v2/drilling-template.pdf): the four holes in the knee plate. Print it at 100%.

**Do not close the case until the module has passed the car tests with only the OBD plug in.** Put the SIM in before the Waveshare board is clamped, and check that all its switches are OFF. (HUB stays ON only if your board needed it for its port. Then 4G must be OFF.) With the case open you can reach BOOT, RESET and the antenna sockets. With it closed you cannot.

To make the print files you need Python 3.12 and, for `plates.py`, PrusaSlicer on a Mac with the Prusa MINI profiles. They go to `print/`:

```sh
cd hardware/enclosure-v2
python3.12 -m venv .venv
.venv/bin/pip install -r requirements.txt
.venv/bin/python concept.py
.venv/bin/python plates.py 1 2 3 4
```

## 9. Check your car

Do this before you cut anything. Colours and positions are hints. **The meter readings decide.**

### How to probe

Work outdoors, selector in P, parking brake on, wheels chocked, nobody in front of the car. To read a wire while cranking without the engine running, pull the fuel pump fuse first; it may still fire briefly. Crank for 3 s at most, with 30 s rest.

Put a pin with a 3 mm bare tip in series with 10 kohm. Back-probe connectors, one wire at a time. Never pierce insulation and do not let the tip bridge two terminals. Black probe on a chassis bolt, meter on DC volts. Prove the meter on the 12 V outlet first. Remove the steering column covers (screws under the lower one) without pulling or turning the wheel. Photograph each connector first. Leave yellow airbag connectors alone.

### Ignition barrel and brake wires

On the 2009 sedan this was designed for, the barrel plug is behind the key housing.

| Wire | Colour on that car | It is the right wire if |
| --- | --- | --- |
| Constant | Blue/Red | 12 V in every key position, key out too |
| RUN | Brown/Yellow | 0 V with key out, OFF and ACC. 12 V in RUN and it stays while cranking |
| ACC | Purple/Green | 12 V in ACC and RUN. 0 V while cranking |
| START | Blue/White | Under 0.3 V in every resting position. 12 V only while cranking |
| Brake (pedal switch) | Violet/White | Key out: 0 V pedal up, 9 V or more pedal down |

- This design has one RUN output. If two wires behave as RUN, both must be fed; check your car's wiring diagram before you join them.
- A second Violet/White wire in another connector may be the parking lamps. Leave it.

### START safety check

The module taps the START wire. This check shows that the car's own gear interlock sits after that point.

1. Outdoors, nobody near the car. Chock the wheels, parking brake on. Pull the fuel pump fuse. Crank on the key in bursts of 3 s at most, with 30 s rest, until the engine fires and dies, then once more: it must not fire.
2. Foot on the brake. Watch the START wire. Turn to START for 1 s at most in each selector position.
3. In P and N it cranks, START reads 12 V, RUN stays at 12 V and ACC drops to 0 V.
4. In R, D and each low position it must **not** crank, and START must still read about 12 V.
5. It cranks in a drive position: the car has a fault. Stop.
6. START reads 0 V in a drive position: do not use that wire. The module would inject START behind the interlock. Do not fit the start function.
7. Back to P. Refit the fuse.

### Other checks before splicing

- The spare coded key starts the car, and the theft light goes out within 3 s. The bypass box needs a working key.
- Find an emergency-stop fuse: with the starter fuse out, turning the key to START must not crank. Note where it is. **No such fuse: never let the module crank.**
- Find the fuse that feeds the constant wire: key out, probe on the wire, pull the candidate fuses (ignition switch, ignition, starter) one at a time, refitting each. The one that drops it to 0 V sizes F1.
- The spare fob locks and unlocks from where the module will sit.
- Save the stored fault codes: `python3 scripts/elm_logger.py request PORT --cmd "03"`, key in RUN.

Other fuses on the 2009 sedan this was designed for: fuel pump, engine bay 4 (20 A); horn, cabin panel 24 (20 A); data link (OBD pin 16), cabin panel 20 (15 A). Starter, ignition and constant-wire fuses are in section 6.

### CAN messages

The firmware decodes these IDs for the car above. On any other car, record both buses and assume nothing carries over. Engine bus: OBD 6 and 14, 500 kbit/s. Body bus: OBD 3 and 11, 125 kbit/s. Byte numbers start at 0.

Frames the module only listens to:

| Bus | ID | Byte | Meaning |
| --- | --- | --- | --- |
| Engine | `0x230` | 0 | Gear selector. `DD` is Park; also `A1` R, `EE` N, `15` D, `12` L |
| Engine | `0x201` | 0, 1 | Engine speed, (256A + B) / 4 rpm. Sent only while the key is on. Bytes 4 and 5 read `27 10` at a standstill and are probably the road speed, not proven and not used |
| Body | `0x3B1` | 0 | Open doors, 1 is open: `0x80` driver, `0x40` passenger, `0x20` rear left, `0x10` rear right, `0x08` trunk |
| Body | `0x385` | 1 | Bit `0x20` clear is locked, set is unlocked |

Requests the module sends on the engine bus. A and B are reply bytes.

| Value | Request ID and data | Reply ID | Scaling |
| --- | --- | --- | --- |
| Engine speed, besides `0x201` | `0x7E0`, `02 01 0C` | `0x7E8` | (256A + B) / 4 rpm |
| Road speed | `0x7E0`, `02 01 0D` | `0x7E8` | A km/h |
| Fuel level | `0x7E0`, `03 22 F4 2F` | `0x7E8` | A, 0 to 255 |
| Fuel level, fallback | `0x7E0`, `02 01 2F` | `0x7E8` | A, 0 to 255 |
| Coolant | `0x7E0`, `02 01 05` | `0x7E8` | A - 40 C |
| Mass air flow | `0x7E0`, `02 01 10` | `0x7E8` | (256A + B) / 100 g/s |
| Odometer | `0x720`, `03 22 61 80` | `0x728` | 3 bytes, big-endian, 0.1 km |

The car-specific values are in `CanProfileConfig` and `IgnitionConfig` in `crates/rstart-core/src/config.rs`. A fuel level of 255 counts is taken as 53.3 L.

## 10. Install

Do sections 4 to 6 and 9 of this guide and sections 0 to 3 of [checks.md](checks.md) first, including [the car tests with only the OBD plug](checks.md#in-the-car-with-only-the-obd-plug). The module is in its closed case. F1 and F_BOX are empty.

### Splices

No soldering in the car. Use crimped, glue-lined heat-shrink butt connectors: blue (16-14 AWG) for brake and both bypass leads, yellow (12-10 AWG) for constant, RUN, ACC and START. Practise three splices on scrap first: nothing moves and glue shows at both ends.

1. Cut the car wire where there is slack, not at a connector. Strip 7 mm from both cut ends and from the module lead.
2. Put one car end and the module lead in one side, the other car end in the other. The car wire stays joined through.
3. If two wires will not fit a blue barrel, use yellow. Fold back the bare copper of a loose single wire to double it.
4. Crimp each side with the matching die. Pull each wire hard. Redo it if anything moves.
5. Heat until the sleeve is tight and glue shows at both ends. Shield nearby trim and wires from the heat with foil.
6. Tape the splice to its own harness 5 cm either side.

### Antennas

Plug both leads in while the case is open, and tape over their plugs: LTE on the socket MAIN, the GPS adapter on the socket GNSS. Press each straight down until it clicks. The socket at the Wi-Fi end stays empty.

- **LTE:** beside the case, or on the printed antenna block behind it, 2 cm or more from metal where you can.
- **GPS:** lead only the thin lead of the adapter through the slot of the case. The gold SMA joint stays outside, because it is too thick for the slot. Leave about 10 cm of thin lead outside in a loose loop. Screw the antenna on with your fingers and wrap the joint in tape: it is bare metal.
- Lay the GPS antenna where it sees the sky through the glass, for example under the dash top near the windshield. Tie its own thick cable to the OBD cable, so that a pull never reaches the board. Never put a zip tie on a thin lead.

Reception in the closed case has not been tested.

### Steps

1. Disconnect the battery negative. Wait 5 minutes before you work under the column.
2. Mount the module where nothing can fall into the pedals or steering, above the lower dash edge and not on the column. The printed case is made for the space behind the metal knee plate of the 2009 sedan and is held by four M3 bolts through it. Mark the four holes with [drilling-template.pdf](../hardware/enclosure-v2/drilling-template.pdf), look behind the metal, then drill 3 mm first and 4.3 mm after. The plate may protect your knees in a crash, so make no other hole in it, and do not cut or bend it. Never mount the module between the plastic panel and the plate. With another case, fix it so that it cannot move.
3. Module GND to a bare chassis bolt: a stranded wire loop under the bolt with a washer.
4. Splice the brake wire.
5. Splice constant (holder already in the lead, fuse out), RUN, ACC and START. Fix F1 where the driver can reach it, just below the dash edge.
6. Bypass box: coded key taped inside, loop round the ignition barrel, red to the F_BOX lead, black to the BYPASS lead. Keep the box clear of steering parts.
7. Route the antennas and their leads away from the pedals, the steering column and the airbags.
8. Put the cabin sensor in open cabin air, 30 cm or more from the module, away from vents and sun. Fix its case with double-sided tape or zip ties.
9. Reconnect the battery with the module's OBD cable unplugged. Pass: the car starts on the key, the theft light is normal, the brake lamps work, the keyring fob works. If the theft light stays on, take the loop off the barrel and retry.
10. Read the stored fault codes again and compare. A new code, especially a U (network) code: stop.
11. Check that the 3 A fuse is in F2. Plug in the module. Zip-tie the cable, not the plug, about 15 cm back.
12. From the driver's seat, check that you can reach the OBD plug, F1 and the emergency-stop fuse with one hand.

Keep other coded keys away from the barrel while you drive. A second key close by can stop the car from starting.

After any jump start, check F2.

## 11. Test before and after

Every test, in order, is in [checks.md](checks.md): on USB, on car power, in the car, and before the module stays fitted. **The module must not crank the engine until the dry tests of KILL and heartbeat stop in that file have passed.**

Before any module start: outdoors, P, parking brake on, wheels chocked, nobody in front of the car or near the engine bay, daily key out of the car, feet off the brake (a press stops the session).

### Emergency stop order

Learn this before the first start.

1. **Press the brake pedal.**
2. **Unplug the module's OBD cable.** This removes power from all the relay coils.
3. **Pull fuse F1.** This cuts RUN, ACC and START even if a relay contact has welded.
4. **If the starter still turns, pull the starter fuse.** This stops the starter only, not a running engine.

The immobilizer does not stop an engine that is already running. After any remote session the dash must behave as with the key off. If it stays lit, unplug the module.

## 12. What is not known

- Whether a key in a box satisfies this immobilizer. Ford says its system is not compatible with non-Ford remote starters. Only a first start settles it. A flashing theft light, or a stall within 2 s, means the box does not work; a data bypass module is the usual alternative.
- Whether a 500 ms START pulse gives a running engine, or START must be held until it runs.
- The longest cold crank. The firmware gives up after 5 s.
- The battery voltage with the engine running. The firmware assumes 13.2 V.
- The current on RUN, ACC and START, the right F1 rating, and the constant wire's voltage during a crank.
- How the body bus wakes after a long sleep, and whether powering the CAN boards wakes a sleeping bus.
- How long panic lasts, and whether unlock or trunk stops it.
- The module's parked current. It is [calculated](architecture.md#parked-current), not measured: about 25 mA as the firmware is now, which is about 4 Ah in a week. Later short sleeps of the processor should bring it to 16 to 18 mA, and the antenna wire to 11 to 13 mA. Those sleeps are written but switched off until [their tests](checks.md#sleep-tests) have passed. The pass rule is 60 mA or less for the car and the module together. **Until [the 24 h measurement](checks.md#parked-current) has passed, unplug the OBD cable when the car will stand for more than 3 to 4 days in winter.**
- What the car itself takes while parked, and how good its battery is. Both matter more than the module. An old battery at 80 % charge may fail in the cold within a week even without a module.
- How long your carrier remembers a silent module. A command that comes after that waits for the next keepalive.
- The battery levels of the reminder, the lockout and the shutdown, until the voltage reading is calibrated. **If the parked battery stays below 12.20 V, the module gives a last notice after 4 hours and switches off an hour later.** The car then takes no commands until its battery is charged, but the key and your own fob work. That slows the drain and [does not guarantee a start](architecture.md#battery).
- Everything about the Waveshare board in practice: the modem with your SIM, its supply while it sends, whether two replies arrive joined, and reception in the closed case.
- Anything about another model year, body, engine, trim or market.

The module gets no direct answer from the car when it presses the fob. It learns the lock state only from the body bus. Without the body bus boards it knows its own last press, and that the engine bus woke since. It cannot tell whether the horn is sounding.
