#![no_std]

use kelvos_abi::{PAGE_SIZE, USER_END, USER_START, rights};

const HEADER_SIZE: usize = 64;
const SEGMENT_SIZE: usize = 56;
const LOAD: u32 = 1;

#[derive(Debug, PartialEq, Eq)]
pub struct Invalid;

#[derive(Clone, Copy, Debug)]
pub struct Segment<'a> {
    pub address: u64,
    pub size: u64,
    pub data: &'a [u8],
    pub protection: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Program<'a> {
    pub entry: u64,
    file: &'a [u8],
    table: usize,
    count: usize,
}

fn number<const N: usize>(file: &[u8], offset: usize) -> Result<[u8; N], Invalid> {
    let end = offset.checked_add(N).ok_or(Invalid)?;
    let bytes = file.get(offset..end).ok_or(Invalid)?;
    bytes.try_into().map_err(|_| Invalid)
}

fn u16_at(file: &[u8], offset: usize) -> Result<u16, Invalid> {
    number(file, offset).map(u16::from_le_bytes)
}

fn u32_at(file: &[u8], offset: usize) -> Result<u32, Invalid> {
    number(file, offset).map(u32::from_le_bytes)
}

fn u64_at(file: &[u8], offset: usize) -> Result<u64, Invalid> {
    number(file, offset).map(u64::from_le_bytes)
}

fn segment(file: &[u8], header: usize) -> Result<Option<Segment<'_>>, Invalid> {
    if u32_at(file, header)? != LOAD {
        return Ok(None);
    }
    let flags = u32_at(file, header + 4)?;
    let offset = u64_at(file, header + 8)?;
    let address = u64_at(file, header + 16)?;
    let file_size = u64_at(file, header + 32)?;
    let size = u64_at(file, header + 40)?;
    if size == 0 {
        return Ok(None);
    }

    let protection = match flags & 7 {
        4 => rights::READ,
        5 => rights::READ | rights::EXECUTE,
        6 => rights::READ | rights::WRITE,
        _ => return Err(Invalid),
    };
    let end = address.checked_add(size).ok_or(Invalid)?;
    let in_user_space = address >= USER_START && end <= USER_END;
    if !in_user_space || !address.is_multiple_of(PAGE_SIZE) || file_size > size {
        return Err(Invalid);
    }
    let data_end = offset.checked_add(file_size).ok_or(Invalid)?;
    let data = file
        .get(offset as usize..data_end as usize)
        .ok_or(Invalid)?;
    Ok(Some(Segment {
        address,
        size: size.next_multiple_of(PAGE_SIZE),
        data,
        protection,
    }))
}

impl<'a> Program<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, Invalid> {
        let kind = u16_at(file, 16)?;
        let machine = u16_at(file, 18)?;
        let entry = u64_at(file, 24)?;
        let table = u64_at(file, 32)? as usize;
        let entry_size = usize::from(u16_at(file, 54)?);
        let count = usize::from(u16_at(file, 56)?);
        let known = file.len() >= HEADER_SIZE && file.starts_with(b"\x7fELF\x02\x01\x01");
        if !known || kind != 2 || machine != 62 || entry_size != SEGMENT_SIZE {
            return Err(Invalid);
        }
        let end = table.checked_add(count * SEGMENT_SIZE).ok_or(Invalid)?;
        if end > file.len() {
            return Err(Invalid);
        }

        let program = Self {
            entry,
            file,
            table,
            count,
        };
        let mut previous_end = 0;
        let mut entry_found = false;
        for index in 0..count {
            let Some(segment) = segment(file, table + index * SEGMENT_SIZE)? else {
                continue;
            };
            if segment.address < previous_end {
                return Err(Invalid);
            }
            previous_end = segment.address + segment.size;
            entry_found |= segment.protection & rights::EXECUTE != 0
                && (segment.address..previous_end).contains(&entry);
        }
        if entry_found {
            Ok(program)
        } else {
            Err(Invalid)
        }
    }

    pub fn segments(&self) -> impl Iterator<Item = Segment<'a>> + use<'a> {
        let (file, table) = (self.file, self.table);
        (0..self.count)
            .filter_map(move |index| segment(file, table + index * SEGMENT_SIZE).ok().flatten())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::{vec, vec::Vec};

    use super::*;

    fn sample() -> Vec<u8> {
        let mut file = vec![0; HEADER_SIZE + 2 * SEGMENT_SIZE + 16];
        let mut put = |offset: usize, bytes: &[u8]| {
            file[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        put(0, b"\x7fELF\x02\x01\x01");
        put(16, &2u16.to_le_bytes());
        put(18, &62u16.to_le_bytes());
        put(24, &0x40_0000u64.to_le_bytes());
        put(32, &64u64.to_le_bytes());
        put(54, &56u16.to_le_bytes());
        put(56, &2u16.to_le_bytes());
        for (header, flags, address, size) in
            [(64, 5u32, 0x40_0000u64, 16u64), (120, 6, 0x40_1000, 5000)]
        {
            put(header, &1u32.to_le_bytes());
            put(header + 4, &flags.to_le_bytes());
            put(header + 8, &176u64.to_le_bytes());
            put(header + 16, &address.to_le_bytes());
            put(header + 32, &16u64.to_le_bytes());
            put(header + 40, &size.to_le_bytes());
        }
        file
    }

    fn changed(offset: usize, bytes: &[u8]) -> Result<(), Invalid> {
        let mut file = sample();
        file[offset..offset + bytes.len()].copy_from_slice(bytes);
        Program::parse(&file).map(|_| ())
    }

    #[test]
    fn accepts_a_good_file() {
        let file = sample();
        let program = Program::parse(&file).unwrap();
        let sizes: Vec<u64> = program.segments().map(|s| s.size).collect();
        assert_eq!(sizes, [4096, 8192]);
    }

    #[test]
    fn rejects_broken_files() {
        assert!(changed(0, b"X").is_err());
        assert!(changed(18, &3u16.to_le_bytes()).is_err());
        assert!(changed(24, &0x40_1000u64.to_le_bytes()).is_err());
        assert!(changed(32, &u64::MAX.to_le_bytes()).is_err());
        assert!(changed(56, &u16::MAX.to_le_bytes()).is_err());
        assert!(changed(64 + 4, &7u32.to_le_bytes()).is_err());
        assert!(changed(64 + 8, &u64::MAX.to_le_bytes()).is_err());
        assert!(changed(64 + 16, &0xffff_8000_0000_0000u64.to_le_bytes()).is_err());
        assert!(changed(64 + 32, &17u64.to_le_bytes()).is_err());
        assert!(changed(64 + 40, &u64::MAX.to_le_bytes()).is_err());
        assert!(changed(120 + 16, &0x40_0000u64.to_le_bytes()).is_err());
    }

    #[test]
    fn survives_every_truncation_and_byte_change() {
        let file = sample();
        for length in 0..file.len() {
            let _ = Program::parse(&file[..length]).map(|p| p.segments().count());
        }
        for index in 0..file.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut file = file.clone();
                file[index] = value;
                let _ = Program::parse(&file).map(|p| p.segments().count());
            }
        }
    }
}
