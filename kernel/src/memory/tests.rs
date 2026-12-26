use alloc::{boxed::Box, vec::Vec};

use super::{DIRECT_MAP, direct, frames, tables};
use crate::boot::BootInfo;

const FOUR_GIB: u64 = 4 << 30;

pub fn ram_matches(info: &BootInfo, expected_mib: u64) {
    let ram = info.ram() >> 20;
    assert!(
        ram <= expected_mib && ram + 8 >= expected_mib,
        "RAM is {ram} MiB, expected {expected_mib}"
    );
}

pub fn alias(info: &BootInfo) -> u64 {
    (DIRECT_MAP + info.kernel_physical).wrapping_sub(tables::KERNEL_BASE)
}

pub fn frames() {
    let before = frames::free_count();
    for cycle in 0..1_000_000 {
        let order = cycle % 4;
        let frame = frames::allocate(order).unwrap();
        frames::free(frame, order);
    }
    let mut held = Vec::with_capacity(1000);
    for cycle in 0..1000 {
        held.push((frames::allocate(cycle % 5).unwrap(), cycle % 5));
    }
    for step in [2, 1] {
        for index in (0..held.len()).step_by(step).rev() {
            let (frame, order) = held.swap_remove(index);
            frames::free(frame, order);
        }
    }
    drop(held);
    assert!(frames::free_count() == before, "frames were lost");
}

pub fn high_memory() {
    if frames::highest() <= FOUR_GIB {
        return;
    }
    let mut held = Vec::new();
    let found = loop {
        let frame = frames::allocate(frames::MAX_ORDER).expect("no frame above 4 GiB");
        held.push(frame);
        if frame >= FOUR_GIB {
            break frame;
        }
    };
    let word = direct::<u64>(found);
    unsafe {
        word.write_volatile(0x1234_5678_9abc_def0);
        assert!(word.read_volatile() == 0x1234_5678_9abc_def0);
    }
    crate::println!("RAM above 4 GiB works: {found:#x}");
    for frame in held {
        frames::free(frame, frames::MAX_ORDER);
    }
}

pub fn heap() {
    let before = frames::free_count();
    let boxes: Vec<Box<u64>> = (0..10_000).map(Box::new).collect();
    assert!(
        boxes
            .iter()
            .enumerate()
            .all(|(i, value)| **value == i as u64)
    );
    for size in [1, 16, 17, 1000, 1024, 1025, 5000, 100_000] {
        let bytes = alloc::vec![0xa5u8; size];
        assert!(bytes.iter().all(|&byte| byte == 0xa5));
    }
    drop(boxes);
    assert!(frames::free_count() == before, "heap memory was lost");
}

pub fn double_free() -> ! {
    let frame = frames::allocate(0).unwrap();
    frames::free(frame, 0);
    frames::free(frame, 0);
    panic!("the second free was accepted")
}
