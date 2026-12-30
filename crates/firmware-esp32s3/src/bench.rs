//! Bench commands typed on the Mac over the console port (`scripts/bench.py`). Compiled
//! only with the `bench` feature.
//!
//! One command per line. The reading task only parses; every command is carried out by the
//! supervisory loop, so it goes through the same code as a command from the app. During a modem or
//! GNSS wait every command runs within a tick, except `start`, `out <name> on` and the `modem`
//! ones, which are refused as busy. A command not run within 2 s of being typed is discarded with
//! a printed line, except the ones that only switch things off: those always run, and cancel a
//! command that still waits for the main loop.
//!
//! | Command | Effect |
//! |---|---|
//! | `help` | Lists the commands |
//! | `sense` | Prints every sense input, the battery voltage, the cabin temperature and the CAN counters |
//! | `hb stop` / `hb start` | Stops / resumes the heartbeat |
//! | `kill` / `release` | Holds / releases KILL |
//! | `out <name> on` / `out <name> off` | Switches one output on or off, leaving the others as they are; `<name>` is `m`, `run`, `acc`, `start`, `bypass`, `lock`, `unlock`, `trunk` or `horn`. A fob output (`lock`, `unlock`, `trunk`, `horn`) on is refused while another fob output or `start` is on, within 100 ms of `start` going off, and within the fob gap of a fob output going off. An output already on keeps its deadline. Each output switches itself off 30 s after its `on`, `start` at the crank cap if that is shorter |
//! | `out off` | Switches every output off |
//! | `can on` / `can off` | Powers the CAN boards and asks the engine for RPM, for 2 minutes |
//! | `modem volts` | Prints the supply voltage that the modem measures (Waveshare board only) |
//! | `modem dns` | Sends two DNS queries at once and prints whether their replies arrive joined (Waveshare board only) |
//! | `start` | Sends a start (the full remote-start session) |
//! | `stop` | Sends a stop |
//! | `clear` | Clears a latched fault |
//! | `crash panic` / `crash load` / `crash stack` | Crashes the firmware by a panic, an illegal load or a stack overflow; refused while no `out` output is on (`test-crash` build only) |

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer};
use embedded_io_async::Read;

#[cfg(feature = "test-crash")]
use crate::crash_test::Crash;
use crate::mcp23017::Channel as OutputChannel;

/// One parsed bench command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BenchCommand {
    /// `help`
    Help,
    /// `sense`
    Sense,
    /// `hb stop` (`true`) / `hb start` (`false`)
    HeartbeatStop(bool),
    /// `kill` (`true`) / `release` (`false`)
    Kill(bool),
    /// `out <name> on|off`
    Output(OutputChannel, bool),
    /// `out off`
    AllOff,
    /// `can on|off`
    Can(bool),
    /// `modem volts`
    ModemVolts,
    /// `modem dns`
    ModemDns,
    /// `start`
    Start,
    /// `stop`
    Stop,
    /// `clear`
    ClearFault,
    /// `crash panic|load|stack`
    #[cfg(feature = "test-crash")]
    Crash(Crash),
    /// A line that is not a command.
    Unknown,
}

impl BenchCommand {
    /// `true` for the commands that only switch outputs off or end a session.
    pub fn switches_off(self) -> bool {
        matches!(
            self,
            Self::Stop
                | Self::Kill(true)
                | Self::HeartbeatStop(true)
                | Self::AllOff
                | Self::Output(_, false)
        )
    }
}

/// Commands waiting for the supervisory loop, each with when it was typed (ms, the
/// supervisory clock).
pub static COMMANDS: Channel<CriticalSectionRawMutex, (BenchCommand, u64), 4> = Channel::new();

/// The text printed by `help`.
pub const HELP: &str = "commands: sense | hb stop | hb start | kill | release | \
out <m|run|acc|start|bypass|lock|unlock|trunk|horn> <on|off> | out off | \
can <on|off> | modem <volts|dns> | start | stop | clear";

