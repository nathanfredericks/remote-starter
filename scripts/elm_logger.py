#!/usr/bin/env python3
"""Read-only CAN logger for a USB ELM327-style adapter.

Works with the Vgate vLinker FS USB (no switch: the body bus is chosen by a
command, 115200 baud) and with clones that have an HS/MS slide switch.

Standard library only (no pyserial). macOS or Linux. Python 3.8+.
Command reference: the ELM327 datasheet.

Subcommands:
  ports                          list serial ports
  probe    PORT                  check which AT commands the adapter supports
  findms   PORT                  find the command and bit rate that reach the body bus
  discover PORT --bus hs|ms      find every CAN ID, one ID range at a time
  monitor  PORT --bus hs|ms ...  log CAN frames to CSV (silent monitoring only)
  request  PORT --cmd "01 2F"    send one read-only OBD request (HS-CAN)
  sweep    PORT --states "a,b"   find what the cluster answers to, compare car states
  asleep   PORT                  ask the cluster for one value while the car sleeps
  summary  LOG.csv               statistics, values and changes at each marker

Every run also writes a full audit log to car-logs/audit/: the command line,
script checksum, every byte sent to and received from the adapter with
timestamps, everything printed on screen, any error, and a checksum of each
file the run saved.

Safety rules this script enforces:
  * Never uses automatic protocol search (ATSP0), which transmits requests.
  * Refuses to monitor unless the adapter rejects a nonsense command and
    accepts silent monitoring (ATCSM1). A clone that answers OK to anything
    can't be trusted to be silent.
  * Requests are limited to the read-only services 01, 03, 07, 09, 0A and 22.
    Mode 04 (clear codes) and every write or control service are refused.
"""

import argparse
import csv
import array
import datetime
import errno
import fcntl
import glob
import hashlib
import platform
import shlex
import traceback
import os
import select
import signal
import sys
import termios
import threading
import time
from collections import Counter, defaultdict

BAUD_RATES = {
    9600: termios.B9600,
    19200: termios.B19200,
    38400: termios.B38400,
    57600: termios.B57600,
    115200: termios.B115200,
    230400: termios.B230400,
}
IOSSIOSPEED = 0x80045402  # macOS ioctl: set any serial rate (as pyserial does)
# Tried in order when --baud is not given. vLinker FS: 115200. Clones: 38400.
# The rest are rates a previous --fast run may have left the adapter at.
AUTO_BAUDS = [115200, 38400, 1000000, 500000, 230400]
FAST_STN = [1000000, 500000]  # STSBR rates tried by --fast on an ST-command adapter
FAST_BAUD = 115200
FAST_BRD = "ATBRD23"  # 4000 / 0x23 = 114.3 kbps, within 1% of 115200

HS_SETUP = ["ATSP6"]  # ISO 15765-4, 11-bit, 500 kbps
# User protocol B. ATPB: byte 1 C0 = 11-bit, variable DLC, no formatting;
# byte 2 = divisor, bit rate = 500 kbps / divisor.
MS_SETUP = {125: ["ATPC", "ATPBC004", "ATSPB"], 500: ["ATPC", "ATPBC001", "ATSPB"]}
# Ways to reach the body bus (OBD pins 3 and 11). "elm" is protocol B above: right
# for an adapter with a slide switch. "stn51" and "stn53" are the ST-command
# protocols for medium-speed CAN (raw, and ISO 15765) on adapters that switch
# electronically, like the vLinker FS. `findms` tests which one works in the car.
MS_METHODS = ["stn51", "stn53", "elm"]
MS_SAVED = "ms-method.txt"


def ms_steps(method, rate):
    if method == "elm":
        return MS_SETUP[rate]
    return ["ATPC", "STP" + method[3:]] + ([] if rate == 125 else [f"STPBR{rate * 1000}"])

ALLOWED_SERVICES = {"01", "03", "07", "09", "0A", "22"}
REF_ALLOWED = {"01 0C", "01 0D", "01 05", "01 10", "01 2F"}
# Read-only Ford odometer DIDs (service 22) beyond the standard F400-F4FF range.
ODO_DIDS = {"404C", "6180", "6182", "DD01", "F817"}
# Request header -> reply ID. 7DF is the broadcast to all engine modules; the rest are
# physical: 7E0 engine computer, 720 instrument cluster, 726 body module.
HEADERS = {"7DF": None, "7E0": "7E8", "720": "728", "726": "72E"}
# Odometer candidates for a 2008-2011 Focus, best first: (header, request, km per count).
# Cluster 404C/6180/6182 are 24-bit in 0.1 km (OBDb Ford-Focus); DD01 is 24-bit km.
ODO_CANDIDATES = [
    ("720", "22 40 4C", 0.1), ("720", "22 61 80", 0.1), ("720", "22 61 82", 0.1),
    ("720", "22 DD 01", 1), ("726", "22 DD 01", 1), ("7E0", "22 DD 01", 1),
    ("7E0", "22 F4 A6", 0.1), ("7E0", "22 F8 17", None), ("7DF", "01 A6", 0.1),
]

# Where `sweep` looks for lock and door values. First the ones a 2012 Focus body module uses
# (C259 lock, C150 doors, C154 hood: read from its firmware), then part numbers (not F190, the
# VIN), the cluster's known block (61xx) and the blocks later Ford modules use. About 3 minutes.
SWEEP_RANGES = "C259,C150,C154,F110-F113,F124,F188,6100-61FF,4000-41FF,C100-C2FF,DD00-DDFF"

STATUS_WORDS = ("BUFFER FULL", "STOPPED", "CAN ERROR", "NO DATA", "DATA ERROR",
                "BUS ERROR", "BUS BUSY", "RX ERROR", "FB ERROR", "LV RESET", "ERR")
HEX = set("0123456789ABCDEF")
PROMPT = b">"


class Audit:
    """Full transcript of one run, for checking later what happened and why.

    Lines are 'elapsed_s  KIND  text'. KIND is one of:
      INFO  run details        TX  bytes sent to the adapter
      RX    bytes received     OUT text printed on screen
      ERR   error text         FILE a saved file and its SHA-256
      BAUD  serial rate change
    TX and RX are quoted and written exactly as sent or received, with \\r for CR.
    """

    def __init__(self):
        self.f = None
        self.t0 = time.monotonic()
        self.lock = threading.Lock()
        self.files = []

    def start(self, argv, command):
        d = os.path.join(logs_dir(), "audit")
        os.makedirs(d, exist_ok=True)
        self.path = os.path.join(d, f"{now_stamp()}-{command}.log")
        self.f = open(self.path, "x", buffering=1, encoding="utf-8", newline="\n")
        with open(os.path.abspath(__file__), "rb") as src:
            digest = hashlib.sha256(src.read()).hexdigest()
        self.log("INFO", "started " + datetime.datetime.now().astimezone().isoformat(timespec="milliseconds"))
        self.log("INFO", "command: " + shlex.join(argv))
        self.log("INFO", f"script: {os.path.abspath(__file__)} sha256 {digest}")
        self.log("INFO", f"python {platform.python_version()} on {platform.platform()}")
        self.log("INFO", f"working directory: {os.getcwd()}")

    def log(self, kind, text):
        if not self.f:
            return
        with self.lock:
            self.f.write(f"{time.monotonic() - self.t0:10.4f}  {kind:<4}  {text}\n")

    def raw(self, kind, data):
        if data:
            self.log(kind, '"' + repr(bytes(data))[2:-1] + '"')

    def saved(self, path):
        self.files.append(path)

    def finish(self, status):
        if not self.f:
            return
        for path in self.files:
            if os.path.exists(path):
                with open(path, "rb") as fh:
                    data = fh.read()
                self.log("FILE", f"{path} {len(data)} bytes sha256 {hashlib.sha256(data).hexdigest()}")
        self.log("INFO", f"finished {datetime.datetime.now().astimezone().isoformat(timespec='milliseconds')} "
                         f"status: {status}")
        self.f.close()
        self.f = None


AUDIT = Audit()


