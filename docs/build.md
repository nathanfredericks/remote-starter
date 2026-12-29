# Build guide

How to build the module, check your car and install it. The firmware and hardware were designed for a 2009 Ford Focus SE sedan with an automatic transmission. The app and relay server are generic.

## 1. Read this first

A remote starter runs an engine with nobody watching. A mistake can injure or kill someone, start a fire or damage the car.

- **Automatic transmission only.** Never fit this to a manual car. It can drive off when it cranks.
- **Never start the car in a garage** or any enclosed space, even with the door open. Exhaust contains carbon monoxide, which you cannot see or smell and which kills.
- **There is no hood switch.** The module can start the engine while someone has their hands in the engine bay. Unplug the module before anyone works on the car.
- **A key is hidden in the car.** The immobilizer bypass box holds a coded spare key. This weakens theft protection, and that key itself starts the car. Your insurer may care.
- **12 V can start a fire.** A car battery delivers hundreds of amps into a short. Fuse every lead as described. Never fit a bigger fuse than the sizing rule allows.
- **It has not been run in a car.** The software passes its tests on a computer. The pass values here for car power, the fob, the sense leads, the CAN (controller area network) buses and the first start are expected values, not proven ones. The cryptography has not been independently reviewed.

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

1. A LilyGO ESP32-S3 board with LTE and GPS talks to your phone through your own relay server.
2. It plugs into the OBD port for power and for the two CAN buses of the car.
3. It listens to the body bus (doors, locks) and never transmits on it.
4. It listens to the engine bus and also sends requests on it (engine speed, road speed, fuel).
5. Four relays feed the ignition wires: a master relay M, then RUN, ACC (accessory) and START.
6. A bypass box holding a coded key satisfies the immobilizer during a remote start.
7. A spare key fob inside the module locks, unlocks, opens the trunk and sounds the panic alarm.
8. An I/O expander switches everything. A heartbeat circuit resets it, and so turns every output off, if the firmware stops.
9. The firmware can also reset it at once (KILL). Pressing the brake is a KILL.
10. Three perfboards (power, logic, driver), the CAN boards and the LilyGO board make up the module.

The software design is in [architecture.md](architecture.md).

## 3. Parts and tools

### Modules

| Part | Qty | Notes |
| --- | --- | --- |
| LilyGO T-SIM7080G-S3 (ESP32-S3, 16 MB flash, 8 MB PSRAM) | 1 | The module marking must not end in R8V or R16V (GPIO 47 and 48 run at 1.8 V on those). No 18650 cell |
| MCP23017 I/O expander, DIP package | 1 | |
| 5 V buck converter module (TPS54360 class) | 1 | 4.75 to 5.25 V out from 12 V. Input capacitor rated 35 V or more, 63 V preferred |
| SN65HVD230 CAN transceiver board | 2 | |
| MCP2515 CAN controller board (with TJA1050) | 1 | Firmware default is an 8 MHz crystal |
| KY-028 thermistor board | 1 | Cabin temperature |
| Automotive relay, 12 V 40 A SPDT (blades 30, 85, 86, 87, 87a) | 4 | Coil about 60 to 100 ohm |
| Spare factory key fob | 1 | Sits inside the module |
| Key-in-box bypass box with loop, and a spare coded key | 1 | A box triggered by grounding its black lead |
| LTE antenna and GPS antenna | 1 each | |
| OBD-II plug kit (shell, spring, 16-pin insert) | 1 | |
| SIM card | 1 | Its provider names the APN (access point name), which the firmware needs as `RSTART_APN` |

### Components

9 IRLZ44N N-channel MOSFETs (output channels). 3 AO3401A P-channel MOSFETs, SOT-23 (heartbeat, CAN power, cabin sensor power). 8 1N4007 diodes (2 heartbeat, 4 relay coils, 1 bypass, 1 fob supply). 2 SR560 diodes or similar 5 A Schottky (reverse polarity, 5 V back-feed). 3 1.5KE20CA two-way surge clamps (12 V input, START sense, brake sense). Resistors: 9 of 100 ohm, 2 of 1 kohm, 1 of 4.7 kohm, 15 of 10 kohm, 1 of 51 kohm, 1 of 470 kohm, 6 of 100 kohm. Capacitors: 5 of 100 nF, 3 of 10 uF electrolytic, 1 of 1000 uF electrolytic.

A diode's band marks the cathode. An electrolytic capacitor's striped leg is negative; fitted backwards it can burst. The 1.5KE20CA works either way round.

### Wire and hardware

