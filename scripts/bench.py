#!/usr/bin/env python3
"""Bench commands for the remote start module, sent from the Mac over the board's USB port.

Standard library only (no pyserial). macOS or Linux. Python 3.8+.

This script needs the `bench` firmware build (`cargo +esp build --release --features bench` in
crates/firmware-esp32s3, or `cargo +esp waveshare --features bench` for the Waveshare board). The
build that stays in the car has no USB console and ignores it.

  python3 scripts/bench.py log              show the module's log until Ctrl-C
  python3 scripts/bench.py sense            print every sense input, the battery voltage and the cabin temperature
  python3 scripts/bench.py hb stop          stop the heartbeat (pin 18 must fall within 3.5 s; the time is printed)
  python3 scripts/bench.py hb start         resume the heartbeat
  python3 scripts/bench.py kill             hold KILL and check that the expander stops answering
                                            (needs the heartbeat running)
  python3 scripts/bench.py release          release KILL
  python3 scripts/bench.py out m on         switch one output on (it switches off after 30 s)
  python3 scripts/bench.py out m off        switch it off
  python3 scripts/bench.py out off          every output off
  python3 scripts/bench.py can on|off       power the CAN boards and ask for RPM (2 minutes)
  python3 scripts/bench.py modem volts      the supply voltage that the modem measures (modem on)
  python3 scripts/bench.py modem dns        two DNS queries at once, to see whether their replies
                                            arrive joined (relay connected; about 10 seconds)
                                            (both modem commands: Waveshare board only)
  python3 scripts/bench.py rest on|off      let the parked module sleep for up to 5 s at a time
  python3 scripts/bench.py rest             the share of time asleep, and the last results
  python3 scripts/bench.py rest probe 5     10 minutes of 5 s sleeps, with PASS or FAIL at the end;
                                            `rest probe 5 off` switches the modem off first
  python3 scripts/bench.py rest count       120,000 short sleeps, in about an hour
  python3 scripts/bench.py rest hang        a sleep that only the watchdog ends, with a restart
                                            (all rest commands: Waveshare board only. Any other
                                            command ends a test)
  python3 scripts/bench.py start            send a start
  python3 scripts/bench.py stop             send a stop
  python3 scripts/bench.py clear            clear a latched fault
  python3 scripts/bench.py crash panic|load|stack
                                            crash the firmware while an output is on
                                            (needs the build with test-crash; never in the car)
  python3 scripts/bench.py countdown        spoken 20 s countdown, then 3 starts 30 s apart
                                            (needs the build with test-kill-1s,
                                            test-hb-starve and test-crank-cap-3s);
                                            Ctrl-C cancels it at any point and sends stop

Output names: m run acc start bypass lock unlock trunk horn
The relay outputs (m run acc start bypass) can be on together. A fob output (lock unlock trunk
horn) is refused while another fob output or start is on, and for about half a second after one
goes off, because only one fob button is pressed at a time: switch one off, wait a second, then
the next. start switches itself off after 5 s. The horn output presses the fob's panic button.
A command the module could not handle within 2 s is not run; type it again. While the module
is in a slow modem or GNSS step (up to a minute), every command runs at once except start,
out <name> on and the modem commands, which answer "busy": type them again a little later.

Options:
  --port PATH    serial port (default: the only /dev/cu.usbmodem* or /dev/cu.wchusbserial* found)
  --wait SECS    how long to keep printing the module's answer (default 4; hb stop: 6;
                 modem dns: 25; rest hang: 30; rest probe: 11 minutes; rest count: 2 hours;
                 start: 60)

The command list lives in crates/firmware-esp32s3/src/bench.rs.
"""

import fcntl
import glob
import os
import re
import select
import struct
import subprocess
import sys
import termios
import time

# The features the countdown needs: KILL ends every crank after 1 s, the heartbeat stop
# after about 3 s should KILL fail, and the cap after 3 s.
COUNTDOWN_FEATURES = ("kill-1s", "hb-starve", "crank-cap-3s")
# The module's answer to `start`, whether it ran the command or not.
START_ANSWER = r"(?im)^start: .*\n"
# RUN is on and the crank follows within about a second.
CRANK_IS_NEXT = r"(?m)^state: WakeWait"


# The console speed of the Waveshare board. The LilyGo's USB port works at any speed.
BAUD = 921600
# How long to print the answer of a command (s), if not DEFAULT_WAIT.
WAITS = {
    "start": 60,
    "hb stop": 6,
    "modem dns": 25,
    "rest probe": 660,
    "rest count": 7200,
    "rest hang": 30,
}
# The last line of a report that may come long before that.
REPORT_ENDS = r"(?m)^--- end ---"
REPORTS = ("rest probe", "rest count")
# A module that sleeps loses what wakes it. It is awake this long after the first bytes (s).
WAKE_S = 0.1
DEFAULT_WAIT = 4


def find_port():
    # The maker's driver for the Waveshare's serial chip adds a second name with the same ending.
    names = {}
    for prefix in ("/dev/cu.usbmodem", "/dev/cu.wchusbserial"):
        for path in glob.glob(prefix + "*"):
            names[path[len(prefix):]] = path
    ports = sorted(names.values()) or sorted(glob.glob("/dev/ttyACM*"))
    if len(ports) == 1:
        return ports[0]
    if not ports:
        sys.exit("No board found. Plug in the USB cable, or give --port.")
    sys.exit("More than one port found; pick one with --port:\n  " + "\n  ".join(ports))


