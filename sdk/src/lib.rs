#![no_std]

pub mod calls;
pub mod channel;
mod console;
pub mod program;

pub use kelvos_abi as abi;

pub use console::print;

#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        extern "C" fn kelvos_main(argument: u64) -> ! {
            let main: fn(u64) -> u32 = $main;
            $crate::calls::process_exit(main(argument))
        }
    };
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::print(format_args!("{}\n", format_args!($($arg)*)))
    };
}

core::arch::global_asm!(
    ".global _start",
    "_start:",
    "and rsp, -16",
    "call kelvos_main",
    "ud2",
);

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("user panic: {info}");
    calls::process_exit(101)
}