class Tee:
    """Copy everything printed on screen into the audit log."""

    def __init__(self, stream, kind):
        self.stream, self.kind, self.pending = stream, kind, ""

    def write(self, text):
        self.stream.write(text)
        self.pending += text
        while "\n" in self.pending:
            line, self.pending = self.pending.split("\n", 1)
            AUDIT.log(self.kind, line)
        return len(text)

    def flush(self):
        self.stream.flush()

    def __getattr__(self, name):
        return getattr(self.stream, name)


class Elm:
    """Minimal ELM327 driver over a raw serial device."""

    def __init__(self, port, baud=0, verbose=False):
        self.verbose = verbose
        self.fast = False
        self.stn = False      # answers ST commands (vLinker, OBDLink)
        self.monitoring = False
        self.want_baud = baud  # 0 = find it
        baud = baud or AUTO_BAUDS[0]
        self.base_baud = baud
        try:
            self.fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        except OSError as e:
            raise SystemExit(f"Can't open {port}: {e.strerror}. Run the `ports` command to see "
                             "the current name (it can change after replugging).")
        try:
            self.set_baud(baud)
        except OSError:
            raise SystemExit(f"unsupported baud {baud}")
        termios.tcflush(self.fd, termios.TCIOFLUSH)
        self.buf = b""

    def set_baud(self, baud):
        attrs = termios.tcgetattr(self.fd)
        std = BAUD_RATES.get(baud) or getattr(termios, f"B{baud}", None)
        if std is None and sys.platform != "darwin":
            raise OSError(f"no serial rate {baud} on this system")
        speed = std if std is not None else termios.B38400
        attrs[0] = 0
        attrs[1] = 0
        attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
        attrs[3] = 0
        attrs[4] = speed
        attrs[5] = speed
        attrs[6][termios.VMIN] = 0
        attrs[6][termios.VTIME] = 0
        termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        if std is None:
            fcntl.ioctl(self.fd, IOSSIOSPEED, array.array("i", [baud]), 1)
        self.baud = baud
        AUDIT.log("BAUD", str(baud))

    def close(self):
        try:
            os.close(self.fd)
        except OSError:
            pass

    def tx(self, data):
        AUDIT.raw("TX", data)
        os.write(self.fd, data)

    def write(self, text):
        if self.verbose:
            print(f">> {text!r}", file=sys.stderr)
        self.tx(text.encode("ascii") + b"\r")
        if text == "ATMA":
            self.monitoring = True

    def _read_some(self, timeout):
        r, _, _ = select.select([self.fd], [], [], timeout)
        if not r:
            return b""
        try:
            data = os.read(self.fd, 4096)
        except BlockingIOError:
            return b""
        AUDIT.raw("RX", data)
        return data

    def drain(self, quiet_s=0.3, max_s=2.0):
        """Discard input until the line is quiet."""
        end = time.monotonic() + max_s
        while time.monotonic() < end:
            if not self._read_some(quiet_s):
                break
        self.buf = b""

    def read_until_prompt(self, timeout=5.0):
        deadline = time.monotonic() + timeout
        while PROMPT not in self.buf:
            left = deadline - time.monotonic()
            if left <= 0:
                break
            self.buf += self._read_some(min(left, 0.2))
        head, sep, tail = self.buf.partition(PROMPT)
        self.buf = tail if sep else b""
        text = head.decode("ascii", "replace").replace("\r", "\n")
        lines = [ln.strip() for ln in text.split("\n") if ln.strip()]
        if self.verbose:
            for ln in lines:
                print(f"<< {ln}", file=sys.stderr)
        return lines, bool(sep)

    def cmd(self, text, timeout=5.0):
        self.write(text)
        lines, got_prompt = self.read_until_prompt(timeout)
        if lines and lines[0].replace(" ", "").upper() == text.replace(" ", "").upper():
            lines = lines[1:]  # echo
        return lines, got_prompt

    def read_lines(self, timeout):
        """Return complete lines received so far; a bare '>' marks a prompt."""
        chunk = self._read_some(timeout)
        if chunk:
            self.buf += chunk
        out = []
        while True:
            idx_cr = self.buf.find(b"\r")
            idx_p = self.buf.find(PROMPT)
            if idx_p != -1 and (idx_cr == -1 or idx_p < idx_cr):
                pre = self.buf[:idx_p].strip()
                if pre:
                    out.append(pre.decode("ascii", "replace"))
                self.buf = self.buf[idx_p + 1:]
                self.monitoring = False
                out.append(">")
                continue
            if idx_cr == -1:
                break
            line = self.buf[:idx_cr].strip()
            self.buf = self.buf[idx_cr + 1:]
            if line:
                out.append(line.decode("ascii", "replace"))
        return out

    def stop_monitor(self):
        """End monitoring with a single space.

        Any character ends monitoring and is discarded (datasheet p.21). A space is
        used rather than a carriage return because a bare CR at the idle prompt
        REPEATS the last command, and spaces in commands are ignored, so a stray
        space is harmless if monitoring had already stopped.
        """
        self.tx(b" ")
        if self.monitoring:
            self.read_until_prompt(2.0)
            self.monitoring = False
        self.buf = b""


def finish(elm):
    """Leave the adapter idle, at its default serial rate, with default settings."""
    for _ in range(3):
        elm.monitoring = True  # assume the worst: wait for a prompt after the space
        elm.stop_monitor()
        lines, got_prompt = elm.cmd("ATI", timeout=1.5)
        if got_prompt and plausible_id(lines):
            break
    elm.write("ATZ")  # resets all settings and the serial rate (BRD is lost on ATZ)
    time.sleep(0.3)
    elm.fast = False


def ok(lines):
    return any(ln.upper() == "OK" for ln in lines)


def plausible_id(lines):
    """The adapter's name from an ATI reply, or None if the reply is noise."""
    for ln in lines:
        if ln.upper().replace(" ", "") in ("ATI", "ATZ", "OK", "?"):
            continue
        if len(ln) >= 4 and all(" " <= c <= "~" for c in ln) and any(c.isalpha() for c in ln):
            return ln
    return None


def find_adapter(elm):
    """Reset the adapter, finding its serial rate if --baud wasn't given."""
    rates = [elm.want_baud] if elm.want_baud else AUTO_BAUDS * 2
    for baud in rates:
        try:
            elm.set_baud(baud)
        except OSError:
            continue
        elm.tx(b" ")  # ends monitoring left running by a crashed run; harmless otherwise
        elm.drain(max_s=1.0)
        elm.write("ATZ")
        time.sleep(1.5)
        elm.read_until_prompt(1.0)
        lines, got_prompt = elm.cmd("ATI", timeout=1.5)
        version = plausible_id(lines) if got_prompt else None
        if version:
            elm.base_baud = baud
            return version
    elm.set_baud(elm.base_baud)
    raise SystemExit("No reply from the adapter. Wrong port, or it has no power: plug it into the "
                     "car as well as the laptop. If a run was cut off, unplug both ends for 5 "
                     "seconds to reset it.")


def base_setup(elm, spaces):
    """Wake, reset, sanity-check and set display options. Returns the version line."""
    version = find_adapter(elm)
    for c in ("ATE0", "ATL0", "ATS1" if spaces else "ATS0", "ATH1"):
        lines, _ = elm.cmd(c)
        if not ok(lines):
            raise SystemExit(f"{c} failed: {lines}")
    lines, _ = elm.cmd("ATXYZ")  # nonsense: a real ELM327 answers '?'
    trustworthy = any(ln == "?" for ln in lines)
    lines, got_prompt = elm.cmd("STI")  # ST command set: answers its name, else '?'
    elm.stn = bool(trustworthy and got_prompt and plausible_id(lines))
    return version, trustworthy


def stn_fast(elm, rate):
    """Raise the serial rate with STSBR. Checks the new rate really works."""
    elm.write(f"STSBR{rate}")
    deadline = time.monotonic() + 0.5
    reply = b""
    while b"OK" not in reply and b"?" not in reply and time.monotonic() < deadline:
        reply += elm._read_some(0.05)
    if b"OK" not in reply:
        elm.drain()
        return False
    try:
        elm.set_baud(rate)
        time.sleep(0.05)
        elm.tx(b"\r")  # the adapter keeps the new rate once it hears from us
        elm.read_until_prompt(1.0)
        for _ in range(3):  # the first try can be spoiled by a stray byte from the switch
            lines, got_prompt = elm.cmd("ATI", timeout=1.0)
            if got_prompt and plausible_id(lines):
                elm.fast = True
                return True
    except OSError:
        pass
    elm.set_baud(elm.base_baud)
    time.sleep(1.0)
    elm.drain()
    lines, got_prompt = elm.cmd("ATI", timeout=1.5)
    if not (got_prompt and plausible_id(lines)):
        raise SystemExit("Lost the adapter while changing the serial rate. Unplug both ends for "
                         "5 seconds and run again without --fast.")
    return False