Three 5 x 7 cm perfboards. 14 AWG stranded copper wire for the heavy leads (12 AWG also works). About 2.1 m of copper Ethernet patch cable, not CCA (copper-clad aluminium), for the OBD, sensor and sense leads. Thin hookup wire. Three inline blade-fuse holders for F2, F1 and F_BOX; F1's holder must have copper leads. 3 A fuses and your F1 rating (section 6), with spares. One 2-pin screw terminal, heat-shrink, glue-lined heat-shrink butt connectors (blue 16-14 AWG, yellow 12-10 AWG), zip ties, foam strip, electrical tape, aluminium foil, jumper wires. For a passive GPS antenna with a short cable, about 70 cm of TV coax; or an active antenna with an IPEX1 to SMA adapter.

### Tools

Multimeter (DC volts, ohms, continuity, diode test), soldering iron, solder, wick or pump, flush cutters, wire stripper, butt-connector crimper with colour dies, heat gun, two sewing pins, fuse puller, wheel chocks, trim tool, 7 mm and 10 mm sockets, household thermometer, USB-C data cable, ELM327-type OBD adapter, and a computer with this repository and `espflash`.

## 4. Pins

### LilyGO board

The number is the GPIO (general-purpose input/output) number. The header label is what is printed on the board.

| Pin | Header label | Function |
| --- | --- | --- |
| 1 | CAM_SCK | I2C clock (SCL) to the expander |
| 2 | CAM_SDA | I2C data (SDA) to the expander |
| 8 | CAM_MCLK | START sense (analog) |
| 9 | CAM_D9 | Brake sense (analog) |
| 10 | CAM_D8 | Battery sense (analog) |
| 11 | CAM_D7 | Engine bus transmit, 500 kbit/s |
| 13 | CAM_D6 | Engine bus receive |
| 14 | CAM_D2 | MCP2515 SCK |
| 16 | CAM_VSYNC | Cabin sensor (analog input, never driven) |
| 17 | CAM_HREF | MCP2515 SI |
| 18 | CAM_RESET | MCP2515 SO |
| 21 | CAM_D5 | Heartbeat, toggled at 20 Hz |
| 43 | | Leave unconnected |
| 44 | RXD | CAN power switch, low is on |
| 47 | CAM_D3 | MCP2515 CS |
| 48 | CAM_D4 | KILL: an input, or driven low to kill. Never driven high |

The board itself uses other pins for its power chip and modem. The firmware sets the power chip for 3.3 V on the I2C pull-ups and no cell charging.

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

Pin 9 (VDD): 3V3, with 100 nF to GND at the chip. Pins 10, 15, 16, 17: GND. Pin 12 (SCL): GPIO 1. Pin 13 (SDA): GPIO 2. Pin 18 (RESET): heartbeat circuit output and GPIO 48. Pin 4 (port B bit 3): cabin sensor power switch gate, low is on. Pins 2, 3, 6, 7, 8, 11, 14, 19, 20, 28: nothing.

## 5. The boards

Build and test in this order. Relay, fob and CAN tests, and the second sense test, need 12 V power as well as USB: a fused bench supply, or the car through the OBD cable (build it first, section 6). The tests use the bench build of the firmware (section 7). Commands are typed as `python3 scripts/bench.py <command>`. Each output switches itself off after 30 s, START after 5 s. If `start` or `out <name> on` answers busy, run `sense`, wait for its answer and try again.

**These bench commands bypass the safety rules.** `out` skips the rule that RUN, ACC and START need relay M, and the brake does not cancel it. Use them only while no car wire is connected to the relay leads, except where [checks.md](checks.md) says to, with the starter fuse out.

All boards share one module ground (GND).

### 5.1 Power board

![Power board](images/power-board.jpg)

In order from OBD pin 16:

1. F2, 3 A, in an inline holder on a screw terminal. Everything on the 12 V side is behind it. Do not fit a bigger fuse: the OBD lead is thin wire. The stretch from OBD pin 16 to F2 is protected only by the car's own fuse, so sleeve it and secure it against chafing.
2. A 1.5KE20CA from the fused line to GND.
3. Battery divider: 470 kohm from the fused line to a node called VBAT, 51 kohm from VBAT to GND, 100 nF from VBAT to GND. VBAT goes to GPIO 10. Use these exact values; the firmware assumes them.
4. SR560 number 1 in series, band toward the output. After it the rail is PROT_12V.
5. PROT_12V goes to pin 86 of all four relays and to the buck's VIN. The buck's GND to GND; if your board has separate input and output GND pads, join both. Leave EN open.
6. Buck VOUT: 1000 uF and 10 uF to GND (stripes to GND). Then SR560 number 2, band toward the LilyGO 5 V pad. **Do not connect the 5 V pad until the buck output test passes.**
7. OBD pin 4 to module GND. At install a second wire goes from module GND to a chassis bolt.

