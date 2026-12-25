#!/usr/bin/env python3
"""Bench commands for the remote start module, sent from the Mac over the board's USB port.

Standard library only (no pyserial). macOS or Linux. Python 3.8+.

This script needs the `bench` firmware build (`cargo +esp build --release --features bench` in
crates/firmware-esp32s3). The build that stays in the car has no USB console and ignores it.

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
  python3 scripts/bench.py start            send a start
  python3 scripts/bench.py stop             send a stop
  python3 scripts/bench.py clear            clear a latched fault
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
is in a slow modem or GNSS step (up to a minute), every command runs at once except start and
out <name> on, which answer "busy": type them again a little later.

Options:
  --port PATH    serial port (default: the only /dev/cu.usbmodem* found)
  --wait SECS    how long to keep printing the module's answer (default 4; hb stop: 6; start: 60)

The command list lives in crates/firmware-esp32s3/src/bench.rs.
"""

import glob
import os
import re
import select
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


def find_port():
    ports = sorted(glob.glob("/dev/cu.usbmodem*")) or sorted(glob.glob("/dev/ttyACM*"))
    if len(ports) == 1:
        return ports[0]
    if not ports:
        sys.exit("No board found. Plug in the USB cable, or give --port.")
    sys.exit("More than one port found; pick one with --port:\n  " + "\n  ".join(ports))


class Port:
    """The board's serial port."""

    def __init__(self, path):
        self.fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        attrs = termios.tcgetattr(self.fd)
        # Raw 8N1, no flow control, and do not drop the modem lines on close.
        attrs[0] = 0
        attrs[1] = 0
        attrs[2] = (attrs[2] | termios.CS8 | termios.CREAD | termios.CLOCAL) & ~(
            termios.PARENB | termios.CSTOPB | termios.HUPCL | termios.CRTSCTS
        )
        attrs[3] = 0
        attrs[4] = termios.B115200
        attrs[5] = termios.B115200
        termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        termios.tcflush(self.fd, termios.TCIFLUSH)

    def send(self, command):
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
        if words != ["log"]:
            command = " ".join(words)
            port.send(command)
            if wait is None:
                wait = {"start": 60, "hb stop": 6}.get(command, 4)
        listen(port, wait)
    except KeyboardInterrupt:
        pass
    finally:
        port.close()


if __name__ == "__main__":
    main()
