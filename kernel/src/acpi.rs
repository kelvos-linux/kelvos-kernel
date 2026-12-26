use crate::memory::{DIRECT_MAP, direct};

const HEADER: usize = 36;

fn read<T>(address: *const u8, offset: usize) -> T {
    unsafe { address.add(offset).cast::<T>().read_unaligned() }
}

fn table(physical: u64, signature: &[u8; 4]) -> Option<*const u8> {
    let table = direct::<u8>(physical).cast_const();
    let length = read::<u32>(table, 4) as usize;
    let found = read::<[u8; 4]>(table, 0) == *signature;
    let sum = || (0..length).fold(0u8, |sum, i| sum.wrapping_add(read(table, i)));
    (found && length >= HEADER && sum() == 0).then_some(table)
}

fn find(rsdp: u64, signature: &[u8; 4]) -> Option<*const u8> {
    let rsdp = (rsdp | DIRECT_MAP) as *const u8;
    let extended = read::<u8>(rsdp, 15) >= 2;
    let (root, size) = if extended {
        (table(read(rsdp, 24), b"XSDT")?, 8)
    } else {
        (table(read::<u32>(rsdp, 16).into(), b"RSDT")?, 4)
    };
    let length = read::<u32>(root, 4) as usize;
    (HEADER..length).step_by(size).find_map(|offset| {
        let physical = if extended {
            read::<u64>(root, offset)
        } else {
            read::<u32>(root, offset).into()
        };
        table(physical, signature)
    })
}

pub fn hpet_address(rsdp: u64) -> Option<u64> {
    let table = find(rsdp, b"HPET")?;
    let in_memory = read::<u8>(table, 40) == 0;
    in_memory.then(|| read(table, 44))
}
