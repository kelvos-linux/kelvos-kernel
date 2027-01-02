use core::arch::asm;

pub unsafe fn write_u8(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

pub unsafe fn read_u8(port: u16) -> u8 {
    let value;
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    value
}

// These two start and stop devices that use memory. Without `nomem`, the
// compiler does not move other memory accesses across them.
pub unsafe fn write_u32(port: u16, value: u32) {
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack, preserves_flags));
    }
}

pub unsafe fn read_u32(port: u16) -> u32 {
    let value;
    unsafe {
        asm!("in eax, dx", out("eax") value, in("dx") port, options(nostack, preserves_flags));
    }
    value
}
