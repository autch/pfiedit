//! Writing the system area (kernel and fonts) of a real device, as WinPKu does.
//!
//! The kernel runs from the flash, so the system area cannot be rewritten with the kernel's own flash
//! commands. Instead, a compressed image (the format of `ppack -e`) is placed in SRAM and the updater
//! program `ku` is run from SRAM: it checks the image, then erases and programs the flash itself and
//! resets the device when the kernel was rewritten.
//!
//! `ku` erases every sector of the range it writes that is not already blank, even when its contents
//! are unchanged. [`changed_span`] therefore narrows the range to the sectors that actually differ.
//!
//! Derived from the P/ECE SDK: `tools/ppack/ppack.c` and `tools/ppack/iz.c` (image format),
//! `tools/winpku/winpku.c` (addresses), `sysdev/ku/fwr.c` (how the image is written).

use std::ops::Range;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use crate::{Error, FLASH_TOP, Result, SECTOR_SIZE};

/// Start of the system area: the first two sectors hold the emergency kernel, which is never rewritten.
pub const SYSTEM_TOP: u32 = FLASH_TOP + 2 * SECTOR_SIZE as u32;

/// Writing below this address rewrites the kernel itself; `ku` resets the device afterwards.
pub const KERNEL_END: u32 = 0x00c1_0000;

/// Where the image is placed in SRAM for `ku` (`IMGADDR` of WinPKu, `DATATOP` of ku).
pub const IMAGE_ADDR: u32 = 0x0010_2c00;

/// Largest image `ku` can take: it uses SRAM from 0x138000 as its work area.
pub const IMAGE_MAX: usize = 0x0013_8000 - IMAGE_ADDR as usize;

/// zlib window used by ppack (`deflateInit2` with windowBits = 10); the kernel's inflater needs it.
const WINDOW_BITS: u8 = 10;

/// `pffsFileHEADER.type` of a compressed executable image.
const PFFS_FT_EXE2: u8 = 2;
const HEADER_LEN: usize = 24;
const NAME: &[u8] = b"pcekn";

/// Build an image that `ku` writes to `top_adrs` (the output of `ppack -e -b<top_adrs>`).
pub fn pack_image(top_adrs: u32, data: &[u8]) -> Vec<u8> {
    let name_len = (NAME.len() + 1 + 3) & !3;
    let ofs_data = HEADER_LEN + name_len;

    // Body: uncompressed length, CRC32 of the uncompressed data, zlib stream.
    let mut body = Vec::with_capacity(8 + data.len() / 2 + 64);
    body.extend_from_slice(&(data.len() as u32).to_le_bytes());
    body.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
    body.extend_from_slice(&deflate(data));

    let mut out = Vec::with_capacity(ofs_data + body.len());
    out.push(b'X');
    out.push(PFFS_FT_EXE2);
    out.extend_from_slice(&(ofs_data as u16).to_le_bytes());
    out.extend_from_slice(&(HEADER_LEN as u16).to_le_bytes()); // ofs_name
    out.extend_from_slice(&0u16.to_le_bytes()); // ofs_icon
    out.extend_from_slice(&0u32.to_le_bytes()); // resv2
    out.extend_from_slice(&top_adrs.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32fast::hash(&body).to_le_bytes());
    out.extend_from_slice(NAME);
    out.resize(ofs_data, 0);
    out.extend_from_slice(&body);
    out
}

/// What pfiedit puts into the reserved field (`resv2`) of the image header, `"PFED"` in memory. The `ku`
/// bundled with pfiedit writes only images that carry it, so that it cannot be used by WinPKu or other
/// tools (whose images, made by `ppack -e`, leave the field 0). The SDK's `ku` ignores the field.
pub const PFIEDIT_KU_MAGIC: u32 = u32::from_le_bytes(*b"PFED");

/// Mark an image made by [`pack_image`] as sent by pfiedit (see [`PFIEDIT_KU_MAGIC`]).
pub fn mark_for_pfiedit_ku(image: &mut [u8]) {
    image[8..12].copy_from_slice(&PFIEDIT_KU_MAGIC.to_le_bytes());
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut z = Compress::new_with_window_bits(Compression::new(6), true, WINDOW_BITS);
    let mut out = Vec::with_capacity(data.len() / 2 + 64);
    loop {
        let consumed = z.total_in() as usize;
        out.reserve(4096);
        match z.compress_vec(&data[consumed..], &mut out, FlushCompress::Finish) {
            Ok(Status::StreamEnd) => return out,
            Ok(_) => {}
            Err(e) => unreachable!("deflate into a growing buffer cannot fail: {e}"),
        }
    }
}