def try_fast(elm):
    """Raise the serial rate: STSBR if the adapter has ST commands, else ATBRD
    (datasheet p.13, p.51). Falls back silently to the normal rate."""
    if elm.stn:
        for rate in FAST_STN:
            if stn_fast(elm, rate):
                return True
    elm.write(FAST_BRD)
    # The adapter answers OK at the old rate, then switches and sends its ID string.
    deadline = time.monotonic() + 0.5
    reply = b""
    while b"OK" not in reply and time.monotonic() < deadline:
        reply += elm._read_some(0.05)
    if b"OK" not in reply:
        elm.drain()
        return False
    elm.set_baud(FAST_BAUD)
    got = b""
    deadline = time.monotonic() + 0.3
    while b"ELM" not in got.upper() and time.monotonic() < deadline:
        got += elm._read_some(0.01)
    if b"ELM" in got.upper():
        elm.tx(b"\r")  # must arrive within 75 ms to keep the new rate
        lines, got_prompt = elm.read_until_prompt(1.0)
        if got_prompt:
            elm.fast = True
            return True
    # Adapter reverts to the old rate by itself.
    elm.set_baud(elm.base_baud)
    time.sleep(0.2)
    elm.drain()
    return False



def now_stamp():
    t = time.time()
    return time.strftime("%Y%m%d-%H%M%S", time.localtime(t)) + f"-{int(t * 1000) % 1000:03d}"


def logs_dir():
    d = os.path.join(os.getcwd(), "car-logs")
    os.makedirs(d, exist_ok=True)
    return d


def open_new(path):
    AUDIT.saved(path)
    return open(path, "x", newline="")


# --- ports ------------------------------------------------------------------

def do_ports(_args):
    ports = sorted(glob.glob("/dev/cu.*") + glob.glob("/dev/ttyUSB*") + glob.glob("/dev/ttyACM*"))
    usb = [p for p in ports if "usbserial" in p or "/ttyUSB" in p]
    for p in ports:
        print(p + ("    <-- the USB adapter" if p in usb else ""))
    if not usb:
        print("No USB adapter found. Plug it into the laptop (and the car) and run this again.")


# --- probe ------------------------------------------------------------------

PROBE_COMMANDS = [
    ("AT@1", "device description", False),
    ("ATRV", "battery voltage at the OBD port", False),
    ("ATD1", "show data length in monitor output", True),
    ("ATCAF0", "raw CAN data (no auto formatting)", True),
    ("ATCAF1", "auto formatting back on", True),
    ("ATCSM1", "silent monitoring (no ACK)", True),
    ("ATCRA201", "receive filter for one ID", True),
    ("ATCRA", "clear receive filters (v1.4b)", True),
    ("ATCF700", "CAN ID filter (for discover)", True),
    ("ATCM700", "CAN ID mask (for discover)", True),
    ("ATCRA", "clear receive filters again", True),
    ("ATSP6", "protocol 6, CAN 11-bit 500 kbps", True),
    ("ATPC", "close protocol", False),
    ("ATPBC004", "user CAN protocol B at 125 kbps", False),
    ("ATSPB", "select protocol B", False),
    ("ATDP", "describe protocol", False),
    ("STI", "ST command set: adapter name", False),
    ("STDI", "ST command set: hardware name", False),
    ("ATPC", "close protocol", False),
    ("STP51", "body bus the ST way, raw, 125 kbps", False),
    ("ATDP", "describe protocol", False),
    ("STPBR500000", "ST way to change the bit rate", False),
    ("STP53", "body bus the ST way, ISO 15765", False),
    ("ATDP", "describe protocol", False),
    ("ATSP6", "back to protocol 6", True),
    ("ATCFC1", "ISO-TP flow control on", True),
    ("ATSH7DF", "set request header", True),
]


def do_probe(args):
    elm = Elm(args.port, args.baud, args.verbose)
    report, missing, failed = [], [], set()
    try:
        version, trustworthy = base_setup(elm, spaces=False)
        report.append(("serial rate", "info", str(elm.base_baud)))
        print(f"{'serial rate':<16} {'info':<14} {elm.base_baud}")
        report.append(("ATI", "info", version))
        report.append(("ATXYZ (nonsense)", "OK" if trustworthy else "FAIL", "expects ?"))
        print(f"{'ATI':<16} {'info':<14} {version}")
        print(f"{'ATXYZ':<16} {'OK' if trustworthy else 'FAIL':<14} nonsense command must be rejected with ?")
        if not trustworthy:
            missing.append("ATXYZ rejection")
        for c, what, needed in PROBE_COMMANDS:
            lines, got_prompt = elm.cmd(c)
            text = " / ".join(lines) if lines else "(no reply)"
            if not got_prompt:
                result = "FAIL (no prompt)"
            elif any(ln == "?" for ln in lines):
                result = "NOT SUPPORTED"
            elif c in ("AT@1", "ATRV", "ATDP", "STI", "STDI"):
                result = "info"
            else:
                result = "OK" if ok(lines) else "CHECK"
            report.append((c, result, text))
            print(f"{c:<16} {result:<14} {text:<36} {what}")
            if result not in ("OK", "info"):
                failed.add(c)
            if needed and result != "OK" and c not in missing:
                missing.append(c)
        if {"ATPBC004", "ATSPB"} & failed and {"STP51", "STP53"} <= failed:
            missing.append("a way to select the body bus (ATPB or STP)")
        if args.try_fast:
            fast = try_fast(elm)
            text = f"{elm.baud} baud" if fast else "stays at " + str(elm.base_baud)
            report.append(("fast serial", "OK" if fast else "NOT SUPPORTED", text))
            print(f"{'fast serial':<16} {'OK' if fast else 'NOT SUPPORTED':<14} {text:<36} optional")
    finally:
        finish(elm)
        elm.close()
    path = os.path.join(logs_dir(), f"probe-{now_stamp()}.txt")
    with open_new(path) as f:
        for c, result, text in report:
            f.write(f"{c}\t{result}\t{text}\n")
    print(f"\nSaved {path}")
    if missing:
        print("\nMissing commands this script needs: " + ", ".join(missing))
        print("Stop here and keep this output.")
    else:
        print("\nAll commands this script needs are supported.")


# --- parsing ----------------------------------------------------------------

def parse_frame(line):
    """Parse a monitor line (ATH1 ATD1, spaces on or off).

    Returns ("frame", id, dlc, data) for a whole frame, ("short", ...) when the
    byte count doesn't match the DLC, or None if the line isn't a frame.
    """
    raw = line.strip().upper()
    flag = ""
    if "<" in raw:
        raw, _, flag = raw.partition("<")
        raw = raw.strip()
    if " " in raw:
        parts = raw.split()
        can_id, rest = parts[0], parts[1:]
        if len(can_id) != 3 or not set(can_id) <= HEX or int(can_id, 16) > 0x7FF or not rest:
            return None
        if len(rest[0]) != 1 or not rest[0].isdigit():
            return None
        dlc, data = int(rest[0]), rest[1:]
        if any(len(b) != 2 or not set(b) <= HEX for b in data):
            return None
    else:
        if len(raw) < 4 or not set(raw) <= HEX:
            return None
        can_id, dlc_c, hexdata = raw[:3], raw[3], raw[4:]
        if int(can_id, 16) > 0x7FF:
            return None
        if not dlc_c.isdigit() or len(hexdata) % 2:
            return ("short", can_id, None, hexdata)
        dlc = int(dlc_c)
        data = [hexdata[i:i + 2] for i in range(0, len(hexdata), 2)]
    kind = "frame" if (dlc <= 8 and len(data) == dlc and not flag) else "short"
    return (kind, can_id, dlc, " ".join(data) + (f" <{flag}" if flag else ""))


