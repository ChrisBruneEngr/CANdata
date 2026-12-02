//! Low-level access to MDF 4 blocks: the common block header, text blocks and
//! the data block chains (DT, DZ, DL, HL) that hold a data group's records.

use crate::error::{Mf4Error, malformed};
use flate2::read::ZlibDecoder;
use std::io::Read;

/// Size of the identification block at the start of every MDF file.
pub(crate) const ID_BLOCK_SIZE: usize = 64;

/// Size of the header every block starts with: id, reserved, length, link count.
const BLOCK_HEADER_SIZE: usize = 24;

/// How deeply data blocks may nest (HL → DL → DZ is the deepest real case).
const MAX_DATA_DEPTH: usize = 4;

/// One block: its 4-byte id (e.g. `##CG`), its links and its data section.
pub(crate) struct Block<'a> {
    pub id: &'a [u8],
    pub addr: u64,
    links: Vec<u64>,
    data: &'a [u8],
}

impl<'a> Block<'a> {
    /// The link at `index`, or 0 (no link) when the block has fewer links.
    pub fn link(&self, index: usize) -> u64 {
        self.links.get(index).copied().unwrap_or(0)
    }

    /// The links from `index` on.
    pub fn links_from(&self, index: usize) -> &[u64] {
        self.links.get(index..).unwrap_or(&[])
    }

    /// The data section.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    fn bytes<const N: usize>(&self, offset: usize) -> Result<[u8; N], Mf4Error> {
        self.data
            .get(offset..offset + N)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                malformed(format!(
                    "{} block at {:#x} is too short",
                    block_name(self.id),
                    self.addr
                ))
            })
    }

    pub fn u8(&self, offset: usize) -> Result<u8, Mf4Error> {
        Ok(self.bytes::<1>(offset)?[0])
    }

    pub fn u16(&self, offset: usize) -> Result<u16, Mf4Error> {
        Ok(u16::from_le_bytes(self.bytes(offset)?))
    }

    pub fn i16(&self, offset: usize) -> Result<i16, Mf4Error> {
        Ok(i16::from_le_bytes(self.bytes(offset)?))
    }

    pub fn u32(&self, offset: usize) -> Result<u32, Mf4Error> {
        Ok(u32::from_le_bytes(self.bytes(offset)?))
    }

    pub fn u64(&self, offset: usize) -> Result<u64, Mf4Error> {
        Ok(u64::from_le_bytes(self.bytes(offset)?))
    }

    pub fn f64(&self, offset: usize) -> Result<f64, Mf4Error> {
        Ok(f64::from_le_bytes(self.bytes(offset)?))
    }
}

/// A block id for messages: `##DZ` → `DZ`.
pub(crate) fn block_name(id: &[u8]) -> String {
    String::from_utf8_lossy(id.get(2..).unwrap_or(id)).into_owned()
}

/// The whole file, for following links.
pub(crate) struct MdfBytes<'a> {
    pub buf: &'a [u8],
}

