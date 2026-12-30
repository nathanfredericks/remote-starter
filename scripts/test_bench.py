"""Tests of bench.py without a board: python3 -m unittest discover -s scripts"""

import contextlib
import io
import os
import pty
import struct
import termios
import unittest
from unittest import mock

import bench

COUNTDOWN_BUILD = 'TEST BUILD ["kill-1s", "hb-starve", "crank-cap-3s"]: never ship\n'


class FakePort:
    """A module and the Mac's voice. Reading and speaking take time, and Ctrl-C comes at
    `interrupt_at` (seconds)."""

    def __init__(self, build=COUNTDOWN_BUILD, start_answers=(), interrupt_at=None):
        self.now = 0.0
        self.build = build
        self.start_answers = list(start_answers)
        self.stop_takes = 0.1
        self.interrupt_at = interrupt_at
        self.sent = []
        self.said = []
        self.output = []

    def pass_time(self, seconds):
        self.now += seconds
        if self.interrupt_at is not None and self.now >= self.interrupt_at:
            self.interrupt_at = None
            raise KeyboardInterrupt

    def say(self, text):
        self.said.append((self.now, text))
        self.pass_time(0.5)

    def send(self, command):
        self.sent.append((self.now, command))
        if command == "sense":
            self.print_after(0.1, "--- sense ---\n" + self.build + "battery: 12.60 V\n--- end ---\n")
        elif command == "start":
            answer = self.start_answers.pop(0) if self.start_answers else "start: Confirmed\n"
            self.print_after(0.1, answer)
            if "Confirmed" in answer:
                self.print_after(12, "state: WakeWait { started_ms: 1 }\n")
        elif command == "stop":
            self.print_after(self.stop_takes, "stop: Confirmed\n")

    def print_after(self, seconds, text):
        self.output.append((self.now + seconds, text))

    def read(self, timeout):
        self.pass_time(timeout)
        due = [text for at, text in self.output if at <= self.now]
        self.output = [(at, text) for at, text in self.output if at > self.now]
        return "".join(due)

    def times_sent(self, command):
        return [at for at, sent in self.sent if sent == command]


def run_countdown(port):
    with mock.patch.object(bench.time, "monotonic", lambda: port.now), mock.patch.object(
        bench, "say", port.say
    ), contextlib.redirect_stdout(io.StringIO()):
        bench.countdown(port)


class Countdown(unittest.TestCase):
    def test_three_starts_are_sent_30_s_apart_each_ended_by_a_stop(self):
        port = FakePort()
        run_countdown(port)
        self.assertEqual(
            [command for _, command in port.sent if command != "sense"], ["start", "stop"] * 3
        )
        first, second, third = port.times_sent("start")
        self.assertGreaterEqual(first, 20)
        for gap in (second - first, third - second):
            self.assertAlmostEqual(gap, 31.5, delta=1)

    def test_ctrl_c_at_any_point_sends_a_stop_and_never_another_start(self):
        whole = FakePort()
        run_countdown(whole)
        for halves in range(1, int(whole.now * 2)):
            ctrl_c = halves / 2
            port = FakePort(interrupt_at=ctrl_c)
            run_countdown(port)
            after = [command for at, command in port.sent if at >= ctrl_c]
            self.assertEqual(after, ["stop"], "Ctrl-C at %.1f s" % ctrl_c)

    def test_the_answer_to_a_stop_during_the_self_test_is_shown(self):
        port = FakePort(interrupt_at=26)
        port.stop_takes = 6
        run_countdown(port)
        self.assertEqual(port.said[-1][1], "cancelled")
        self.assertNotIn("stop: Confirmed\n", [text for _, text in port.output], "not read yet")

    def test_no_start_is_sent_to_a_build_without_both_stops_and_the_cap(self):
        for build in (
            "",
            'TEST BUILD ["run-cap-30s"]: never ship\n',
            'TEST BUILD ["kill-1s", "crank-cap-3s"]: never ship\n',
            'TEST BUILD ["hb-starve", "crank-cap-3s"]: never ship\n',
            'TEST BUILD ["kill-1s", "hb-starve"]: never ship\n',
        ):
            port = FakePort(build)
            with self.assertRaises(SystemExit):
                run_countdown(port)
            self.assertEqual(port.times_sent("start"), [], build)

    def test_a_start_that_is_not_accepted_ends_the_countdown_aloud(self):
        for answer in (
            "start: Refused(CooldownActive)\n",
            "Start: busy (modem or GNSS step running), not run; try again\n",
            "",
        ):
            port = FakePort(start_answers=["start: Confirmed\n", answer])
            run_countdown(port)
            self.assertEqual(len(port.times_sent("start")), 2, answer)
            self.assertEqual(port.sent[-1][1], "stop")
            self.assertEqual(port.said[-1][1], "start 2 not accepted, countdown over")

    def test_the_crank_is_announced_when_it_comes(self):
        port = FakePort()
        run_countdown(port)
        cranks = [at for at, text in port.said if text == "crank"]
        self.assertEqual(len(cranks), 3)
        for start, crank in zip(port.times_sent("start"), cranks):
            self.assertAlmostEqual(crank - start, 12, delta=0.5)


def found_port(*paths):
    """The port that is picked when `paths` exist."""

    def fake_glob(pattern):
        return [path for path in paths if path.startswith(pattern.rstrip("*"))]

    with mock.patch.object(bench.glob, "glob", fake_glob):
        return bench.find_port()


class FindPort(unittest.TestCase):
    def test_the_only_board_is_found_under_every_name(self):
        for path in ("/dev/cu.usbmodem1101", "/dev/cu.wchusbserial5A46", "/dev/ttyACM0"):
            self.assertEqual(found_port(path), path)

    def test_one_board_with_two_names_is_one_board(self):
        both = ("/dev/cu.usbmodem5A46", "/dev/cu.wchusbserial5A46")
        self.assertEqual(found_port(*both), both[1])

    def test_none_and_two_boards_are_refused(self):
        for paths in ((), ("/dev/cu.usbmodem1101", "/dev/cu.wchusbserial5A46")):
            with self.assertRaises(SystemExit):
                found_port(*paths)


class OpenPort(unittest.TestCase):
    def setUp(self):
        board, self.mac = pty.openpty()
        self.addCleanup(os.close, board)
        self.addCleanup(os.close, self.mac)

    def test_the_speed_is_the_only_request_and_dtr_and_rts_stay_on_after_closing(self):
        attrs = termios.tcgetattr(self.mac)
        attrs[2] |= termios.HUPCL
        termios.tcsetattr(self.mac, termios.TCSANOW, attrs)
        with mock.patch.object(bench.fcntl, "ioctl") as ioctl, mock.patch.object(
            bench.termios, "B921600", None, create=True
        ):
            bench.Port(os.ttyname(self.mac)).close()
        ioctl.assert_called_once_with(mock.ANY, 0x80085402, struct.pack("L", 921600))
        self.assertFalse(termios.tcgetattr(self.mac)[2] & (termios.HUPCL | termios.CRTSCTS))

    def test_empty_lines_wake_the_module_before_the_command(self):
        port = bench.Port.__new__(bench.Port)
        port.fd = 7
        written = []
        with mock.patch.object(
            bench.os, "write", lambda _, data: written.append(data)
        ), mock.patch.object(bench.time, "sleep", lambda _: written.append("pause")):
            port.send("rest off")
        self.assertEqual(written, [b"\n\n\n", "pause", b"rest off\n"])


if __name__ == "__main__":
    unittest.main()