def is_status(line):
    up = line.upper().lstrip("<").strip()
    return any(up.startswith(w) for w in STATUS_WORDS) or "BUFFER FULL" in up


# --- monitoring core --------------------------------------------------------

def saved_ms():
    """The (method, rate) that `findms` found for this adapter and car, or None."""
    try:
        with open(os.path.join(logs_dir(), MS_SAVED)) as f:
            method, rate = f.read().split()[:2]
        if method in MS_METHODS and int(rate) in (125, 500):
            return method, int(rate)
    except (OSError, ValueError):
        pass
    return None


def resolve_ms(elm, args):
    """Fill in the body-bus method and rate: the command line wins, then findms's result."""
    saved = saved_ms()
    if args.ms_method == "auto":
        args.ms_method = saved[0] if saved else ("stn51" if elm.stn else "elm")
    if not args.ms_rate:
        args.ms_rate = saved[1] if saved else 125


def setup_bus(elm, bus, ms_rate, ms_method="elm"):
    steps = HS_SETUP if bus == "hs" else ms_steps(ms_method, ms_rate)
    for c in steps + ["ATCAF0", "ATD1", "ATCSM1"]:
        lines, _ = elm.cmd(c)
        if c == "ATPC":
            continue
        if not ok(lines):
            raise SystemExit(f"{c} was not accepted ({lines}). Monitoring refused: the "
                             "adapter must support this and be silent. On the body bus, "
                             "run `findms` first; otherwise keep this output.")


def listen(elm, seconds):
    """Monitor silently for a few seconds. Returns (frames per ID, damaged lines)."""
    ids, bad = Counter(), 0
    elm.write("ATMA")
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        for line in elm.read_lines(0.1):
            parsed = parse_frame(line)
            if parsed and parsed[0] == "frame":
                ids[parsed[1]] += 1
            elif line == ">":
                time.sleep(0.05)
                elm.write("ATMA")
            elif line.upper() in ("ATMA", "OK") or "BUFFER FULL" in line.upper():
                continue
            else:
                bad += 1
    elm.stop_monitor()
    return ids, bad


def apply_filter(elm, can_id=None, range_digit=None):
    lines, _ = elm.cmd("ATCRA")  # clear any old filter
    if not ok(lines):
        lines, _ = elm.cmd("ATAR")  # older chips: AR also clears CRA (datasheet p.15)
    if can_id:
        lines, _ = elm.cmd(f"ATCRA{can_id}")
        if not ok(lines):
            raise SystemExit(f"ATCRA{can_id} failed: {lines}")
    elif range_digit is not None:
        for c in (f"ATCF{range_digit}00", "ATCM700"):
            lines, _ = elm.cmd(c)
            if not ok(lines):
                raise SystemExit(f"{c} failed: {lines}")


def marker_thread(markers, stop, t0):
    while not stop.is_set():
        r, _, _ = select.select([sys.stdin], [], [], 0.3)
        if r:
            text = sys.stdin.readline().strip()
            t = time.monotonic() - t0
            if text:
                markers.append((t, text))
                print(f"[{t:7.1f} s] marker recorded: {text}  (now do the action)")


def decode_ref(cmd, reply_lines):
    """Decode a Mode 01 reply line like '7E8 04 41 0C 1A F8' (spaces on, headers on)."""
    pid = cmd.split()[1]
    v = None
    for ln in reply_lines:
        tokens = ln.upper().split()
        if len(tokens) < 3:
            continue
        if len(tokens[0]) == 3:      # CAN ID
            tokens = tokens[1:]
        if tokens and len(tokens[0]) == 1:  # DLC digit
            tokens = tokens[1:]
        for start in (0, 1):         # with or without the PCI length byte
            if tokens[start:start + 2] == ["41", pid]:
                v = "".join(tokens[start + 2:])
                break
        if v:
            break
    if not v:
        return ""
    try:
        if cmd == "01 0C":
            return f"{(int(v[0:2], 16) * 256 + int(v[2:4], 16)) / 4:.1f} rpm"
        if cmd == "01 0D":
            return f"{int(v[0:2], 16)} km/h"
        if cmd == "01 05":
            return f"{int(v[0:2], 16) - 40} C"
        if cmd == "01 10":
            return f"{(int(v[0:2], 16) * 256 + int(v[2:4], 16)) / 100:.2f} g/s"
        if cmd == "01 2F":
            return f"{int(v[0:2], 16) * 100 / 255:.1f} %"
    except (ValueError, IndexError):
        return ""
    return ""


def take_ref(elm, cmd, can_id, range_digit):
    """Pause monitoring, send one read-only request, resume. HS-CAN only."""
    elm.stop_monitor()
    for c in ("ATCRA", "ATCAF1", "ATS1", "ATSH7DF"):  # a receive filter would hide the reply
        lines, _ = elm.cmd(c)
        if not ok(lines):
            raise SystemExit(f"{c} failed during a reference reading: {lines}")
    lines, _ = elm.cmd(cmd.replace(" ", ""), timeout=2.0)
    for c in ("ATCAF0", "ATS0"):
        back, _ = elm.cmd(c)
        if not ok(back):
            raise SystemExit(f"{c} failed while resuming monitoring: {back}")
    apply_filter(elm, can_id, range_digit)
    elm.write("ATMA")
    return lines


def run_monitor(elm, writer, seconds, t0, markers, counts, stats,
                ref=None, ref_every=0, can_id=None, range_digit=None, progress=True):
    """Log frames until time is up or Ctrl-C. Returns True if interrupted."""
    end = time.monotonic() + seconds if seconds else None
    next_ref = time.monotonic() + 1.0 if ref else None
    last_print = time.monotonic()
    dry_restarts = []  # restarts since the last good frame
    elm.write("ATMA")
    try:
        while end is None or time.monotonic() < end:
            for line in elm.read_lines(0.1):
                t = f"{time.monotonic() - t0:.3f}"
                parsed = parse_frame(line)
                if parsed:
                    kind, cid, dlc, data = parsed
                    writer.writerow([t, kind, cid, "" if dlc is None else dlc, data])
                    if kind == "frame":
                        counts[cid] += 1
                        dry_restarts = []
                    else:
                        stats["short"] += 1
                elif line == ">":
                    stats["restarts"] += 1
                    writer.writerow([t, "restart", "", "", ""])
                    dry_restarts.append(time.monotonic())
                    if len(dry_restarts) >= 10 and dry_restarts[-1] - dry_restarts[0] < 5.0:
                        raise SystemExit("Monitoring keeps stopping with no frames. "
                                         "Check the key is in RUN. On the body bus, run `findms` "
                                         "(with a slide-switch adapter, check the switch).")
                    time.sleep(0.05)
                    elm.write("ATMA")
                elif is_status(line):
                    key = "BUFFER FULL" if "BUFFER FULL" in line.upper() else line.upper().lstrip("<").strip()
                    stats[key] += 1
                    writer.writerow([t, "status", "", "", line])
                elif line.upper() in ("ATMA", "?", "OK"):
                    continue
                else:
                    stats["other"] += 1
                    writer.writerow([t, "other", "", "", line])
            while markers:
                mt, text = markers.pop(0)
                writer.writerow([f"{mt:.3f}", "marker", "", "", text])
            if next_ref and time.monotonic() >= next_ref:
                lines = take_ref(elm, ref, can_id, range_digit)
                t = f"{time.monotonic() - t0:.3f}"
                value = decode_ref(ref, lines)
                writer.writerow([t, "ref", ref, "", " | ".join(lines) + (f" = {value}" if value else "")])
                next_ref = time.monotonic() + ref_every
            if progress and time.monotonic() - last_print > 10:
                print(f"[{time.monotonic() - t0:7.1f} s] {sum(counts.values())} frames, "
                      f"{len(counts)} IDs, {stats['restarts']} restarts")
                last_print = time.monotonic()
        return False
    except KeyboardInterrupt:
        return True


def clean_id(text):
    i = text.upper()
    i = i[2:] if i.startswith("0X") else i
    if len(i) != 3 or not set(i) <= HEX or int(i, 16) > 0x7FF:
        raise SystemExit(f"--id {text}: give a 3-digit hex 11-bit ID, e.g. 201")
    return i