impl<'a> MdfBytes<'a> {
    /// The block at `addr`, checked to lie inside the file.
    pub fn block(&self, addr: u64) -> Result<Block<'a>, Mf4Error> {
        let bad = || malformed(format!("no valid block at offset {addr:#x}"));
        let start = usize::try_from(addr).map_err(|_| bad())?;
        if start < ID_BLOCK_SIZE {
            return Err(bad());
        }
        let header = self
            .buf
            .get(start..start.checked_add(BLOCK_HEADER_SIZE).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        if &header[0..2] != b"##" {
            return Err(bad());
        }
        let length = u64::from_le_bytes(header[8..16].try_into().unwrap());
        let link_count = u64::from_le_bytes(header[16..24].try_into().unwrap());
        let length = usize::try_from(length).map_err(|_| bad())?;
        let links_end = usize::try_from(link_count)
            .ok()
            .and_then(|n| n.checked_mul(8))
            .and_then(|n| n.checked_add(BLOCK_HEADER_SIZE))
            .ok_or_else(bad)?;
        if links_end > length {
            return Err(bad());
        }
        let end = start.checked_add(length).ok_or_else(bad)?;
        let body = self.buf.get(start..end).ok_or_else(bad)?;
        let links = body[BLOCK_HEADER_SIZE..links_end]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_le_bytes(*c))
            .collect();
        Ok(Block {
            id: &header[0..4],
            addr,
            links,
            data: &body[links_end..],
        })
    }

    /// The block at `addr`, which must have the given id.
    pub fn expect(&self, addr: u64, id: &[u8; 4]) -> Result<Block<'a>, Mf4Error> {
        let block = self.block(addr)?;
        if block.id != id {
            return Err(malformed(format!(
                "expected a {} block at {addr:#x}, found {}",
                block_name(id),
                block_name(block.id)
            )));
        }
        Ok(block)
    }

    /// The text of a TX or MD block, or "" for no link.
    pub fn text(&self, addr: u64) -> Result<String, Mf4Error> {
        if addr == 0 {
            return Ok(String::new());
        }
        let block = self.block(addr)?;
        if block.id != b"##TX" && block.id != b"##MD" {
            return Err(malformed(format!(
                "expected text at {addr:#x}, found a {} block",
                block_name(block.id)
            )));
        }
        let data = block.data();
        let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        Ok(String::from_utf8_lossy(&data[..end]).trim().to_string())
    }

    /// Most blocks a well-formed chain can hold: each block takes at least
    /// a header, so a longer chain must loop back on itself.
    pub fn max_chain_len(&self) -> usize {
        self.buf.len() / BLOCK_HEADER_SIZE + 1
    }

    /// The records of a data group, gathered from whatever block chain its
    /// data link points to and decompressed.
    pub fn data(&self, addr: u64) -> Result<Vec<u8>, Mf4Error> {
        let mut out = Vec::new();
        self.append_data(addr, &mut out, 0)?;
        Ok(out)
    }

    fn append_data(&self, addr: u64, out: &mut Vec<u8>, depth: usize) -> Result<(), Mf4Error> {
        if addr == 0 {
            return Ok(());
        }
        if depth > MAX_DATA_DEPTH {
            return Err(malformed("data blocks nest too deeply"));
        }
        let block = self.block(addr)?;
        match block.id {
            b"##DT" => out.extend_from_slice(block.data()),
            b"##DZ" => inflate(&block, out)?,
            b"##HL" => {
                let list = block.link(0);
                if list != 0 {
                    self.expect(list, b"##DL")?;
                }
                self.append_data(list, out, depth + 1)?;
            }
            b"##DL" => {
                let mut list = Some(block);
                let mut count = 0;
                while let Some(current) = list {
                    count += 1;
                    if count > self.max_chain_len() {
                        return Err(malformed("data list chain loops back on itself"));
                    }
                    for &part in current.links_from(1) {
                        self.append_data(part, out, depth + 1)?;
                    }
                    let next = current.link(0);
                    list = if next == 0 {
                        None
                    } else {
                        Some(self.expect(next, b"##DL")?)
                    };
                }
            }
            b"##DV" | b"##DI" | b"##LD" | b"##RV" | b"##RI" => {
                return Err(Mf4Error::Unsupported(format!(
                    "column-oriented data blocks ({})",
                    block_name(block.id)
                )));
            }
            other => {
                return Err(malformed(format!(
                    "found a {} block at {addr:#x} where record data was expected",
                    block_name(other)
                )));
            }
        }
        Ok(())
    }
}

/// Decompress a DZ block onto `out`. Zip type 0 is plain deflate; type 1
/// stores the records transposed (all first bytes, then all second bytes, …)
/// before deflating, with the leftover bytes of an incomplete last row kept
/// as they are.
fn inflate(block: &Block, out: &mut Vec<u8>) -> Result<(), Mf4Error> {
    let original_type = block.data().get(0..2).unwrap_or_default();
    let zip_type = block.u8(2)?;
    let columns = block.u32(4)? as usize;
    let original_len = block.u64(8)?;
    let packed_len = usize::try_from(block.u64(16)?)
        .map_err(|_| malformed("compressed block length too large"))?;
    if original_type != b"DT" {
        return Err(Mf4Error::Unsupported(format!(
            "compressed {} blocks",
            String::from_utf8_lossy(original_type)
        )));
    }
    let packed = block
        .data()
        .get(24..24usize.saturating_add(packed_len))
        .ok_or_else(|| {
            malformed(format!(
                "compressed block at {:#x} is cut short",
                block.addr
            ))
        })?;

    // Never trust the stated size for an allocation: read at most one byte more
    // than promised, so a lie shows up as a mismatch instead of exhausting memory.
    let mut plain = Vec::new();
    ZlibDecoder::new(packed)
        .take(original_len.saturating_add(1))
        .read_to_end(&mut plain)
        .map_err(|e| malformed(format!("compressed block at {:#x}: {e}", block.addr)))?;
    if plain.len() as u64 != original_len {
        return Err(malformed(format!(
            "compressed block at {:#x} expands to {} bytes, not the {} it states",
            block.addr,
            plain.len(),
            original_len
        )));
    }

    match zip_type {
        0 => out.extend_from_slice(&plain),
        1 => {
            if columns == 0 {
                return Err(malformed("transposed block with zero columns"));
            }
            let rows = plain.len() / columns;
            let transposed = rows * columns;
            let start = out.len();
            out.resize(start + plain.len(), 0);
            let dest = &mut out[start..];
            for column in 0..columns {
                let source = &plain[column * rows..(column + 1) * rows];
                for (row, &byte) in source.iter().enumerate() {
                    dest[row * columns + column] = byte;
                }
            }
            dest[transposed..].copy_from_slice(&plain[transposed..]);
        }
        other => {
            return Err(Mf4Error::Unsupported(format!("compression type {other}")));
        }
    }
    Ok(())
}