fn parse_on_off(word: Option<&str>) -> Option<bool> {
    match word {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    }
}

fn parse_channel(word: &str) -> Option<OutputChannel> {
    Some(match word {
        "m" => OutputChannel::M,
        "run" => OutputChannel::Run,
        "acc" => OutputChannel::Acc,
        "start" => OutputChannel::Start,
        "bypass" => OutputChannel::Bypass,
        "lock" => OutputChannel::Lock,
        "unlock" => OutputChannel::Unlock,
        "trunk" => OutputChannel::Trunk,
        "horn" => OutputChannel::Horn,
        _ => return None,
    })
}

/// Parses one line (lower case, words separated by spaces).
pub fn parse(line: &str) -> BenchCommand {
    let mut words = line.split_ascii_whitespace();
    let Some(first) = words.next() else {
        return BenchCommand::Unknown;
    };
    let second = words.next();
    let third = words.next();
    match (first, second, third) {
        ("help", None, None) => BenchCommand::Help,
        ("sense", None, None) => BenchCommand::Sense,
        ("hb", Some("stop"), None) => BenchCommand::HeartbeatStop(true),
        ("hb", Some("start"), None) => BenchCommand::HeartbeatStop(false),
        ("kill", None, None) => BenchCommand::Kill(true),
        ("release", None, None) => BenchCommand::Kill(false),
        ("out", Some("off"), None) => BenchCommand::AllOff,
        ("out", Some(name), on_off) => match (parse_channel(name), parse_on_off(on_off)) {
            (Some(ch), Some(on)) => BenchCommand::Output(ch, on),
            _ => BenchCommand::Unknown,
        },
        ("can", on_off, None) => match parse_on_off(on_off) {
            Some(on) => BenchCommand::Can(on),
            None => BenchCommand::Unknown,
        },
        ("modem", Some("volts"), None) => BenchCommand::ModemVolts,
        ("modem", Some("dns"), None) => BenchCommand::ModemDns,
        ("start", None, None) => BenchCommand::Start,
        ("stop", None, None) => BenchCommand::Stop,
        ("clear", None, None) => BenchCommand::ClearFault,
        #[cfg(feature = "test-crash")]
        ("crash", Some("panic"), None) => BenchCommand::Crash(Crash::Panic),
        #[cfg(feature = "test-crash")]
        ("crash", Some("load"), None) => BenchCommand::Crash(Crash::Load),
        #[cfg(feature = "test-crash")]
        ("crash", Some("stack"), None) => BenchCommand::Crash(Crash::Stack),
        _ => BenchCommand::Unknown,
    }
}

/// Reads lines from the console port and queues the parsed commands.
pub async fn read_commands(mut rx: impl Read) -> ! {
    let mut line = [0u8; 48];
    let mut len = 0usize;
    let mut overflow = false;
    let mut buf = [0u8; 16];
    loop {
        let n = match rx.read(&mut buf).await {
            Ok(n) => n,
            // The wait keeps a line that fails all the time from holding up the safety tick.
            Err(_) => {
                Timer::after(Duration::from_millis(1)).await;
                continue;
            }
        };
        for &byte in &buf[..n] {
            if byte == b'\n' || byte == b'\r' {
                if len > 0 || overflow {
                    let cmd = if overflow {
                        BenchCommand::Unknown
                    } else {
                        match core::str::from_utf8(&line[..len]) {
                            Ok(text) => parse(text),
                            Err(_) => BenchCommand::Unknown,
                        }
                    };
                    if COMMANDS
                        .try_send((cmd, crate::config::mono_now_ms()))
                        .is_err()
                    {
                        esp_println::println!("{:?}: queue full, not run", cmd);
                    }
                }
                len = 0;
                overflow = false;
            } else if len < line.len() {
                line[len] = byte.to_ascii_lowercase();
                len += 1;
            } else {
                overflow = true;
            }
        }
    }
}
