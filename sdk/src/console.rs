use core::fmt::{self, Write};

use crate::calls;

struct Line {
    bytes: [u8; 128],
    used: usize,
}

impl Line {
    fn flush(&mut self) {
        let _ = calls::debug_write(&self.bytes[..self.used]);
        self.used = 0;
    }
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for &byte in text.as_bytes() {
            if self.used == self.bytes.len() {
                self.flush();
            }
            self.bytes[self.used] = byte;
            self.used += 1;
        }
        Ok(())
    }
}

pub fn print(args: fmt::Arguments) {
    let mut line = Line {
        bytes: [0; 128],
        used: 0,
    };
    let _ = line.write_fmt(args);
    line.flush();
}