/// Decode an image made by [`pack_image`] or ppack, checking both CRCs as `ku` does.
/// Returns the target address and the data.
pub fn unpack_image(image: &[u8]) -> Result<(u32, Vec<u8>)> {
    let bad = |m: &str| Error::BadImage(m.to_string());
    let u16_at = |o: usize| u16::from_le_bytes([image[o], image[o + 1]]);
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    if image.len() < HEADER_LEN || image[0] != b'X' || image[1] != PFFS_FT_EXE2 {
        return Err(bad("not a compressed image"));
    }
    let ofs_data = u16_at(2) as usize;
    let top = u32_at(image, 12);
    let len = u32_at(image, 16) as usize;
    let body = image
        .get(ofs_data..ofs_data + len)
        .filter(|b| b.len() >= 8)
        .ok_or_else(|| bad("truncated"))?;
    if crc32fast::hash(body) != u32_at(image, 20) {
        return Err(bad("CRC of the compressed data does not match"));
    }
    let size = u32_at(body, 0) as usize;
    let mut out = Vec::with_capacity(size);
    let mut z = Decompress::new(true);
    z.decompress_vec(&body[8..], &mut out, FlushDecompress::Finish)
        .map_err(|e| bad(&format!("cannot inflate: {e}")))?;
    if out.len() != size || crc32fast::hash(&out) != u32_at(body, 4) {
        return Err(bad("CRC of the data does not match"));
    }
    Ok((top, out))
}

/// The sector-aligned range of `new` that differs from `old` (both start at the same sector-aligned
/// address), or `None` when they are the same. Bytes of `new` beyond `old` count as different.
pub fn changed_span(old: &[u8], new: &[u8]) -> Option<Range<usize>> {
    let differs = |i: usize| {
        let r = i * SECTOR_SIZE..((i + 1) * SECTOR_SIZE).min(new.len());
        old.get(r.clone()) != Some(&new[r])
    };
    let n = new.len().div_ceil(SECTOR_SIZE);
    let first = (0..n).find(|&i| differs(i))?;
    let last = (first..n).rev().find(|&i| differs(i)).unwrap();
    Some(first * SECTOR_SIZE..((last + 1) * SECTOR_SIZE).min(new.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_roundtrip_and_header() {
        let data: Vec<u8> = (0..20000u32).map(|i| (i % 251) as u8).collect();
        let img = pack_image(SYSTEM_TOP, &data);
        assert_eq!(&img[..2], &[b'X', 2]);
        assert_eq!(u16::from_le_bytes([img[2], img[3]]), 32);
        assert_eq!(&img[24..30], b"pcekn\0");
        // zlib header with a 1 KiB window (CINFO = 2)
        assert_eq!(img[40] >> 4, 2);
        assert_eq!(unpack_image(&img).unwrap(), (SYSTEM_TOP, data.clone()));
        // The mark goes into resv2 and leaves the image readable.
        let mut marked = img.clone();
        mark_for_pfiedit_ku(&mut marked);
        assert_eq!(&marked[8..12], b"PFED");
        assert_eq!(PFIEDIT_KU_MAGIC, 0x4445_4650);
        assert_eq!(unpack_image(&marked).unwrap(), (SYSTEM_TOP, data));
        let mut broken = img.clone();
        *broken.last_mut().unwrap() ^= 1;
        assert!(unpack_image(&broken).is_err());
    }

    #[test]
    fn span_of_changes() {
        let old = vec![0u8; 5 * SECTOR_SIZE];
        assert_eq!(changed_span(&old, &old), None);
        let mut new = old.clone();
        new[SECTOR_SIZE + 5] = 1;
        new[3 * SECTOR_SIZE] = 1;
        assert_eq!(changed_span(&old, &new), Some(SECTOR_SIZE..4 * SECTOR_SIZE));
        // a shorter last sector
        let mut new = old[..2 * SECTOR_SIZE + 10].to_vec();
        new[2 * SECTOR_SIZE + 9] = 7;
        assert_eq!(
            changed_span(&old, &new),
            Some(2 * SECTOR_SIZE..2 * SECTOR_SIZE + 10)
        );
    }
}
