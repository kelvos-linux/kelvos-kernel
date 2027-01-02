#![no_std]
#![no_main]

// Example of a driver: sends one packet with a virtio network card, and prints
// the answer. Its only authority is the handle of the card.

use core::sync::atomic::{Ordering, fence};

use kelvos_sdk::{
    abi::{Error, Handle, PAGE_SIZE, rights},
    calls, entry, println,
};

entry!(main);

const REGISTERS: u64 = 0x5000_0000;
const REGISTERS_SIZE: u64 = 4 * PAGE_SIZE;
const MEMORY: u64 = 0x5100_0000;
const MEMORY_SIZE: u64 = 4 * PAGE_SIZE;
const ARRIVED: u64 = 1;
const PATIENCE: u64 = 2_000_000_000;

// Queues of the card. Each has one page, then one page for its packet.
const RECEIVE: u16 = 0;
const SEND: u16 = 1;
const QUEUE_SPACE: u64 = 2 * PAGE_SIZE;
const QUEUE_LENGTH: u16 = 2;
const AVAILABLE: u64 = 0x100;
const USED: u64 = 0x200;
const CARD_WRITES: u16 = 2;

// Registers that all virtio devices have.
const OFFERED_SELECT: u64 = 0;
const OFFERED: u64 = 4;
const ACCEPTED_SELECT: u64 = 8;
const ACCEPTED: u64 = 12;
const STATUS: u64 = 20;
const QUEUE_SELECT: u64 = 22;
const QUEUE_SIZE: u64 = 24;
const QUEUE_INTERRUPT: u64 = 26;
const QUEUE_ENABLE: u64 = 28;
const QUEUE_BELL: u64 = 30;
const QUEUE_PARTS: [(u64, u64); 3] = [(32, 0), (40, AVAILABLE), (48, USED)];

const FOUND: u8 = 1 | 2;
const FEATURES_OK: u8 = 8;
const READY: u8 = 4;

// The lower half of the features: the card knows its hardware address.
const HAS_ADDRESS: u32 = 1 << 5;
// The upper half: version 1, and the card follows the PCI rules for memory.
const VERSION_1: u32 = 1 << 0;
const FOLLOWS_RULES: u32 = 1 << 1;

// The card wants an empty header in front of each packet.
const HEADER: u64 = 12;
const PACKET: usize = 42;
const OWN_ADDRESS: [u8; 4] = [10, 0, 2, 15];
const ROUTER: [u8; 4] = [10, 0, 2, 2];

fn main(argument: u64) -> u32 {
    match ask_router(Handle(argument)) {
        Ok([a, b, c, d, e, f]) => {
            println!("network: 10.0.2.2 is at {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}");
            0
        }
        Err(error) => {
            println!("network: no answer: {error:?}");
            1
        }
    }
}

fn read<T>(address: u64) -> T {
    unsafe { (address as *const T).read_volatile() }
}

fn write<T>(address: u64, value: T) {
    unsafe { (address as *mut T).write_volatile(value) };
}

fn ask_router(device: Handle) -> Result<[u8; 6], Error> {
    let mut card = Card::open(device)?;
    let own = card.hardware_address();
    card.send(&question(own));
    let end = calls::clock_now() + PATIENCE;
    loop {
        if let Some(packet) = card.receive() {
            let is_answer = packet[12..14] == [8, 6] && packet[20..22] == [0, 2];
            if is_answer && packet[28..32] == ROUTER {
                let mut address = [0; 6];
                address.copy_from_slice(&packet[22..28]);
                return Ok(address);
            }
        }
        card.sleep(end)?;
    }
}

// An ARP packet to everybody: who has the address of the router?
fn question(own: [u8; 6]) -> [u8; PACKET] {
    let mut packet = [0; PACKET];
    packet[..6].fill(0xff);
    packet[6..12].copy_from_slice(&own);
    packet[12..22].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
    packet[22..28].copy_from_slice(&own);
    packet[28..32].copy_from_slice(&OWN_ADDRESS);
    packet[38..].copy_from_slice(&ROUTER);
    packet
}

// Places in the configuration of the card, as area and offset.
struct Places {
    general: (u64, u64),
    bells: (u64, u64),
    bell_distance: u64,
    settings: (u64, u64),
}

impl Places {
    fn find(device: Handle) -> Result<Self, Error> {
        const CAPABILITIES: u64 = 0x34;
        const VIRTIO: u64 = 0x09;
        let mut places = Self {
            general: (0, 0),
            bells: (0, 0),
            bell_distance: 0,
            settings: (0, 0),
        };
        let mut next = calls::device_read(device, CAPABILITIES, 1)?;
        while next != 0 {
            let read = |offset, width| calls::device_read(device, next + offset, width);
            if read(0, 1)? == VIRTIO {
                let place = (read(4, 1)?, read(8, 4)?);
                match read(3, 1)? {
                    1 => places.general = place,
                    2 => {
                        places.bells = place;
                        places.bell_distance = read(16, 4)?;
                    }
                    4 => places.settings = place,
                    _ => {}
                }
            }
            next = read(1, 1)?;
        }
        // This example maps only one area.
        let area = places.general.0;
        if places.bells.0 != area || places.settings.0 != area {
            return Err(Error::NotSupported);
        }
        Ok(places)
    }
}

