//! The crashes of the `test-crash` build (docs/checks.md, "Do these first"): real faults that end
//! in the panic handler ([`crate::crash`]). They happen in the safety tick, so on the main thread
//! and its stack. `black_box` hides from the compiler what is wrong with them.

use core::hint::black_box;

/// `crash panic|load|stack` on the bench console.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Crash {
    Panic,
    /// Reads an address where nothing is.
    Load,
    /// Calls itself until the stack is full.
    Stack,
}

/// Crashes on purpose.
pub fn crash_now(crash: Crash) {
    match crash {
        Crash::Panic => panic!("crash test"),
        Crash::Load => {
            let nowhere = black_box(4usize) as *const u32;
            // SAFETY: none. The ESP32-S3 has no memory at this address, so the read is a fault.
            black_box(unsafe { nowhere.read_volatile() });
        }
        Crash::Stack => {
            fill_stack(1);
        }
    }
    // Only a build that does not test what it should gets here.
    esp_println::println!("crash test: FAILED, still running");
}

/// The call goes through a pointer that the compiler cannot see through, and the block is used
/// after it. So this can become neither a loop nor nothing.
#[inline(never)]
fn fill_stack(depth: u32) -> u32 {
    let block = black_box([depth; 64]);
    let next: fn(u32) -> u32 = black_box(fill_stack);
    let deeper = next(depth.wrapping_add(1));
    deeper ^ black_box(&block)[0]
}