def clean_label(text):
    if not text.replace("-", "").replace("_", "").isalnum():
        raise SystemExit("--label: letters, digits, - and _ only")
    return text


def clean_request(cmd):
    cmd = " ".join(cmd.upper().split())
    parts = cmd.split()
    if not parts or not all(len(p) == 2 and set(p) <= HEX for p in parts):
        raise SystemExit('--cmd must be hex bytes, e.g. "01 2F"')
    if parts[0] not in ALLOWED_SERVICES:
        raise SystemExit(f"Service {parts[0]} refused. Allowed (read-only): "
                         f"{', '.join(sorted(ALLOWED_SERVICES))}")
    expected = {"01": 2, "03": 1, "07": 1, "0A": 1, "09": 2, "22": 3}[parts[0]]
    if len(parts) != expected:
        raise SystemExit(f"Service {parts[0]} takes exactly {expected} byte(s) in total, "
                         'e.g. "01 2F", "03", "09 02", "22 F4 2F"')
    if parts[0] == "22" and parts[1] != "F4" and parts[1] + parts[2] not in ODO_DIDS:
        raise SystemExit("Service 22 is limited to the standard OBD DIDs F400-F4FF and the "
                         f"odometer DIDs {', '.join(sorted(ODO_DIDS))}")
    return cmd


def session(args, body):
    """Open the adapter, run body(elm, version), and always stop and reset it."""
    elm = Elm(args.port, args.baud, args.verbose)
    try:
        return body(elm)
    except KeyboardInterrupt:
        print("\nStopped.")
    finally:
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, signal.SIG_IGN)  # don't break the clean-up
        try:
            finish(elm)
        except OSError:
            pass
        elm.close()
        install_signals()


def confirm_hs(elm):
    """Listen silently at 500 kbps for 1.5 s before anything is transmitted.

    If a slide-switch adapter is on MS (125 kbps) or the bus is asleep, there are no
    clean frames, and the caller refuses to send a request.
    """
    for c in ("ATSP6", "ATCAF0", "ATD1", "ATCSM1"):
        lines, _ = elm.cmd(c)
        if not ok(lines):
            raise SystemExit(f"{c} failed during the bus check: {lines}")
    apply_filter(elm)
    good = bad = 0
    elm.write("ATMA")
    end = time.monotonic() + 1.5
    while time.monotonic() < end:
        for line in elm.read_lines(0.1):
            parsed = parse_frame(line)
            if parsed and parsed[0] == "frame":
                good += 1
            elif line != ">":
                bad += 1
    elm.stop_monitor()
    if good < 5 or bad > good // 5:
        raise SystemExit(f"Bus check failed ({good} clean frames, {bad} errors at 500 kbps). "
                         "Nothing was sent. Check the key is in RUN (and, on an adapter with a "
                         "slide switch, that it is on HS).")
    return good


def start_monitoring(elm, args):
    version, trustworthy = base_setup(elm, spaces=False)
    if not trustworthy:
        raise SystemExit("The adapter didn't reject a nonsense command, so it can't be trusted "
                         "to be silent. Monitoring refused.")
    fast = try_fast(elm) if args.fast else False
    if getattr(args, "ref", None):
        confirm_hs(elm)
    resolve_ms(elm, args)
    setup_bus(elm, args.bus, args.ms_rate, args.ms_method)
    lines, _ = elm.cmd("ATDP")
    return version, " ".join(lines), fast


# --- monitor ----------------------------------------------------------------

def do_monitor(args):
    label = clean_label(args.label)
    can_id = clean_id(args.id) if args.id else None
    ref = None
    if args.ref:
        ref = " ".join(args.ref.upper().split())
        if ref not in REF_ALLOWED:
            raise SystemExit(f"--ref must be one of: {', '.join(sorted(REF_ALLOWED))}")
        if args.bus != "hs":
            raise SystemExit("--ref only works on HS-CAN (the engine computer is on HS).")
    path = os.path.join(logs_dir(), f"{args.bus}-{label}-{now_stamp()}.csv")
    counts, stats, markers = Counter(), Counter(), []
    stop = threading.Event()

    def body(elm):
        version, protocol, fast = start_monitoring(elm, args)
        apply_filter(elm, can_id)
        t0 = time.monotonic()
        print(f"Adapter: {version}. Protocol: {protocol}. Fast serial: {fast}.")
        print(f"Logging to {path}")
        if not args.no_markers and sys.stdin.isatty():
            print("Markers: type a short note, press Enter, THEN do the action straight away.")
            threading.Thread(target=marker_thread, args=(markers, stop, t0), daemon=True).start()
        print("Press Ctrl-C to finish.")
        with open_new(path) as f:
            w = csv.writer(f)
            w.writerow(["t_s", "kind", "id", "dlc", "data"])
            w.writerow(["0.000", "info", "", "",
                        f"start={time.strftime('%Y-%m-%d %H:%M:%S')} bus={args.bus} "
                        f"ms_rate={args.ms_rate} ms_method={args.ms_method} "
                        f"filter={can_id or 'none'} ref={ref or 'none'} "
                        f"fast={fast} adapter={version} protocol={protocol}"])
            run_monitor(elm, w, args.seconds, t0, markers, counts, stats,
                        ref=ref, ref_every=args.ref_every, can_id=can_id)
            stop.set()
            time.sleep(0.05)
            while markers:
                mt, text = markers.pop(0)
                w.writerow([f"{mt:.3f}", "marker", "", "", text])

    session(args, body)
    stop.set()
    print(f"\nDone. Saved {path}")
    print_counts(counts, stats)


def print_counts(counts, stats):
    print(f"{sum(counts.values())} frames from {len(counts)} IDs. Restarts: {stats['restarts']}. "
          f"Short or damaged lines: {stats['short']}.")
    errors = {k: v for k, v in stats.items() if k not in ("restarts", "short", "other")}
    if errors:
        print("Status lines: " + ", ".join(f"{k} x{v}" for k, v in sorted(errors.items())))
    for cid in sorted(counts):
        print(f"  {cid}: {counts[cid]}")


# --- discover ---------------------------------------------------------------

def do_discover(args):
    label = clean_label(args.label)
    path = os.path.join(logs_dir(), f"{args.bus}-{label}-{now_stamp()}.csv")
    counts, stats = Counter(), Counter()

    def body(elm):
        version, protocol, fast = start_monitoring(elm, args)
        t0 = time.monotonic()
        print(f"Adapter: {version}. Protocol: {protocol}. Fast serial: {fast}.")
        print(f"8 passes of {args.seconds:g} s, one ID range each. Logging to {path}")
        with open_new(path) as f:
            w = csv.writer(f)
            w.writerow(["t_s", "kind", "id", "dlc", "data"])
            w.writerow(["0.000", "info", "", "",
                        f"start={time.strftime('%Y-%m-%d %H:%M:%S')} discover bus={args.bus} "
                        f"ms_rate={args.ms_rate} ms_method={args.ms_method} "
                        f"fast={fast} adapter={version} protocol={protocol}"])
            for digit in range(8):
                apply_filter(elm, range_digit=digit)
                w.writerow([f"{time.monotonic() - t0:.3f}", "pass", "", "", f"IDs {digit}00-{digit}FF"])
                before = sum(counts.values())
                interrupted = run_monitor(elm, w, args.seconds, t0, [], counts, stats,
                                          range_digit=digit, progress=False)
                elm.stop_monitor()  # a space: safe even if monitoring had already stopped
                ids = sorted(c for c in counts if c[0] == str(digit))
                print(f"  {digit}00-{digit}FF: {sum(counts.values()) - before} frames, "
                      f"IDs: {' '.join(ids) or 'none'}")
                if interrupted:
                    break

    session(args, body)
    print(f"\nDone. Saved {path}")
    print_counts(counts, stats)


# --- findms -----------------------------------------------------------------

