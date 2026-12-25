use core::future::{poll_fn, Future};
use core::pin::{pin, Pin};
use core::task::Poll;

use crate::hal::Clock;

/// Waits for `fut` and runs `tick` every `period_ms` meanwhile. Work that computes for longer
/// than that delays the tick until it yields.
pub(super) async fn wait_ticking<F: Future>(
    clock: &impl Clock,
    period_ms: u64,
    mut fut: Pin<&mut F>,
    mut tick: impl AsyncFnMut(),
) -> F::Output {
    loop {
        let done = {
            let mut timer = pin!(clock.sleep_ms(period_ms));
            // The timer goes first. It is never ready when first polled, so in second place it
            // let a long computation do two steps before each tick. For the same reason `fut`
            // always gets its turn.
            poll_fn(|cx| match timer.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(None),
                Poll::Pending => fut.as_mut().poll(cx).map(Some),
            })
            .await
        };
        match done {
            Some(out) => return out,
            None => tick().await,
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use embassy_futures::{block_on, yield_now};

    use super::*;
    use crate::testing::TestClock;

    const PERIOD_MS: u64 = 5;
    /// One step of a long computation, such as a curve operation of the handshake.
    const STEP_MS: u64 = 60;

    #[test]
    fn a_long_computation_gives_way_to_a_tick_after_every_step() {
        let clock = TestClock::default();
        let computation = pin!(async {
            for _ in 0..4 {
                clock.advance(STEP_MS);
                yield_now().await;
            }
        });
        let mut gaps_ms = Vec::new();
        let mut last_tick_ms = clock.now_ms();
        let tick = async || {
            gaps_ms.push(clock.now_ms() - last_tick_ms);
            // Even a tick that outlasts its period leaves the computation its turn.
            clock.advance(2 * PERIOD_MS);
            last_tick_ms = clock.now_ms();
        };
        block_on(wait_ticking(&clock, PERIOD_MS, computation, tick));
        assert_eq!(gaps_ms, [STEP_MS; 4]);
    }
}