| Test | Pass |
| --- | --- |
| Unpowered, ohms: 12 V input to GND, and PROT_12V to GND | Neither near 0 ohm. The reading climbs as capacitors charge |
| 12 V on the input (OBD cable in the car, or a fused bench supply): PROT_12V | About 0.5 V below the supply |
| Buck output, before SR560 number 2 | 4.75 to 5.25 V |

If the buck output fails, never connect the LilyGO board.

Then connect SR560 number 2 to the 5 V pad and GND to GND, and flash the board (section 7). No cell and no SIM yet.

- `help` prints a line that starts `commands: sense`. If the computer cannot see the board, hold BOOT while you plug in USB, and try another cable.
- The first start-up text shows `offline log: 0 alerts, 0 records held` and `state: alert epoch N (saved)`. N goes up by 1 at each reset. `state store unreadable`: on a first install only, erase and flash again (section 7).
- GPIO 1 and GPIO 2 read 3.2 to 3.4 V.
- On car power the 5 V pad reads about 4.4 to 5.0 V.

### 5.2 Logic board: expander and heartbeat

![Heartbeat and KILL circuit](images/power-heartbeat.svg)

![Logic board](images/logic-board.jpg)

The heartbeat circuit holds the expander's RESET pin high only while GPIO 21 toggles. With RESET low, every output is off. The sense circuits (5.5) also go on this board.

"Node X" and "node H" are two junctions. C1 and C2 are the two 10 uF capacitors.

| From | Through | To | Note |
| --- | --- | --- | --- |
| T-SIM GPIO 21 | 1 kohm, then C1 | Node X | C1's + leg toward X |
| X | D1, 1N4007 | 3V3 | Band on 3V3. **Never to GND:** H then stays near 0.9 V and RESET never falls |
| H | D2, 1N4007 | X | Band on X |
| H | 100 kohm | 3V3 | |
| H | C2 | 3V3 | C2's + leg on 3V3 |
| AO3401A source | | 3V3 | |
| AO3401A gate | | H | |
| AO3401A drain | 4.7 kohm | Expander pin 18 | |
| Expander pin 18 | 100 kohm | GND | |
| Expander pin 18 | direct | GPIO 48 | KILL |

- AO3401A, marking up: pin 1 gate (bottom left), pin 2 source (bottom right), pin 3 drain (top). Check the datasheet for your part.
- Solder a fine stranded wire to each leg. Stiff offcuts break the legs.
- Diode test after soldering: red on drain and black on source reads 500 to 800. Reversed reads open. Gate to either leg reads open both ways.
- Keep node H clear of every other leg and wire. A short there can stop the cut-off.
- Keep 3V3 away from the driver MOSFET gate wires. 3V3 touching one turns that output on.

| Command | Pass |
| --- | --- |
| `sense` | `expander: answers`, `reset line (pin 18): high`, and pin 18 reads about 3.1 V |
| `hb stop` (then `hb start`) | Pin 18 falls to 0 V within 3.5 s |
| `kill` (then `release`) | Pin 18 falls to 0 V at once |
| `hb stop` and `hb start`, five times | Each under 3500 ms. If not, make C1 1 uF |
| `sense` afterwards | Longest supervisory gap under 500 ms |

**Do not go on to car power unless both `hb stop` and `kill` drop pin 18.** Repeat both tests after any soldering on this board.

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

Car wire, then 100 kohm (5 cm from the car end of the lead), then a thin lead to the logic board. On the board: a 1.5KE20CA from that lead to GND, then 100 kohm from the lead to the GPIO (8 for START, 9 for brake), then 10 kohm and 100 nF from the GPIO to GND.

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

Power switch: AO3401A source to 3V3, gate to GPIO 44, 10 kohm from gate to 3V3. The drain is the 3V3_CAN rail that feeds all three CAN boards. Test it over USB before the boards go on:

| Test | Pass |
| --- | --- |
| Ohms, gate to 3V3 | About 10 kohm |
| Continuity, source to 3V3 | Beep |
| Continuity, drain to 3V3, gate and GND | No beep |
| Diode test, red on drain, black on source | 500 to 800. Reversed: open |
| `can on` (lasts 2 minutes) | 3V3_CAN about 3.3 V |
| `can off` | Near 0 V within about 1 minute. A short blip every 5 s is normal |

Change the boards:

- **MCP2515 board:** read the crystal (8 or 16 MHz). Cut the TJA1050 legs at the body and remove the chip. Its pad 4 is RX; leave pad 1 empty. Power the board from 3V3_CAN only, **never 5 V**: its SPI outputs go straight to the ESP32.
- **Both SN65HVD230 boards:** remove the 120 ohm termination resistor. CANH to CANL reads about 120 ohm before, and about 40 to 50 kohm or open after. Chip pin 8 (Rs) to GND must read about 0 ohm; if not, add a wire. The car's buses are already terminated. The module must add no termination.

All three boards take power from 3V3_CAN and GND.

- **SN65HVD230 number 1 (engine bus):** D (CTX or TX) to GPIO 11. R (CRX or RX) to GPIO 13. CANH to OBD 6, CANL to OBD 14.
- **SN65HVD230 number 2 (body bus):** D to its own VCC, so it can never transmit. R to the MCP2515 board's TJA1050 pad 4. CANH to OBD 3, CANL to OBD 11.
- **MCP2515 board:** SCK to GPIO 14, SI to GPIO 17, SO to GPIO 18. CS to GPIO 47, plus 10 kohm from CS to 3V3_CAN. Leave INT and the screw terminal unused.

OBD pin 5 (signal ground) goes only to the two SN65HVD230 GND pins, which join module GND at that same point.

The body bus defaults are 125 kbit/s and an 8 MHz crystal. Change them with `RSTART_MS_CAN_BITRATE` and `RSTART_MCP2515_CRYSTAL_HZ`. A wrong crystal value looks like a sleeping bus.

Test after the OBD cable (section 6) is built. In the car, engine idling on the key, P, parking brake on, outdoors: `can on`, then `sense`. Pass: an engine RPM value, and frame counts above zero on both buses.

### 5.7 Cabin sensor

3V3 to AO3401A source. Gate to expander pin 4, with 10 kohm from gate to 3V3. Drain to KY-028 +. KY-028 GND to module GND. DO is not used. KY-028 A to GPIO 16 through 1 kohm, with 100 nF from GPIO 16 to GND.

Pin order varies between boards; read the labels. Before wiring, + to A reads about 8 to 15 kohm at room temperature and falls when you breathe on the bead. If A to GND reads far above 10 kohm, the board has no resistor: solder 10 kohm from A to GND across the pins at the sensor. It then reads a little under 10 kohm. Pass: `sense` shows a temperature within 2 C of a household thermometer. The Wi-Fi build does not read this sensor.

Thermistors differ. The firmware assumes that yours measures 10 kohm at 25.0 C. To set it for your sensor, do this before wiring it: leave the board next to the thermometer, warm or cool both until + to A reads 10.0 kohm, and note the temperature. Do not touch the bead while you measure. Build with `RSTART_NTC_REF_C_X10` set to that temperature in tenths of a degree, for example `230` for 23.0 C. The reading is only shown to you. No safety rule uses it.

## 6. OBD cable, bypass box, fuses and leads

### OBD cable

About 50 cm of Ethernet cable into the plug insert. Read the pin numbers moulded on the insert; do not count. Heat each pin for under 2 s. Slide the spring and shell on before you solder. The shell clamps the jacket.

Orange and white-orange to pin 16 (+12 V). Green to pin 4 (chassis ground). White-green to pin 5 (signal ground). Blue to pin 6 and white-blue to pin 14 (engine bus high and low). Brown to pin 3 and white-brown to pin 11 (body bus high and low).

Pass: each pin beeps to its wire, no neighbouring pins beep, and pins 4 and 5 are not joined at the plug. The body bus pins (3 and 11) are Ford's; check your car.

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

Do not skip this. It finds swapped relay blades.

Module powered from the OBD port. **No lead spliced to the car.** Fit any 3 A fuse in F1 (not your final rating) and the 3 A F_BOX fuse, for this check only. Never type `start` alone here: that is a full remote start. Tape the loose car ends apart. Set the meter to continuity, from the constant lead's car end to the car end of RUN, ACC, START and the F_BOX output. START turns off after 5 s, so test one lead per command.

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

