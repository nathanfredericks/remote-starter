//! What the tests of both modem drivers need: a UART to a fake modem, a pin and simulated time.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{poll_fn, Future};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use embassy_time::{Duration, MockDriver};
use embedded_hal::digital::OutputPin;
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};

/// A fake modem as its UART sees it.
pub trait FakePort {
    fn receive(&mut self, byte: u8);
    /// The bytes on their way to the driver. `None` while the modem keeps silent.
    fn waiting(&mut self) -> Option<&mut VecDeque<u8>>;
}

pub struct Uart<P>(pub Rc<RefCell<P>>);

impl<P> ErrorType for Uart<P> {
    type Error = ErrorKind;
}

impl<P: FakePort> Read for Uart<P> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
        poll_fn(|_| {
            let mut modem = self.0.borrow_mut();
            let Some(waiting) = modem.waiting() else {
                return Poll::Pending;
            };
            let n = waiting.len().min(buf.len());
            for (to, byte) in buf.iter_mut().zip(waiting.drain(..n)) {
                *to = byte;
            }
            if n == 0 {
                return Poll::Pending;
            }
            Poll::Ready(Ok(n))
        })
        .await
    }
}

impl<P: FakePort> Write for Uart<P> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        let mut modem = self.0.borrow_mut();
        buf.iter().for_each(|b| modem.receive(*b));
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), ErrorKind> {
        Ok(())
    }
}

/// An output pin that reports each level to `on_level`.
pub struct Pin<F: FnMut(bool)>(pub F);

impl<F: FnMut(bool)> embedded_hal::digital::ErrorType for Pin<F> {
    type Error = std::convert::Infallible;
}

impl<F: FnMut(bool)> OutputPin for Pin<F> {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        (self.0)(false);
        Ok(())
    }
    fn set_high(&mut self) -> Result<(), Self::Error> {
        (self.0)(true);
        Ok(())
    }
}

/// The tests share one simulated clock, so each holds this.
pub fn hold_clock() -> MutexGuard<'static, ()> {
    static CLOCK: Mutex<()> = Mutex::new(());
    CLOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs `fut` to its end, moving the simulated clock on 1 ms whenever it waits.
pub fn run<F: Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return out;
        }
        MockDriver::get().advance(Duration::from_millis(1));
    }
}
