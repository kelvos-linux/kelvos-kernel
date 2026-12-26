use core::{arch::asm, mem::size_of};

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
const TSS_SELECTOR: u16 = 0x28;

pub const NMI_STACK: u8 = 1;
pub const DOUBLE_FAULT_STACK: u8 = 2;
pub const MACHINE_CHECK_STACK: u8 = 3;

pub const FAULT_STACKS: usize = 3;

#[repr(C, packed(4))]
struct Tss {
    reserved_0: u32,
    privilege_stacks: [u64; 3],
    reserved_1: u64,
    fault_stacks: [u64; 7],
    reserved_2: u64,
    reserved_3: u16,
    io_map: u16,
}

const _: () = assert!(size_of::<Tss>() == 104);

#[repr(C, packed)]
pub struct TablePointer {
    pub limit: u16,
    pub base: u64,
}

#[repr(C)]
pub struct Tables {
    gdt: [u64; 7],
    tss: Tss,
}

impl Tables {
    pub const fn new() -> Self {
        Self {
            // SYSRET needs user data before user code.
            gdt: [
                0,
                0x00af_9b00_0000_ffff,
                0x00cf_9300_0000_ffff,
                0x00cf_f300_0000_ffff,
                0x00af_fb00_0000_ffff,
                0,
                0,
            ],
            tss: Tss {
                reserved_0: 0,
                privilege_stacks: [0; 3],
                reserved_1: 0,
                fault_stacks: [0; 7],
                reserved_2: 0,
                reserved_3: 0,
                io_map: size_of::<Tss>() as u16,
            },
        }
    }

    pub fn set_fault_stacks(&mut self, [nmi, double_fault, machine_check]: [u64; FAULT_STACKS]) {
        self.tss.fault_stacks = [nmi, double_fault, machine_check, 0, 0, 0, 0];
    }

    pub fn load(&'static mut self) {
        [self.gdt[5], self.gdt[6]] = tss_descriptor(&raw const self.tss as u64);

        let pointer = TablePointer {
            limit: size_of::<[u64; 7]>() as u16 - 1,
            base: &raw const self.gdt as u64,
        };
        unsafe {
            asm!(
                "lgdt [{pointer}]",
                "push {code}",
                "lea {tmp}, [rip + 2f]",
                "push {tmp}",
                "retfq",
                "2:",
                "mov ds, {data:x}",
                "mov es, {data:x}",
                "mov ss, {data:x}",
                "mov fs, {zero:x}",
                "mov gs, {zero:x}",
                "ltr {tss:x}",
                pointer = in(reg) &pointer,
                code = const KERNEL_CODE,
                data = in(reg) KERNEL_DATA,
                zero = in(reg) 0,
                tss = in(reg) TSS_SELECTOR,
                tmp = out(reg) _,
            );
        }
    }

    pub fn set_kernel_stack(&mut self, top: u64) {
        self.tss.privilege_stacks = [top, 0, 0];
    }
}

fn tss_descriptor(base: u64) -> [u64; 2] {
    let limit = size_of::<Tss>() as u64 - 1;
    let low = limit | (base & 0xff_ffff) << 16 | 0x89 << 40 | (base >> 24 & 0xff) << 56;
    [low, base >> 32]
}
