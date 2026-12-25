//! Simulated time for the driver tests.

use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use embassy_time::{Duration, MockDriver};

/// The simulated clock is shared by the whole process: one test at a time.
pub static CLOCK: Mutex<()> = Mutex::new(());

/// Runs `future`, moving the simulated clock on whenever it waits.
pub fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..60_000 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        MockDriver::get().advance(Duration::from_millis(1));
    }
    panic!("still waiting after a minute");
}
