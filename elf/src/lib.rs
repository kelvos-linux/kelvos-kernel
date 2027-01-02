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
