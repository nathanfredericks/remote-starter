//! The modem's UART. A task of its own moves what arrives into a buffer in RAM: the hardware
//! holds 128 bytes (11 ms at 115200 baud), and one supervisor tick can keep the modem driver
//! from reading for longer than that.

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::pipe::Pipe;
use embassy_time::{Duration, Timer};
use embedded_io_async::{ErrorType, Read, Write};
use esp_hal::peripherals::UART1;
use esp_hal::uart::{UartRx, UartTx, WakeupConfig};
use esp_hal::Async;

use crate::{boards, rest};

/// Received bytes the driver has not read yet; room for the largest datagram twice over.
static RECEIVED: Pipe<CriticalSectionRawMutex, 2048> = Pipe::new();

/// Something that the modem sent waits to be read, here or still in the hardware. What is left of a
/// modem that was switched off does not count: nobody reads it before the next power-on.
pub fn data_waits() -> bool {
    let in_hardware = UART1::regs().status().read().rxfifo_cnt().bits();
    boards::is_modem_supplied() && (!RECEIVED.is_empty() || in_hardware > 0)
}

/// Throws away what waits.
#[cfg(feature = "bench")]
pub fn discard() {
    RECEIVED.clear();
}

/// Moves everything the modem sends into [`RECEIVED`].
#[embassy_executor::task]
pub async fn modem_rx_task(mut rx: UartRx<'static, Async>) {
    // The first few edges on the line end a sleep of the processor.
    if rest::POSSIBLE && rx.enable_wakeup(&WakeupConfig::default()).is_err() {
        esp_println::println!("modem: cannot wake the processor");
    }
    // Half the hardware buffer: the other half fills while this task waits for its turn.
    let mut buf = [0u8; 64];
    loop {
        match rx.read_async(&mut buf).await {
            Ok(n) => RECEIVED.write_all(&buf[..n]).await,
            // The driver sees a reply that is too short. The wait keeps a line that fails all
            // the time from holding up the safety tick.
            Err(_) => Timer::after(Duration::from_millis(1)).await,
        }
    }
}

/// The UART as the modem driver sees it.
pub struct ModemUart(pub UartTx<'static, Async>);

impl ErrorType for ModemUart {
    type Error = <UartTx<'static, Async> as ErrorType>::Error;
}

impl Read for ModemUart {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        Ok(RECEIVED.read(buf).await)
    }
}

impl Write for ModemUart {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        Write::write(&mut self.0, buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        Write::flush(&mut self.0).await
    }
}