def do_findms(args):
    """Try each way of reaching the body bus, silently, and save the one that works."""
    rows, winner = [], []

    def body(elm):
        version, trustworthy = base_setup(elm, spaces=False)
        if not trustworthy:
            raise SystemExit("The adapter didn't reject a nonsense command, so it can't be trusted "
                             "to be silent. Nothing was tried.")
        for c in HS_SETUP + ["ATCAF0", "ATD1", "ATCSM1"]:
            lines, _ = elm.cmd(c)
            if not ok(lines):
                raise SystemExit(f"{c} was not accepted ({lines}). Nothing was tried.")
        apply_filter(elm)
        hs, _ = listen(elm, 4)
        print(f"Adapter: {version}. ST commands: {'yes' if elm.stn else 'no'}.")
        print(f"Engine bus: {sum(hs.values())} frames, IDs: {' '.join(sorted(hs)) or 'none'}")
        if sum(hs.values()) < 5:
            raise SystemExit("No engine-bus frames, so the key is probably not in RUN. Nothing was tried.")
        for method in MS_METHODS:
            for rate in (125, 500):
                rejected = None
                for c in ms_steps(method, rate) + ["ATCAF0", "ATD1", "ATCSM1"]:
                    lines, _ = elm.cmd(c)
                    if c != "ATPC" and not ok(lines):
                        rejected = c
                        break
                ids, bad = Counter(), 0
                if rejected:
                    verdict = f"not supported ({rejected})"
                else:
                    apply_filter(elm)
                    ids, bad = listen(elm, 4)
                    good = sum(ids.values())
                    if good < 5 or bad > good // 5:
                        verdict = "no clean frames"
                    elif len(set(ids) & set(hs)) * 2 > len(ids):
                        verdict = "engine bus again, not the body bus"
                    else:
                        verdict = "BODY BUS"
                        winner.append((method, rate))
                rows.append((method, rate, sum(ids.values()), bad, verdict, " ".join(sorted(ids))))
                print(f"  {method:<6} {rate:>3} kbps: {sum(ids.values()):5d} frames, {bad:3d} damaged  {verdict}")

    session(args, body)
    if not rows:
        return
    path = os.path.join(logs_dir(), f"findms-{now_stamp()}.txt")
    with open_new(path) as f:
        for row in rows:
            f.write("\t".join(str(x) for x in row) + "\n")
    print(f"\nSaved {path}")
    if not winner:
        print("No way of reaching the body bus worked. Turn the key off and on and try once more; "
              "if it still fails, stop the body-bus steps and keep this output.")
        return
    method, rate = winner[0]
    with open(os.path.join(logs_dir(), MS_SAVED), "w") as f:
        f.write(f"{method} {rate}\n")
    print(f"Body bus found: method {method} at {rate} kbps. Saved; every later `--bus ms` "
          "command uses it automatically.")


# --- request ----------------------------------------------------------------

def set_request_header(elm, header):
    """Engine bus, auto-formatted requests to `header`; only its reply ID is shown."""
    for c in ("ATSP6", "ATCAF1", "ATD0", "ATCFC1", f"ATSH{header}"):
        lines, _ = elm.cmd(c)
        if not ok(lines):
            raise SystemExit(f"{c} failed: {lines}")
    apply_filter(elm, HEADERS[header])  # 7DF: no filter, so every engine module's reply shows


def check_header(header):
    header = header.upper()
    if header not in HEADERS:
        raise SystemExit("--header must be 7DF (all engine modules), 7E0 (engine computer), "
                         "720 (instrument cluster) or 726 (body module)")
    return header


def decode_did(cmd, reply_lines, scale):
    """Decode an odometer from a reply like '728 06 62 40 4C 0F 42 40' (all data bytes)."""
    parts = cmd.split()
    want = ["62"] + parts[1:] if parts[0] == "22" else ["41", parts[1]]
    for ln in reply_lines:
        tokens = ln.upper().split()
        for i in range(len(tokens) - len(want) + 1):
            if tokens[i:i + len(want)] == want:
                data = tokens[i + len(want):]  # the adapter trims padding, so 3 or 4 bytes
                if scale is None or not 1 <= len(data) <= 4:
                    return "raw " + " ".join(data)
                try:
                    raw = int("".join(data), 16)
                except ValueError:
                    return ""
                return f"{raw * scale:,.1f} km"
    return ""


def do_request(args):
    cmd = clean_request(args.cmd)
    header = check_header(args.header)
    out = {}

    def body(elm):
        version, _ = base_setup(elm, spaces=True)
        confirm_hs(elm)
        set_request_header(elm, header)
        lines, got_prompt = elm.cmd(cmd.replace(" ", ""), timeout=args.timeout)
        out.update(version=version, lines=lines, got_prompt=got_prompt)

    session(args, body)
    if "lines" not in out:
        return
    lines = out["lines"]
    scales = {(h, c): k for h, c, k in ODO_CANDIDATES}
    if cmd in REF_ALLOWED:
        value = decode_ref(cmd, lines)
    elif (header, cmd) in scales:
        value = decode_did(cmd, lines, scales[(header, cmd)])
    else:
        value = ""
    path = os.path.join(logs_dir(), f"request-{cmd.replace(' ', '')}-{now_stamp()}.txt")
    with open_new(path) as f:
        f.write(f"time: {time.strftime('%Y-%m-%d %H:%M:%S')}\nadapter: {out['version']}\n"
                f"header: {header}\nrequest: {cmd}\n")
        for ln in lines:
            f.write(ln + "\n")
        if value:
            f.write(f"decoded: {value}\n")
        if not out["got_prompt"]:
            f.write("(no prompt before timeout)\n")
    print(f"Request {cmd} to {header}:")
    for ln in lines:
        print("  " + ln)
    if value:
        print(f"  decoded: {value}")
    print(f"Saved {path}")
    if not lines or any("NO DATA" in ln.upper() for ln in lines):
        raise SystemExit("No answer yet.")  # non-zero exit, so an `until` loop keeps trying


# --- odometer ---------------------------------------------------------------

def do_odometer(args):
    """Try every odometer candidate on the engine bus, one read-only request each."""
    results = []

    def body(elm):
        version, _ = base_setup(elm, spaces=True)
        confirm_hs(elm)
        for header, cmd, scale in ODO_CANDIDATES:
            set_request_header(elm, header)
            lines, _ = elm.cmd(cmd.replace(" ", ""), timeout=args.timeout)
            value = decode_did(cmd, lines, scale)
            results.append((header, cmd, value, lines))
            print(f"  {header}  {cmd:<9} {value or ' / '.join(lines) or 'no reply'}")
        return version

    print("Asking each module for the odometer (engine bus, read-only):")
    version = session(args, body)
    if not results:
        return
    path = os.path.join(logs_dir(), f"odometer-{now_stamp()}.txt")
    with open_new(path) as f:
        f.write(f"time: {time.strftime('%Y-%m-%d %H:%M:%S')}\nadapter: {version}\n")
        for header, cmd, value, lines in results:
            f.write(f"\nheader: {header}\nrequest: {cmd}\n")
            for ln in lines:
                f.write(ln + "\n")
            if value:
                f.write(f"decoded: {value}\n")
    print(f"Saved {path}")
    print("Compare each decoded figure with the odometer on the dash.")


# --- sweep ------------------------------------------------------------------

def parse_ranges(text):
    """'6100-61FF,DD01' -> the DIDs in order, without repeats."""
    dids = []
    for part in text.upper().split(","):
        lo, _, hi = part.strip().partition("-")
        hi = hi or lo
        if not all(len(x) == 4 and set(x) <= HEX for x in (lo, hi)) or int(lo, 16) > int(hi, 16):
            raise SystemExit(f"--ranges {part.strip()}: give 4-digit hex values, e.g. 6100-61FF,DD01")
        dids += range(int(lo, 16), int(hi, 16) + 1)
    return [f"{d:04X}" for d in dict.fromkeys(dids)]