struct Card {
    general: u64,
    settings: u64,
    bells: [u64; 2],
    // The address of `MEMORY` for the card.
    physical: u64,
    arrived: Handle,
    interrupt: Handle,
    received: u16,
}

impl Card {
    fn open(device: Handle) -> Result<Self, Error> {
        let own = Handle::SELF_PROCESS;
        let access = rights::READ | rights::WRITE;
        let places = Places::find(device)?;
        let registers = calls::device_memory(device, places.general.0)?;
        calls::memory_map(own, registers, 0, REGISTERS, REGISTERS_SIZE, access)?;
        let (memory, physical) = calls::device_buffer(device, MEMORY_SIZE)?;
        calls::memory_map(own, memory, 0, MEMORY, MEMORY_SIZE, access)?;
        // The card can use memory until this handle is closed, or the process ends.
        calls::device_start(device)?;
        let arrived = calls::notification_create()?;
        let interrupt = calls::device_interrupt(device, 0, arrived, ARRIVED)?;

        let mut card = Self {
            general: REGISTERS + places.general.1,
            settings: REGISTERS + places.settings.1,
            bells: [0; 2],
            physical,
            arrived,
            interrupt,
            received: 0,
        };
        card.set_up(REGISTERS + places.bells.1, places.bell_distance)?;
        Ok(card)
    }

    fn set_up(&mut self, bells: u64, distance: u64) -> Result<(), Error> {
        let base = self.general;
        write(base + STATUS, 0u8);
        while read::<u8>(base + STATUS) != 0 {
            calls::thread_yield();
        }
        write(base + STATUS, FOUND);
        let mut missing = false;
        for (half, needed, useful) in [(0u32, HAS_ADDRESS, 0), (1, VERSION_1, FOLLOWS_RULES)] {
            write(base + OFFERED_SELECT, half);
            let offered = read::<u32>(base + OFFERED);
            missing |= offered & needed == 0;
            write(base + ACCEPTED_SELECT, half);
            write(base + ACCEPTED, offered & (needed | useful));
        }
        write(base + STATUS, FOUND | FEATURES_OK);
        let accepted = read::<u8>(base + STATUS) & FEATURES_OK != 0;
        if missing || !accepted {
            return Err(Error::NotSupported);
        }

        for queue in [RECEIVE, SEND] {
            write(base + QUEUE_SELECT, queue);
            write(base + QUEUE_SIZE, QUEUE_LENGTH);
            let start = self.physical + u64::from(queue) * QUEUE_SPACE;
            for (register, part) in QUEUE_PARTS {
                write(base + register, (start + part) as u32);
                write(base + register + 4, ((start + part) >> 32) as u32);
            }
            if queue == RECEIVE {
                write(base + QUEUE_INTERRUPT, 0u16);
            }
            let bell = u64::from(read::<u16>(base + QUEUE_BELL));
            self.bells[usize::from(queue)] = bells + bell * distance;
            write(base + QUEUE_ENABLE, 1u16);
        }
        self.offer(RECEIVE, 0, PAGE_SIZE as u32, CARD_WRITES);
        write(base + STATUS, FOUND | FEATURES_OK | READY);
        self.ring(RECEIVE);
        Ok(())
    }

    fn hardware_address(&self) -> [u8; 6] {
        core::array::from_fn(|index| read(self.settings + index as u64))
    }

    fn packet(queue: u16) -> u64 {
        MEMORY + u64::from(queue) * QUEUE_SPACE + PAGE_SIZE
    }

    // Gives the only packet of a queue to the card.
    fn offer(&self, queue: u16, count: u16, length: u32, flags: u16) {
        let offset = u64::from(queue) * QUEUE_SPACE;
        let entry = MEMORY + offset;
        write(entry, self.physical + offset + PAGE_SIZE);
        write(entry + 8, length);
        write(entry + 12, flags);
        write(entry + 14, 0u16);
        let available = entry + AVAILABLE;
        write(available + 4 + u64::from(count % QUEUE_LENGTH) * 2, 0u16);
        // The card must see the packet before the new count.
        fence(Ordering::SeqCst);
        write(available + 2, count.wrapping_add(1));
        fence(Ordering::SeqCst);
    }

    fn ring(&self, queue: u16) {
        write(self.bells[usize::from(queue)], queue);
    }

    // This example sends only once.
    fn send(&self, packet: &[u8; PACKET]) {
        write(Self::packet(SEND), [0u8; HEADER as usize]);
        write(Self::packet(SEND) + HEADER, *packet);
        self.offer(SEND, 0, HEADER as u32 + PACKET as u32, 0);
        self.ring(SEND);
    }

    fn receive(&mut self) -> Option<[u8; PACKET]> {
        let used = MEMORY + u64::from(RECEIVE) * QUEUE_SPACE + USED;
        if read::<u16>(used + 2) == self.received {
            return None;
        }
        fence(Ordering::SeqCst);
        let packet = read(Self::packet(RECEIVE) + HEADER);
        self.received = self.received.wrapping_add(1);
        self.offer(RECEIVE, self.received, PAGE_SIZE as u32, CARD_WRITES);
        self.ring(RECEIVE);
        Some(packet)
    }

    fn sleep(&self, deadline: u64) -> Result<(), Error> {
        calls::notification_wait(self.arrived, ARRIVED, deadline)?;
        calls::interrupt_confirm(self.interrupt)
    }
}
