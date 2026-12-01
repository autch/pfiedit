// Portions of this file are derived from the P/ECE SDK (tools/isd/isdsub.c),
// Copyright (C) 2001-2003 AQUAPLUS Co., Ltd. / OeRSTED, Inc., and are redistributed under the
// terms described in LICENSE-PIECE-SDK.md. AQUAPLUS is not responsible for this software.
// The remaining parts are under the MIT License.

//! Extract the sections to load into memory from an SRF33 object (.srf).
//!
//! The file is read the same way as `readfile_srf()` in isd (P/ECE SDK `tools/isd/isdsub.c`).
//! Multi-byte values are big-endian.

use crate::program::Segment;
use crate::{Error, Result};

fn be32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// Parse an .srf and list the sections that carry data.
pub fn parse_srf(b: &[u8]) -> Result<Vec<Segment>> {
    if b.len() < 16 {
        return Err(Error::Truncated {
            what: "SRF header",
            len: b.len(),
        });
    }
    if (u16::from_be_bytes([b[0], b[1]]) | 8) != 0x000e {
        return Err(Error::BadSrf("not an SRF33 header".into()));
    }
    let mut out = Vec::new();
    let mut next = be32(b, 8).unwrap_or(0) as usize;
    let mut guard = 0;
    while next != 0 {
        guard += 1;
        if guard > 10_000 {
            return Err(Error::BadSrf("section list contains a loop".into()));
        }
        let h = b
            .get(next..next + 44)
            .ok_or_else(|| Error::BadSrf(format!("section header at 0x{next:x} is outside the file")))?;
        let following = be32(h, 0).unwrap() as usize;
        let addr = be32(h, 10).unwrap();
        let pos = be32(h, 34).unwrap() as usize;
        let len = be32(h, 38).unwrap() as usize;
        if len != 0 && pos != 0 {
            let data = b.get(pos..pos + len).ok_or_else(|| {
                Error::BadSrf(format!(
                    "section data (0x{pos:x}, {len} bytes) is outside the file"
                ))
            })?;
            out.push(Segment {
                addr,
                data: data.to_vec(),
            });
        }
        next = following;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(sections: &[(u32, &[u8])]) -> Vec<u8> {
        let mut b = vec![0u8; 16];
        b[0..2].copy_from_slice(&0x0006u16.to_be_bytes());
        let hdr_top = 16;
        let data_top = hdr_top + 44 * sections.len();
        b.resize(data_top, 0);
        b[8..12].copy_from_slice(&(hdr_top as u32).to_be_bytes());
        for (i, (addr, data)) in sections.iter().enumerate() {
            let h = hdr_top + 44 * i;
            let next = if i + 1 < sections.len() { h + 44 } else { 0 };
            let pos = b.len();
            b[h..h + 4].copy_from_slice(&(next as u32).to_be_bytes());
            b[h + 10..h + 14].copy_from_slice(&addr.to_be_bytes());
            b[h + 34..h + 38].copy_from_slice(&(pos as u32).to_be_bytes());
            b[h + 38..h + 42].copy_from_slice(&(data.len() as u32).to_be_bytes());
            b.extend_from_slice(data);
        }
        b
    }

    #[test]
    fn parse_sections() {
        let srf = build(&[(0x100000, b"abc"), (0x100100, b"")]);
        let s = parse_srf(&srf).unwrap();
        assert_eq!(
            s,
            vec![Segment {
                addr: 0x100000,
                data: b"abc".to_vec()
            }]
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_srf(&[0xff; 32]).is_err());
    }
}
