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