- Use the **bench** build for every test in section 5 and until the checks tell you to change it. No bench or test build stays in the car. A Wi-Fi build may for a while, after [its checks](checks.md#the-wi-fi-build-in-the-car).
- Before the first flash of a board that held other data, erase the two data partitions as the firmware README shows. **Never erase a module in service:** it wipes the command counter, latched faults, trips and the offline log.
- The module feeds 3.3 V to the GPS antenna during a search, as the active antenna sold with the LilyGO board needs. Never fit an antenna that reads near 0 ohm from centre to shield.
- **Do not burn production eFuses** until everything has worked for a long time. It locks the chip for good.

## 8. Case

Bench tests need no case. **Do not install the bare boards in a car.** They need a closed case that:

- covers every contact and joint, so nothing metal in the car can touch them;
- holds the boards, relays and fuses firmly, and relieves the strain on every wire;
- is made of a material that keeps its shape in a parked car in summer (not PLA);
- leaves the fuses within reach, and is fixed clear of the pedals, the steering column and airbags.

`hardware/enclosure-v2` holds such a case: two halves, 170 x 96 x 72 mm, in PETG, bolted behind the knee plate. It fits the boards, wire lengths and car listed in its [measurements](../hardware/enclosure-v2/MEASUREMENTS.md). Measure yours before you print. Fit and strength were checked on a computer. Heat, vibration and antenna reception have not been tested in the car.

- [assembly-instructions.pdf](../hardware/enclosure-v2/assembly-instructions.pdf): nuts, boards, cables and mounting.
- [drilling-template.pdf](../hardware/enclosure-v2/drilling-template.pdf): the four holes in the knee plate. Print it at 100%.

To make the print files you need Python 3.12 and, for `plates.py`, PrusaSlicer on a Mac with the Prusa MINI profiles. They go to `print/`:

```sh
cd hardware/enclosure-v2
python3.12 -m venv .venv
.venv/bin/pip install -r requirements.txt
.venv/bin/python concept.py
.venv/bin/python plates.py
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

Do sections 5, 6 and 9 of this guide and sections 0 to 3 of [checks.md](checks.md) first. F1 and F_BOX are empty.

### Splices

No soldering in the car. Use crimped, glue-lined heat-shrink butt connectors: blue (16-14 AWG) for brake and both bypass leads, yellow (12-10 AWG) for constant, RUN, ACC and START. Practise three splices on scrap first: nothing moves and glue shows at both ends.

1. Cut the car wire where there is slack, not at a connector. Strip 7 mm from both cut ends and from the module lead.
2. Put one car end and the module lead in one side, the other car end in the other. The car wire stays joined through.
3. If two wires will not fit a blue barrel, use yellow. Fold back the bare copper of a loose single wire to double it.
4. Crimp each side with the matching die. Pull each wire hard. Redo it if anything moves.
5. Heat until the sleeve is tight and glue shows at both ends. Shield nearby trim and wires from the heat with foil.
6. Tape the splice to its own harness 5 cm either side.

### Antennas

LTE: beside the case or inside its lid, away from relays and metal. GPS patch: flat, white side up, under the dash top near the windshield. To lengthen a patch with at least 4 cm of cable, splice about 70 cm of coax: centre to centre, braid to braid, each joint splinted so it cannot bend. Solder only copper braid. Pass: the outer ring of the small connector beeps to the far braid, and centre to braid does not beep. Or use an active 3 to 5 V antenna with a longer lead. It needs an IPEX1 to SMA adapter.

### Steps

1. Disconnect the battery negative. Wait 5 minutes before you work under the column.
2. Mount the module where nothing can fall into the pedals or steering, above the lower dash edge and not on the column. On the 2009 sedan this was designed for, there may be room behind the metal knee plate; never mount it between the plastic panel and the plate. Do not drill or alter that plate. Pad and tie the module so it cannot move.
3. Module GND to a bare chassis bolt: a stranded wire loop under the bolt with a washer.
4. Splice the brake wire.
5. Splice constant (holder already in the lead, fuse out), RUN, ACC and START. Fix F1 where the driver can reach it, just below the dash edge.
6. Bypass box: coded key taped inside, loop round the ignition barrel, red to the F_BOX lead, black to the BYPASS lead. Keep the box clear of steering parts.
7. Route the antennas.
8. Put the cabin sensor in open cabin air, 30 cm or more from the module, away from vents and sun.
9. Reconnect the battery with the module's OBD cable unplugged. Pass: the car starts on the key, the theft light is normal, the brake lamps work, the keyring fob works. If the theft light stays on, take the loop off the barrel and retry.
10. Read the stored fault codes again and compare. A new code, especially a U (network) code: stop.
11. Plug in the module. Zip-tie the cable, not the plug, about 15 cm back.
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
- The module's parked current. The estimate is 15 to 30 mA, high enough to drain a battery over a long park. Unplug it for long parks until you have measured it.
- Anything about another model year, body, engine, trim or market.

The module gets no direct answer from the car when it presses the fob. It learns the lock state only from the body bus. Without that board it knows its own last press, and that the engine bus woke since. It cannot tell whether the horn is sounding.