def read_did(elm, did, reply_id):
    """One read (service 22). Returns ("data", hex text), ("refused", code) or ("silent", text)."""
    lines, _ = elm.cmd("22" + did, timeout=3.0)
    frames = [ln.upper().split() for ln in lines]
    frames = [f[1:] for f in frames if len(f) > 1 and f[0] == reply_id and all(set(b) <= HEX for b in f)]
    for f in frames:
        if f[1:4] == ["62", did[:2], did[2:]]:
            return "data", " ".join(f[4:])
        if f[0].startswith("1") and f[2:5] == ["62", did[:2], did[2:]]:  # first frame of a long reply
            rest = [b for g in frames if g[0].startswith("2") for b in g[1:]]
            return "data", " ".join(f[5:] + rest)
    for f in frames:
        if f[1:3] == ["7F", "22"] and len(f) > 3 and f[3] != "78":  # 78 = still working on it
            return "refused", f[3]
    return "silent", " / ".join(lines)


def changed_dids(readings):
    """DIDs that kept one value within each car state but not the same value in every state."""
    found = {}
    for did in next(iter(readings.values()), {}):
        per_state = {state: values[did] for state, values in readings.items()}
        steady = all(len(set(v)) == 1 and v[0] is not None for v in per_state.values())
        if steady and len({v[0] for v in per_state.values()}) > 1:
            found[did] = {state: v[0] for state, v in per_state.items()}
    return found


def do_sweep(args):
    """Find every value one module answers to, then compare them between car states."""
    dids = parse_ranges(args.ranges)
    states = [s.strip() for s in args.states.split(",") if s.strip()]
    reply_id = HEADERS[args.header]
    path = os.path.join(logs_dir(), f"sweep-{args.header}-{now_stamp()}.csv")
    answered, readings = [], {}

    def body(elm):
        version, _ = base_setup(elm, spaces=True)
        confirm_hs(elm)
        set_request_header(elm, args.header)
        t0 = time.monotonic()
        with open_new(path) as f:
            w = csv.writer(f)
            w.writerow(["t_s", "state", "did", "result", "data"])
            print(f"Adapter: {version}. Asking {args.header} for {len(dids)} values, read-only. Ctrl-C stops.")
            silent = 0
            for n, did in enumerate(dids, 1):
                if time.monotonic() - t0 > args.max_seconds:
                    print(f"  time limit reached before {did}: the rest was NOT asked")
                    w.writerow([f"{time.monotonic() - t0:.3f}", "sweep", did, "time limit", ""])
                    break
                result, data = read_did(elm, did, reply_id)
                w.writerow([f"{time.monotonic() - t0:.3f}", "sweep", did, result, data])
                silent = silent + 1 if result == "silent" else 0
                if result == "data":
                    answered.append(did)
                    print(f"  {did}: {data}")
                if silent == args.give_up:
                    print(f"  {silent} requests in a row without any reply: stopping")
                    break
                if n % 100 == 0:
                    print(f"  ...{n} of {len(dids)}, {time.monotonic() - t0:.0f} s")
            print(f"{len(answered)} values answered.")
            if not answered:
                return
            for state in states:
                input(f"\nPut the car in this state, then press Enter: {state} ")
                values = readings.setdefault(state, {did: [] for did in answered})  # a repeat adds to it
                for _ in range(3):
                    for did in answered:
                        result, data = read_did(elm, did, reply_id)
                        w.writerow([f"{time.monotonic() - t0:.3f}", state, did, result, data])
                        values[did].append(data if result == "data" else None)

    session(args, body)
    print(f"Saved {path}")
    if len(readings) > 1:
        found = changed_dids(readings)
        print("\nSteady in each state, different between states:" if found else
              "\nNo value followed the car's state.")
        for did, per_state in found.items():
            print(f"  {did}: " + ", ".join(f"{s} = {v}" for s, v in per_state.items()))


# --- asleep -----------------------------------------------------------------

def do_asleep(args):
    """Wait until the engine bus is asleep, then see whether the cluster wakes to a request."""
    path = os.path.join(logs_dir(), f"asleep-{now_stamp()}.txt")

    def body(elm):
        base_setup(elm, spaces=True)
        for c in ("ATSP6", "ATCAF0", "ATD1", "ATCSM1"):
            lines, _ = elm.cmd(c)
            if not ok(lines):
                raise SystemExit(f"{c} failed during the bus check: {lines}")
        apply_filter(elm)
        print("Take the key out. Waiting for 10 quiet seconds on the engine bus...")
        deadline = time.monotonic() + 120
        while True:
            ids, bad = listen(elm, 10)
            if not ids and not bad:
                break
            if time.monotonic() > deadline:
                raise SystemExit("The bus didn't go quiet in 2 minutes. Nothing was sent.")
        with open_new(path) as f:
            def say(text):
                print(text)
                f.write(text + "\n")
            say(f"{time.strftime('%Y-%m-%d %H:%M:%S')} bus quiet, asking 720 for 22 61 80")
            set_request_header(elm, "720")
            t0 = time.monotonic()
            for n in range(1, args.tries + 1):
                result, data = read_did(elm, "6180", "728")
                say(f"  try {n} at {time.monotonic() - t0:.2f} s: {result} {data}")
                if result == "data":
                    break
                time.sleep(0.2)
            for c in ("ATCAF0", "ATD1", "ATCSM1"):
                lines, _ = elm.cmd(c)
                if not ok(lines):
                    raise SystemExit(f"{c} failed: {lines}")
            apply_filter(elm)
            t1 = time.monotonic()
            say("Listening only, to see the car go back to sleep:")
            while time.monotonic() - t1 < args.watch:
                ids, bad = listen(elm, 5)
                say(f"  {time.monotonic() - t1:5.0f} s: {sum(ids.values())} frames, {bad} damaged, "
                    f"IDs {' '.join(sorted(ids)) or 'none'}")

    session(args, body)
    if os.path.exists(path):
        print(f"Saved {path}")


# --- summary ----------------------------------------------------------------

def most_common(rows):
    return Counter(tuple(b) for b in rows).most_common(1)[0][0] if rows else None


def do_summary(args):
    frames = defaultdict(list)
    markers, refs, info = [], [], ""
    missing = [x for x in args.log if not os.path.exists(x)]
    if missing:
        raise SystemExit(f"No such log: {missing[0]}. Check the name the logger printed.")
    log = max(args.log, key=os.path.getmtime)
    if len(args.log) > 1:
        print(f"Several logs matched; using the newest: {log}")
    with open(log, newline="") as f:
        for row in csv.DictReader(f):
            t = float(row["t_s"])
            if row["kind"] == "frame":
                frames[row["id"]].append((t, row["data"].split()))
            elif row["kind"] == "marker":
                markers.append((t, row["data"]))
            elif row["kind"] == "ref":
                refs.append((t, row["id"], row["data"]))
            elif row["kind"] == "info":
                info = row["data"]
    print(info + "\n")
    if not frames:
        print("No frames in log.")
        return
    t_first = min(v[0][0] for v in frames.values())
    t_last = max(v[-1][0] for v in frames.values())
    span = max(t_last - t_first, 0.001)
    print(f"{len(frames)} IDs over {span:.1f} s")
    print("ID    frames    Hz   per byte: distinct values (min-max)")
    for cid in sorted(frames):
        rows = frames[cid]
        width = max(len(b) for _, b in rows)
        cols = []
        for i in range(width):
            vals = [int(b[i], 16) for _, b in rows if len(b) > i]
            d = len(set(vals))
            cols.append(f"{i}:{d}" + (f"({min(vals):02X}-{max(vals):02X})" if d > 1 else ""))
        print(f"{cid}  {len(rows):7d}  {len(rows) / span:5.1f}  " + "  ".join(cols))

    show_values = args.values or len(frames) <= 3
    if markers:
        print("\nChanges at each marker: steady value in the 3 s before vs 1-4 s after.")
        print("Bytes that were already changing before the marker are skipped as noisy.")
        for mt, text in markers:
            print(f"\n[{mt:7.1f} s] {text}")
            found = False
            for cid in sorted(frames):
                before = [b for t, b in frames[cid] if mt - 3.0 <= t < mt]
                after = [b for t, b in frames[cid] if mt + 1.0 <= t <= mt + 4.0]
                if not before or not after:
                    continue
                width = min(min(len(b) for b in before), min(len(a) for a in after))
                diffs = []
                for i in range(width):
                    bvals = {b[i] for b in before}
                    if len(bvals) > 1 and not args.all:
                        continue
                    b_val = Counter(b[i] for b in before).most_common(1)[0][0]
                    a_val = Counter(a[i] for a in after).most_common(1)[0][0]
                    if a_val != b_val:
                        x = int(a_val, 16) ^ int(b_val, 16)
                        bits = [str(n) for n in range(7, -1, -1) if x >> n & 1]
                        diffs.append(f"byte {i}: {b_val}->{a_val} (bit {','.join(bits)})")
                if diffs:
                    found = True
                    print(f"  {cid}: " + ", ".join(diffs))
            if not found:
                print("  (no steady byte changed)")
    if show_values:
        points = markers or [(t_first + span / 2, "middle of log")]
        print("\nValues 0.5-3 s after each marker (most common frame), with 16-bit big-endian pairs:")
        for mt, text in points:
            print(f"\n[{mt:7.1f} s] {text}")
            for cid in sorted(frames):
                win = [b for t, b in frames[cid] if mt + 0.5 <= t <= mt + 3.0]
                fr = most_common(win)
                if not fr:
                    continue
                pairs = "  ".join(f"b{i}-{i + 1}={int(fr[i] + fr[i + 1], 16)}" for i in range(len(fr) - 1))
                print(f"  {cid}: {' '.join(fr)}   {pairs}")
            near = [r for r in refs if mt - 1.0 <= r[0] <= mt + 4.0]
            for t, cmd, data in near:
                print(f"  OBD {cmd} at {t:.1f} s: {data}")
    if refs:
        print("\nOBD reference readings, each with the closest CAN frame logged (within 0.5 s):")
        for t, cmd, data in refs:
            print(f"  [{t:7.1f} s] {cmd}: {data}")
            for cid in sorted(frames):
                near = [(abs(ft - t), b) for ft, b in frames[cid] if abs(ft - t) <= 0.5]
                if near:
                    b = min(near)[1]
                    pairs = "  ".join(f"b{i}-{i + 1}={int(b[i] + b[i + 1], 16)}" for i in range(len(b) - 1))
                    print(f"      {cid}: {' '.join(b)}   {pairs}")