def set_speed(fd, attrs, baud):
    """Sets the port to `attrs` and `baud`."""
    known = getattr(termios, "B%d" % baud, None)
    attrs[4] = attrs[5] = known or termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    if known is None:
        # macOS takes any speed, but only through this request (IOSSIOSPEED).
        fcntl.ioctl(fd, 0x80085402, struct.pack("L", baud))


class Port:
    """The board's serial port.

    DTR and RTS reset the Waveshare board when only one of them is on. The system switches both on
    when it opens the port. Nothing here changes them, and they stay on when the port closes."""

    def __init__(self, path):
        self.fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        attrs = termios.tcgetattr(self.fd)
        # Raw 8N1, no flow control, and do not drop DTR and RTS on close.
        attrs[0] = 0
        attrs[1] = 0
        attrs[2] = (attrs[2] | termios.CS8 | termios.CREAD | termios.CLOCAL) & ~(
            termios.PARENB | termios.CSTOPB | termios.HUPCL | termios.CRTSCTS
        )
        attrs[3] = 0
        set_speed(self.fd, attrs, BAUD)
        termios.tcflush(self.fd, termios.TCIFLUSH)

    def send(self, command):
        # Empty lines are no command, but they wake a module that sleeps.
        os.write(self.fd, b"\n\n\n")
        time.sleep(WAKE_S)
        os.write(self.fd, (command + "\n").encode("ascii"))

    def read(self, timeout):
        """What the module sent, or "" if nothing came within `timeout` seconds."""
        ready, _, _ = select.select([self.fd], [], [], timeout)
        if not ready:
            return ""
        try:
            data = os.read(self.fd, 4096)
        except BlockingIOError:
            return ""
        if not data:
            sys.exit("\nThe board disconnected.")
        return data.decode("utf-8", errors="replace")

    def close(self):
        os.close(self.fd)


def listen(port, seconds, until=None):
    """Prints what the module sends for `seconds` (None = until Ctrl-C), or until it matches
    `until`. Returns the match, or None."""
    end = None if seconds is None else time.monotonic() + seconds
    received = ""
    while end is None or time.monotonic() < end:
        text = port.read(0.2)
        sys.stdout.write(text)
        sys.stdout.flush()
        if until:
            received += text
            match = re.search(until, received)
            if match:
                return match
    return None


def say(text):
    print(text, flush=True)
    if sys.platform == "darwin":
        # Not os.system: it hides a Ctrl-C pressed while the Mac speaks.
        subprocess.run(["say", text])


def countdown(port, lead_s=20, tries=3, gap_s=30):
    """Spoken countdown, then `tries` starts `gap_s` apart. The log is printed throughout.
    Ctrl-C at any point ends it with a stop, and so does a start that is not accepted."""
    try:
        check_countdown_build(port)
        say("first start in %d seconds" % lead_s)
        listen(port, lead_s - 5)
        for n in (5, 4, 3, 2, 1):
            say(str(n))
            listen(port, 1)
        for attempt in range(1, tries + 1):
            say("start %d, the crank follows in 10 to 20 seconds" % attempt)
            if not start_and_watch(port, gap_s):
                stop(port, "start %d not accepted, countdown over" % attempt)
                return
            port.send("stop")
            listen(port, 1)
        say("done")
    except KeyboardInterrupt:
        stop(port, "cancelled")


def check_countdown_build(port):
    port.send("sense")
    build = listen(port, 4, until=r"(?m)^TEST BUILD .*\n")
    if not build or not all(feature in build.group() for feature in COUNTDOWN_FEATURES):
        sys.exit(
            "No start sent: the countdown needs the test build with test-%s, test-%s and test-%s."
            % COUNTDOWN_FEATURES
        )


def start_and_watch(port, seconds):
    """Sends a start and announces its crank. False if the module does not accept it."""
    end = time.monotonic() + seconds
    port.send("start")
    answer = listen(port, 5, until=START_ANSWER)
    if not answer or "Confirmed" not in answer.group():
        return False
    if listen(port, end - time.monotonic(), until=CRANK_IS_NEXT):
        say("crank")
    listen(port, end - time.monotonic())
    return True


def stop(port, why):
    port.send("stop")
    say(why)
    # The module answers only after its self-test, which takes seconds.
    listen(port, 8, until=r"(?m)^stop: .*\n")


def main():
    args = sys.argv[1:]
    path = None
    wait = None
    words = []
    while args:
        arg = args.pop(0)
        if arg in ("-h", "--help"):
            print(__doc__)
            return
        if arg == "--port" and args:
            path = args.pop(0)
        elif arg == "--wait" and args:
            wait = float(args.pop(0))
        else:
            words.append(arg.lower())
    if not words:
        print(__doc__)
        return

    port = Port(path or find_port())
    try:
        if words == ["countdown"]:
            countdown(port)
            return
        until = None
        if words != ["log"]:
            port.send(" ".join(words))
            name = " ".join(words[:2])
            if wait is None:
                wait = WAITS.get(name, DEFAULT_WAIT)
            until = REPORT_ENDS if name in REPORTS else None
        listen(port, wait, until)
    except KeyboardInterrupt:
        pass
    finally:
        port.close()


if __name__ == "__main__":
    main()
