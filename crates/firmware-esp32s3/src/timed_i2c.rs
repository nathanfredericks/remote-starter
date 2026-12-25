//! An I2C bus whose transfers always end.
//!
//! With SDA or SCL held low (a pinched wire, water) the ESP32-S3 gives a transfer up after about
//! 0.2 s, or never. The supervisory loop cannot wait that long.

use embassy_time::{with_timeout, Duration};
use embedded_hal_async::i2c::{Error, ErrorKind, ErrorType, I2c, Operation};

/// Longest a transfer may take. The longest one here needs under 1 ms at 100 kHz; the rest is
/// for other tasks that hold the CPU in between.
const LIMIT: Duration = Duration::from_millis(20);

/// Wraps a bus: a transfer that has not ended after [`LIMIT`] is given up as an error. The
/// ESP32-S3 driver may then take up to 50 ms more to clear the bus.
pub struct TimedI2c<I>(pub I);

impl<I: I2c> ErrorType for TimedI2c<I> {
    type Error = ErrorKind;
}

impl<I: I2c> I2c for TimedI2c<I> {
    async fn transaction(
        &mut self,
        address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        match with_timeout(LIMIT, self.0.transaction(address, operations)).await {
            Ok(result) => result.map_err(|e| e.kind()),
            Err(_) => Err(ErrorKind::Other),
        }
    }
}