# --- main -------------------------------------------------------------------

def at_least_1(text):
    v = float(text)
    if v < 1.0:
        raise argparse.ArgumentTypeError("must be at least 1 second")
    return v


def _interrupt(_sig, _frame):
    raise KeyboardInterrupt


def install_signals():
    """Closing the Terminal window (SIGHUP) or a kill (SIGTERM) cleans up like Ctrl-C."""
    signal.signal(signal.SIGINT, signal.default_int_handler)
    signal.signal(signal.SIGTERM, _interrupt)
    signal.signal(signal.SIGHUP, _interrupt)


def main():
    install_signals()
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)

    def common(sp):
        sp.add_argument("port", help="serial port, e.g. /dev/cu.usbserial-1410")
        sp.add_argument("--baud", type=int, default=0,
                        help="adapter serial rate (default: found automatically, 115200 then 38400)")
        sp.add_argument("--verbose", action="store_true", help="print raw adapter traffic")

    def bus_args(sp):
        sp.add_argument("--bus", choices=["hs", "ms"], required=True,
                        help="hs = engine bus, ms = body bus (set a slide switch to match, if there is one)")
        sp.add_argument("--ms-rate", type=int, choices=[125, 500], default=0,
                        help="body-bus bit rate (default: what findms saved, else 125)")
        sp.add_argument("--ms-method", choices=["auto"] + MS_METHODS, default="auto",
                        help="how to select the body bus (default: what findms saved)")
        sp.add_argument("--fast", action="store_true", help="try a faster serial rate (STSBR or ATBRD)")
        sp.add_argument("--label", required=True, help="short name for the log file, e.g. row1-rpm")

    sub.add_parser("ports", help="list serial ports").set_defaults(func=do_ports)

    sp = sub.add_parser("probe", help="check supported AT commands")
    common(sp)
    sp.add_argument("--try-fast", action="store_true", help="also test the faster serial rate")
    sp.set_defaults(func=do_probe)

    sp = sub.add_parser("findms", help="find how to reach the body bus (key in RUN)")
    common(sp)
    sp.set_defaults(func=do_findms)

    sp = sub.add_parser("discover", help="find every CAN ID, one range at a time")
    common(sp)
    bus_args(sp)
    sp.add_argument("--seconds", type=float, default=15, help="seconds per range (default 15)")
    sp.set_defaults(func=do_discover)

    sp = sub.add_parser("monitor", help="log CAN frames silently")
    common(sp)
    bus_args(sp)
    sp.add_argument("--id", help="log only this 11-bit ID (hex), e.g. 201")
    sp.add_argument("--seconds", type=float, default=0, help="stop after N seconds (0 = until Ctrl-C)")
    sp.add_argument("--ref", help='HS only: read-only OBD reference taken during the log, e.g. "01 0C"')
    sp.add_argument("--ref-every", type=at_least_1, default=3.0, help="seconds between references (min 1, default 3)")
    sp.add_argument("--no-markers", action="store_true", help="don't read markers from the keyboard")
    sp.set_defaults(func=do_monitor)

    sp = sub.add_parser("request", help="send one read-only OBD request on HS-CAN")
    common(sp)
    sp.add_argument("--cmd", required=True, help='hex bytes, e.g. "01 2F" or "22 F4 2F"')
    sp.add_argument("--header", default="7DF",
                    help="7DF (default), 7E0 engine computer, 720 cluster, 726 body module")
    sp.add_argument("--timeout", type=float, default=5.0)
    sp.set_defaults(func=do_request)

    sp = sub.add_parser("odometer", help="try every known odometer request (key in RUN)")
    common(sp)
    sp.add_argument("--timeout", type=float, default=2.0, help="seconds to wait per request")
    sp.set_defaults(func=do_odometer)

    sp = sub.add_parser("sweep", help="find every value the cluster or body module answers to (key in RUN)")
    common(sp)
    sp.add_argument("--header", choices=["720", "726"], default="720",
                    help="720 instrument cluster (default), 726 body module")
    sp.add_argument("--ranges", default=SWEEP_RANGES, help=f"values to ask for (default {SWEEP_RANGES})")
    sp.add_argument("--states", default="", help='car states to compare; repeat one to weed out drifting values, e.g. "locked,unlocked,locked"')
    sp.add_argument("--max-seconds", type=float, default=480, help="limit for the first pass (default 480)")
    sp.add_argument("--give-up", type=int, default=20, help="stop after this many silent requests in a row")
    sp.set_defaults(func=do_sweep)

    sp = sub.add_parser("asleep", help="does the cluster answer while the car sleeps? (key out)")
    common(sp)
    sp.add_argument("--tries", type=int, default=10)
    sp.add_argument("--watch", type=float, default=120, help="seconds to listen afterwards (default 120)")
    sp.set_defaults(func=do_asleep)

    sp = sub.add_parser("summary", help="summarise a monitor or discover CSV")
    sp.add_argument("log", nargs="+", help="log file; if several match, the newest is used")
    sp.add_argument("--values", action="store_true", help="print values at each marker")
    sp.add_argument("--all", action="store_true", help="include noisy bytes in the change list")
    sp.set_defaults(func=do_summary)

    args = p.parse_args()
    AUDIT.start(sys.argv, args.command)
    sys.stdout = Tee(sys.stdout, "OUT")
    sys.stderr = Tee(sys.stderr, "ERR")
    status = "ok"
    try:
        args.func(args)
    except SystemExit as e:
        status = "ok" if e.code in (None, 0) else f"stopped: {e.code}"
        raise
    except KeyboardInterrupt:
        status = "interrupted"
        raise
    except OSError as e:
        if e.errno not in (errno.ENXIO, errno.EIO):
            raise
        status = "stopped: adapter disconnected"
        print("\nThe USB adapter disconnected (cable or port). What was logged so far is saved. "
              "Replug it, run `ports`, and repeat this step.")
        sys.exit(1)
    except BaseException:
        status = "crashed"
        for line in traceback.format_exc().splitlines():
            AUDIT.log("ERR", line)
        raise
    finally:
        AUDIT.finish(status)
        sys.stdout, sys.stderr = sys.stdout.stream, sys.stderr.stream
        print(f"Audit log: {AUDIT.path}")


if __name__ == "__main__":
    main()
