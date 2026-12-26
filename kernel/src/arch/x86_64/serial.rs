use super::port;

const COM1: u16 = 0x3f8;
const INTERRUPT_ENABLE: u16 = COM1 + 1;
const FIFO_CONTROL: u16 = COM1 + 2;
const LINE_CONTROL: u16 = COM1 + 3;
const MODEM_CONTROL: u16 = COM1 + 4;
const LINE_STATUS: u16 = COM1 + 5;

const READY_TO_SEND: u8 = 1 << 5;

const MAX_CHECKS: u32 = 100_000;

pub fn init() {
    unsafe {
        port::write_u8(INTERRUPT_ENABLE, 0x00);
        port::write_u8(LINE_CONTROL, 0x80);
        port::write_u8(COM1, 0x01); // 115200 baud
        port::write_u8(INTERRUPT_ENABLE, 0x00);
        port::write_u8(LINE_CONTROL, 0x03);
        port::write_u8(FIFO_CONTROL, 0xc7);
        port::write_u8(MODEM_CONTROL, 0x03);
    }
}

pub fn write(byte: u8) {
    for _ in 0..MAX_CHECKS {
        if unsafe { port::read_u8(LINE_STATUS) } & READY_TO_SEND != 0 {
            break;
        }
        core::hint::spin_loop();
    }
    unsafe { port::write_u8(COM1, byte) };
}
