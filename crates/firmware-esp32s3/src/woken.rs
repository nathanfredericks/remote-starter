//! What ended a sleep of the processor.

/// See the module.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Woken {
    Timer,
    /// A byte from the modem.
    Modem,
    /// A byte from the console (bench builds).
    Console,
    /// There was no sleep: something spoke against it, or the hardware refused.
    NoSleep,
}

impl Woken {
    /// From the time that passed, and the serial lines that the chip names. After a sleep that the
    /// hardware refused it still names those of the one before.
    pub const fn after(slept_ms: u64, by_modem: bool, by_console: bool) -> Self {
        match (slept_ms, by_modem, by_console) {
            (0, _, _) => Self::NoSleep,
            (_, true, _) => Self::Modem,
            (_, false, true) => Self::Console,
            (_, false, false) => Self::Timer,
        }
    }
}
