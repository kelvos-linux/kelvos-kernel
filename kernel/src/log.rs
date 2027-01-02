use core::fmt::{self, Write};

use crate::{
    panic::is_panicking,
    sync::{Lock, Rank},
};

static CONSOLE: Lock<Console> = Lock::new(Rank::Log, Console);

struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                crate::arch::console_write(b'\r');
            }
            crate::arch::console_write(byte);
        }
        Ok(())
    }
}

// Lets only some messages through, because printing blocks a CPU for long.
pub struct Limiter {
    start: u64,
    shown: u32,
    hidden: u64,
}

impl Limiter {
    const PERIOD: u64 = 1_000_000_000;
    pub const MOST: u32 = 10;

    pub const fn new() -> Self {
        Self {
            start: 0,
            shown: 0,
            hidden: 0,
        }
    }

    // If the message may be shown, returns how many were hidden before it.
    pub fn allow(&mut self, now: u64) -> Option<u64> {
        if now.saturating_sub(self.start) >= Self::PERIOD {
            self.start = now;
            self.shown = 0;
        }
        if self.shown == Self::MOST {
            self.hidden += 1;
            return None;
        }
        self.shown += 1;
        Some(core::mem::take(&mut self.hidden))
    }
}

pub fn write(args: fmt::Arguments) {
    // A stopped CPU may still hold the lock.
    let _ = if is_panicking() {
        Console.write_fmt(args)
    } else {
        CONSOLE.lock().write_fmt(args)
    };
}

#[cfg(any(debug_assertions, feature = "debug-write"))]
pub fn write_bytes(bytes: &[u8]) {
    let _console = CONSOLE.lock();
    for &byte in bytes {
        if byte == b'\n' {
            crate::arch::console_write(b'\r');
        }
        crate::arch::console_write(byte);
    }
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::log::write(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::log::write(format_args!("{}\n", format_args!($($arg)*)))
    };
}
